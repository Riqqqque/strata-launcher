//! The servers page: every list together, what each server says right now, and joining with the right instance.
use super::*;
use crate::{Icons, MenuItem, ServerRow, Servers, controls, icons, servers};
use std::{collections::HashMap, sync::atomic::AtomicUsize};

/// How a server was doing when it was last asked. Nothing means it didn't answer.
type Answers = HashMap<String, Option<servers::Status>>;

#[derive(Default)]
pub struct Listed {
    all: Vec<servers::Server>,
    answers: Answers,
    asked: Option<Instant>,
    asking: bool,
    /// Instances offered while adding one, in the order they are shown.
    places: Vec<String>,
    /// The files offered for "Take settings from".
    sources: Vec<(String, PathBuf)>,
    query: String,
}

fn bars(ms: u32) -> i32 {
    match ms {
        0..=59 => 4,
        60..=119 => 3,
        120..=219 => 2,
        _ => 1,
    }
}
/// 12430 as 12,430.
fn grouped(n: u64) -> String {
    let s = n.to_string();
    let cut = s.len() % 3;
    let mut out = s[..cut].to_string();
    for (i, c) in s[cut..].char_indices() {
        if i % 3 == 0 && !out.is_empty() {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Launcher {
    /// When the page opens: the lists again, and news if the last ones are old.
    pub(super) fn show_servers(self: &Shared, again: bool) {
        let all = servers::all(&self.store);
        let old = {
            let mut l = self.servers.lock().unwrap();
            let new = all.iter().any(|s| !l.answers.contains_key(&servers::key(&s.address)));
            l.all = all;
            again || new || l.asked.is_none_or(|a| a.elapsed() > Duration::from_secs(45))
        };
        self.draw_servers();
        if old {
            self.ask_servers();
        }
    }

    fn ask_servers(self: &Shared) {
        let addresses: Vec<String> = {
            let mut l = self.servers.lock().unwrap();
            if l.asking || l.all.is_empty() {
                return;
            }
            (l.asking, l.asked) = (true, Some(Instant::now()));
            l.all.iter().map(|s| s.address.clone()).collect()
        };
        self.draw_servers();
        let me = self.clone();
        thread::spawn(move || {
            let next = AtomicUsize::new(0);
            thread::scope(|s| {
                for _ in 0..addresses.len().min(10) {
                    s.spawn(|| {
                        while let Some(a) = addresses.get(next.fetch_add(1, Relaxed)) {
                            let answer = servers::ask(a);
                            me.servers.lock().unwrap().answers.insert(servers::key(a), answer);
                            me.draw_servers();
                        }
                    });
                }
            });
            me.servers.lock().unwrap().asking = false;
            me.draw_servers();
        });
    }

    pub(super) fn draw_servers(&self) {
        struct Line {
            s: servers::Server,
            says: String,
            players: String,
            ping: String,
            bars: i32,
            icon: Option<icons::Pixels>,
            with: (String, String, String),
            art: art::Shown,
            running: bool,
        }
        let l = self.servers.lock().unwrap();
        let find = l.query.trim().to_lowercase();
        let lines: Vec<Line> = l
            .all
            .iter()
            .filter(|s| format!("{} {}", s.name, s.address).to_lowercase().contains(&find))
            .map(|s| {
                let key = servers::key(&s.address);
                let answer = l.answers.get(&key);
                let (says, players, ping, bars) = match answer {
                    None => ("Asking how it is".into(), String::new(), String::new(), 0),
                    Some(None) => {
                        ("It didn't answer. You can still try to join.".into(), String::new(), "Offline".into(), -1)
                    }
                    Some(Some(a)) => {
                        let of = if a.most > 0 {
                            format!("{} of {}", grouped(a.online), grouped(a.most))
                        } else {
                            grouped(a.online)
                        };
                        (a.says.clone(), of, format!("{} ms", a.ms), self::bars(a.ms))
                    }
                };
                let bytes =
                    answer.and_then(|a| a.as_ref()).map(|a| &a.icon).filter(|i| !i.is_empty()).unwrap_or(&s.icon);
                let icon = (!bytes.is_empty()).then(|| {
                    let name = format!("server {key} {}", bytes.len());
                    icons::cached(&name).or_else(|| icons::keep(&name, bytes))
                });
                let id = s.instances.first().cloned().unwrap_or_default();
                let inst = self.store.get(&id).unwrap_or_default();
                let art = art::shown(&self.store, &id, &inst, false);
                let running = game::is_running(&self.store, &id);
                let with = (id, inst.name.clone(), tag(&inst.version, inst.loader));
                Line { s: s.clone(), says, players, ping, bars, icon: icon.flatten(), with, art, running }
            })
            .collect();
        let answers = l.all.iter().filter_map(|s| l.answers.get(&servers::key(&s.address))?.as_ref());
        let online: u64 = answers.map(|a| a.online).sum();
        let note = match (l.all.len(), lines.len()) {
            (0, _) => {
                "Servers you add here or in a game show up on this page, whichever instance they are from.".into()
            }
            (_, 0) => "No server has that name.".into(),
            (n, _) if online > 0 => {
                format!("{} from all your instances, {} players online", shelf::plural(n, "server"), grouped(online))
            }
            (n, _) => format!("{} from all your instances", shelf::plural(n, "server")),
        };
        let asking = l.asking;
        drop(l);
        self.on_ui(move |ui| {
            let g = ui.global::<Servers>();
            let rows = lines.into_iter().map(|l| ServerRow {
                address: l.s.address.into(),
                letter: l.s.name.chars().next().unwrap_or(' ').to_uppercase().collect::<String>().into(),
                name: l.s.name.into(),
                says: l.says.into(),
                players: l.players.into(),
                ping: l.ping.into(),
                bars: l.bars,
                has_icon: l.icon.is_some(),
                icon: shelf::image(l.icon),
                with_id: l.with.0.into(),
                with: l.with.1.into(),
                tag: l.with.2.into(),
                art: l.art.scene,
                has_own: l.art.own.is_some(),
                own: shelf::image(l.art.own),
                running: l.running,
                joined: if l.s.joined > 0 { stats::ago(l.s.joined).into() } else { "".into() },
            });
            let rows: Vec<ServerRow> = rows.collect();
            // Changing the rows in place keeps the scroll position and what the pointer rests on.
            let old = g.get_rows();
            if slint::Model::row_count(&old) == rows.len() && !rows.is_empty() {
                rows.into_iter().enumerate().for_each(|(i, r)| slint::Model::set_row_data(&old, i, r));
            } else {
                g.set_rows(model(rows));
            }
            g.set_note(note.into());
            g.set_asking(asking);
        });
    }

    fn join(self: &Shared, address: &str) {
        let with = self
            .servers
            .lock()
            .unwrap()
            .all
            .iter()
            .find(|s| s.address == address)
            .and_then(|s| s.instances.first().cloned());
        let Some(id) = with else { return };
        if game::is_running(&self.store, &id) {
            let name = self.store.get(&id).map(|i| i.name).unwrap_or_default();
            return self.tell(
                format!("{name} is already running. Join from its own server list."),
                false,
                Action::None,
            );
        }
        // Said before anything is downloaded for it.
        if !cfg!(feature = "drive") && !auth::needed(&self.store) && auth::load(&self.store).is_none() {
            return self.tell(game::NEEDS_ACCOUNT, true, Action::None);
        }
        let shown: SharedString = address.into();
        self.on_ui(move |ui| ui.global::<Servers>().set_joining(shown));
        self.play_on(&id, false, Some(address.to_string()));
    }

    fn choose_with(&self, address: &str, x: f32, y: f32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (has, other) = (ui.global::<Icons>().get_check(), ui.global::<Icons>().get_block());
        let now = self.servers.lock().unwrap().all.iter().find(|s| s.address == address).map(|s| s.instances.clone());
        let now = now.unwrap_or_default();
        let items = servers::everyone(&self.store).into_iter().map(|(id, i)| MenuItem {
            text: format!("{}, {}", i.name, tag(&i.version, i.loader)).into(),
            icon: if now.first() == Some(&id) { has.clone() } else { other.clone() },
            id: format!("with:{id}").into(),
            ..Default::default()
        });
        self.shelf.lock().unwrap().menu = address.into();
        self.swap_menu(&ui, "Join with", items.collect(), Some((x, y)));
    }
    pub(super) fn chose_with(self: &Shared, address: &str, id: &str) {
        self.check(servers::choose(&self.store, address, id));
        self.show_servers(false);
    }

    fn start_add(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let all = servers::everyone(&self.store);
        // The one played last is the likely one.
        let place =
            all.iter().enumerate().max_by_key(|(i, e)| (e.1.played, std::cmp::Reverse(*i))).map_or(0, |(i, _)| i);
        self.servers.lock().unwrap().places = all.iter().map(|e| e.0.clone()).collect();
        let g = ui.global::<Servers>();
        g.set_places(model(all.into_iter().map(|e| e.1.name.into()).collect()));
        g.set_place(place as i32);
        g.set_problem("".into());
        g.set_adding(true);
    }
    fn add_server(self: &Shared, name: &str, address: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let g = ui.global::<Servers>();
        let id = self.servers.lock().unwrap().places.get(g.get_place().max(0) as usize).cloned();
        match servers::add(&self.store, &id.unwrap_or_default(), name, address) {
            Ok(()) => {
                g.set_adding(false);
                self.show_servers(false);
            }
            Err(e) => g.set_problem(e.into()),
        }
    }

    // Settings that follow the player

    pub(super) fn show_controls(&self) {
        let from = controls::from(&self.store);
        let note = if from.is_empty() {
            "Keys, mouse, sound and video. The next game you play sets them for all.".to_string()
        } else {
            format!("Keys, mouse, sound and video. Last changed in {from}.")
        };
        self.on_ui(move |ui| ui.set_controls_note(note.into()));
    }
    fn list_sources(&self, x: f32, y: f32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let icon = ui.global::<Icons>().get_copy();
        let sources = controls::sources(&self.store);
        if sources.is_empty() {
            return self.tell("No instance has any settings yet. Play one first.", false, Action::None);
        }
        let items = sources.iter().enumerate().map(|(n, s)| MenuItem {
            id: format!("take:{n}").into(),
            text: s.0.as_str().into(),
            icon: icon.clone(),
            ..Default::default()
        });
        self.swap_menu(&ui, "Take settings from", items.collect(), Some((x, y)));
        self.servers.lock().unwrap().sources = sources;
    }
    pub(super) fn take_settings(&self, n: usize) {
        let source = self.servers.lock().unwrap().sources.get(n).cloned();
        let Some((name, file)) = source else { return };
        if self.check(controls::take(&self.store, &name, &file)).is_some() {
            self.tell(format!("Every instance starts with the settings from {name} now."), false, Action::None);
            self.show_controls();
        }
    }
}

pub fn connect(ui: &App, me: &Shared) {
    let g = ui.global::<Servers>();
    macro_rules! on {
        ($on:expr, $name:ident, |$me:ident $(, $arg:ident)*| $body:expr) => {{
            let $me = me.clone();
            $on.$name(move |$($arg),*| { $body; });
        }};
    }
    on!(g, on_searched, |me, text| {
        me.servers.lock().unwrap().query = text.into();
        me.draw_servers()
    });
    on!(g, on_refresh, |me| me.show_servers(true));
    on!(g, on_join, |me, address| me.join(&address));
    on!(g, on_choose, |me, address, x, y| me.choose_with(&address, x, y));
    on!(g, on_start_add, |me| me.start_add());
    on!(g, on_add, |me, name, address| me.add_server(&name, &address));
    on!(ui, on_choose_controls, |me, x, y| me.list_sources(x, y));
}

#[cfg(test)]
mod tests {
    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!([0, 999, 1000, 12430, 1234567].map(super::grouped), ["0", "999", "1,000", "12,430", "1,234,567"]);
    }
}
