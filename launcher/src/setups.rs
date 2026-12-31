//! The mods an instance had when it last worked, to go back to. The files are kept as hard links, so they take no
//! extra room until the instance itself has moved on.
use crate::{
    mods::{self, Jar},
    net::sha1_file,
    store::{Res, Store, Tracked, now, read_json, valid_id, write_atomic},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

const MOST: usize = 6;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Kept {
    pub file: String,
    pub on: bool,
    sha1: String,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Setup {
    pub time: u64,
    /// A game ran with it and ended well.
    pub worked: bool,
    pub loader_version: String,
    pub mods: Vec<Kept>,
    tracked: BTreeMap<String, Tracked>,
}

fn list(store: &Store, id: &str) -> PathBuf {
    store.dir(id).join("setups.json")
}
fn folder(store: &Store, id: &str) -> PathBuf {
    store.dir(id).join("kept")
}
fn link(from: &Path, to: &Path) -> Res<()> {
    let made = fs::create_dir_all(to.parent().unwrap_or(to)).and_then(|_| match fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        // Drives without hard links get a copy.
        Err(_) => fs::copy(from, to).map(|_| ()),
    });
    made.map_err(|e| format!("Couldn't keep {}: {e}", from.display()))
}

/// Newest first.
fn all(store: &Store, id: &str) -> Vec<Setup> {
    if valid_id(id) { read_json(&list(store, id)).unwrap_or_default() } else { vec![] }
}
fn look(store: &Store, id: &str) -> Res<Setup> {
    let inst = store.get(id)?;
    let dir = store.game_dir(id).join("mods");
    let mut kept = vec![];
    for j in mods::jars(store, id) {
        let path = dir.join(if j.on { j.file.clone() } else { format!("{}.disabled", j.file) });
        let sha1 = sha1_file(&path).map_err(|e| format!("Couldn't read {}: {e}", j.file))?;
        kept.push(Kept { file: j.file, on: j.on, sha1 });
    }
    kept.sort();
    let tracked = inst.mods.into_iter().filter(|(_, t)| t.folder.is_empty()).collect();
    Ok(Setup { time: now(), worked: false, loader_version: inst.loader_version, mods: kept, tracked })
}
/// Remembers the mods as they are now. The same ones again only count as newer.
pub fn save(store: &Store, id: &str, worked: bool) -> Res<()> {
    let mut new = look(store, id)?;
    new.worked = worked;
    let mut setups = all(store, id);
    if let Some(i) = setups.iter().position(|s| s.mods == new.mods && s.loader_version == new.loader_version) {
        new.worked |= setups.remove(i).worked;
    }
    let dir = store.game_dir(id).join("mods");
    for k in &new.mods {
        let to = folder(store, id).join(&k.sha1);
        if !to.exists() {
            link(&dir.join(if k.on { k.file.clone() } else { format!("{}.disabled", k.file) }), &to)?;
        }
    }
    setups.insert(0, new);
    // The last one that worked stays, however many came after it.
    while setups.len() > MOST {
        let first = setups.iter().position(|s| s.worked);
        let last = (1..setups.len()).rev().find(|i| Some(*i) != first).unwrap_or(setups.len() - 1);
        setups.remove(last);
    }
    write_atomic(&list(store, id), &serde_json::to_vec(&setups).map_err(|e| e.to_string())?)?;
    let needed: HashSet<&String> = setups.iter().flat_map(|s| &s.mods).map(|k| &k.sha1).collect();
    for e in fs::read_dir(folder(store, id)).into_iter().flatten().flatten() {
        // Only files this module made are in there, named after their checksum.
        if e.file_name().into_string().is_ok_and(|n| n.len() == 40 && !needed.contains(&n)) {
            let _ = fs::remove_file(e.path());
        }
    }
    Ok(())
}
/// The setups that differ from how things are now, newest first.
pub fn earlier(store: &Store, id: &str) -> Vec<Setup> {
    let Ok(now) = look(store, id) else { return vec![] };
    let differs = |s: &Setup| s.mods != now.mods || s.loader_version != now.loader_version;
    all(store, id).into_iter().filter(differs).collect()
}
/// The newest setup that worked, if the instance has changed since.
pub fn to_go_back(store: &Store, id: &str) -> Option<Setup> {
    let good = all(store, id).into_iter().find(|s| s.worked)?;
    earlier(store, id).into_iter().find(|s| s.worked).filter(|s| s.time == good.time)
}
/// Puts the mods of a setup back. How things were before is remembered as well.
pub fn restore(store: &Store, id: &str, setup: &Setup) -> Res<()> {
    let missing = setup.mods.iter().find(|k| !folder(store, id).join(&k.sha1).is_file());
    if let Some(k) = missing {
        return Err(format!("{} isn't kept anymore, so nothing was changed.", k.file));
    }
    let from: Vec<(PathBuf, &Kept)> = setup.mods.iter().map(|k| (folder(store, id).join(&k.sha1), k)).collect();
    // Held here, because saving may drop the oldest setup and with it these files.
    let hold = store.dir(id).join("restoring");
    let _ = fs::remove_dir_all(&hold);
    for (path, k) in &from {
        let to = hold.join(&k.sha1);
        if !to.exists() {
            link(path, &to)?;
        }
    }
    save(store, id, false)?;
    let dir = store.game_dir(id).join("mods");
    let busy = |e: std::io::Error| format!("Couldn't change the mods. Close the game and try again. ({e})");
    for Jar { file, on } in mods::jars(store, id) {
        fs::remove_file(dir.join(if on { file } else { format!("{file}.disabled") })).map_err(busy)?;
    }
    for (_, k) in &from {
        link(&hold.join(&k.sha1), &dir.join(if k.on { k.file.clone() } else { format!("{}.disabled", k.file) }))?;
    }
    let _ = fs::remove_dir_all(&hold);
    store.update(id, |i| {
        i.loader_version = setup.loader_version.clone();
        i.mods.retain(|_, t| !t.folder.is_empty());
        i.mods.extend(setup.tracked.clone());
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Loader, tests::temp};

    #[test]
    fn a_setup_that_worked_comes_back_whole() {
        let s = temp("setups");
        let id = s.create("A", "1.21.11", Loader::Fabric, &[]).unwrap();
        let dir = s.game_dir(&id).join("mods");
        fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, text: &str| fs::write(dir.join(name), text).unwrap();
        put("a.jar", "one");
        put("b.jar.disabled", "two");
        s.update(&id, |i| i.loader_version = "0.1".into()).unwrap();
        save(&s, &id, true).unwrap();
        assert!(to_go_back(&s, &id).is_none() && earlier(&s, &id).is_empty());

        fs::remove_file(dir.join("a.jar")).unwrap();
        put("a2.jar", "newer");
        s.update(&id, |i| i.loader_version = "0.2".into()).unwrap();
        for n in 0..10 {
            put("c.jar", &n.to_string());
            save(&s, &id, false).unwrap();
        }
        let setups = all(&s, &id);
        assert_eq!((setups.len(), setups.iter().filter(|s| s.worked).count()), (MOST, 1));
        let good = to_go_back(&s, &id).unwrap();
        restore(&s, &id, &good).unwrap();
        let jars = mods::jars(&s, &id);
        assert_eq!(jars, [Jar { file: "a.jar".into(), on: true }, Jar { file: "b.jar".into(), on: false }]);
        assert_eq!(fs::read_to_string(dir.join("a.jar")).unwrap(), "one");
        assert_eq!(s.get(&id).unwrap().loader_version, "0.1");
        // And forward again.
        let before = all(&s, &id).into_iter().find(|s| s.loader_version == "0.2").unwrap();
        restore(&s, &id, &before).unwrap();
        assert_eq!(fs::read_to_string(dir.join("c.jar")).unwrap(), "9");
        fs::remove_dir_all(&s.home).unwrap();
    }
}
