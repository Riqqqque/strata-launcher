//! Connects the window to instances, downloads and running games.
use crate::{
    Amount, App, FoundRow, LogLine, Look, ModRow, StarterRow, World, amount, art, auth,
    crash::{self, Ended, Finding, Fix},
    curse, frame, game,
    icons::{self, Pixels},
    log,
    mods::{self, Jar, Kind},
    net::{CANCELLED, Report, Task},
    setups, stats,
    store::{self, Loader, Next, PRESETS, Recent, Res, SPEED, Settings, Store, next_to_play},
    win,
};
use slint::{
    ComponentHandle, Model, ModelRc, SharedString, ToSharedString, VecModel, Weak, winit_030::WinitWindowAccessor,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

mod servers;
mod shelf;

/// What the button in the message at the bottom does.
#[derive(Clone)]
enum Action {
    None,
    Play(String),
    LauncherLog,
    Undo,
    ShowFile(PathBuf),
    /// Offers the earlier mods of an instance again.
    GoBack(String),
    /// CurseForge projects to open in the browser.
    Pages(Vec<u64>),
}

pub struct Launcher {
    store: Store,
    ui: Weak<App>,
    /// Setting up and installing change shared files, so they take turns.
    work: Mutex<()>,
    /// The launch being prepared and its cancel flag.
    busy: Mutex<Option<(String, Arc<AtomicBool>)>>,
    games: AtomicU64,
    editing: Mutex<String>,
    /// The loaders and starter mods offered for a new instance.
    new_loaders: Mutex<Vec<Loader>>,
    new_mods: Mutex<Vec<&'static str>>,
    search: AtomicU64,
    query: Mutex<String>,
    installing: Mutex<Vec<(String, String)>>,
    action: Mutex<Action>,
    /// What the "are you sure" dialog is about.
    doomed: Mutex<Option<String>>,
    versions: Mutex<Vec<String>>,
    /// The crash on screen, or the last one there was.
    crash: Mutex<Option<(String, Finding)>>,
    /// Cancels the sign-in that is waiting for the browser.
    signing: Mutex<Option<Arc<AtomicBool>>>,
    /// Which log is shown and how long it was, to skip reading it again.
    shown: Mutex<(String, u64, bool)>,
    shelf: Mutex<shelf::Shown>,
    packing: Mutex<shelf::Packing>,
    servers: Mutex<servers::Listed>,
    /// What could be updated, and in which instance.
    updates: Mutex<(String, Vec<mods::Update>)>,
}

type Shared = Arc<Launcher>;

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}
fn tag(version: &str, loader: Loader) -> String {
    match loader {
        Loader::Vanilla => version.into(),
        l => format!("{version} {}", l.label()),
    }
}
fn names(all: &[Recent]) -> String {
    let quoted: Vec<_> = all.iter().map(|r| r.name.as_str()).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => quoted.concat(),
    }
}

impl Launcher {
    pub fn new(store: Store, ui: &App) -> Shared {
        let _ = std::fs::remove_dir_all(store.tmp()); // Only half-finished downloads live there.
        let _ = std::fs::create_dir_all(store.tmp());
        Arc::new(Self {
            shelf: Mutex::new(shelf::Shown::new(&store)),
            packing: Mutex::default(),
            servers: Mutex::default(),
            updates: Mutex::default(),
            store,
            ui: ui.as_weak(),
            work: Mutex::default(),
            busy: Mutex::default(),
            games: AtomicU64::new(0),
            editing: Mutex::default(),
            new_loaders: Mutex::default(),
            new_mods: Mutex::default(),
            search: AtomicU64::new(0),
            query: Mutex::default(),
            installing: Mutex::default(),
            action: Mutex::new(Action::None),
            doomed: Mutex::default(),
            versions: Mutex::default(),
            crash: Mutex::default(),
            signing: Mutex::default(),
            shown: Mutex::default(),
        })
    }

    fn on_ui(&self, f: impl FnOnce(App) + Send + 'static) {
        let _ = self.ui.upgrade_in_event_loop(f);
    }

    fn tell(&self, text: impl Into<String>, bad: bool, action: Action) {
        let text = text.into();
        if bad {
            log::write(&format!("Told the player: {text}"));
        }
        let label = match &action {
            Action::None => "",
            Action::Play(_) if bad => "Try again",
            Action::Play(_) => "Play",
            Action::LauncherLog => "Open log",
            Action::Undo => "Undo",
            Action::ShowFile(_) => "Show",
            Action::GoBack(_) => "Go back",
            Action::Pages(p) if p.len() == 1 => "Open page",
            Action::Pages(_) => "Open pages",
        };
        *self.action.lock().unwrap() = action;
        self.on_ui(move |ui| {
            ui.set_notice_action(label.into());
            ui.set_notice_bad(bad);
            ui.set_notice(text.into());
        });
    }
    /// Shows an error if there is one.
    fn check<T>(&self, r: Res<T>) -> Option<T> {
        r.map_err(|e| self.tell(e, true, Action::None)).ok()
    }

    // Lists

    /// Reads instances and history again. `reopen` also moves to whatever was played last.
    pub fn refresh(&self, reopen: bool) {
        struct Panel {
            id: &'static str,
            tag: String,
            art: art::Shown,
            running: bool,
        }
        let s = &self.store;
        let panels: Vec<Panel> = PRESETS
            .iter()
            .map(|p| {
                let inst = s.get(p.id).unwrap_or_default();
                let tag = tag(p.version, p.loader);
                Panel { id: p.id, tag, art: art::shown(s, p.id, &inst, true), running: game::is_running(s, p.id) }
            })
            .collect();
        let last = s.recents().first().and_then(|r| PRESETS.iter().position(|p| p.id == r.id));
        let editing = self.editing.lock().unwrap().clone();
        let edit_running = !editing.is_empty() && game::is_running(s, &editing);
        self.on_ui(move |ui| {
            if let Some(i) = last.filter(|_| reopen) {
                ui.set_open_world(i as i32);
            }
            let worlds = panels.into_iter().zip(PRESETS).map(|(p, preset)| World {
                id: p.id.into(),
                name: preset.name.into(),
                text: preset.text.into(),
                tag: p.tag.into(),
                art: p.art.scene,
                has_own: p.art.own.is_some(),
                own: shelf::image(p.art.own),
                running: p.running,
            });
            // Keep the same rows, so panels can glide instead of being rebuilt.
            let old = ui.get_worlds();
            if old.row_count() == PRESETS.len() {
                for (i, w) in worlds.enumerate() {
                    old.set_row_data(i, w);
                }
            } else {
                ui.set_worlds(model(worlds.collect()));
            }
            ui.set_edit_running(edit_running);
        });
        self.refresh_shelf(reopen);
        self.draw_servers();
    }

    /// Loads an instance into its page. `show` also opens the page: 0 Mods, 1 Packs, 2 Options, 3 Stats, 4 Logs.
    fn edit(self: &Shared, id: &str, show: Option<i32>) {
        *self.editing.lock().unwrap() = id.into();
        let Some(inst) = self.check(self.store.get(id)) else { return };
        let running = game::is_running(&self.store, id);
        let preset = PRESETS.iter().any(|p| p.id == id);
        let id = id.to_string();
        let shown = game::memory(&inst, &self.store.settings(), 0);
        self.on_ui(move |ui| {
            ui.set_edit_name(inst.name.to_shared_string());
            ui.set_edit_tag(tag(&inst.version, inst.loader).into());
            ui.set_edit_loader(match inst.loader_version.as_str() {
                "" => "".into(),
                v => format!("{} {v}", inst.loader.label()).into(),
            });
            ui.set_edit_preset(preset);
            ui.set_edit_running(running);
            ui.set_edit_moddable(inst.loader.moddable());
            ui.set_edit_own_memory(inst.memory_mb.is_some());
            ui.set_edit_memory(shown as f32 / 1024.0);
            ui.set_edit_own_options(inst.own_options);
            if ui.get_edit_id() != id {
                ui.set_edit_mods(model(vec![]));
                ui.set_edit_mods_note("".into());
                ui.set_edit_tab(0);
            }
            ui.set_edit_id(id.into());
            ui.invoke_clear_name();
            if let Some(tab) = show {
                ui.set_edit_tab(tab);
                ui.invoke_show(4);
            }
        });
        self.list_mods();
        self.list_packs();
        self.draw_stats(true);
    }

    /// Reads the mods of the instance being edited, away from the window because it opens every file.
    fn list_mods(self: &Shared) {
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        if id.is_empty() {
            return;
        }
        thread::spawn(move || {
            // First what is known already, then once more with what had to be looked up.
            let Some(projects) = me.draw_mods(&id) else { return };
            let known = mods::identify(&me.store, &id).map(|i| i.mods.len()).unwrap_or_default();
            let mut news = mods::learn(&me.store, &projects) || known > projects.len();
            let icons: Vec<_> = projects.iter().filter_map(|p| mods::info(&me.store, p)).map(|i| i.icon).collect();
            let arrived = AtomicBool::new(false);
            icons::load(&me.store, &icons, |_, _| arrived.store(true, Relaxed));
            news |= arrived.into_inner();
            if news {
                me.draw_mods(&id);
            }
        });
    }

    /// Shows the mods with everything known right now. Returns their Modrinth projects.
    fn draw_mods(self: &Shared, id: &str) -> Option<Vec<String>> {
        struct Line {
            row: Shown,
            icon: Option<Pixels>,
        }
        struct Shown {
            file: String,
            name: String,
            tail: String,
            note: String,
            on: bool,
            waiting: bool,
        }
        let inst = self.store.get(id).ok()?;
        let jars = mods::jars(&self.store, id);
        let mut projects = vec![];
        let mut rows: Vec<Line> = jars
            .iter()
            .map(|j| {
                let a = mods::about(&self.store, id, j);
                let tracked = inst.mods.iter().find(|(_, t)| t.file == j.file);
                let info = tracked.and_then(|(p, _)| {
                    projects.push(p.clone());
                    mods::info(&self.store, p)
                });
                let version: String = a.version.chars().take(30).collect();
                let tail = match tracked {
                    Some((_, t)) if t.by_strata => version,
                    _ if version.is_empty() => "added by you".into(),
                    _ => format!("{version}  ·  added by you"),
                };
                let icon = info.as_ref().and_then(|i| icons::cached(&i.icon));
                let icon = icon.or_else(|| mods::own_icon(&self.store, id, j, &a));
                let note = info.map(|i| i.text).filter(|t| !t.is_empty()).unwrap_or(a.text);
                Line { row: Shown { file: j.file.clone(), name: a.name, tail, note, on: j.on, waiting: false }, icon }
            })
            .collect();
        rows.sort_by_key(|l| l.row.name.to_lowercase());
        let on = jars.iter().filter(|j| j.on).count();
        // Mods that come with the first start are listed too, so nothing arrives unannounced.
        let coming = if inst.loader.moddable() { self.store.pending(id, &inst) } else { vec![] };
        let (here, waiting) = (rows.len(), coming.len());
        rows.extend(coming.into_iter().map(|slug| {
            let (name, what) = store::starter(&slug);
            let (name, note, tail) = (name.into(), what.into(), String::new());
            let icon = mods::info(&self.store, &slug).and_then(|i| icons::cached(&i.icon));
            projects.push(slug.clone());
            Line { row: Shown { file: slug, name, tail, note, on: true, waiting: true }, icon }
        }));
        let news: Vec<String> = match &*self.updates.lock().unwrap() {
            (of, all) if of == id => all.iter().map(|u| u.old.file.clone()).collect(),
            _ => vec![],
        };
        let note = match (here, waiting) {
            _ if !inst.loader.moddable() => "Mods need a loader, and this instance has none.".into(),
            (0, 0) => "No mods yet.".into(),
            (0, n) => format!("Strata adds these {n} when you first press Play."),
            (all, 0) => format!("{on} of {all} on"),
            (all, n) => format!("{on} of {all} on. {n} more get added when you press Play."),
        };
        let (me, id) = (self.clone(), id.to_string());
        self.on_ui(move |ui| {
            if *me.editing.lock().unwrap() != id {
                return;
            }
            let rows: Vec<ModRow> = rows
                .into_iter()
                .map(|Line { row: r, icon }| ModRow {
                    update: news.contains(&r.file),
                    file: r.file.into(),
                    name: r.name.into(),
                    tail: r.tail.into(),
                    note: r.note.into(),
                    on: r.on,
                    waiting: r.waiting,
                    has_icon: icon.is_some(),
                    icon: icon.map(slint::Image::from_rgba8).unwrap_or_default(),
                })
                .collect();
            let old = ui.get_edit_mods();
            let same = old.row_count() == rows.len()
                && old.iter().zip(&rows).all(|(a, b)| a.file == b.file && a.waiting == b.waiting);
            if same {
                for (i, r) in rows.into_iter().enumerate() {
                    old.set_row_data(i, r);
                }
            } else {
                ui.set_edit_mods(model(rows));
            }
            ui.set_edit_mods_note(note.into());
            ui.set_edit_updates(news.len() as i32);
        });
        Some(projects)
    }

    // Playing

    fn play(self: &Shared, id: &str, deep: bool) {
        self.play_on(id, deep, None);
    }
    /// With `server`, the game joins it as soon as it is open.
    fn play_on(self: &Shared, id: &str, deep: bool, server: Option<String>) {
        if !deep && auth::needed(&self.store) {
            self.on_ui(|ui| {
                ui.set_settings_tab(0);
                ui.invoke_show(3);
            });
            if self.signing.lock().unwrap().is_none() {
                self.sign_in();
            }
            return;
        }
        if self.is_busy() {
            return;
        }
        if game::is_running(&self.store, id) {
            return self.refresh(false);
        }
        let stop = self.claim(id, "Checking files");
        let (me, id) = (self.clone(), id.to_string());
        thread::spawn(move || {
            let result = me.run(&id, stop, deep, server.as_deref());
            me.idle();
            match result {
                Ok(true) => me.tell("Every file is in order.", false, Action::None),
                Ok(false) => {}
                Err(e) if e == CANCELLED => {}
                Err(e) => me.tell(e, true, Action::Play(id.clone())),
            }
            me.refresh(false);
            me.list_mods();
        });
    }

    /// Only one thing is set up at a time. Says so when something already is.
    fn is_busy(&self) -> bool {
        let busy = self.busy.lock().unwrap().as_ref().map(|b| b.0.clone());
        if let Some(id) = &busy {
            let name = self.store.get(id).map(|i| i.name).unwrap_or_default();
            self.tell(format!("{name} is still being set up. Wait for it or cancel it first."), false, Action::None);
        }
        busy.is_some()
    }
    /// Shows that something is being set up. The flag it returns cancels it.
    fn claim(&self, id: &str, text: &'static str) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        *self.busy.lock().unwrap() = Some((id.into(), stop.clone()));
        let shown: SharedString = id.into();
        self.on_ui(move |ui| {
            ui.set_notice("".into());
            ui.set_busy_part(0.0);
            ui.set_busy_text(text.into());
            ui.set_busy_id(shown);
        });
        stop
    }
    fn cancel(&self) {
        if let Some((_, stop)) = &*self.busy.lock().unwrap() {
            stop.store(true, Relaxed)
        }
    }

    fn idle(&self) {
        *self.busy.lock().unwrap() = None;
        self.on_ui(|ui| {
            ui.set_busy_id("".into());
            ui.global::<crate::Servers>().set_joining("".into());
        });
    }

    fn progress(&self) -> Report {
        self.report_to(|ui, text, part| {
            ui.set_busy_text(text);
            ui.set_busy_part(part);
        })
    }
    fn report_to(&self, show: fn(&App, SharedString, f32)) -> Report {
        let (ui, last) = (self.ui.clone(), Mutex::new((String::new(), -1.0f32)));
        Box::new(move |text, part| {
            let mut last = last.lock().unwrap();
            // The window only needs to hear about changes it can show.
            if last.0 == text && (last.1 - part).abs() < 0.004 {
                return;
            }
            *last = (text.into(), part);
            let text: SharedString = text.into();
            let _ = ui.upgrade_in_event_loop(move |ui| show(&ui, text, part));
        })
    }

    /// Prepares and starts a game, then stays until it closes. With `deep`, only checks its files.
    fn run(self: &Shared, id: &str, stop: Arc<AtomicBool>, deep: bool, server: Option<&str>) -> Res<bool> {
        let task = Task { stop, deep, report: self.progress() };
        let since;
        let mut child = {
            let _turn = loop {
                if let Ok(turn) = self.work.try_lock() {
                    break turn;
                }
                task.say("Waiting for mods")?;
                thread::sleep(Duration::from_millis(100));
            };
            let ready = game::prepare(&self.store, &task, id, server)?;
            if deep {
                return Ok(true);
            }
            (task.report)("Starting", 1.0);
            since = SystemTime::now();
            game::start(&self.store, id, &ready)?
        };
        let name = self.store.get(id)?.name;
        self.store.played(id, &name)?;
        self.check(stats::begin(&self.store, id));
        if let Some(server) = server {
            self.check(crate::servers::joined(&self.store, server));
        }
        self.refresh(true);
        self.games.fetch_add(1, Relaxed);
        let began = Instant::now();
        let mut seen = false;
        let mut stopped = false;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if !seen && !stopped && task.check().is_err() {
                stopped = true;
                let _ = child.kill();
            }
            if !seen && (win::has_window(child.id()) || began.elapsed() > Duration::from_secs(180)) {
                seen = true;
                self.idle();
                self.refresh(false);
                self.game_opened();
            }
            thread::sleep(Duration::from_millis(if seen { 500 } else { 100 }));
        };
        let left = self.games.fetch_sub(1, Relaxed) - 1;
        log::write(&format!("{id} ended with {status} after {} s", began.elapsed().as_secs()));
        if stopped {
            self.check(stats::forget(&self.store, id));
            return Err(CANCELLED.into());
        }
        let end = Ended { code: status.code().unwrap_or(-1), pid: child.id(), since, opened: seen };
        let finding = crash::examine(&self.store, id, &end);
        self.check(stats::end(&self.store, id, store::now(), finding.is_some()));
        // Something that ran this long without trouble is worth coming back to.
        if finding.is_none() && seen && began.elapsed() > Duration::from_secs(40) {
            self.check(setups::save(&self.store, id, true));
        }
        let finding = finding.map(|f| match f.fix {
            Fix::None if setups::to_go_back(&self.store, id).is_some() => {
                let advice = "The mods have changed since it last worked. You can go back to those.".into();
                Finding { fix: Fix::GoBack, advice, ..f }
            }
            _ => f,
        });
        if left == 0 && self.store.settings().show_after || finding.is_some() {
            self.on_ui(|ui| reveal(&ui));
        }
        if let Some(f) = finding {
            self.show_crash(id, &name, f);
        }
        Ok(false)
    }

    fn show_crash(&self, id: &str, name: &str, f: Finding) {
        log::write(&format!("{id}: {} {} See {}", f.what, f.advice, f.file.display()));
        let title = format!("{name} stopped");
        let fix = match &f.fix {
            Fix::None => String::new(),
            Fix::TurnOff { name, .. } => format!("Turn off {}", name.chars().take(24).collect::<String>()),
            Fix::MoreMemory => "Give it 2 GB more".into(),
            Fix::CheckFiles => "Check every file".into(),
            Fix::TurnOn { name, .. } => format!("Turn on {}", name.chars().take(24).collect::<String>()),
            Fix::FindMod(_) => "Find it".into(),
            Fix::GoBack => "Use earlier mods".into(),
        };
        let (what, advice) = (f.what.clone(), f.advice.clone());
        *self.crash.lock().unwrap() = Some((id.into(), f));
        self.on_ui(move |ui| {
            ui.set_crash_title(title.into());
            ui.set_crash_what(log::clean(&what).into());
            ui.set_crash_advice(advice.into());
            ui.set_crash_fix(fix.into());
            ui.set_crashed(true);
        });
    }

    fn fix_crash(self: &Shared) {
        let Some((id, finding)) = self.crash.lock().unwrap().clone() else { return };
        self.on_ui(|ui| ui.set_crashed(false));
        match finding.fix {
            Fix::None => {}
            Fix::TurnOff { file, name } => self.switch(&id, &file, &name, false),
            Fix::TurnOn { file, name } => self.switch(&id, &file, &name, true),
            Fix::MoreMemory => {
                let (settings, count) = (self.store.settings(), mods::jars(&self.store, &id).len());
                let most = win::total_ram_mb() / 4 * 3;
                let more =
                    |i: &mut store::Instance| i.memory_mb = Some((game::memory(i, &settings, count) + 2048).min(most));
                if let Some(i) = self.check(self.store.update(&id, more)) {
                    let gb = i.memory_mb.unwrap_or_default() as f32 / 1024.0;
                    self.tell(format!("{} can use {gb:.1} GB now.", i.name), false, Action::Play(id));
                }
            }
            Fix::CheckFiles => self.play(&id, true),
            Fix::GoBack => self.go_back(&id, setups::to_go_back(&self.store, &id)),
            Fix::FindMod(name) => {
                self.edit(&id, None);
                *self.query.lock().unwrap() = name.clone();
                self.on_ui(move |ui| {
                    ui.set_find_text(name.into());
                    ui.invoke_show(2);
                });
            }
        }
    }

    fn switch(self: &Shared, id: &str, file: &str, name: &str, on: bool) {
        if self.check(mods::toggle(&self.store, id, file, on)).is_some() {
            self.tell(format!("{name} is {} now.", if on { "on" } else { "off" }), false, Action::Play(id.into()));
            self.list_mods();
        }
    }

    fn copy_report(&self, id: &str) {
        let finding = self.crash.lock().unwrap().clone().filter(|(i, _)| i == id).map(|(_, f)| f);
        if self.check(win::copy(&crash::report(&self.store, id, finding.as_ref()))).is_some() {
            self.tell("Copied. Your name and login are left out.", false, Action::None);
        }
    }

    /// Shows the end of the newest game log, if it changed since the last look.
    fn show_log(self: &Shared, problems: bool) {
        let id = self.editing.lock().unwrap().clone();
        let own = self.store.game_dir(&id).join("logs/latest.log");
        let path = if own.is_file() { own } else { game::log_path(&self.store, &id) };
        let now = (id, std::fs::metadata(&path).map_or(0, |m| m.len()), problems);
        if std::mem::replace(&mut *self.shown.lock().unwrap(), now.clone()) == now {
            return;
        }
        let me = self.clone();
        thread::spawn(move || {
            let text = log::clean(&log::tail(&path, 400_000));
            let mut level = 0;
            let mut lines: Vec<LogLine> = vec![];
            for l in text.lines().filter(|l| !l.trim().is_empty()) {
                // Lines without a level belong to the one above, like the rest of an error.
                level = match () {
                    _ if l.contains("/ERROR]") || l.contains("/FATAL]") => 2,
                    _ if l.contains("/WARN]") => 1,
                    _ if l.contains("/INFO]") || l.contains("/DEBUG]") => 0,
                    _ => level,
                };
                if !problems || level > 0 {
                    lines.push(LogLine { text: l.replace('\t', "    ").into(), level });
                }
            }
            let lines = lines.split_off(lines.len().saturating_sub(300));
            me.on_ui(move |ui| {
                ui.set_log_note(match (lines.is_empty(), problems, now.1) {
                    (true, _, 0) => "Nothing here yet. The log appears once this has been played.".into(),
                    (true, true, _) => "No problems in the last run.".into(),
                    _ => "".into(),
                });
                ui.set_log_lines(model(lines));
            });
        });
    }

    pub fn tell_crash(&self) {
        self.tell("Strata closed unexpectedly last time.", true, Action::LauncherLog);
    }

    fn game_opened(&self) {
        match self.store.settings().on_start {
            0 => {
                let _ = slint::quit_event_loop();
            }
            1 => self.on_ui(|ui| {
                let _ = ui.hide();
                slint::Timer::single_shot(Duration::from_secs(1), win::give_back_memory);
            }),
            _ => {}
        }
    }

    /// The player has been told about these, so they leave the history.
    fn forget_gone(&self) {
        if let Next::Missing { gone, .. } = next_to_play(&self.store.recents(), |id| self.store.exists(id)) {
            let ids: Vec<_> = gone.into_iter().map(|r| r.id).collect();
            self.check(self.store.forget(&ids));
        }
        self.refresh(true);
    }

    // Finding mods

    /// Opens the page for finding something: 0 mods, 1 resource packs, 2 shaders, 3 modpacks.
    fn start_find(self: &Shared, kind: i32, platform: Option<i32>) {
        self.query.lock().unwrap().clear();
        let Some(ui) = self.ui.upgrade() else { return };
        ui.set_find_kind(kind);
        ui.set_platform(platform.unwrap_or_else(|| self.store.settings().platform.min(1).into()));
        ui.set_find_text("".into());
        self.clear_found(&ui);
        ui.invoke_show(2)
    }
    fn clear_found(&self, ui: &App) {
        ui.set_find_note("".into());
        ui.set_find_more(false);
        ui.set_found(model(vec![]));
    }

    fn find(self: &Shared, query: Option<String>, more: bool) {
        let turn = self.search.fetch_add(1, Relaxed) + 1;
        let query = match query {
            Some(q) => {
                *self.query.lock().unwrap() = q.clone();
                q
            }
            None => self.query.lock().unwrap().clone(),
        };
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        let offset = match (more, self.ui.upgrade()) {
            (true, Some(ui)) => ui.get_found().row_count(),
            _ => 0,
        };
        let (kind, theirs) = match self.ui.upgrade() {
            Some(ui) => (Kind::ALL[ui.get_find_kind().clamp(0, 3) as usize], ui.get_platform() == 1),
            None => return,
        };
        self.on_ui(|ui| ui.set_finding(true));
        thread::spawn(move || {
            let pack = kind == Kind::Modpack;
            let inst = if pack { Ok(None) } else { me.store.get(&id).map(Some) };
            let result = inst.and_then(|i| mods::search(&me.store, i.as_ref(), kind, theirs, &query, offset));
            let have = match pack {
                true => Default::default(),
                false => mods::identify(&me.store, &id).map(|i| i.mods).unwrap_or_default(),
            };
            let busy = me.installing.lock().unwrap().clone();
            let icons: Vec<_> = result.iter().flat_map(|(f, _)| f).map(|f| f.icon.clone()).collect();
            let me2 = me.clone();
            me.on_ui(move |ui| {
                // A newer search has started since.
                if me2.search.load(Relaxed) != turn {
                    return;
                }
                ui.set_finding(false);
                let old: Vec<FoundRow> = if more { ui.get_found().iter().collect() } else { vec![] };
                match result {
                    Ok((found, total)) => {
                        let new = found.into_iter().map(|f| FoundRow {
                            has_icon: icons::cached(&f.icon).is_some(),
                            icon: icons::cached(&f.icon).map(slint::Image::from_rgba8).unwrap_or_default(),
                            link: f.icon.into(),
                            state: match () {
                                _ if have.contains_key(&f.project) => 2,
                                _ if busy.contains(&(id.clone(), f.project.clone())) => 1,
                                _ => 0,
                            },
                            project: f.project.into(),
                            name: f.title.into(),
                            text: f.text.into(),
                        });
                        let all: Vec<_> = old.into_iter().chain(new).collect();
                        ui.set_find_more(all.len() < total && total > offset);
                        ui.set_find_note(if all.is_empty() { "Nothing matches that.".into() } else { "".into() });
                        ui.set_found(model(all));
                    }
                    Err(e) => {
                        ui.set_find_more(false);
                        ui.set_found(model(old));
                        ui.set_find_note(e.into());
                    }
                }
            });
            // Pictures come in one by one after the list is already there.
            icons::load(&me.store, &icons, |link, icon| {
                let link = link.to_string();
                me.on_ui(move |ui| {
                    let found = ui.get_found();
                    for i in 0..found.row_count() {
                        if let Some(mut row) = found.row_data(i).filter(|r| r.link == link) {
                            row.icon = slint::Image::from_rgba8(icon.clone());
                            row.has_icon = true;
                            found.set_row_data(i, row);
                        }
                    }
                });
            });
        });
    }

    fn mark(&self, project: &str, state: i32) {
        let project = project.to_string();
        self.on_ui(move |ui| {
            let found = ui.get_found();
            for (i, mut row) in found.iter().enumerate().filter(|(_, r)| r.project == project).collect::<Vec<_>>() {
                row.state = state;
                found.set_row_data(i, row);
            }
        });
    }

    fn install(self: &Shared, project: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let kind = Kind::ALL[ui.get_find_kind().clamp(0, 3) as usize];
        if kind == Kind::Modpack {
            return self.fetch_pack(project);
        }
        let (me, id, project) = (self.clone(), self.editing.lock().unwrap().clone(), project.to_string());
        self.installing.lock().unwrap().push((id.clone(), project.clone()));
        self.mark(&project, 1);
        thread::spawn(move || {
            let result = {
                let _turn = me.work.lock().unwrap();
                let task = Task { stop: Arc::default(), deep: false, report: Box::new(|_, _| {}) };
                mods::add(&me.store, &task, &id, &project, kind, false)
            };
            me.installing.lock().unwrap().retain(|(i, p)| (i, p) != (&id, &project));
            let done = matches!(result, Ok(true));
            // The list may show another instance by now.
            if *me.editing.lock().unwrap() == id {
                me.mark(&project, if done { 2 } else { 0 });
                me.list_mods();
                me.list_packs();
            }
            match result {
                Ok(true) => {}
                Ok(false) => me.tell("That one has no version for this instance.", true, Action::None),
                Err(e) => {
                    let number = project.strip_prefix(curse::MARK).and_then(|p| p.parse().ok());
                    let page = number.filter(|_| e.ends_with(curse::ONLY_THERE)).map(|n| Action::Pages(vec![n]));
                    me.tell(e, true, page.unwrap_or(Action::None))
                }
            }
        });
    }

    // New instances

    fn start_create(self: &Shared) {
        let me = self.clone();
        self.on_ui(|ui| {
            ui.set_new_problem("".into());
            ui.set_new_start(0);
            ui.set_creating(true);
        });
        thread::spawn(move || match game::versions(&me.store) {
            Ok(all) => {
                let at = all.iter().position(|v| v == PRESETS[0].version).unwrap_or(0);
                *me.versions.lock().unwrap() = all.clone();
                me.on_ui(move |ui| {
                    ui.set_versions(model(all.iter().map(|v| v.to_shared_string()).collect()));
                    ui.set_new_version(at as i32);
                    ui.invoke_version_picked();
                });
            }
            Err(e) => me.on_ui(move |ui| ui.set_new_problem(e.into())),
        });
    }

    fn picked_version(&self, ui: &App) -> Option<String> {
        self.versions.lock().unwrap().get(ui.get_new_version() as usize).cloned()
    }

    fn picked_loader(&self, ui: &App) -> Option<Loader> {
        self.new_loaders.lock().unwrap().get(ui.get_new_loader() as usize).copied()
    }

    /// Offers the loaders that exist for the picked version.
    fn check_loaders(self: &Shared) {
        let Some(version) = self.ui.upgrade().and_then(|ui| self.picked_version(&ui)) else { return };
        let me = self.clone();
        thread::spawn(move || {
            let found = game::loaders(&me.store, &version);
            let me2 = me.clone();
            me.on_ui(move |ui| {
                if me2.picked_version(&ui).as_ref() != Some(&version) {
                    return;
                }
                match found {
                    Ok(all) => {
                        let before = me2.picked_loader(&ui);
                        let at = all.iter().position(|l| Some(*l) == before).unwrap_or(0);
                        ui.set_new_loaders(model(all.iter().map(|l| l.label().into()).collect()));
                        *me2.new_loaders.lock().unwrap() = all;
                        ui.set_new_loader(at as i32);
                        ui.set_new_problem("".into());
                        me2.check_starters();
                    }
                    Err(e) => ui.set_new_problem(e.into()),
                }
            });
        });
    }

    /// Lists the exact mods a new instance would start with.
    fn check_starters(self: &Shared) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (Some(version), Some(loader)) = (self.picked_version(&ui), self.picked_loader(&ui)) else { return };
        ui.set_new_loader_about(loader.about().into());
        ui.set_new_checking(true);
        self.new_mods.lock().unwrap().clear();
        let me = self.clone();
        thread::spawn(move || {
            let found = mods::that_fit(&version, loader, &SPEED);
            let slugs: Vec<String> = SPEED.iter().map(|s| s.to_string()).collect();
            mods::learn(&me.store, &slugs);
            let links: Vec<_> = slugs.iter().filter_map(|s| mods::info(&me.store, s)).map(|i| i.icon).collect();
            icons::load(&me.store, &links, |_, _| {});
            let me2 = me.clone();
            me.on_ui(move |ui| {
                if me2.picked_version(&ui).as_ref() != Some(&version) || me2.picked_loader(&ui) != Some(loader) {
                    return;
                }
                ui.set_new_checking(false);
                let fit = found.unwrap_or_else(|e| {
                    ui.set_new_problem(e.into());
                    vec![]
                });
                let row = |slug: &&str| {
                    let (name, text) = store::starter(slug);
                    let icon = mods::info(&me2.store, slug).and_then(|i| icons::cached(&i.icon));
                    StarterRow {
                        name: name.into(),
                        text: text.into(),
                        has_icon: icon.is_some(),
                        icon: icon.map(slint::Image::from_rgba8).unwrap_or_default(),
                    }
                };
                ui.set_new_mods(model(fit.iter().map(row).collect()));
                *me2.new_mods.lock().unwrap() = fit;
            });
        });
    }

    fn create(self: &Shared, name: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(version) = self.picked_version(&ui) else {
            return ui.set_new_problem("The list of versions hasn't loaded yet.".into());
        };
        let Some(loader) = self.picked_loader(&ui).filter(|_| !ui.get_new_checking()) else {
            return ui.set_new_problem("Still looking up what fits. Try again in a second.".into());
        };
        let mods = if ui.get_new_start() == 0 { self.new_mods.lock().unwrap().clone() } else { vec![] };
        let name = if name.trim().is_empty() { "My instance" } else { name };
        match self.store.create(name, &version, loader, &mods) {
            Ok(id) => {
                ui.set_creating(false);
                self.settle(&ui, &id);
                self.refresh(false);
                self.edit(&id, Some(0));
            }
            Err(e) => ui.set_new_problem(e.into()),
        }
    }

    // Account

    pub fn place_file(&self) -> std::path::PathBuf {
        self.store.home.join("window.json")
    }

    fn show_account(&self) {
        let (ready, account) = (auth::available(), auth::load(&self.store));
        let skin = auth::skin(&self.store);
        self.on_ui(move |ui| {
            ui.set_can_sign_in(ready);
            let name = account.filter(|_| ready).map(|a| a.name).unwrap_or_default();
            let face = slint::Image::load_from_path(&skin).ok().filter(|_| !name.is_empty());
            ui.set_has_face(face.is_some());
            ui.set_face(face.unwrap_or_default());
            ui.set_player(name.into());
        });
    }

    fn sign_in(self: &Shared) {
        let stop = Arc::new(AtomicBool::new(false));
        if self.signing.lock().unwrap().replace(stop.clone()).is_some_and(|old| !old.swap(true, Relaxed)) {
            log::write(&"Sign-in: started over");
        }
        self.on_ui(|ui| ui.set_signing_in(true));
        let me = self.clone();
        thread::spawn(move || {
            let task = Task { stop: stop.clone(), deep: false, report: Box::new(|_, _| {}) };
            let result = auth::sign_in(&me.store, &task, win::browse);
            // A newer attempt has taken over the page by now.
            let mut signing = me.signing.lock().unwrap();
            if !signing.as_ref().is_some_and(|s| Arc::ptr_eq(s, &stop)) {
                return;
            }
            *signing = None;
            drop(signing);
            me.show_account();
            me.on_ui(|ui| ui.set_signing_in(false));
            match result {
                Ok(a) => {
                    me.on_ui(|ui| reveal(&ui));
                    me.tell(format!("Welcome, {}.", a.name), false, Action::None);
                    me.refresh(false);
                }
                Err(e) if e == CANCELLED => {}
                Err(e) => {
                    me.on_ui(|ui| reveal(&ui));
                    me.tell(e, true, Action::None);
                }
            }
        });
    }

    // Settings

    fn load_settings(&self, ui: &App) {
        let s = self.store.settings();
        let most = (win::total_ram_mb() as f32 / 1024.0 * 0.75).floor().max(2.0);
        ui.set_most_memory(most);
        ui.set_on_start(s.on_start.min(2).into());
        ui.set_show_after(s.show_after);
        ui.set_dim(s.dim.into());
        ui.set_scale(s.scale.into());
        ui.set_window_mode(s.window.min(2).into());
        ui.set_own_memory(s.memory_mb != 0);
        ui.set_memory(if s.memory_mb == 0 { 4.0f32.min(most) } else { s.memory_mb as f32 / 1024.0 });
        ui.set_start_page(s.start_page.min(1).into());
        ui.set_first_platform(s.platform.min(1).into());
        ui.set_same_options(s.same_options);
        ui.set_collector(s.collector.min(2).into());
        ui.set_high_priority(s.high_priority);
        ui.global::<Look>().set_motion(s.animations);
        ui.global::<Look>().set_square(s.square);
    }

    fn save_settings(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let look = ui.global::<Look>();
        self.check(self.store.save_settings(&Settings {
            memory_mb: if ui.get_own_memory() { (ui.get_memory() * 1024.0).round() as u32 } else { 0 },
            collector: ui.get_collector() as u8,
            high_priority: ui.get_high_priority(),
            window: ui.get_window_mode() as u8,
            on_start: ui.get_on_start() as u8,
            show_after: ui.get_show_after(),
            animations: look.get_motion(),
            dim: ui.get_dim() as u8,
            square: look.get_square(),
            scale: ui.get_scale() as u8,
            start_page: ui.get_start_page() as u8,
            platform: ui.get_first_platform() as u8,
            same_options: ui.get_same_options(),
        }));
    }

    fn show_folder(&self, id: &str, inside: &str) {
        let dir = self.store.game_dir(id).join(inside);
        let made = std::fs::create_dir_all(&dir).map_err(|e| e.to_string());
        self.check(made.and_then(|_| win::open(&dir)));
    }
    fn copy(self: &Shared, id: &str) {
        let (me, id) = (self.clone(), id.to_string());
        self.tell("Copying.", false, Action::None);
        thread::spawn(move || {
            if let Some(new) = me.check(me.store.copy(&id)) {
                let name = me.store.get(&new).map(|i| i.name).unwrap_or_default();
                me.settle_beside(&new, &id);
                me.tell(format!("Made {name}."), false, Action::None);
                me.refresh(false);
            }
        });
    }
    fn check_updates(self: &Shared) {
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        self.on_ui(|ui| ui.set_edit_checking(true));
        thread::spawn(move || {
            let found = mods::updates(&me.store, &id);
            me.on_ui(|ui| ui.set_edit_checking(false));
            let Some(found) = me.check(found) else { return };
            if found.is_empty() {
                me.tell("Everything is up to date.", false, Action::None);
            }
            *me.updates.lock().unwrap() = (id.clone(), found);
            me.draw_mods(&id);
        });
    }
    /// Updates one mod by its file, or everything there is an update for.
    fn update_mods(self: &Shared, file: &str) {
        let id = self.editing.lock().unwrap().clone();
        let mut wanted = self.updates.lock().unwrap().clone();
        wanted.1.retain(|u| file.is_empty() || u.old.file == file);
        if wanted.0 != id || wanted.1.is_empty() || self.is_busy() {
            return;
        }
        let stop = self.claim(&id, "Getting updates");
        let me = self.clone();
        thread::spawn(move || {
            let task = Task { stop, deep: false, report: me.progress() };
            let result = match game::is_running(&me.store, &id) {
                true => Err("Close the game first.".into()),
                false => {
                    let _turn = me.work.lock().unwrap();
                    mods::update(&me.store, &task, &id, &wanted.1)
                }
            };
            me.idle();
            // What is updated by now isn't offered again.
            let now = me.store.get(&id).map(|i| i.mods).unwrap_or_default();
            me.updates.lock().unwrap().1.retain(|u| now.get(&u.project).is_some_and(|t| t.sha1 != u.pick.sha1));
            match result {
                Ok(()) => {
                    let n = wanted.1.len();
                    let text = format!("Updated {n} {}.", if n == 1 { "mod" } else { "mods" });
                    me.tell(text, false, Action::GoBack(id.clone()));
                }
                Err(e) if e == CANCELLED => {}
                Err(e) => me.tell(e, true, Action::None),
            }
            me.refresh(false);
            me.list_mods();
            me.list_packs();
        });
    }
    fn go_back(self: &Shared, id: &str, setup: Option<setups::Setup>) {
        let Some(setup) = setup else {
            return self.tell("There are no earlier mods to go back to yet.", false, Action::None);
        };
        if game::is_running(&self.store, id) {
            return self.tell("Close the game first.", true, Action::None);
        }
        let (me, id) = (self.clone(), id.to_string());
        thread::spawn(move || {
            let done = {
                let _turn = me.work.lock().unwrap();
                setups::restore(&me.store, &id, &setup)
            };
            if me.check(done).is_some() {
                me.updates.lock().unwrap().1.clear();
                me.tell("The earlier mods are back.", false, Action::Play(id));
            }
            me.refresh(false);
            me.list_mods();
        });
    }

    /// Moves something of the open instance to the Recycle Bin. Windows can take a while for that.
    fn throw_away(self: &Shared, f: impl FnOnce(&Shared, &str) -> Res<()> + Send + 'static) {
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        thread::spawn(move || {
            me.check(f(&me, &id));
            me.list_mods();
            me.list_packs();
        });
    }
    fn delete(self: &Shared, id: &str) {
        if game::is_running(&self.store, id) {
            return self.tell("Close the game first.", true, Action::None);
        }
        let name = self.store.get(id).map(|i| i.name).unwrap_or_default();
        self.tell(format!("Moving {name} to the Recycle Bin."), false, Action::None);
        let (me, id) = (self.clone(), id.to_string());
        thread::spawn(move || {
            if me.check(me.store.remove(&id)).is_none() {
                return;
            }
            me.tell(format!("{name} is in the Recycle Bin."), false, Action::None);
            me.refresh(false);
            let preset = PRESETS.iter().any(|p| p.id == id);
            if *me.editing.lock().unwrap() != id {
                return;
            }
            if preset {
                me.edit(&id, None);
            } else {
                me.on_ui(|ui| {
                    if matches!(ui.get_page(), 2 | 4 | 6) {
                        ui.invoke_show(ui.get_base());
                    }
                });
            }
        });
    }
    fn ask_delete(&self, id: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let name = self.store.get(id).map(|i| i.name).unwrap_or_default();
        let (title, yes) = match PRESETS.iter().any(|p| p.id == id) {
            true => (format!("Start {name} over?"), "Start over"),
            false => (format!("Delete {name}?"), "Delete"),
        };
        *self.doomed.lock().unwrap() = Some(id.into());
        ui.set_ask_title(title.into());
        ui.set_ask_text(
            "Its worlds, mods and settings move to the Recycle Bin. You can put them back from there.".into(),
        );
        ui.set_ask_yes(yes.into());
        ui.set_asking(true)
    }

    fn edited<R>(&self, f: impl FnOnce(&str) -> Res<R>) -> Option<R> {
        let id = self.editing.lock().unwrap().clone();
        self.check(f(&id))
    }
}

/// Shows the window again, in front.
pub fn reveal(ui: &App) {
    let _ = ui.show();
    ui.window().set_minimized(false);
    ui.window().with_winit_window(|w| w.focus_window());
    dress(ui);
}

pub fn apply_scale(ui: &App) {
    let window = ui.window();
    let Some(screen) = window.with_winit_window(|w| w.scale_factor() as f32) else { return };
    let size = window.size();
    let scale_factor = screen * ui.get_scale() / 100.0;
    if (window.scale_factor() - scale_factor).abs() > 0.001 {
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor });
        window.dispatch_event(slint::platform::WindowEvent::Resized { size: size.to_logical(scale_factor) });
    }
}

pub fn connect(ui: &App, me: &Shared) {
    // Every callback gets its own handle to the launcher.
    macro_rules! on {
        ($name:ident, |$me:ident $(, $arg:ident)*| $body:expr) => {{
            let $me = me.clone();
            ui.$name(move |$($arg),*| { $body; });
        }};
    }
    let amounts = ui.global::<Amount>();
    amounts
        .on_parse(|text, kind| if kind == 1 { amount::memory(&text) } else { amount::percent(&text) }.unwrap_or(-1.0));
    amounts.on_show(|value, kind| match kind {
        1 => amount::show_memory(value).into(),
        _ => format!("{}%", value.round()).into(),
    });
    me.load_settings(ui);
    if me.store.settings().start_page == 1 {
        ui.set_page(0);
        ui.set_base(0);
    }
    shelf::connect(ui, me);
    servers::connect(ui, me);
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_data_folder(me.store.home.to_string_lossy().replace('/', "\\").into());

    on!(on_play, |me, id| me.play(&id, false));
    on!(on_cancel, |me| me.cancel());
    on!(on_other, |me, id| me.edit(&id, Some(0)));
    on!(on_edit, |me, id, tab| me.edit(&id, Some(tab)));
    on!(on_page_shown, |me, page| match page {
        0 | 1 | 5 => me.refresh(false),
        2 => me.find(None, false),
        3 => {
            me.show_curse();
            me.show_controls();
            me.draw_stats(false);
        }
        4 => {
            me.list_mods();
            me.list_packs();
            me.draw_stats(true);
        }
        7 => me.show_servers(false),
        _ => {}
    });
    on!(on_open_folder, |me, id| me.show_folder(&id, ""));
    on!(on_open_mods_folder, |me, id| me.show_folder(&id, "mods"));
    on!(on_open_data, |me| me.check(win::open(&me.store.home)));
    on!(on_open_link, |me, url| me.check(win::browse(&url)));

    on!(on_rename, |me, name| {
        me.edited(|id| me.store.rename(id, &name));
        let id = me.editing.lock().unwrap().clone();
        me.edit(&id, None)
    });
    on!(on_edit_memory_changed, |me| {
        let ui = me.ui.unwrap();
        let mb = ui.get_edit_own_memory().then_some((ui.get_edit_memory() * 1024.0).round() as u32);
        me.edited(|id| me.store.update(id, |i| i.memory_mb = mb))
    });
    on!(on_edit_options_changed, |me| {
        let own = me.ui.unwrap().get_edit_own_options();
        me.edited(|id| me.store.update(id, |i| i.own_options = own))
    });
    on!(on_toggle_mod, |me, file, on| {
        me.edited(|id| mods::toggle(&me.store, id, &file, on));
        me.list_mods()
    });
    on!(on_remove_mod, |me, file| me.throw_away(move |me, id| {
        let jar = mods::jars(&me.store, id).into_iter().find(|j| j.file == file.as_str());
        mods::remove(&me.store, id, &jar.unwrap_or(Jar { file: file.to_string(), on: true }))
    }));
    on!(on_skip_starter, |me, slug| {
        me.edited(|id| me.store.update(id, |i| i.starter.push(slug.to_string())));
        me.list_mods()
    });
    on!(on_add_mods, |me| me.start_find(0, None));
    on!(on_find_modpack, |me, platform| me.start_find(3, Some(platform)));
    on!(on_add_kind, |me, kind| me.start_find(kind, None));
    on!(on_kind_picked, |me, kind| {
        let ui = me.ui.unwrap();
        ui.set_find_kind(kind);
        me.clear_found(&ui);
        me.find(None, false)
    });
    on!(on_platform_picked, |me, n| {
        let ui = me.ui.unwrap();
        ui.set_platform(n);
        me.clear_found(&ui);
        me.find(None, false)
    });
    on!(on_remove_pack, |me, kind, file| me
        .throw_away(move |me, id| { mods::remove_pack(&me.store, id, Kind::ALL[kind.clamp(1, 2) as usize], &file) }));
    on!(on_get_curse_key, |me| me.check(win::browse(curse::APPLY)));
    on!(on_set_curse_key, |me, key| {
        let me = me.clone();
        thread::spawn(move || {
            if me.check(curse::set_key(&me.store, &key)).is_some() {
                let text = if key.trim().is_empty() { "The CurseForge key is gone." } else { "CurseForge is ready." };
                me.tell(text, false, Action::None);
            }
            me.show_curse();
        })
    });
    on!(on_newest_loader, |me| {
        me.edited(|id| me.store.update(id, |i| i.loader_version.clear()));
        let id = me.editing.lock().unwrap().clone();
        me.edit(&id, None);
        me.tell("The next start uses the newest version.", false, Action::None)
    });
    on!(on_check_files, |me| {
        let id = me.editing.lock().unwrap().clone();
        me.play(&id, true)
    });
    on!(on_copy, |me| {
        let id = me.editing.lock().unwrap().clone();
        me.copy(&id)
    });
    on!(on_check_updates, |me| me.check_updates());
    on!(on_update_mods, |me, file| me.update_mods(&file));
    on!(on_choose_setup, |me, x, y| me.list_setups(x, y));
    on!(on_reset_settings, |me| {
        me.tell("The preset's settings are fresh on the next start.", false, Action::None);
        me.throw_away(|me, id| crate::defaults::reset(&me.store, id))
    });
    on!(on_restore_mods, |me| {
        me.edited(|id| me.store.update(id, |i| i.starter.clear()));
        me.tell("Removed mods come back on the next start.", false, Action::None);
        me.list_mods()
    });
    on!(on_ask_delete, |me| {
        let id = me.editing.lock().unwrap().clone();
        me.ask_delete(&id)
    });
    on!(on_answered, |me, yes| {
        let ui = me.ui.unwrap();
        ui.set_asking(false);
        let doomed = me.doomed.lock().unwrap().take();
        if let (true, Some(id)) = (yes, doomed) {
            me.delete(&id);
        }
    });

    on!(on_search, |me, text| me.find(Some(text.into()), false));
    on!(on_more, |me| me.find(None, true));
    on!(on_install, |me, project| me.install(&project));
    on!(on_start_create, |me| me.start_create());
    on!(on_version_picked, |me| me.check_loaders());
    on!(on_loader_picked, |me| me.check_starters());
    on!(on_create, |me, name| me.create(&name));
    on!(on_save_settings, |me| me.save_settings());
    on!(on_scale_changed, |me| apply_scale(&me.ui.unwrap()));
    on!(on_notice_clicked, |me| {
        me.ui.unwrap().set_notice("".into());
        let action = me.action.lock().unwrap().clone();
        match action {
            Action::None => {}
            Action::Play(id) => me.play(&id, false),
            Action::LauncherLog => {
                me.check(win::open(&log::folder(&me.store)));
            }
            Action::Undo => me.undo(),
            Action::GoBack(id) => me.go_back(&id, setups::earlier(&me.store, &id).first().cloned()),
            Action::ShowFile(file) => {
                me.check(win::show_file(&file));
            }
            Action::Pages(projects) => {
                let me = me.clone();
                thread::spawn(move || {
                    for p in projects.into_iter().take(12) {
                        me.check(win::browse(&curse::page(&me.store, p)));
                    }
                });
            }
        }
    });

    on!(on_fix_crash, |me| me.fix_crash());
    on!(on_open_crash, |me| if let Some((_, f)) = &*me.crash.lock().unwrap() {
        me.check(win::open(&f.file));
    });
    on!(on_copy_crash, |me| {
        let id = me.crash.lock().unwrap().as_ref().map(|c| c.0.clone());
        if let Some(id) = id {
            me.copy_report(&id);
        }
    });
    on!(on_copy_report, |me| {
        let id = me.editing.lock().unwrap().clone();
        me.copy_report(&id)
    });
    on!(on_show_log, |me, problems| me.show_log(problems));
    on!(on_open_logs, |me| {
        let id = me.editing.lock().unwrap().clone();
        me.check(win::open(&me.store.game_dir(&id).join("logs")))
    });
    on!(on_open_launcher_logs, |me| me.check(win::open(&log::folder(&me.store))));

    on!(on_minimize, |me| frame::minimize(&me.ui.unwrap()));
    on!(on_maximize, |me| frame::maximize_or_restore(&me.ui.unwrap()));
    on!(on_sign_in, |me| me.sign_in());
    on!(on_stop_sign_in, |me| if let Some(stop) = &*me.signing.lock().unwrap() {
        stop.store(true, Relaxed)
    });
    on!(on_sign_out, |me| {
        me.check(auth::sign_out(&me.store));
        me.show_account();
        me.refresh(false)
    });
    // Alt+F4 and the taskbar's Close end the program too, not just its window.
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_quit();
        }
        slint::CloseRequestResponse::KeepWindowShown
    });
    me.show_account();
    me.show_curse();
    on!(on_quit, |me| {
        if let Some((_, stop)) = &*me.busy.lock().unwrap() {
            stop.store(true, Relaxed);
        }
        if let Some(stop) = &*me.signing.lock().unwrap() {
            stop.store(true, Relaxed);
        }
        let _ = slint::quit_event_loop();
    });
}

/// Files dropped on the window.
fn listen_for_files(ui: &App) {
    use slint::winit_030::{EventResult, winit::event::WindowEvent};
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, event| {
        if let (WindowEvent::DroppedFile(path), Some(ui)) = (event, weak.upgrade()) {
            ui.global::<crate::Extra>().invoke_dropped(path.to_string_lossy().as_ref().into());
        }
        EventResult::Propagate
    });
}

/// Finishing touches that need the real window, which only exists a moment after it was asked for.
pub fn dress(ui: &App) {
    use slint::winit_030::winit::platform::windows::{CornerPreference, WindowExtWindows};
    frame::attach(ui);
    let found = ui.window().with_winit_window(|w| {
        w.set_undecorated_shadow(true);
        w.set_corner_preference(CornerPreference::Round);
    });
    let weak = ui.as_weak();
    let later = move |ms, f: fn(&App)| {
        slint::Timer::single_shot(Duration::from_millis(ms), move || {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.window().is_visible()) {
                f(&ui);
            }
        });
    };
    if found.is_none() {
        return later(20, dress);
    }
    listen_for_files(ui);
    apply_scale(ui);
    // The closed curtain has to be drawn once before it can open.
    later.clone()(90, |ui| ui.set_ready(true));
    // Windows reports the screen's own scale once more while the window opens.
    later(150, apply_scale);
}
