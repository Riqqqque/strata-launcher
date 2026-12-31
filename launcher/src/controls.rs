//! The player's own Minecraft settings, the same in every instance. What changes in one game goes to the others when
//! they start. Versions write some things differently, so only what the other one understands is passed on.
use crate::store::{Instance, Loader, Res, Store, read_json, write_atomic};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Values = BTreeMap<String, String>;

/// What follows the player.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct Mine {
    values: Values,
    /// Where they were taken from, for the settings page.
    from: String,
}

/// Belong to one instance: its packs, its window, and what it has shown already.
const STAY: [&str; 16] = [
    "version",
    "resourcePacks",
    "incompatibleResourcePacks",
    "lastServer",
    "tutorialStep",
    "onboardAccessibility",
    "joinedFirstServer",
    "startedCleanly",
    "fullscreen",
    "fullscreenResolution",
    "overrideWidth",
    "overrideHeight",
    "glDebugVerbosity",
    "soundDevice",
    "syncChunkWrites",
    "realmsNotifications",
];
/// Written the same way by every version, so they are right even before a game has made its own file.
const EVERYWHERE: [&str; 5] = ["mouseSensitivity", "fov", "invertYMouse", "guiScale", "bobView"];

/// Key numbers before 1.13, and their names since then.
const KEYS: &str = "1 escape 2 1 3 2 4 3 5 4 6 5 7 6 8 7 9 8 10 9 11 0 12 minus 13 equal 14 backspace 15 tab 16 q 17 w \
18 e 19 r 20 t 21 y 22 u 23 i 24 o 25 p 26 left.bracket 27 right.bracket 28 enter 29 left.control 30 a 31 s 32 d 33 f \
34 g 35 h 36 j 37 k 38 l 39 semicolon 40 apostrophe 41 grave.accent 42 left.shift 43 backslash 44 z 45 x 46 c 47 v 48 b \
49 n 50 m 51 comma 52 period 53 slash 54 right.shift 55 keypad.multiply 56 left.alt 57 space 58 caps.lock 59 f1 60 f2 \
61 f3 62 f4 63 f5 64 f6 65 f7 66 f8 67 f9 68 f10 69 num.lock 70 scroll.lock 71 keypad.7 72 keypad.8 73 keypad.9 \
74 keypad.subtract 75 keypad.4 76 keypad.5 77 keypad.6 78 keypad.add 79 keypad.1 80 keypad.2 81 keypad.3 82 keypad.0 \
83 keypad.decimal 87 f11 88 f12 100 f13 101 f14 102 f15 156 keypad.enter 157 right.control 181 keypad.divide \
183 print.screen 184 right.alt 197 pause 199 home 200 up 201 page.up 203 left 205 right 207 end 208 down 209 page.down \
210 insert 211 delete 219 left.win 220 right.win";

fn pairs() -> impl Iterator<Item = (i32, &'static str)> {
    let words: Vec<&str> = KEYS.split_whitespace().collect();
    (0..words.len() / 2).map(move |i| (words[2 * i].parse().unwrap_or(0), words[2 * i + 1]))
}
fn to_name(code: i32) -> Option<String> {
    match code {
        0 => Some("key.keyboard.unknown".into()),
        -100 => Some("key.mouse.left".into()),
        -99 => Some("key.mouse.right".into()),
        -98 => Some("key.mouse.middle".into()),
        -97..=-85 => Some(format!("key.mouse.{}", code + 101)),
        _ => pairs().find(|p| p.0 == code).map(|p| format!("key.keyboard.{}", p.1)),
    }
}
fn to_code(name: &str) -> Option<i32> {
    match name.strip_prefix("key.mouse.") {
        Some("left") => return Some(-100),
        Some("right") => return Some(-99),
        Some("middle") => return Some(-98),
        Some(n) => return n.parse().ok().filter(|n| (4..=16).contains(n)).map(|n: i32| n - 101),
        None => {}
    }
    let name = name.strip_prefix("key.keyboard.")?;
    if name == "unknown" { Some(0) } else { pairs().find(|p| p.1 == name).map(|p| p.0) }
}

/// Before 1.13 keys were numbers.
fn is_old(version: &str) -> bool {
    let mut parts = version.split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    parts.next() == Some(1) && parts.next().is_some_and(|minor| minor < 13)
}

fn read(text: &str) -> Vec<(String, String)> {
    text.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.to_string(), v.trim_end().to_string())).collect()
}
/// The way new versions write it.
fn common(key: &str, value: &str) -> Option<(String, String)> {
    if STAY.contains(&key) {
        return None;
    }
    if !key.starts_with("key_") {
        return Some(if key == "lang" { (key.into(), value.to_lowercase()) } else { (key.into(), value.into()) });
    }
    let key = if key == "key_key.swapHands" { "key_key.swapOffhand" } else { key };
    let value = match value.parse::<i32>() {
        Ok(code) => to_name(code)?,
        Err(_) => value.into(),
    };
    Some((key.into(), value))
}
/// What kind of value it is. Another kind means that version writes it in another way.
fn shape(v: &str) -> u8 {
    match v {
        "true" | "false" => 0,
        _ if v.starts_with('"') => 1,
        _ if v.starts_with(['[', '{']) => 2,
        _ if v.parse::<f64>().is_ok() => 3,
        _ => 4,
    }
}

struct Target {
    old: bool,
    /// Forge remembers Ctrl, Shift and Alt with a key.
    forge: bool,
}
/// A file's lines with the player's own values in them.
fn mixed(have: &[(String, String)], mine: &Values, to: &Target) -> Vec<(String, String)> {
    let mut out = have.to_vec();
    for (key, value) in mine {
        let (mut key, mut value) = (key.clone(), value.clone());
        if key.starts_with("key_") {
            if key == "key_key.swapOffhand" && have.iter().any(|h| h.0 == "key_key.swapHands") {
                key = "key_key.swapHands".into();
            }
            if !to.forge
                && let Some((plain, _)) = value.split_once(':')
            {
                value = plain.into();
            }
            if to.old {
                let (name, with) = value.split_once(':').map_or((value.as_str(), ""), |(n, w)| (n, w));
                let Some(code) = to_code(name) else { continue };
                value = if with.is_empty() { code.to_string() } else { format!("{code}:{with}") };
            }
        } else if key == "lang" && to.old {
            value = value.split_once('_').map_or(value.clone(), |(l, c)| format!("{l}_{}", c.to_uppercase()));
        }
        match out.iter_mut().find(|o| o.0 == key) {
            Some(o) if key.starts_with("key_") || shape(&o.1) == shape(&value) => o.1 = value,
            Some(_) => {}
            None if key.starts_with("key_")
                || key.starts_with("soundCategory_")
                || EVERYWHERE.contains(&key.as_str()) =>
            {
                out.push((key, value))
            }
            None => {}
        }
    }
    out
}

fn mine_file(store: &Store) -> PathBuf {
    store.home.join("options.json")
}
fn seen_file(store: &Store, id: &str) -> PathBuf {
    store.dir(id).join("options-seen.json")
}
fn options(store: &Store, id: &str) -> PathBuf {
    store.game_dir(id).join("options.txt")
}
fn mine(store: &Store) -> Mine {
    read_json(&mine_file(store)).unwrap_or_default()
}
fn save<T: Serialize>(path: &Path, v: &T) -> Res<()> {
    write_atomic(path, &serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?)
}
fn shares(store: &Store, inst: &Instance) -> bool {
    store.settings().same_options && !inst.own_options
}

/// Where the shared settings come from, or nothing if there are none yet.
pub fn from(store: &Store) -> String {
    mine(store).from
}

/// Takes over what the player changed in this instance since Strata last looked.
pub fn learn(store: &Store, id: &str) -> Res<()> {
    let inst = store.get(id)?;
    let Ok(text) = fs::read_to_string(options(store, id)) else { return Ok(()) };
    if !shares(store, &inst) {
        return Ok(());
    }
    let now: Values = read(&text).into_iter().collect();
    let mut mine = mine(store);
    let changed: Values = match read_json::<Values>(&seen_file(store, id)) {
        Ok(seen) => now.iter().filter(|(k, v)| seen.get(*k).is_some_and(|s| s != *v)).map(own).collect(),
        // The first game anyone plays with Strata sets the start for all others.
        Err(_) if mine.values.is_empty() && inst.played > 0 => now.clone(),
        Err(_) => return Ok(()),
    };
    if !changed.is_empty() {
        mine.values.extend(changed.iter().filter_map(|(k, v)| common(k, v)));
        mine.from = inst.name;
        save(&mine_file(store), &mine)?;
    }
    save(&seen_file(store, id), &now)
}
fn own((k, v): (&String, &String)) -> (String, String) {
    (k.clone(), v.clone())
}

/// Puts the player's settings into an instance that is about to start. `data` is the version's own number, which a
/// file needs so the game doesn't take it for an ancient one.
pub fn give(store: &Store, id: &str, data: Option<u64>) -> Res<()> {
    learn(store, id)?;
    let inst = store.get(id)?;
    let mine = mine(store);
    if !shares(store, &inst) || mine.values.is_empty() {
        return Ok(());
    }
    let path = options(store, id);
    let text = fs::read_to_string(&path).ok();
    let old = is_old(&inst.version);
    let mut have = read(text.as_deref().unwrap_or(""));
    if !old && !have.iter().any(|h| h.0 == "version") {
        match data {
            Some(n) => have.insert(0, ("version".into(), n.to_string())),
            // Its first start makes the file, the next one fills it.
            None => return Ok(()),
        }
    }
    let to = Target { old, forge: matches!(inst.loader, Loader::Forge | Loader::NeoForge) };
    let new = mixed(&have, &mine.values, &to);
    let lines: String = new.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    if let Some(text) = &text
        && !seen_file(store, id).exists()
    {
        let kept = path.with_file_name("options-before-strata.txt");
        if !kept.exists() {
            write_atomic(&kept, text.as_bytes())?;
        }
    }
    fs::create_dir_all(store.game_dir(id)).map_err(|e| e.to_string())?;
    write_atomic(&path, lines.as_bytes())
}
/// The very first start of an instance asks about accessibility and waits. Whoever clicked on a server wants to be there.
pub fn straight(store: &Store, id: &str, data: Option<u64>) -> Res<()> {
    let path = options(store, id);
    let text = fs::read_to_string(&path).unwrap_or_default();
    let mut have = read(&text);
    if is_old(&store.get(id)?.version) || have.is_empty() && data.is_none() {
        return Ok(());
    }
    if have.is_empty() {
        have.push(("version".into(), data.unwrap_or(0).to_string()));
    }
    let answered = ("onboardAccessibility".to_string(), "false".to_string());
    match have.iter_mut().find(|h| h.0 == answered.0) {
        Some(h) => *h = answered,
        None => have.push(answered),
    }
    fs::create_dir_all(store.game_dir(id)).map_err(|e| e.to_string())?;
    let lines: String = have.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    write_atomic(&path, lines.as_bytes())
}

/// Remembers the file as the game gets it, so only the player's changes count.
pub fn seen(store: &Store, id: &str) -> Res<()> {
    match fs::read_to_string(options(store, id)) {
        Ok(text) if shares(store, &store.get(id)?) => {
            save(&seen_file(store, id), &read(&text).into_iter().collect::<Values>())
        }
        _ => Ok(()),
    }
}

/// Everyone whose settings could be the start: a name and the file. Prism's are only read.
pub fn sources(store: &Store) -> Vec<(String, PathBuf)> {
    let ours = crate::servers::everyone(store).into_iter().map(|(id, i)| (i.name, options(store, &id)));
    let prism = crate::packs::prism_instances().into_iter().map(|(name, dir)| {
        let inside = ["minecraft", ".minecraft"].map(|r| dir.join(r).join("options.txt"));
        (format!("{name}, in Prism"), inside.iter().find(|p| p.is_file()).unwrap_or(&inside[0]).clone())
    });
    ours.chain(prism).filter(|s| s.1.is_file()).collect()
}
/// Makes one file's settings the player's own for every instance.
pub fn take(store: &Store, name: &str, file: &Path) -> Res<()> {
    let text = fs::read_to_string(file).map_err(|e| format!("Couldn't read those settings: {e}"))?;
    let values: Values = read(&text).iter().filter_map(|(k, v)| common(k, v)).collect();
    if values.is_empty() {
        return Err("There are no settings in there.".into());
    }
    // What was changed anywhere before this doesn't count anymore.
    for (id, _) in crate::servers::everyone(store) {
        if options(store, &id).is_file() {
            let now: Values = read(&fs::read_to_string(options(store, &id)).unwrap_or_default()).into_iter().collect();
            save(&seen_file(store, &id), &now)?;
        }
    }
    save(&mine_file(store), &Mine { values, from: name.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp;

    #[test]
    fn keys_have_the_same_meaning_in_old_and_new_versions() {
        for (code, name) in pairs() {
            assert_eq!(to_code(&to_name(code).unwrap()), Some(code), "{name}");
        }
        for code in [-100, -99, -98, -97, -96, 0, 17, 29] {
            assert_eq!(to_code(&to_name(code).unwrap()), Some(code));
        }
        assert_eq!(to_name(-97).unwrap(), "key.mouse.4");
        assert_eq!(to_name(17).unwrap(), "key.keyboard.w");
        assert_eq!(to_code("key.keyboard.world.1"), None);
        assert_eq!(pairs().count(), 106);
        assert!(is_old("1.8.9") && is_old("1.12.2") && !is_old("1.13") && !is_old("1.21.11") && !is_old("26.3"));
    }
    #[test]
    fn what_changes_in_one_game_is_there_in_the_next() {
        let s = temp("controls");
        let new = s.create("New", "1.21.11", Loader::Fabric, &[]).unwrap();
        let old = s.create("Old", "1.8.9", Loader::Forge, &[]).unwrap();
        let own = s.create("Own", "1.21.11", Loader::Fabric, &[]).unwrap();
        let later = s.create("Later", "26.3", Loader::Fabric, &[]).unwrap();
        s.update(&own, |i| i.own_options = true).unwrap();
        let put = |id: &str, t: &str| {
            fs::create_dir_all(s.game_dir(id)).unwrap();
            fs::write(options(&s, id), t).unwrap()
        };
        let get = |id: &str| fs::read_to_string(options(&s, id)).unwrap();
        put(
            &new,
            "version:4671\nfov:0.5\nrenderClouds:\"fast\"\nlang:de_de\nkey_key.forward:key.keyboard.w\nkey_key.drop:key.mouse.4\nresourcePacks:[\"x\"]\n",
        );
        put(
            &old,
            "fov:0.0\nrenderClouds:true\nlang:en_US\nkey_key.forward:200\nkey_key.drop:16\nresourcePacks:[]\nkey_key.x:5:CONTROL\n",
        );
        put(&own, "version:4671\nfov:-1.0\n");
        // Nothing was played, so nobody's settings count yet.
        give(&s, &old, None).unwrap();
        assert!(get(&old).contains("key_key.forward:200"));
        s.update(&new, |i| i.played = 1).unwrap();
        learn(&s, &new).unwrap();
        assert_eq!(from(&s), "New");
        give(&s, &old, None).unwrap();
        seen(&s, &old).unwrap();
        assert_eq!(
            get(&old),
            "fov:0.5\nrenderClouds:true\nlang:de_DE\nkey_key.forward:17\nkey_key.drop:-97\nresourcePacks:[]\nkey_key.x:5:CONTROL\n"
        );
        assert!(s.game_dir(&old).join("options-before-strata.txt").is_file());
        // A change in the old one comes back in the way the new one writes it.
        put(&old, &get(&old).replace("drop:-97", "drop:46").replace("resourcePacks:[]", "resourcePacks:[\"old\"]"));
        learn(&s, &old).unwrap();
        give(&s, &new, Some(4671)).unwrap();
        seen(&s, &new).unwrap();
        assert!(get(&new).contains("key_key.drop:key.keyboard.c\n") && get(&new).contains("resourcePacks:[\"x\"]"));
        assert!(get(&new).contains("renderClouds:\"fast\"") && get(&new).contains("lang:de_de"));
        // One that was never started gets a file with its own number, or waits without one.
        give(&s, &later, None).unwrap();
        assert!(!options(&s, &later).exists());
        give(&s, &later, Some(5023)).unwrap();
        assert!(get(&later).starts_with("version:5023\n") && get(&later).contains("key_key.forward:key.keyboard.w\n"));
        assert!(!get(&later).contains("renderClouds"));
        // Straight to a server, without the question of a first start.
        straight(&s, &later, Some(5023)).unwrap();
        assert!(get(&later).ends_with("onboardAccessibility:false\n") && get(&later).starts_with("version:5023\n"));
        straight(&s, &old, None).unwrap();
        assert!(!get(&old).contains("onboard"));
        // One that keeps its own is left alone, and says nothing.
        give(&s, &own, None).unwrap();
        assert_eq!(get(&own), "version:4671\nfov:-1.0\n");
        // Taking them from somewhere else wins over everything before.
        put(&new, &get(&new).replace("fov:0.5", "fov:0.9"));
        let file = s.home.join("theirs.txt");
        fs::write(&file, "version:9\nfov:0.1\nkey_key.forward:key.keyboard.up:SHIFT\n").unwrap();
        take(&s, "Theirs", &file).unwrap();
        give(&s, &new, None).unwrap();
        assert!(get(&new).contains("fov:0.1\n") && get(&new).contains("key_key.forward:key.keyboard.up\n"));
        give(&s, &old, None).unwrap();
        assert!(get(&old).contains("key_key.forward:200:SHIFT\n"));
        assert!(take(&s, "Empty", &s.home.join("none.txt")).is_err());
        fs::remove_dir_all(&s.home).unwrap();
    }
}
