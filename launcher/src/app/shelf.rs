//! The home screen, the arranged instances with their menus, artwork, modpacks and stats.
use super::*;
use crate::{
    Crumb, Day, Extra, Fact, FileRow, Home, Icons, Menu, MenuItem, Most, PackRow, Sheet, Shelf, Shot, Stats, Tile,
    Welcome, art, curse,
    library::{self, Drop, Facts, Library, Page, Shape, Sort},
    mods::Kind,
    packs::{self, Format, Line, Plan, Ticks},
    stats::{self, Tally, Worlds},
    store::{Instance, Pack},
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

const UNDO: usize = 50;

/// The Instances page as it is right now.
#[derive(Default)]
pub struct Shown {
    library: Library,
    past: Vec<Library>,
    /// The open folder. Empty at the top.
    folder: String,
    width: f32,
    query: String,
    /// What was on disk at the last look.
    all: Vec<(String, Instance)>,
    running: HashSet<String>,
    page: Option<Page>,
    held: String,
    drop: Option<Drop>,
    pub(super) menu: String,
    naming: Option<Naming>,
    drawing: String,
    /// The one picked on the home screen instead of the last one played.
    home: String,
    home_art: String,
    plan: Option<Plan>,
}

#[derive(Clone)]
enum Naming {
    Rename(String),
    /// A new group in a place, and what moves into it.
    Group(library::Kind, String, Option<String>),
}

/// The export page.
#[derive(Default)]
pub struct Packing {
    ticks: Ticks,
    open: HashSet<String>,
    lines: Vec<(Line, i32)>,
    stop: Option<Arc<AtomicBool>>,
    turn: u64,
}

pub(super) fn plural(n: usize, what: &str) -> String {
    format!("{} {what}{}", stats::number(n as u64), if n == 1 { "" } else { "s" })
}
fn facts(all: &[(String, Instance)]) -> Vec<Facts> {
    let one = |(id, i): &(String, Instance)| Facts {
        id: id.clone(),
        name: i.name.clone(),
        played: i.played,
        created: i.created,
    };
    all.iter().map(one).collect()
}
fn is_preset(id: &str) -> bool {
    PRESETS.iter().any(|p| p.id == id)
}
pub fn image(own: Option<Pixels>) -> slint::Image {
    own.map(slint::Image::from_rgba8).unwrap_or_default()
}

impl Shown {
    pub fn new(store: &Store) -> Self {
        let mut library = Library::load(store);
        library.tidy(|id| store.exists(id));
        Self { library, width: 900.0, ..Default::default() }
    }
}

impl Launcher {
    /// Reads the instances again and draws both pages that show them.
    pub(super) fn refresh_shelf(&self, reopen: bool) {
        let all = self.store.instances();
        let running = all.iter().filter(|i| game::is_running(&self.store, &i.0)).map(|i| i.0.clone()).collect();
        {
            let mut s = self.shelf.lock().unwrap();
            (s.all, s.running) = (all, running);
            if reopen {
                s.home.clear();
            }
        }
        self.draw_shelf(false);
        self.draw_home();
    }

    fn draw_shelf(&self, still: bool) {
        struct Row {
            tile: library::Tile,
            name: String,
            tag: String,
            count: String,
            art: art::Shown,
            running: bool,
            moddable: bool,
            closed: bool,
            empty: bool,
        }
        let mut s = self.shelf.lock().unwrap();
        if s.library.group(&s.folder).is_none() {
            s.folder.clear();
        }
        let every = facts(&s.all);
        let searching = !s.query.trim().is_empty();
        let page = if searching {
            let q = s.query.trim().to_lowercase();
            let hits: Vec<Facts> = every.iter().filter(|f| f.name.to_lowercase().contains(&q)).cloned().collect();
            let flat = Library { sort: Sort::Played, ..Default::default() };
            let mut page = library::layout(&flat, "", &hits, s.width);
            page.tiles.retain(|t| t.shape != Shape::New);
            page
        } else {
            library::layout(&s.library, &s.folder, &every, s.width)
        };
        let rows: Vec<Row> = page
            .tiles
            .iter()
            .map(|t| {
                let inst = s.all.iter().find(|a| a.0 == t.id).map(|a| &a.1);
                let group = s.library.group(&t.id);
                let count = s.library.count(&t.id, &every);
                Row {
                    name: inst.map(|i| i.name.clone()).or(group.map(|g| g.name.clone())).unwrap_or_default(),
                    tag: inst.map(|i| tag(&i.version, i.loader)).unwrap_or_default(),
                    count: match (t.shape, count) {
                        (Shape::Folder, 0) => "Empty".into(),
                        (Shape::Folder, n) => plural(n, "instance"),
                        (Shape::Heading, n) if n > 0 => n.to_string(),
                        _ => String::new(),
                    },
                    art: inst.map(|i| art::shown(&self.store, &t.id, i, false)).unwrap_or_default(),
                    running: s.running.contains(&t.id),
                    moddable: inst.is_some_and(|i| i.loader.moddable()),
                    closed: group.is_some_and(|g| g.closed),
                    empty: !page.tiles.iter().any(|o| o.group == t.id && o.shape != Shape::Heading),
                    tile: t.clone(),
                }
            })
            .collect();
        let mut crumbs = vec![(String::new(), "Instances".to_string())];
        crumbs.extend(s.library.path(&s.folder).into_iter().map(|g| (g.id, g.name)));
        let sort = Sort::ALL.iter().position(|x| *x == s.library.sort).unwrap_or(0) as i32;
        let note = match self.store.damaged().as_slice() {
            _ if searching && rows.is_empty() => "No instance has that in its name.".into(),
            [] => String::new(),
            bad => format!("Couldn't read the instance file in {}. Its worlds and mods are untouched.", bad.join(", ")),
        };
        let (tall, undo) = (page.height, !s.past.is_empty());
        s.page = Some(page);
        drop(s);
        self.on_ui(move |ui| {
            let shelf = ui.global::<Shelf>();
            shelf.set_still(still);
            let tiles: Vec<Tile> = rows
                .into_iter()
                .map(|r| Tile {
                    id: r.tile.id.into(),
                    kind: r.tile.shape as i32,
                    name: r.name.into(),
                    tag: r.tag.into(),
                    x: r.tile.x,
                    y: r.tile.y,
                    w: r.tile.w,
                    h: r.tile.h,
                    art: r.art.scene,
                    has_own: r.art.own.is_some(),
                    own: image(r.art.own),
                    running: r.running,
                    moddable: r.moddable,
                    count: r.count.into(),
                    closed: r.closed,
                    gone: r.empty,
                })
                .collect();
            // Rows keep their place in the list as long as they exist, so what moved can glide there.
            let now = shelf.get_tiles();
            match now.as_any().downcast_ref::<VecModel<Tile>>() {
                Some(old) => {
                    for i in (0..old.row_count()).rev() {
                        if old.row_data(i).is_some_and(|o| !tiles.iter().any(|t| t.id == o.id)) {
                            old.remove(i);
                        }
                    }
                    for t in tiles {
                        match old.iter().position(|o| o.id == t.id) {
                            Some(i) => {
                                if old.row_data(i).as_ref() != Some(&t) {
                                    old.set_row_data(i, t);
                                }
                            }
                            None => old.push(t),
                        }
                    }
                }
                None => shelf.set_tiles(model(tiles)),
            }
            shelf.set_tall(tall);
            let crumbs: Vec<Crumb> =
                crumbs.into_iter().map(|(id, name)| Crumb { id: id.into(), name: name.into() }).collect();
            if !shelf.get_crumbs().iter().eq(crumbs.iter().cloned()) {
                shelf.set_crumbs(model(crumbs));
            }
            shelf.set_sort(sort);
            shelf.set_note(note.into());
            shelf.set_can_undo(undo);
        });
    }

    fn draw_home(&self) {
        struct Small {
            id: String,
            name: String,
            tag: String,
            art: art::Shown,
        }
        let s = &self.store;
        let recents = s.recents();
        let picked = self.shelf.lock().unwrap().home.clone();
        let next = match next_to_play(&recents, |id| s.exists(id)) {
            _ if s.exists(&picked) => Next::Launch(Recent { id: picked, name: String::new() }),
            other => other,
        };
        let one = |id: &str| s.get(id).ok().map(|i| (id.to_string(), i));
        let (state, about, name, note, line, play) = match &next {
            Next::NothingPlayed => (
                0,
                None,
                "Pick something to play".to_string(),
                "Nothing played yet".to_string(),
                "Start with a preset, make your own instance, or bring a modpack.".to_string(),
                "Show presets".to_string(),
            ),
            Next::Launch(r) => {
                let found = one(&r.id);
                let i = found.as_ref().map(|f| f.1.clone()).unwrap_or_default();
                let mods = mods::jars(s, &r.id).iter().filter(|j| j.on).count();
                let mut line = vec![tag(&i.version, i.loader)];
                if mods > 0 {
                    line.push(plural(mods, "mod"));
                }
                if i.stats.seconds >= 60 {
                    line.push(format!("{} played", stats::time(i.stats.seconds)));
                }
                let note = match i.played {
                    0 => "Last played".into(),
                    at => format!("Played {}", stats::ago(at).to_lowercase()),
                };
                (1, found, i.name, note, line.join("   ·   "), "Play".into())
            }
            Next::Missing { gone, next } => {
                let are = if gone.len() == 1 { "is" } else { "are" };
                let (line, play) = match next {
                    Some(r) => (
                        format!("You played {} before that. Want that one instead?", r.name),
                        format!("Play {}", r.name),
                    ),
                    None => ("Nothing else you played is left.".into(), "Show presets".into()),
                };
                let next = next.as_ref().and_then(|r| one(&r.id));
                (2, next, format!("{} {are} gone", names(gone)), "Last played".into(), line, play)
            }
        };
        let (id, inst) = about.unwrap_or_default();
        let picture = if id.is_empty() { art::Shown { scene: 3, own: None } } else { art::shown(s, &id, &inst, true) };
        let stamp = std::fs::metadata(s.dir(&id).join("art.jpg")).and_then(|m| m.modified()).ok();
        let key = match picture.own {
            Some(_) => format!("{id} {stamp:?}"),
            None => picture.scene.to_string(),
        };
        let fresh = std::mem::replace(&mut self.shelf.lock().unwrap().home_art, key.clone()) != key;
        let others: Vec<Small> = recents
            .iter()
            .filter(|r| r.id != id && s.exists(&r.id))
            .filter_map(|r| one(&r.id))
            .take(3)
            .map(|(id, i)| Small {
                name: i.name.clone(),
                tag: tag(&i.version, i.loader),
                art: art::shown(s, &id, &i, false),
                id,
            })
            .collect();
        let (running, moddable) = (!id.is_empty() && game::is_running(s, &id), inst.loader.moddable());
        self.on_ui(move |ui| {
            let home = ui.global::<Home>();
            home.set_state(state);
            home.set_id(id.into());
            home.set_name(name.into());
            home.set_note(note.into());
            home.set_line(line.into());
            home.set_play_text(play.into());
            home.set_running(running);
            home.set_moddable(moddable);
            if fresh {
                let shot = Shot { art: picture.scene, has_own: picture.own.is_some(), own: image(picture.own) };
                if home.get_second() {
                    home.set_a(shot)
                } else {
                    home.set_b(shot)
                }
                home.set_second(!home.get_second());
            }
            let others = others.into_iter().map(|o| Tile {
                id: o.id.into(),
                name: o.name.into(),
                tag: o.tag.into(),
                art: o.art.scene,
                has_own: o.art.own.is_some(),
                own: image(o.art.own),
                ..Default::default()
            });
            home.set_others(model(others.collect()));
        });
    }

    // Arranging

    /// Changes the arrangement, remembers how it was, and says what happened when that isn't obvious.
    fn arrange(&self, told: Option<String>, f: impl FnOnce(&mut Library, &[String]) -> Res<bool>) -> bool {
        let changed = {
            let mut s = self.shelf.lock().unwrap();
            let (before, ids): (_, Vec<String>) = (s.library.clone(), s.all.iter().map(|a| a.0.clone()).collect());
            let result = f(&mut s.library, &ids);
            if matches!(result, Ok(true)) {
                s.past.push(before);
                let over = s.past.len().saturating_sub(UNDO);
                s.past.drain(..over);
                result.and_then(|_| s.library.save(&self.store)).map(|_| true)
            } else {
                result
            }
        };
        let changed = self.check(changed) == Some(true);
        if changed {
            self.draw_shelf(false);
            match told {
                Some(text) => self.tell(text, false, Action::Undo),
                // An older message would offer to undo the wrong thing.
                None => self.on_ui(|ui| ui.set_notice("".into())),
            }
        }
        changed
    }
    /// Changes something that isn't worth undoing, like what is folded.
    fn adjust(&self, f: impl FnOnce(&mut Library)) {
        let saved = {
            let mut s = self.shelf.lock().unwrap();
            f(&mut s.library);
            s.library.save(&self.store)
        };
        self.check(saved);
        self.draw_shelf(false);
    }
    pub(super) fn undo(&self) {
        let saved = {
            let mut s = self.shelf.lock().unwrap();
            let Some(mut old) = s.past.pop() else { return };
            old.sort = s.library.sort;
            for g in &mut old.groups {
                g.closed = s.library.group(&g.id).map_or(g.closed, |now| now.closed);
            }
            s.library = old;
            s.library.save(&self.store)
        };
        self.check(saved);
        self.on_ui(|ui| ui.set_notice("".into()));
        self.draw_shelf(false);
    }

    fn name_of(&self, id: &str) -> String {
        let s = self.shelf.lock().unwrap();
        let group = s.library.group(id).map(|g| g.name.clone());
        drop(s);
        match (id, group) {
            ("", _) => "Instances".into(),
            (_, Some(name)) => name,
            _ => self.store.get(id).map(|i| i.name).unwrap_or_default(),
        }
    }
    fn move_to(&self, id: &str, group: &str) {
        let told = format!("Moved {} to {}.", self.name_of(id), self.name_of(group));
        self.arrange(Some(told), |l, all| Ok(l.place(id, group, None, all)));
    }
    /// A new instance lands in the folder the player is looking at.
    pub(super) fn settle(&self, ui: &App, id: &str) {
        let folder = self.shelf.lock().unwrap().folder.clone();
        if ui.get_base() == 1 && !folder.is_empty() {
            self.adjust(|l| {
                l.place(id, &folder, None, &[id.to_string()]);
            });
        }
    }
    /// Puts a copy where the original is.
    pub(super) fn settle_beside(&self, new: &str, from: &str) {
        self.adjust(|l| {
            let group = l.parent_of(from).to_string();
            if !group.is_empty() {
                l.place(new, &group, Some(from), &[new.to_string()]);
            }
        });
    }

    fn drag(&self, x: f32, y: f32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut s = self.shelf.lock().unwrap();
        let s = &mut *s;
        let Some(page) = &s.page else { return };
        let found = library::drop_at(&s.library, page, &s.folder, &s.held, x, y);
        // Sorted by something else, a place between two others means nothing.
        let found = found.filter(|d| match d {
            Drop::Before { group, .. } => {
                let section = s.library.group(&s.held).is_some_and(|g| g.kind == library::Kind::Section);
                section || s.library.sort == Sort::Own || group != s.library.parent_of(&s.held)
            }
            Drop::Into(g) => g != s.library.parent_of(&s.held) || s.library.sort == Sort::Own,
        });
        if found == s.drop {
            return;
        }
        s.drop = found.clone();
        let shelf = ui.global::<Shelf>();
        shelf.set_into(match &found {
            Some(Drop::Into(id)) => id.into(),
            _ => "".into(),
        });
        shelf.set_line(false);
        if let Some(Drop::Before { x, y, h, .. }) = found {
            shelf.set_line_x(x);
            shelf.set_line_y(y);
            shelf.set_line_h(h);
            shelf.set_line(true);
        }
    }
    fn let_go(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let shelf = ui.global::<Shelf>();
        let (held, drop) = {
            let mut s = self.shelf.lock().unwrap();
            (std::mem::take(&mut s.held), s.drop.take())
        };
        let crumb = shelf.get_crumb();
        let canceled = shelf.get_held().is_empty();
        shelf.set_held("".into());
        shelf.set_into("".into());
        shelf.set_line(false);
        shelf.set_crumb("-".into());
        if canceled || held.is_empty() {
            return;
        }
        if crumb != "-" {
            return self.move_to(&held, &crumb);
        }
        let parent = self.shelf.lock().unwrap().library.parent_of(&held).to_string();
        match drop {
            Some(Drop::Into(id)) if id != parent => self.move_to(&held, &id),
            Some(Drop::Into(id)) => {
                self.arrange(None, |l, all| Ok(l.place(&held, &id, None, all)));
            }
            Some(Drop::Before { group, before, .. }) => {
                let told =
                    (group != parent).then(|| format!("Moved {} to {}.", self.name_of(&held), self.name_of(&group)));
                self.arrange(told, |l, all| Ok(l.place(&held, &group, before.as_deref(), all)));
            }
            None => {}
        }
    }

    // The menu

    fn open_menu(&self, id: &str, at: Option<(f32, f32)>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let i = ui.global::<Icons>();
        let mut s = self.shelf.lock().unwrap();
        s.menu = id.into();
        let item = |id: &str, text: &str, icon: SharedString| MenuItem {
            id: id.into(),
            text: text.into(),
            icon,
            ..Default::default()
        };
        let below = |m: MenuItem| MenuItem { line: true, ..m };
        let move_to = MenuItem { more: true, ..item("move", "Move to", i.get_into()) };
        let mut items = vec![];
        let mut title = String::new();
        if id.is_empty() {
            items.push(item("new", "New instance", i.get_plus()));
            items.push(item("new-folder", "New folder", i.get_folder()));
            items.push(item("new-section", "New section", i.get_list()));
            items.push(below(item("import", "Import a modpack", i.get_in())));
            items.push(item("browse", "Find a modpack", i.get_search()));
            if !packs::prism_instances().is_empty() {
                items.push(MenuItem { more: true, ..item("prism", "Bring from Prism", i.get_copy()) });
            }
        } else if let Some(g) = s.library.group(id) {
            title = g.name.clone();
            let folder = g.kind == library::Kind::Folder;
            if folder {
                items.push(item("open", "Open", i.get_folder()));
            } else {
                items.push(item("fold", if g.closed { "Show" } else { "Fold" }, i.get_list()));
            }
            items.push(item("rename", "Rename", i.get_pen()));
            items.push(move_to);
            if !folder {
                items.push(item("up", "Move up", i.get_up()));
                items.push(item("down", "Move down", i.get_down_arrow()));
            }
            items.push(item("inside", "New folder inside", i.get_plus()));
            let what = if folder { "Remove folder" } else { "Remove section" };
            items.push(below(item("dissolve", what, i.get_close())));
        } else if let Ok(inst) = self.store.get(id) {
            title = inst.name.clone();
            let preset = is_preset(id);
            items.push(item("play", "Play", i.get_play()));
            if inst.loader.moddable() {
                items.push(item("mods", "Mods", i.get_block()));
            }
            items.push(item("edit", "Options", i.get_gear()));
            items.push(item("stats", "Stats", i.get_bars()));
            if preset {
                items.push(below(item("art", "Change artwork", i.get_image())));
            } else {
                items.push(below(item("rename", "Rename", i.get_pen())));
                items.push(move_to);
                items.push(item("art", "Change artwork", i.get_image()));
            }
            items.push(item("copy", "Copy", i.get_copy()));
            items.push(item("export", "Export", i.get_out()));
            items.push(item("folder", "Open folder", i.get_folder()));
            if !preset {
                items.push(below(MenuItem { danger: true, ..item("delete", "Delete", i.get_bin()) }));
            }
        }
        drop(s);
        let menu = ui.global::<Menu>();
        menu.set_title(title.into());
        menu.set_items(model(items));
        menu.set_at(-1);
        if let Some((x, y)) = at {
            menu.set_x(x);
            menu.set_y(y);
        }
        menu.set_on(true);
    }
    /// The same menu, now with every place this can go.
    fn list_places(&self, id: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let i = ui.global::<Icons>();
        let s = self.shelf.lock().unwrap();
        let mut items: Vec<MenuItem> = s
            .library
            .places(id)
            .into_iter()
            .map(|(to, name)| MenuItem {
                icon: match s.library.group(&to) {
                    Some(g) if g.kind == library::Kind::Section => i.get_list(),
                    Some(_) => i.get_folder(),
                    None => i.get_up(),
                },
                id: format!("to:{to}").into(),
                text: name.into(),
                ..Default::default()
            })
            .collect();
        let line = !items.is_empty();
        if s.library.group(id).is_none_or(|g| g.kind == library::Kind::Folder) {
            let text = "New folder".into();
            items.push(MenuItem { id: "to-new".into(), text, icon: i.get_plus(), line, ..Default::default() });
        }
        drop(s);
        let menu = ui.global::<Menu>();
        menu.set_title(format!("Move {} to", self.name_of(id)).into());
        menu.set_items(model(items));
        menu.set_at(-1);
    }

    /// The menu with Prism's instances. Without a place it stays where it is.
    fn list_prism(&self, at: Option<(f32, f32)>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let icon = ui.global::<Icons>().get_copy();
        let item = |(n, (name, _)): (usize, (String, PathBuf))| MenuItem {
            id: format!("prism:{n}").into(),
            text: name.into(),
            icon: icon.clone(),
            ..Default::default()
        };
        self.swap_menu(
            &ui,
            "Bring from Prism",
            packs::prism_instances().into_iter().enumerate().map(item).collect(),
            at,
        );
    }
    pub(super) fn list_setups(&self, x: f32, y: f32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let id = self.editing.lock().unwrap().clone();
        let (good, other) = (ui.global::<Icons>().get_check(), ui.global::<Icons>().get_block());
        let items: Vec<MenuItem> = setups::earlier(&self.store, &id)
            .into_iter()
            .enumerate()
            .map(|(n, s)| MenuItem {
                id: format!("setup:{n}").into(),
                text: format!("{}, {}", stats::ago(s.time), plural(s.mods.iter().filter(|m| m.on).count(), "mod"))
                    .into(),
                icon: if s.worked { good.clone() } else { other.clone() },
                ..Default::default()
            })
            .collect();
        if items.is_empty() {
            return self.tell("Nothing yet. Play it for a minute, and Strata remembers its mods.", false, Action::None);
        }
        self.shelf.lock().unwrap().menu = id;
        self.swap_menu(&ui, "Go back to", items, Some((x, y)));
    }
    pub(super) fn swap_menu(&self, ui: &App, title: &str, items: Vec<MenuItem>, at: Option<(f32, f32)>) {
        let menu = ui.global::<Menu>();
        menu.set_title(title.into());
        menu.set_items(model(items));
        menu.set_at(-1);
        if let Some((x, y)) = at {
            menu.set_x(x);
            menu.set_y(y);
        }
        menu.set_on(true);
    }

    // The very first start

    pub(super) fn welcome(&self, ui: &App) {
        if self.store.home.join("settings.json").exists() || !self.store.instances().is_empty() {
            return;
        }
        let w = ui.global::<Welcome>();
        w.set_prism(!packs::prism_instances().is_empty());
        w.set_on(true);
    }
    fn answered(self: &Shared, step: i32, n: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let w = ui.global::<Welcome>();
        match step {
            0 => ui.set_open_world(n),
            1 => ui.set_on_start(n),
            _ => {}
        }
        self.save_settings();
        if step < 2 {
            return w.set_step(step + 1);
        }
        w.set_on(false);
        ui.invoke_show(if (step, n) == (2, 1) { 1 } else { 0 });
        match (step, n) {
            (2, 1) => {
                let size = ui.window().size().to_logical(ui.window().scale_factor());
                self.list_prism(Some((size.width / 2.0 - 115.0, 90.0)))
            }
            (2, 2) => self.start_find(3, None),
            _ => {}
        }
    }

    fn picked(self: &Shared, what: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (id, folder) = {
            let s = self.shelf.lock().unwrap();
            (s.menu.clone(), s.folder.clone())
        };
        if what == "move" {
            return self.list_places(&id);
        }
        if what == "prism" {
            return self.list_prism(None);
        }
        ui.global::<Menu>().set_on(false);
        if let Some(n) = what.strip_prefix("prism:").and_then(|n| n.parse::<usize>().ok()) {
            let me = self.clone();
            thread::spawn(move || {
                if let Some((_, dir)) = packs::prism_instances().get(n) {
                    me.show_plan(packs::read_prism(dir));
                }
            });
            return;
        }
        if let Some(n) = what.strip_prefix("setup:").and_then(|n| n.parse::<usize>().ok()) {
            return self.go_back(&id, setups::earlier(&self.store, &id).get(n).cloned());
        }
        if let Some(with) = what.strip_prefix("with:") {
            return self.chose_with(&id, with);
        }
        if let Some(n) = what.strip_prefix("take:").and_then(|n| n.parse::<usize>().ok()) {
            return self.take_settings(n);
        }
        if let Some(to) = what.strip_prefix("to:") {
            return self.move_to(&id, to);
        }
        let parent = self.shelf.lock().unwrap().library.parent_of(&id).to_string();
        match what {
            "to-new" => {
                self.ask_name("New folder", "", "Create", Naming::Group(library::Kind::Folder, parent, Some(id)))
            }
            "new" => self.start_create(),
            "new-folder" => {
                self.ask_name("New folder", "", "Create", Naming::Group(library::Kind::Folder, folder, None))
            }
            "new-section" => {
                self.ask_name("New section", "", "Create", Naming::Group(library::Kind::Section, folder, None))
            }
            "inside" => self.ask_name("New folder", "", "Create", Naming::Group(library::Kind::Folder, id, None)),
            "import" => self.open_pack(None),
            "browse" => self.start_find(3, None),
            "open" => self.open_folder(&id),
            "fold" => self.fold(&id),
            "rename" => self.ask_name("Rename", &self.name_of(&id), "Save", Naming::Rename(id)),
            "up" | "down" => self.shift(&id, what == "up"),
            "dissolve" => {
                let told = format!("Removed {}. What was in it is still here.", self.name_of(&id));
                self.arrange(Some(told), |l, _| {
                    l.dissolve(&id);
                    Ok(true)
                });
            }
            "play" => self.play(&id, false),
            "mods" => self.edit(&id, Some(0)),
            "edit" => self.edit(&id, Some(2)),
            "stats" => self.edit(&id, Some(3)),
            "art" => self.choose_art(&id),
            "copy" => self.copy(&id),
            "export" => self.start_export(&id),
            "folder" => self.show_folder(&id, ""),
            "delete" => self.ask_delete(&id),
            _ => {}
        }
    }
    fn open_folder(&self, id: &str) {
        self.shelf.lock().unwrap().folder = id.into();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Shelf>().set_query("".into());
        }
        self.shelf.lock().unwrap().query.clear();
        self.draw_shelf(true);
    }
    fn fold(&self, id: &str) {
        self.adjust(|l| l.groups.iter_mut().filter(|g| g.id == id).for_each(|g| g.closed = !g.closed));
    }
    /// Swaps a section with the one above or below it.
    fn shift(&self, id: &str, up: bool) {
        self.arrange(None, |l, all| {
            let page = l.parent_of(id).to_string();
            let mut near: Vec<String> =
                l.groups.iter().filter(|g| g.kind == library::Kind::Section).map(|g| g.id.clone()).collect();
            near.retain(|g| l.parent_of(g) == page);
            near.sort_by_key(|g| l.order.iter().position(|o| o == g));
            let at = near.iter().position(|g| g == id).unwrap_or(0);
            let before = if up { at.checked_sub(1).and_then(|n| near.get(n)) } else { near.get(at + 2) };
            if (up && at == 0) || (!up && at + 1 >= near.len()) {
                return Ok(false);
            }
            Ok(l.place(id, &page, before.map(String::as_str), all))
        });
    }

    fn ask_name(&self, title: &str, text: &str, yes: &str, what: Naming) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.shelf.lock().unwrap().naming = Some(what);
        let extra = ui.global::<Extra>();
        extra.set_name_title(title.into());
        extra.set_name_text(text.into());
        extra.set_name_yes(yes.into());
        extra.set_name_problem("".into());
        extra.set_naming(true);
    }
    fn named(self: &Shared, name: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(what) = self.shelf.lock().unwrap().naming.clone() else { return };
        let clean = match library::clean(name) {
            Ok(n) => n,
            Err(e) => return ui.global::<Extra>().set_name_problem(e.into()),
        };
        ui.global::<Extra>().set_naming(false);
        match what {
            Naming::Rename(id) if self.shelf.lock().unwrap().library.group(&id).is_some() => {
                self.arrange(None, |l, _| l.rename(&id, &clean).map(|_| true));
            }
            Naming::Rename(id) => {
                self.check(self.store.rename(&id, &clean));
                self.refresh(false);
            }
            Naming::Group(kind, parent, moved) => {
                let mut new_id = String::new();
                let told = moved.as_ref().map(|m| format!("Moved {} to {clean}.", self.name_of(m)));
                self.arrange(told, |l, all| {
                    let new = l.add(kind, &clean, &parent)?;
                    new_id = new.clone();
                    if let Some(m) = moved {
                        l.place(&m, &new, None, all);
                    }
                    Ok(true)
                });
                // It may be further down than the window shows.
                let page = self.shelf.lock().unwrap();
                let at = page.page.as_ref().and_then(|p| p.tiles.iter().find(|t| t.id == new_id)).map(|t| t.y);
                self.on_ui(move |ui| ui.global::<Shelf>().set_look_at(at.unwrap_or(-1.0)));
            }
        }
    }

    // Artwork

    fn choose_art(&self, id: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(inst) = self.check(self.store.get(id)) else { return };
        self.shelf.lock().unwrap().drawing = id.into();
        let extra = ui.global::<Extra>();
        extra.set_art_title(format!("Artwork for {}", inst.name).into());
        extra.set_art_now(if inst.art == "own" { -1 } else { art::scene(id, &inst) });
        extra.set_choosing(true);
    }
    fn pick_scene(&self, n: i32) {
        let id = self.shelf.lock().unwrap().drawing.clone();
        if self.check(self.store.update(&id, |i| i.art = format!("scene:{n}"))).is_some() {
            if let Some(ui) = self.ui.upgrade() {
                ui.global::<Extra>().set_art_now(n);
            }
            self.refresh(false);
        }
    }
    fn pick_picture(self: &Shared, screenshots: bool) {
        let id = self.shelf.lock().unwrap().drawing.clone();
        let from = screenshots.then(|| self.store.game_dir(&id).join("screenshots"));
        if from.as_ref().is_some_and(|f| std::fs::read_dir(f).map_or(true, |mut d| d.next().is_none())) {
            return self.tell(
                "This one has no screenshots yet. Press F2 in the game to take one.",
                false,
                Action::None,
            );
        }
        let me = self.clone();
        thread::spawn(move || {
            let kinds = "Pictures|*.png;*.jpg;*.jpeg;*.webp";
            let Some(file) = win::pick_file("Choose a picture", kinds, from.as_deref()) else { return };
            if me.check(art::set_own(&me.store, &id, &file)).is_some() {
                me.on_ui(|ui| ui.global::<Extra>().set_choosing(false));
                me.refresh(false);
            }
        });
    }

    // Bringing in a modpack

    fn open_pack(self: &Shared, file: Option<PathBuf>) {
        let me = self.clone();
        thread::spawn(move || {
            let pick = || win::pick_file("Import a modpack", "Modpacks|*.mrpack;*.zip", None);
            if let Some(file) = file.or_else(pick) {
                me.show_plan(packs::read(&file));
            }
        });
    }
    fn show_plan(self: &Shared, plan: Res<Plan>) {
        let Some(plan) = self.check(plan) else { return };
        let locked = plan.format == Format::CurseForge && plan.downloads() > 0 && !curse::ready(&self.store);
        let name: String = plan.pack.name.chars().take(40).collect();
        let from = match plan.format {
            Format::Copy => "Copy made with Strata".to_string(),
            Format::Prism if plan.is_folder() => "From Prism".to_string(),
            f => format!("{} pack", f.label()),
        };
        let mut line = vec![tag(&plan.version, plan.loader), from];
        if !plan.pack.version.is_empty() {
            line.insert(0, format!("Version {}", plan.pack.version));
        }
        let mut more = match (plan.downloads(), plan.inside) {
            (0, n) if plan.is_folder() => format!("{} to copy. Prism keeps its own.", plural(n, "file")),
            (0, n) => format!("{} inside.", plural(n, "file")),
            (d, 0) => format!("{} to download.", plural(d, "file")),
            (d, n) => format!("{} to download and {} inside.", plural(d, "file"), stats::number(n as u64)),
        };
        if !plan.pack.summary.is_empty() {
            let short: String = plan.pack.summary.chars().take(220).collect();
            more = format!("{short}\n{more}");
        }
        self.shelf.lock().unwrap().plan = Some(plan);
        self.on_ui(move |ui| {
            let e = ui.global::<Extra>();
            e.set_import_name(name.into());
            e.set_import_line(line.join("   ·   ").into());
            e.set_import_more(more.into());
            e.set_import_able(!locked);
            e.set_import_warning(if locked {
                "Its mods come from CurseForge, which needs a key first. Add one under Settings, Mods.".into()
            } else {
                "".into()
            });
            e.set_importing(true);
        });
    }
    fn import(self: &Shared, name: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(plan) = self.shelf.lock().unwrap().plan.clone() else { return };
        let name = if name.trim().is_empty() { plan.pack.name.clone() } else { name.to_string() };
        if self.is_busy() {
            return;
        }
        ui.global::<Extra>().set_importing(false);
        let Some(id) = self.check(packs::begin(&self.store, &plan, &name)) else { return };
        let stop = self.claim(&id, "Getting ready");
        self.settle(&ui, &id);
        self.refresh(false);
        ui.invoke_show(1);
        let me = self.clone();
        thread::spawn(move || {
            let task = Task { stop, deep: false, report: me.progress() };
            let result = {
                let _turn = me.work.lock().unwrap();
                packs::fill(&me.store, &task, &plan, &id)
            };
            me.idle();
            let name = me.name_of(&id);
            match result {
                Ok(blocked) if blocked.is_empty() => me.tell(format!("{name} is ready."), false, Action::Play(id)),
                Ok(blocked) => {
                    let (mods, them) = (plural(blocked.len(), "mod"), if blocked.len() == 1 { "it" } else { "them" });
                    let text = format!(
                        "{name} is ready, but {mods} can only be downloaded on CurseForge. Get {them} there, then open the instance and drop {them} on it."
                    );
                    me.tell(text, true, Action::Pages(blocked))
                }
                Err(e) => {
                    // Made seconds ago by this import, and never complete.
                    let _ = std::fs::remove_dir_all(me.store.dir(&id));
                    if e != CANCELLED {
                        me.tell(e, true, Action::None);
                    }
                }
            }
            me.refresh(false);
        });
    }
    /// Gets a modpack from the list and asks as if it was a file.
    pub(super) fn fetch_pack(self: &Shared, project: &str) {
        let (me, project) = (self.clone(), project.to_string());
        self.mark(&project, 1);
        thread::spawn(move || {
            let get = || {
                let pick =
                    mods::best(&me.store, &project, Kind::Modpack, None)?.ok_or("It has nothing to download.")?;
                let ending = if pick.file.ends_with(".mrpack") { "mrpack" } else { "zip" };
                let path = me.store.tmp().join(format!("pack-{}.{ending}", crate::net::sha1_hex(project.as_bytes())));
                let job = crate::net::Job { url: pick.url, path: path.clone(), sha1: Some(pick.sha1), size: pick.size };
                let task = Task { stop: Arc::default(), deep: false, report: Box::new(|_, _| {}) };
                task.download(&me.store.tmp(), "Getting the pack", vec![job])?;
                packs::read(&path)
            };
            let plan = get();
            me.mark(&project, 0);
            me.show_plan(plan);
        });
    }

    /// A file dropped on the window.
    pub fn dropped(self: &Shared, file: &Path) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ending = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let id = self.editing.lock().unwrap().clone();
        let inside = matches!(ui.get_page(), 2 | 4) && !id.is_empty() && ui.get_find_kind() != 3;
        let holds = |start: &str| {
            game::open_zip(file)
                .is_ok_and(|z| z.file_names().filter_map(|n| n.ok()).any(|n| n.replace('\\', "/").starts_with(start)))
        };
        let folder = match ending.as_str() {
            "mrpack" => return self.open_pack(Some(file.into())),
            "jar" if inside && ui.get_edit_moddable() => "mods",
            "jar" if inside => {
                return self.tell("This instance has no mod loader, so it can't use mods.", true, Action::None);
            }
            "jar" => return self.tell("Open an instance first, then drop the mod there.", false, Action::None),
            "zip" if inside && holds("pack.mcmeta") => "resourcepacks",
            "zip" if inside && holds("shaders/") => "shaderpacks",
            "zip" => return self.open_pack(Some(file.into())),
            _ => return self.tell("Strata can open modpacks, mods, resource packs and shaders.", true, Action::None),
        };
        let name = file.file_name().unwrap_or_default();
        let to = self.store.game_dir(&id).join(folder);
        if to.join(name).exists() {
            return self.tell(format!("{} is already in there.", name.to_string_lossy()), false, Action::None);
        }
        let copied = std::fs::create_dir_all(&to).and_then(|_| std::fs::copy(file, to.join(name)));
        if self.check(copied.map_err(|e| format!("Couldn't add it: {e}"))).is_some() {
            self.tell(format!("Added {}.", name.to_string_lossy()), false, Action::None);
            self.list_mods();
            self.list_packs();
        }
    }

    // Resource packs and shaders

    pub(super) fn list_packs(self: &Shared) {
        let me = self.clone();
        thread::spawn(move || {
            let projects = me.draw_packs();
            // Then once more with what had to be looked up.
            let mut news = mods::learn(&me.store, &projects);
            let icons: Vec<_> = projects.iter().filter_map(|p| mods::info(&me.store, p)).map(|i| i.icon).collect();
            let arrived = AtomicBool::new(false);
            icons::load(&me.store, &icons, |_, _| arrived.store(true, Relaxed));
            news |= arrived.into_inner();
            if news {
                me.draw_packs();
            }
        });
    }
    /// Returns the projects of what is shown.
    fn draw_packs(&self) -> Vec<String> {
        struct Row {
            file: String,
            name: String,
            note: String,
            kind: i32,
            icon: Option<Pixels>,
        }
        let id = self.editing.lock().unwrap().clone();
        let Ok(inst) = self.store.get(&id) else { return vec![] };
        let (mut rows, mut projects) = (vec![], vec![]);
        for (n, kind) in [(1, Kind::Resources), (2, Kind::Shaders)] {
            for file in mods::packs(&self.store, &id, kind) {
                let known = inst.mods.iter().find(|(_, t)| t.folder == kind.folder() && t.file == file);
                projects.extend(known.map(|k| k.0.clone()));
                let info = known.and_then(|(p, _)| mods::info(&self.store, p));
                rows.push(Row {
                    name: info.as_ref().map_or(file.trim_end_matches(".zip").into(), |i| i.title.clone()),
                    note: info.as_ref().map_or("Added by you".into(), |i| i.text.clone()),
                    icon: info.and_then(|i| icons::cached(&i.icon)),
                    kind: n,
                    file,
                });
            }
        }
        self.on_ui(move |ui| {
            let rows = rows.into_iter().map(|r| PackRow {
                file: r.file.into(),
                name: r.name.into(),
                note: r.note.into(),
                kind: r.kind,
                has_icon: r.icon.is_some(),
                icon: image(r.icon),
            });
            ui.set_edit_packs(model(rows.collect()));
        });
        projects
    }

    // Making a modpack

    fn start_export(self: &Shared, id: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(inst) = self.check(self.store.get(id)) else { return };
        self.edit(id, None);
        {
            let mut p = self.packing.lock().unwrap();
            if p.stop.is_some() {
                return self.tell("Another pack is still being saved.", false, Action::None);
            }
            *p = Packing { turn: p.turn + 1, ..Default::default() };
        }
        let or = |a: &str, b: &str| SharedString::from(if a.is_empty() { b } else { a });
        let author = auth::load(&self.store).map(|a| a.name).unwrap_or_default();
        let e = ui.global::<Extra>();
        e.set_export_of(inst.name.as_str().into());
        e.set_pack_name(or(&inst.pack.name, &inst.name));
        e.set_pack_version(or(&inst.pack.version, "1.0.0"));
        e.set_pack_author(or(&inst.pack.author, &author));
        e.set_pack_summary(inst.pack.summary.into());
        e.set_files(model(vec![]));
        e.set_files_note("".into());
        self.pick_format(e.get_format());
        self.scan_files();
        ui.invoke_show(6);
    }
    fn pick_format(&self, n: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let format = Format::ALL[n.clamp(0, 4) as usize];
        let mut about = format.about().to_string();
        if format == Format::CurseForge && !curse::ready(&self.store) {
            about = "A .zip for CurseForge and its app. Without a CurseForge key in Settings, every mod goes inside."
                .into();
        }
        let e = ui.global::<Extra>();
        e.set_format(n);
        e.set_format_about(about.into());
    }
    /// Reads the open folders again, away from the window.
    fn scan_files(self: &Shared) {
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        thread::spawn(move || {
            let (ticks, open, turn) = {
                let p = me.packing.lock().unwrap();
                (p.ticks.clone(), p.open.clone(), p.turn)
            };
            fn walk(
                t: &Ticks,
                open: &HashSet<String>,
                game: &Path,
                folder: &str,
                depth: i32,
                out: &mut Vec<(Line, i32)>,
            ) {
                for l in t.lines(game, folder) {
                    let (path, inside) = (l.path.clone(), l.folder && open.contains(&l.path));
                    out.push((l, depth));
                    if inside && out.len() < 5000 {
                        walk(t, open, game, &path, depth + 1, out);
                    }
                }
            }
            let mut lines = vec![];
            walk(&ticks, &open, &me.store.game_dir(&id), "", 0, &mut lines);
            {
                let mut p = me.packing.lock().unwrap();
                if p.turn != turn {
                    return;
                }
                p.lines = lines;
            }
            me.draw_files();
        });
    }
    fn draw_files(self: &Shared) {
        let p = self.packing.lock().unwrap();
        let rows: Vec<FileRow> = p
            .lines
            .iter()
            .map(|(l, depth)| FileRow {
                name: l.path.rsplit('/').next().unwrap_or_default().into(),
                depth: *depth,
                folder: l.folder,
                open: p.open.contains(&l.path),
                size: packs::size(l.size).into(),
                state: p.ticks.state(&l.path).into(),
                path: l.path.as_str().into(),
            })
            .collect();
        let (ticks, turn) = (p.ticks.clone(), p.turn);
        drop(p);
        self.on_ui(move |ui| {
            let e = ui.global::<Extra>();
            let old = e.get_files();
            if old.row_count() == rows.len() && old.iter().zip(&rows).all(|(a, b)| a.path == b.path) {
                rows.into_iter().enumerate().for_each(|(i, r)| old.set_row_data(i, r));
            } else {
                e.set_files(model(rows));
            }
        });
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        thread::spawn(move || {
            let dir = me.store.game_dir(&id);
            let files = ticks.files(&dir);
            let bytes = files.iter().filter_map(|f| std::fs::metadata(dir.join(f)).ok()).map(|m| m.len()).sum();
            let waiting = me.store.get(&id).map_or(0, |i| me.store.pending(&id, &i).len());
            let note = match waiting {
                0 => format!("{}, {}", plural(files.len(), "file"), packs::size(bytes)),
                n => format!("{}, plus {} from the first start", plural(files.len(), "file"), plural(n, "mod")),
            };
            if me.packing.lock().unwrap().turn == turn {
                me.on_ui(move |ui| ui.global::<Extra>().set_files_note(note.into()));
            }
        });
    }
    fn export(self: &Shared) {
        let Some(ui) = self.ui.upgrade() else { return };
        let e = ui.global::<Extra>();
        let line = |t: SharedString| t.split_whitespace().collect::<Vec<_>>().join(" ");
        let pack = Pack {
            name: line(e.get_pack_name()),
            version: line(e.get_pack_version()),
            author: line(e.get_pack_author()),
            summary: line(e.get_pack_summary()),
        };
        if pack.name.is_empty() || pack.version.is_empty() {
            return self.tell("Give the pack a name and a version first.", true, Action::None);
        }
        let format = Format::ALL[e.get_format().clamp(0, 4) as usize];
        let (id, stop) = (self.editing.lock().unwrap().clone(), Arc::new(AtomicBool::new(false)));
        let ticks = {
            let mut p = self.packing.lock().unwrap();
            if p.stop.is_some() {
                return;
            }
            p.stop = Some(stop.clone());
            p.ticks.clone()
        };
        let me = self.clone();
        thread::spawn(move || {
            let safe: String = format!("{} {}", pack.name, pack.version)
                .chars()
                .filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control())
                .collect();
            let kinds = format!("{}|*.{}", format.label(), format.ending());
            let Some(out) = win::save_file("Save the pack", &kinds, &format!("{safe}.{}", format.ending())) else {
                me.packing.lock().unwrap().stop = None;
                return;
            };
            me.on_ui(|ui| {
                ui.global::<Extra>().set_export_text("Starting".into());
                ui.global::<Extra>().set_export_part(0.0);
                ui.global::<Extra>().set_exporting(true);
            });
            let report = me.report_to(|ui, text, part| {
                ui.global::<Extra>().set_export_text(text);
                ui.global::<Extra>().set_export_part(part);
            });
            let result = {
                let _turn = me.work.lock().unwrap();
                packs::export(&me.store, &Task { stop, deep: false, report }, &id, format, &pack, &ticks, &out)
            };
            me.packing.lock().unwrap().stop = None;
            me.on_ui(|ui| ui.global::<Extra>().set_exporting(false));
            match result {
                Ok(done) => {
                    let name = out.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let mut text = format!("Saved {name}, {}.", packs::size(done.bytes));
                    if format == Format::CurseForge && !curse::ready(&me.store) {
                        text += " Every mod went inside, because there is no CurseForge key.";
                    } else if !done.packed.is_empty() {
                        let (n, are) =
                            (plural(done.packed.len(), "file"), if done.packed.len() == 1 { "is" } else { "are" });
                        text += &format!(
                            " {n} {} not on {}, so {} inside.",
                            are,
                            format.label(),
                            if done.packed.len() == 1 { "it went" } else { "they went" }
                        );
                    }
                    me.tell(text, false, Action::ShowFile(out));
                    me.scan_files();
                }
                Err(e) if e == CANCELLED => {}
                Err(e) => me.tell(e, true, Action::None),
            }
        });
    }

    // Stats

    /// Counts games that were still open when Strata closed.
    pub fn catch_up(self: &Shared) {
        let me = self.clone();
        thread::spawn(move || stats::catch_up(&me.store, || me.refresh(false)));
    }
    pub(super) fn draw_stats(self: &Shared, one: bool) {
        let (me, id) = (self.clone(), self.editing.lock().unwrap().clone());
        thread::spawn(move || {
            let s = &me.store;
            let (today, _) = win::today();
            let mut extra: Vec<(&str, String)> = vec![];
            let mut worlds = Worlds::default();
            let mut most: Vec<(String, Instance)> = vec![];
            let tally = if one {
                let Ok(i) = s.get(&id) else { return };
                worlds = stats::worlds(&s.game_dir(&id));
                extra.push(("Last played", stats::ago(i.played)));
                extra.push((
                    "Created",
                    if is_preset(&id) && i.played == 0 { "Preset".into() } else { stats::ago(i.created) },
                ));
                extra.push(("On disk", packs::size(packs::weigh(&s.dir(&id)))));
                i.stats
            } else {
                for id in stats::everyone(s) {
                    worlds.join(stats::worlds(&s.game_dir(&id)));
                    most.extend(s.get(&id).ok().map(|i| (id, i)));
                }
                let t = stats::total(s);
                extra.push(("Most days in a row", t.streak().to_string()));
                extra.push(("Instances", s.instances().len().to_string()));
                extra.push(("On disk", packs::size(packs::weigh(&s.home))));
                t
            };
            most.retain(|m| m.1.stats.seconds > 0);
            most.sort_by_key(|m| std::cmp::Reverse(m.1.stats.seconds));
            most.truncate(5);
            let top = most.first().map_or(1, |m| m.1.stats.seconds);
            let most: Vec<_> =
                most.into_iter().map(|(id, i)| (art::shown(s, &id, &i, false), i.stats.seconds, i.name, id)).collect();
            me.on_ui(move |ui| {
                let all = ui.global::<Stats>();
                let sheet = sheet(&tally, extra, &worlds, today);
                if one {
                    return all.set_one(sheet);
                }
                all.set_all(sheet);
                all.set_most(model(
                    most.into_iter()
                        .map(|(art, seconds, name, id)| Most {
                            id: id.into(),
                            name: name.into(),
                            text: stats::time(seconds).into(),
                            part: seconds as f32 / top as f32,
                            art: art.scene,
                            has_own: art.own.is_some(),
                            own: image(art.own),
                        })
                        .collect(),
                ));
            });
        });
    }

    // CurseForge

    pub(super) fn show_curse(&self) {
        let ready = curse::ready(&self.store);
        self.on_ui(move |ui| {
            ui.set_curse_ready(ready);
            ui.set_curse_note(
                if ready { "Added. CurseForge is ready." } else { "CurseForge works once you add one" }.into(),
            );
        });
    }
}

fn sheet(t: &Tally, extra: Vec<(&str, String)>, w: &Worlds, today: u32) -> Sheet {
    let fact = |(name, value): (&str, String)| Fact { name: name.into(), value: value.into() };
    let mut facts = vec![
        ("Time played", stats::time(t.seconds)),
        ("Times started", stats::number(t.starts.into())),
        ("Longest session", stats::time(t.longest)),
        ("Average session", stats::time(t.average())),
        ("Days played", t.days.len().to_string()),
    ];
    facts.extend(extra);
    if t.crashes > 0 {
        facts.push(("Crashes", t.crashes.to_string()));
    }
    let days = t.recent(today);
    let (most, sum) = (days.iter().map(|d| d.1).max().unwrap_or(0).max(1), days.iter().map(|d| u64::from(d.1)).sum());
    let when = |day: u32| match today - day {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        n => format!("{n} days ago"),
    };
    let day = |(day, seconds): &(u32, u32)| Day {
        name: stats::letter(*day).into(),
        text: format!("{}: {}", when(*day), stats::time((*seconds).into())).into(),
        part: *seconds as f32 / most as f32,
        today: *day == today,
    };
    let mut worlds = vec![];
    let mut note = "Nothing yet. Minecraft starts counting in your first singleplayer world.".to_string();
    if w.count > 0 {
        note = format!("Counted by Minecraft in {}. Servers keep their own.", plural(w.count, "singleplayer world"));
        worlds = vec![
            ("Time in worlds", stats::time(w.ticks / 20)),
            ("Distance traveled", stats::distance(w.cm)),
            ("Blocks mined", stats::number(w.all_mined())),
            ("Mined the most", w.most_mined().unwrap_or("Nothing".into())),
            ("Mobs defeated", stats::number(w.mobs)),
            ("Deaths", stats::number(w.deaths)),
            ("Items crafted", stats::number(w.crafted)),
            ("Jumps", stats::number(w.jumps)),
        ];
    }
    Sheet {
        facts: model(facts.into_iter().map(fact).collect()),
        days: model(days.iter().map(day).collect()),
        days_note: format!("{} in all", stats::time(sum)).into(),
        worlds: model(worlds.into_iter().map(fact).collect()),
        worlds_note: note.into(),
    }
}

pub fn connect(ui: &App, me: &Shared) {
    macro_rules! on {
        ($global:ident, $name:ident, |$me:ident $(, $arg:ident)*| $body:expr) => {{
            let $me = me.clone();
            ui.global::<$global>().$name(move |$($arg),*| { $body; });
        }};
    }
    on!(Shelf, on_resized, |me, w| {
        let changed = std::mem::replace(&mut me.shelf.lock().unwrap().width, w) != w;
        if changed && w > 0.0 {
            me.draw_shelf(true);
        }
    });
    on!(Shelf, on_hold, |me, id| {
        let mut s = me.shelf.lock().unwrap();
        s.held = id.to_string();
        s.drop = None;
        me.ui.unwrap().global::<Shelf>().set_held(id)
    });
    on!(Shelf, on_drag, |me, x, y| me.drag(x, y));
    on!(Shelf, on_let_go, |me| me.let_go());
    on!(Shelf, on_open, |me, id| me.open_folder(&id));
    on!(Shelf, on_fold, |me, id| me.fold(&id));
    on!(Shelf, on_menu, |me, id, x, y| me.open_menu(&id, Some((x, y))));
    on!(Shelf, on_new_menu, |me, x, y| me.open_menu("", Some((x, y))));
    on!(Shelf, on_searched, |me, text| {
        me.shelf.lock().unwrap().query = text.into();
        me.draw_shelf(false)
    });
    on!(Shelf, on_sorted, |me, n| me.adjust(|l| l.sort = Sort::ALL[n.clamp(0, 3) as usize]));
    on!(Shelf, on_undo, |me| me.undo());
    on!(Shelf, on_play, |me, id| {
        let ui = me.ui.unwrap();
        if ui.get_page() == 5 && ui.global::<Home>().get_state() == 2 {
            me.forget_gone();
        }
        if id.is_empty() { ui.invoke_show(0) } else { me.play(&id, false) }
    });
    on!(Shelf, on_cancel, |me| me.cancel());
    on!(Shelf, on_mods, |me, id| me.edit(&id, Some(0)));
    on!(Shelf, on_show, |me, id| me.edit(&id, Some(0)));
    on!(Menu, on_picked, |me, what| me.picked(&what));

    on!(Home, on_pick, |me, id| {
        me.shelf.lock().unwrap().home = id.into();
        me.draw_home()
    });
    on!(Home, on_not_now, |me| me.forget_gone());
    on!(Home, on_presets, |me| me.ui.unwrap().invoke_show(0));
    on!(Home, on_create, |me| me.start_create());
    on!(Home, on_import, |me| me.open_pack(None));

    on!(Extra, on_named, |me, name| me.named(&name));
    on!(Extra, on_art_picked, |me, n| me.pick_scene(n));
    on!(Extra, on_art_file, |me, screenshots| me.pick_picture(screenshots));
    on!(Extra, on_import_now, |me, name| me.import(&name));
    on!(Extra, on_import_cancel, |me| {
        me.shelf.lock().unwrap().plan = None;
        me.ui.unwrap().global::<Extra>().set_importing(false)
    });
    on!(Extra, on_format_picked, |me, n| me.pick_format(n));
    on!(Extra, on_tick, |me, path| {
        me.packing.lock().unwrap().ticks.flip(&path);
        me.draw_files()
    });
    on!(Extra, on_unfold, |me, path| {
        let mut p = me.packing.lock().unwrap();
        if !p.open.remove(path.as_str()) {
            p.open.insert(path.into());
        }
        drop(p);
        me.scan_files()
    });
    on!(Extra, on_export_now, |me| me.export());
    on!(Extra, on_export_cancel, |me| if let Some(stop) = &me.packing.lock().unwrap().stop {
        stop.store(true, Relaxed)
    });
    on!(Extra, on_dropped, |me, path| me.dropped(Path::new(path.as_str())));
    on!(Welcome, on_chose, |me, step, n| me.answered(step, n));
    on!(Stats, on_show, |me, id| me.edit(&id, Some(3)));

    me.welcome(ui);
    let (a, b) = (me.clone(), me.clone());
    ui.on_change_art(move |id| a.choose_art(&id));
    ui.on_export_pack(move |id| b.start_export(&id));
}
