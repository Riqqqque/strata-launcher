//! How the player arranges their instances: folders, named sections and their own order.
//! Everything here only moves names around. No instance is ever touched, so every step can be undone.
use crate::store::{Res, Store, read_json, write_atomic};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Opens like a folder on disk and can hold anything, also other folders.
    Folder,
    /// A named heading on the page, with its own instances and folders under it.
    Section,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Only its heading is shown.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Library {
    pub groups: Vec<Group>,
    /// Where each thing is: its own id to the group it is in. Whatever isn't listed is at the top.
    pub parent: HashMap<String, String>,
    /// Everything in the player's order. New things aren't in it yet and come first.
    pub order: Vec<String>,
    #[serde(default)]
    pub sort: Sort,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Own,
    Name,
    Played,
    Newest,
}
impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Own, Sort::Played, Sort::Name, Sort::Newest];
}

/// What sorting needs to know about an instance.
#[derive(Clone, Default)]
pub struct Facts {
    pub id: String,
    pub name: String,
    pub played: u64,
    pub created: u64,
}

pub const MOST_NAME: usize = 40;

impl Library {
    pub fn load(store: &Store) -> Self {
        read_json(&store.home.join("library.json")).unwrap_or_default()
    }
    pub fn save(&self, store: &Store) -> Res<()> {
        write_atomic(&store.home.join("library.json"), &serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?)
    }

    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    /// "" is the top.
    pub fn parent_of(&self, id: &str) -> &str {
        self.parent.get(id).map(String::as_str).filter(|p| self.group(p).is_some()).unwrap_or("")
    }
    /// From the top down to the folder itself, for the path above the page.
    pub fn path(&self, folder: &str) -> Vec<Group> {
        let (mut all, mut at) = (vec![], folder.to_string());
        while let Some(g) = self.group(&at).filter(|_| all.len() < 64) {
            if g.kind == Kind::Folder {
                all.insert(0, g.clone());
            }
            at = self.parent_of(&at).into();
        }
        all
    }
    fn inside(&self, id: &str, group: &str) -> bool {
        let (mut at, mut steps) = (id.to_string(), 0);
        while !at.is_empty() && steps < 64 {
            if at == group {
                return true;
            }
            at = self.parent_of(&at).into();
            steps += 1;
        }
        false
    }

    pub fn add(&mut self, kind: Kind, name: &str, parent: &str) -> Res<String> {
        let name = clean(name)?;
        // A section sits on a page, never inside another section.
        let parent = if kind == Kind::Section { self.page(parent) } else { parent.to_string() };
        let id = (1..).map(|n| format!("group-{n}")).find(|id| self.group(id).is_none()).unwrap_or_default();
        self.groups.push(Group { id: id.clone(), name, kind, closed: false });
        self.set_parent(&id, &parent);
        self.order.retain(|o| *o != id);
        self.order.push(id.clone());
        Ok(id)
    }
    pub fn rename(&mut self, id: &str, name: &str) -> Res<()> {
        let name = clean(name)?;
        self.groups.iter_mut().filter(|g| g.id == id).for_each(|g| g.name = name.clone());
        Ok(())
    }
    /// Takes the group away and puts what was in it where the group was.
    pub fn dissolve(&mut self, id: &str) {
        let parent = self.parent_of(id).to_string();
        let kids: Vec<String> = self.order.iter().filter(|o| self.parent_of(o) == id).cloned().collect();
        let loose: Vec<String> = self.parent.iter().filter(|(_, p)| *p == id).map(|(k, _)| k.clone()).collect();
        let at = self.order.iter().position(|o| o == id).unwrap_or(0);
        self.order.retain(|o| o != id && !kids.contains(o));
        let at = at.min(self.order.len());
        self.order.splice(at..at, kids);
        for k in loose {
            // A section can't end up inside another section.
            let to = if self.group(&k).is_some_and(|g| g.kind == Kind::Section) {
                self.page(&parent)
            } else {
                parent.clone()
            };
            self.set_parent(&k, &to);
        }
        self.groups.retain(|g| g.id != id);
        self.parent.remove(id);
    }
    fn page(&self, id: &str) -> String {
        match self.group(id) {
            Some(g) if g.kind == Kind::Section => self.parent_of(id).into(),
            Some(_) => id.into(),
            None => String::new(),
        }
    }
    fn set_parent(&mut self, id: &str, parent: &str) {
        if parent.is_empty() {
            self.parent.remove(id);
        } else {
            self.parent.insert(id.into(), parent.into());
        }
    }

    /// Puts something into a group, in front of `before` or at the end. Returns whether anything changed.
    pub fn place(&mut self, id: &str, group: &str, before: Option<&str>, all: &[String]) -> bool {
        if before == Some(id) || self.inside(group, id) {
            return false; // A folder can't go into itself.
        }
        let was = self.clone();
        let section = self.group(id).is_some_and(|g| g.kind == Kind::Section);
        let group = if section { self.page(group) } else { group.to_string() };
        self.settle(all);
        self.set_parent(id, &group);
        self.order.retain(|o| o != id);
        let at = before.and_then(|b| self.order.iter().position(|o| o == b)).unwrap_or(self.order.len());
        self.order.insert(at, id.into());
        *self != was
    }
    /// Gives new things their place in the order, in front, the way they are shown.
    fn settle(&mut self, all: &[String]) {
        let known: HashSet<&String> = self.order.iter().collect();
        let new: Vec<String> = all.iter().filter(|a| !known.contains(a)).cloned().collect();
        self.order.splice(0..0, new);
    }
    /// Forgets instances that no longer exist.
    pub fn tidy(&mut self, exists: impl Fn(&str) -> bool) {
        let groups: HashSet<String> = self.groups.iter().map(|g| g.id.clone()).collect();
        let keep = |id: &String| groups.contains(id) || exists(id);
        self.order.retain(keep);
        self.parent.retain(|id, p| keep(id) && groups.contains(p));
    }

    /// The things in one group, in the order they are shown. Folders come first unless the order is the player's own.
    fn shown(&self, group: &str, all: &[Facts]) -> (Vec<String>, Vec<String>) {
        let place = |id: &str| self.order.iter().position(|o| o == id).map_or(-1, |p| p as i64);
        let mut folders: Vec<&Group> =
            self.groups.iter().filter(|g| g.kind == Kind::Folder && self.parent_of(&g.id) == group).collect();
        let mut items: Vec<&Facts> = all.iter().filter(|f| self.parent_of(&f.id) == group).collect();
        match self.sort {
            Sort::Own => {
                let mut both: Vec<&str> =
                    folders.iter().map(|g| g.id.as_str()).chain(items.iter().map(|f| f.id.as_str())).collect();
                both.sort_by_key(|id| place(id));
                return (both.into_iter().map(Into::into).collect(), vec![]);
            }
            Sort::Name => items.sort_by_key(|f| f.name.to_lowercase()),
            Sort::Played => items.sort_by_key(|f| std::cmp::Reverse((f.played, f.created))),
            Sort::Newest => items.sort_by_key(|f| std::cmp::Reverse(f.created)),
        }
        folders.sort_by_key(|g| g.name.to_lowercase());
        (folders.iter().map(|g| g.id.clone()).collect(), items.iter().map(|f| f.id.clone()).collect())
    }
    /// How many instances are in a folder, counting the folders inside it.
    pub fn count(&self, group: &str, all: &[Facts]) -> usize {
        all.iter().filter(|f| self.inside(&f.id, group)).count()
    }
    /// Every place something can be moved to, as its id and the path to show. Leaves out where it can't go.
    pub fn places(&self, id: &str) -> Vec<(String, String)> {
        let section = self.group(id).is_some_and(|g| g.kind == Kind::Section);
        let mut all = vec![(String::new(), "Instances".to_string())];
        for g in &self.groups {
            if self.inside(&g.id, id) || (section && g.kind == Kind::Section) {
                continue;
            }
            let (mut names, mut at) = (vec![g.name.clone()], self.parent_of(&g.id).to_string());
            while let Some(p) = self.group(&at).filter(|_| names.len() < 64) {
                names.insert(0, p.name.clone());
                at = self.parent_of(&at).into();
            }
            all.push((g.id.clone(), names.join("  /  ")));
        }
        all[1..].sort_by_key(|p| p.1.to_lowercase());
        all.retain(|p| p.0 != self.parent_of(id));
        all
    }
}

pub fn clean(name: &str) -> Res<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.chars().count() {
        0 => Err("Give it a name first.".into()),
        n if n > MOST_NAME => Err(format!("That name is too long. Keep it to {MOST_NAME} characters.")),
        _ => Ok(name),
    }
}

// The page

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    Item,
    Folder,
    Heading,
    New,
}

/// Something on the page and where it goes, in pixels.
#[derive(Clone, PartialEq, Debug)]
pub struct Tile {
    pub id: String,
    pub shape: Shape,
    pub group: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const GAP: f32 = 10.0;
const CARD: f32 = 194.0;
const FOLDER: f32 = 62.0;
const HEADING: f32 = 34.0;

pub struct Page {
    pub tiles: Vec<Tile>,
    pub height: f32,
}

/// Lays out one folder: its own things first, then each section with its things under a heading.
pub fn layout(lib: &Library, folder: &str, all: &[Facts], width: f32) -> Page {
    let across = ((width + GAP) / 222.0).floor().max(1.0) as usize;
    let w = (width - (across - 1) as f32 * GAP) / across as f32;
    let (mut tiles, mut y) = (vec![], 3.0f32);
    let mut lay = |group: &str, y: &mut f32, extra: bool| {
        let (a, b) = lib.shown(group, all);
        let ids: Vec<String> = a.into_iter().chain(b).collect();
        // Folders are low and cards are tall, so they get rows of their own.
        for shape in [Shape::Folder, Shape::Item] {
            let of = |id: &&String| (lib.group(id).is_some()) == (shape == Shape::Folder);
            let mut row: Vec<(String, Shape)> = ids.iter().filter(of).map(|id| (id.clone(), shape)).collect();
            if extra && shape == Shape::Item {
                row.push(("new".into(), Shape::New));
            }
            let h = if shape == Shape::Folder { FOLDER } else { CARD };
            let rows = row.len().div_ceil(across);
            for (i, (id, shape)) in row.into_iter().enumerate() {
                let (x, y) = ((i % across) as f32 * (w + GAP), *y + (i / across) as f32 * (h + GAP));
                tiles.push(Tile { id, shape, group: group.into(), x, y, w, h });
            }
            *y += rows as f32 * (h + GAP);
        }
    };
    let mut sections: Vec<&Group> =
        lib.groups.iter().filter(|g| g.kind == Kind::Section && lib.parent_of(&g.id) == folder).collect();
    sections.sort_by_key(|g| lib.order.iter().position(|o| *o == g.id));
    lay(folder, &mut y, true);
    let mut heads = vec![];
    for s in sections {
        y += 8.0;
        heads.push(Tile {
            id: s.id.clone(),
            shape: Shape::Heading,
            group: s.id.clone(),
            x: 0.0,
            y,
            w: width,
            h: HEADING,
        });
        y += HEADING + 6.0;
        if !s.closed {
            let before = y;
            lay(&s.id, &mut y, false);
            if y == before {
                y += 44.0; // Room to drop the first one, and for a hint.
            }
        }
    }
    tiles.extend(heads);
    Page { tiles, height: y + 8.0 }
}

/// What letting go at a point would do.
#[derive(Clone, PartialEq, Debug)]
pub enum Drop {
    Into(String),
    /// Into this group, in front of something or at its end.
    Before {
        group: String,
        before: Option<String>,
        x: f32,
        y: f32,
        h: f32,
    },
}

pub fn drop_at(lib: &Library, page: &Page, folder: &str, moved: &str, x: f32, y: f32) -> Option<Drop> {
    let kind = lib.group(moved).map(|g| g.kind);
    let hit = page.tiles.iter().find(|t| {
        x >= t.x - GAP / 2.0 && x < t.x + t.w + GAP / 2.0 && y >= t.y - GAP / 2.0 && y < t.y + t.h + GAP / 2.0
    });
    if kind == Some(Kind::Section) {
        // Sections only change places with each other.
        let next = page.tiles.iter().filter(|t| t.shape == Shape::Heading && t.y + t.h / 2.0 > y);
        let next = next.min_by(|a, b| a.y.total_cmp(&b.y));
        let end = next.map_or(page.height - 8.0, |t| t.y - 6.0);
        let before = next.map(|t| t.id.clone());
        return (before.as_deref() != Some(moved)).then(|| Drop::Before {
            group: folder.into(),
            before,
            x: 0.0,
            y: end,
            h: 0.0,
        });
    }
    let own = lib.sort == Sort::Own;
    let end_of = |group: &str| {
        // Behind the last thing of the same kind in that group.
        let shape = if kind.is_some() { Shape::Folder } else { Shape::Item };
        let last = page.tiles.iter().rfind(|t| t.group == group && t.shape == shape && t.id != moved);
        last.map_or((0.0, y, 0.0), |t| (t.x + t.w + GAP / 2.0, t.y, t.h))
    };
    match hit {
        Some(t) if t.id == moved => None,
        Some(t) if t.shape == Shape::Folder => {
            let part = (x - t.x) / t.w;
            // The middle opens the folder. Its edges only matter for putting folders in order.
            if kind.is_none() || !own || (0.22..0.78).contains(&part) {
                (!lib.inside(&t.id, moved)).then(|| Drop::Into(t.id.clone()))
            } else {
                Some(beside(page, t, part < 0.5))
            }
        }
        Some(t) if t.shape == Shape::Heading => Some(Drop::Into(t.id.clone())),
        Some(t) if t.shape == Shape::Item && own && kind.is_none() => Some(beside(page, t, x < t.x + t.w / 2.0)),
        Some(t) => {
            let (x, y, h) = end_of(&t.group);
            Some(Drop::Before { group: t.group.clone(), before: None, x, y, h })
        }
        None => {
            // Empty room belongs to the section above it.
            let above = page.tiles.iter().filter(|t| t.shape == Shape::Heading && t.y <= y);
            let group = above.max_by(|a, b| a.y.total_cmp(&b.y)).map_or(folder, |t| &t.id).to_string();
            if group != folder
                && !page.tiles.iter().any(|t| t.group == group && t.shape != Shape::Heading && t.id != moved)
            {
                return Some(Drop::Into(group));
            }
            let (x, y, h) = end_of(&group);
            Some(Drop::Before { group, before: None, x, y, h })
        }
    }
}

fn beside(page: &Page, t: &Tile, left: bool) -> Drop {
    let same: Vec<&Tile> = page.tiles.iter().filter(|o| o.group == t.group && o.shape == t.shape).collect();
    let at = same.iter().position(|o| o.id == t.id).unwrap_or(0);
    let before = if left { Some(t.id.clone()) } else { same.get(at + 1).map(|o| o.id.clone()) };
    let x = if left { t.x - GAP / 2.0 } else { t.x + t.w + GAP / 2.0 };
    Drop::Before { group: t.group.clone(), before, x, y: t.y, h: t.h }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(ids: &[&str]) -> Vec<Facts> {
        ids.iter()
            .enumerate()
            .map(|(i, id)| Facts {
                id: id.to_string(),
                name: id.to_uppercase(),
                played: i as u64,
                created: 100 - i as u64,
            })
            .collect()
    }
    fn ids(f: &[Facts]) -> Vec<String> {
        f.iter().map(|f| f.id.clone()).collect()
    }
    fn on_page(lib: &Library, folder: &str, f: &[Facts]) -> Vec<String> {
        layout(lib, folder, f, 900.0).tiles.into_iter().filter(|t| t.shape != Shape::New).map(|t| t.id).collect()
    }

    #[test]
    fn things_go_into_folders_and_come_back_out_in_place() {
        let (mut lib, f) = (Library::default(), facts(&["a", "b", "c", "d"]));
        let all = ids(&f);
        lib.place("a", "", Some("b"), &all);
        let folder = lib.add(Kind::Folder, " My  packs ", "").unwrap();
        assert_eq!(lib.group(&folder).unwrap().name, "My packs");
        assert!(lib.place("b", &folder, None, &all) && lib.place("c", &folder, None, &all));
        assert_eq!(on_page(&lib, "", &f), [folder.as_str(), "a", "d"]);
        assert_eq!(on_page(&lib, &folder, &f), ["b", "c"]);
        assert_eq!((lib.count(&folder, &f), lib.parent_of("b")), (2, folder.as_str()));
        lib.dissolve(&folder);
        let mut back = on_page(&lib, "", &f);
        back.sort();
        assert_eq!(back, ["a", "b", "c", "d"]);
        assert!(lib.groups.is_empty() && lib.parent.is_empty());
    }
    #[test]
    fn a_folder_never_ends_up_inside_itself() {
        let mut lib = Library::default();
        let a = lib.add(Kind::Folder, "A", "").unwrap();
        let b = lib.add(Kind::Folder, "B", &a).unwrap();
        assert!(!lib.place(&a, &b, None, &[]) && !lib.place(&a, &a, None, &[]));
        assert_eq!(lib.path(&b).iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(lib.places(&a), [], "nowhere else to go");
        assert_eq!(lib.places(&b), [("".to_string(), "Instances".to_string())]);
        // A damaged file with a circle in it must not hang.
        lib.parent.insert(a.clone(), b.clone());
        assert!(lib.path(&b).len() <= 64 && lib.count(&a, &facts(&["x"])) == 0);
    }
    #[test]
    fn sections_hold_things_and_never_each_other() {
        let (mut lib, f) = (Library::default(), facts(&["a", "b", "c"]));
        let s = lib.add(Kind::Section, "Testing", "").unwrap();
        let t = lib.add(Kind::Section, "Done", &s).unwrap();
        assert_eq!(lib.parent_of(&t), "");
        lib.place("b", &s, None, &ids(&f));
        let page = layout(&lib, "", &f, 900.0);
        let at = |id: &str| page.tiles.iter().find(|t| t.id == id).unwrap().clone();
        assert!(at("a").y < at(&s).y && at(&s).y < at("b").y && at("b").y < at(&t).y);
        assert_eq!(lib.parent_of(lib.parent_of("b")), "", "a section is part of the page it is on");
        lib.groups[0].closed = true;
        assert!(!on_page(&lib, "", &f).contains(&"b".to_string()));
        // Sections change places by dragging.
        let page = layout(&lib, "", &f, 900.0);
        let Some(Drop::Before { group, before, .. }) = drop_at(&lib, &page, "", &t, 50.0, 0.0) else { panic!() };
        assert_eq!((group.as_str(), before.as_deref()), ("", Some(s.as_str())));
    }
    #[test]
    fn letting_go_does_what_the_pointer_shows() {
        let (mut lib, f) = (Library::default(), facts(&["a", "b", "c"]));
        let folder = lib.add(Kind::Folder, "F", "").unwrap();
        let page = layout(&lib, "", &f, 900.0);
        let at = |id: &str| page.tiles.iter().find(|t| t.id == id).unwrap();
        let mid = |id: &str| (at(id).x + at(id).w / 2.0, at(id).y + at(id).h / 2.0);
        let (x, y) = mid(&folder);
        assert_eq!(drop_at(&lib, &page, "", "a", x, y), Some(Drop::Into(folder.clone())));
        assert_eq!(drop_at(&lib, &page, "", "a", mid("a").0, mid("a").1), None);
        let (x, y) = mid("c");
        let Some(Drop::Before { before, .. }) = drop_at(&lib, &page, "", "a", x - 20.0, y) else { panic!() };
        assert_eq!(before.as_deref(), Some("c"));
        let Some(Drop::Before { before, .. }) = drop_at(&lib, &page, "", "a", x + 20.0, y) else { panic!() };
        assert_eq!(before, None);
        assert!(lib.place("a", "", Some("c"), &ids(&f)));
        assert_eq!(on_page(&lib, "", &f)[1..], ["b", "a", "c"]);
        // Sorted by name, there is no order to change, only folders to drop into.
        lib.sort = Sort::Name;
        let page = layout(&lib, "", &f, 900.0);
        assert!(matches!(drop_at(&lib, &page, "", "a", x, y), Some(Drop::Before { before: None, .. })));
    }
    #[test]
    fn sorting_and_new_instances() {
        let (mut lib, f) = (Library::default(), facts(&["b", "a", "c"]));
        lib.place("c", "", Some("b"), &ids(&f));
        let mut more = facts(&["new"]);
        more.extend(f.clone());
        assert_eq!(on_page(&lib, "", &more)[0], "new", "something new is easy to find");
        for (sort, want) in
            [(Sort::Name, ["a", "b", "c"]), (Sort::Played, ["c", "a", "b"]), (Sort::Newest, ["b", "a", "c"])]
        {
            lib.sort = sort;
            assert_eq!(on_page(&lib, "", &f), want);
        }
        lib.tidy(|id| id == "a");
        assert_eq!(lib.order, ["a"]);
    }
    #[test]
    fn tiles_never_overlap_and_stay_on_the_page() {
        let (mut lib, f) = (Library::default(), facts(&["a", "b", "c", "d", "e", "f", "g"]));
        let folder = lib.add(Kind::Folder, "F", "").unwrap();
        let s = lib.add(Kind::Section, "S", "").unwrap();
        lib.add(Kind::Section, "Empty", "").unwrap();
        lib.place("a", &folder, None, &ids(&f));
        lib.place("b", &s, None, &ids(&f));
        for width in [200.0, 440.0, 860.0, 1900.0] {
            let page = layout(&lib, "", &f, width);
            for (i, a) in page.tiles.iter().enumerate() {
                assert!(a.x >= 0.0 && a.x + a.w <= width + 0.5 && a.y + a.h <= page.height, "{a:?}");
                for b in &page.tiles[i + 1..] {
                    let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                    assert!(apart, "{width}: {a:?} {b:?}");
                }
            }
        }
    }
}
