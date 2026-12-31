//! What the player has done: time played, counted by Strata, and what Minecraft itself counts in each world.
use crate::{
    game,
    store::{PRESETS, Res, Store, now, read_json, write_atomic},
    win,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, sync::Mutex, time::UNIX_EPOCH};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Tally {
    pub seconds: u64,
    pub starts: u32,
    pub longest: u64,
    pub crashes: u32,
    /// Seconds played on each day, counted in days since 1970, local time.
    pub days: BTreeMap<u32, u32>,
}
impl Tally {
    /// Adds a session that ended at `end`, in local seconds since 1970. One over midnight counts for both days.
    fn add(&mut self, seconds: u64, end: u64) {
        self.seconds += seconds;
        self.starts += 1;
        self.longest = self.longest.max(seconds);
        let (mut left, mut end) = (seconds, end);
        while left > 0 && end > 0 {
            let day = (end - 1) / 86400;
            let part = left.min(end - day * 86400);
            *self.days.entry(day as u32).or_default() += part as u32;
            (left, end) = (left - part, end - part);
        }
    }
    pub fn average(&self) -> u64 {
        self.seconds / u64::from(self.starts.max(1))
    }
    /// The most days in a row with something played.
    pub fn streak(&self) -> u32 {
        let (mut best, mut run, mut last) = (0, 0, None);
        for day in self.days.keys() {
            run = if last.is_some_and(|l| l + 1 == *day) { run + 1 } else { 1 };
            (best, last) = (best.max(run), Some(*day));
        }
        best
    }
    /// The last 14 days, oldest first, as the day and its seconds.
    pub fn recent(&self, today: u32) -> Vec<(u32, u32)> {
        (today.saturating_sub(13)..=today).map(|d| (d, self.days.get(&d).copied().unwrap_or(0))).collect()
    }
}

/// A game that was started and hasn't been counted yet.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Open {
    id: String,
    since: u64,
}

/// Everything together. Kept apart from the instances, so deleting one doesn't take its hours away.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct All {
    total: Tally,
    open: Vec<Open>,
}

static TURN: Mutex<()> = Mutex::new(());

fn change<T>(store: &Store, f: impl FnOnce(&mut All) -> T) -> Res<T> {
    let _turn = TURN.lock().unwrap();
    let path = store.home.join("stats.json");
    let mut all: All = if path.exists() { read_json(&path)? } else { All::default() };
    let out = f(&mut all);
    write_atomic(&path, &serde_json::to_vec(&all).map_err(|e| e.to_string())?)?;
    Ok(out)
}
pub fn total(store: &Store) -> Tally {
    read_json::<All>(&store.home.join("stats.json")).unwrap_or_default().total
}

/// Written down before the game runs, so the time also counts when Strata closes in the meantime.
pub fn begin(store: &Store, id: &str) -> Res<()> {
    let open = Open { id: id.into(), since: now() };
    change(store, |a| {
        a.open.retain(|o| o.id != id);
        a.open.push(open);
    })
}
/// Takes back a start that never became a game.
pub fn forget(store: &Store, id: &str) -> Res<()> {
    change(store, |a| a.open.retain(|o| o.id != id))
}
/// Counts the session that is over, up to `until`.
pub fn end(store: &Store, id: &str, until: u64, crashed: bool) -> Res<()> {
    if let Err(e) = crate::controls::learn(store, id) {
        crate::log::write(&format!("{id}: the player's settings weren't taken over: {e}"));
    }
    let (day, second) = win::today();
    let local = |at: u64| (u64::from(day) * 86400 + u64::from(second)).saturating_sub(now().saturating_sub(at));
    let seconds = change(store, |a| {
        let at = a.open.iter().position(|o| o.id == id)?;
        let seconds = until.saturating_sub(a.open.remove(at).since);
        a.total.add(seconds, local(until));
        a.total.crashes += crashed as u32;
        Some(seconds)
    })?;
    if let Some(seconds) = seconds.filter(|_| store.exists(id)) {
        store.update(id, |i| {
            i.stats.add(seconds, local(until));
            i.stats.crashes += crashed as u32;
        })?;
    }
    Ok(())
}
/// Games from before Strata was closed. Waits for those that still run and counts them.
pub fn catch_up(store: &Store, counted: impl Fn()) {
    let open = read_json::<All>(&store.home.join("stats.json")).unwrap_or_default().open;
    for o in &open {
        let mut seen = false;
        while game::is_running(store, &o.id) {
            seen = true;
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        // The game's last line tells when it ended.
        let logs = [store.game_dir(&o.id).join("logs/latest.log"), game::log_path(store, &o.id)];
        let last = logs.iter().filter_map(|l| fs::metadata(l).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok());
        let last = last.map(|d| d.as_secs()).max().unwrap_or(o.since);
        let until = if seen { now() } else { last.clamp(o.since, now().max(o.since)) };
        let _ = end(store, &o.id, until, false);
        counted();
    }
}

/// What Minecraft counted in singleplayer worlds.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Worlds {
    pub count: usize,
    pub ticks: u64,
    pub cm: u64,
    pub mobs: u64,
    pub deaths: u64,
    pub jumps: u64,
    pub crafted: u64,
    pub mined: BTreeMap<String, u64>,
}
impl Worlds {
    pub fn all_mined(&self) -> u64 {
        self.mined.values().sum()
    }
    pub fn most_mined(&self) -> Option<String> {
        let name = self.mined.iter().max_by_key(|m| m.1)?.0;
        let name = name.rsplit([':', '.']).next()?.replace('_', " ");
        let mut c = name.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect())
    }
    pub fn join(&mut self, o: Worlds) {
        self.count += o.count;
        self.ticks += o.ticks;
        self.cm += o.cm;
        self.mobs += o.mobs;
        self.deaths += o.deaths;
        self.jumps += o.jumps;
        self.crafted += o.crafted;
        for (k, v) in o.mined {
            *self.mined.entry(k).or_default() += v;
        }
    }
    fn read(v: &Value) -> Self {
        let mut w = Worlds { count: 1, ..Default::default() };
        let sum = |v: &Value| v.as_object().into_iter().flatten().filter_map(|(_, n)| n.as_u64()).sum::<u64>();
        if let Some(stats) = v["stats"].as_object() {
            let get = |k: &str| stats.get(&format!("minecraft:{k}")).unwrap_or(&Value::Null);
            for (k, n) in get("custom").as_object().into_iter().flatten() {
                w.count_one(k.trim_start_matches("minecraft:"), n.as_u64().unwrap_or(0));
            }
            w.crafted = sum(get("crafted"));
            let mined = get("mined").as_object().into_iter().flatten();
            w.mined = mined.filter_map(|(k, n)| Some((k.clone(), n.as_u64()?))).collect();
            return w;
        }
        // Before 1.13 everything was in one list.
        for (k, n) in v.as_object().into_iter().flatten() {
            let (Some(k), Some(n)) = (k.strip_prefix("stat."), n.as_u64()) else { continue };
            if let Some(block) = k.strip_prefix("mineBlock.") {
                w.mined.insert(block.into(), n);
            } else if k.starts_with("craftItem.") {
                w.crafted += n;
            } else {
                w.count_one(k, n);
            }
        }
        w
    }
    fn count_one(&mut self, name: &str, n: u64) {
        match name {
            // Named after minutes, but always counted in ticks.
            "play_time" | "play_one_minute" | "playOneMinute" => self.ticks = n,
            "mob_kills" | "mobKills" => self.mobs = n,
            "deaths" => self.deaths = n,
            "jump" => self.jumps = n,
            _ if name.ends_with("_one_cm") || name.ends_with("OneCm") => self.cm += n,
            _ => {}
        }
    }
}
/// Reads the worlds of one instance. A world can hold more players, so the one who played most counts.
pub fn worlds(game: &Path) -> Worlds {
    let mut all = Worlds::default();
    for world in fs::read_dir(game.join("saves")).into_iter().flatten().flatten() {
        let folders = ["stats", "players/stats"].map(|f| world.path().join(f));
        let files = folders.iter().filter_map(|f| fs::read_dir(f).ok()).flatten().flatten().map(|e| e.path());
        let files = files.filter(|p| p.extension().is_some_and(|e| e == "json"));
        let read = files.filter_map(|p| read_json::<Value>(&p).ok()).map(|v| Worlds::read(&v));
        if let Some(best) = read.max_by_key(|w| w.ticks) {
            all.join(best);
        }
    }
    all
}
/// The ids of everything that can be played.
pub fn everyone(store: &Store) -> Vec<String> {
    PRESETS.iter().map(|p| p.id.to_string()).chain(store.instances().into_iter().map(|i| i.0)).collect()
}

// Words

pub fn time(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) if seconds > 0 => "Under 1 min".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{} h", number(h)),
        (h, m) if h < 100 => format!("{h} h {m} min"),
        (h, _) => format!("{} h", number(h)),
    }
}
pub fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
pub fn distance(cm: u64) -> String {
    match cm / 100 {
        m if m < 1000 => format!("{m} m"),
        m if m < 100_000 => format!("{:.1} km", m as f64 / 1000.0),
        m => format!("{} km", number(m / 1000)),
    }
}
pub fn ago(at: u64) -> String {
    if at == 0 {
        return "Never".into();
    }
    let some = |n: u64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match now().saturating_sub(at) {
        s if s < 90 => "Just now".into(),
        s if s < 3600 => some(s / 60, "minute"),
        s if s < 86400 => some(s / 3600, "hour"),
        s if s < 86400 * 2 => "Yesterday".into(),
        s if s < 86400 * 60 => some(s / 86400, "day"),
        s if s < 86400 * 730 => some(s / 86400 / 30, "month"),
        s => some(s / 86400 / 365, "year"),
    }
}
/// The first letter of a day's name. Day 0 was a Thursday.
pub fn letter(day: u32) -> &'static str {
    ["T", "F", "S", "S", "M", "T", "W"][day as usize % 7]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_session_over_midnight_counts_for_both_days() {
        let mut t = Tally::default();
        t.add(3600, 10 * 86400 + 600);
        assert_eq!((t.days[&9], t.days[&10], t.longest, t.starts), (3000, 600, 3600, 1));
        t.add(86400 * 2, 13 * 86400);
        assert_eq!((t.days[&11], t.days[&12], t.streak(), t.seconds), (86400, 86400, 4, 3600 + 86400 * 2));
        assert_eq!(t.recent(12).len(), 14 - 1);
        assert_eq!(Tally::default().average(), 0);
    }

    #[test]
    fn worlds_are_read_in_both_formats() {
        let new = json!({"stats": {
            "minecraft:custom": {"minecraft:play_time": 1200, "minecraft:walk_one_cm": 500, "minecraft:swim_one_cm": 50, "minecraft:deaths": 2},
            "minecraft:mined": {"minecraft:stone": 9, "minecraft:oak_log": 30}, "minecraft:crafted": {"minecraft:stick": 4}
        }, "DataVersion": 4000});
        let w = Worlds::read(&new);
        assert_eq!((w.ticks, w.cm, w.deaths, w.crafted, w.all_mined()), (1200, 550, 2, 4, 39));
        assert_eq!(w.most_mined().as_deref(), Some("Oak log"));
        let old = json!({"stat.playOneMinute": 40, "stat.sprintOneCm": 7, "stat.mineBlock.minecraft.stone": 3, "stat.mobKills": 1, "achievement.openInventory": 1});
        let w = Worlds::read(&old);
        assert_eq!((w.ticks, w.cm, w.mobs, w.all_mined(), w.most_mined().as_deref()), (40, 7, 1, 3, Some("Stone")));
    }

    #[test]
    fn sessions_are_counted_once_and_survive_a_restart() {
        let s = crate::store::tests::temp("stats");
        let id = s.create("A", "1.21.11", crate::store::Loader::Fabric, &[]).unwrap();
        begin(&s, &id).unwrap();
        change(&s, |a| a.open[0].since -= 100).unwrap();
        end(&s, &id, now(), true).unwrap();
        end(&s, &id, now(), true).unwrap();
        let t = s.get(&id).unwrap().stats;
        assert!((100..103).contains(&t.seconds) && t.crashes == 1 && t.starts == 1);
        assert_eq!(total(&s), t);
        // Strata closed while the game ran, which wrote its last line 50 seconds after it started.
        begin(&s, &id).unwrap();
        change(&s, |a| a.open[0].since -= 80).unwrap();
        let log = game::log_path(&s, &id);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        let f = fs::File::create(&log).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30)).unwrap();
        drop(f);
        catch_up(&s, || {});
        assert!((48..53).contains(&(total(&s).seconds - t.seconds)));
        fs::remove_dir_all(&s.home).unwrap();
    }

    #[test]
    fn numbers_read_well() {
        assert_eq!(
            (time(0), time(30), time(3600), time(7500)),
            ("0 min".into(), "Under 1 min".into(), "1 h".into(), "2 h 5 min".into())
        );
        assert_eq!(
            (number(1234567), number(12), distance(150_000)),
            ("1,234,567".into(), "12".into(), "1.5 km".into())
        );
        assert_eq!(
            (ago(0), ago(now() - 86400 - 5), ago(now() - 7300)),
            ("Never".into(), "Yesterday".into(), "2 hours ago".into())
        );
    }
}
