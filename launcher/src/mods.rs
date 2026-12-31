//! Mods in an instance, and finding new ones on Modrinth.
use crate::{
    curse,
    icons::{self, Pixels},
    net::{Job, Task, get_json, inside, post_json, sha1_file},
    store::{Instance, Loader, Res, Store, Tracked, read_json, write_atomic},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

const API: &str = "https://api.modrinth.com/v2";
pub const PAGE: usize = 30;

/// A mod file and whether it is switched on.
#[derive(Clone, Debug, PartialEq)]
pub struct Jar {
    pub file: String,
    pub on: bool,
}

/// What can be added to an instance, or found.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Mod,
    Resources,
    Shaders,
    Modpack,
}
impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Mod, Kind::Resources, Kind::Shaders, Kind::Modpack];
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Resources => "resourcepacks",
            Kind::Shaders => "shaderpacks",
            _ => "mods",
        }
    }
    fn modrinth(self) -> &'static str {
        match self {
            Kind::Mod => "mod",
            Kind::Resources => "resourcepack",
            Kind::Shaders => "shader",
            Kind::Modpack => "modpack",
        }
    }
}

fn folder(store: &Store, id: &str) -> PathBuf {
    store.game_dir(id).join("mods")
}
/// Where a tracked file is.
fn place(store: &Store, id: &str, t: &Tracked) -> PathBuf {
    store.game_dir(id).join(if t.folder.is_empty() { "mods" } else { &t.folder })
}
fn there(store: &Store, id: &str, t: &Tracked) -> bool {
    inside(&place(store, id, t), &t.file).is_ok_and(|p| p.exists() || p.with_added_extension("disabled").exists())
}

/// Resource packs or shaders in an instance, by file name.
pub fn packs(store: &Store, id: &str, kind: Kind) -> Vec<String> {
    let files = fs::read_dir(store.game_dir(id).join(kind.folder())).into_iter().flatten().flatten();
    let mut all: Vec<String> = files
        .filter(|e| e.path().is_dir() || e.path().extension().is_some_and(|x| x == "zip"))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    all.sort_by_key(|n| n.to_lowercase());
    all
}
pub fn remove_pack(store: &Store, id: &str, kind: Kind, file: &str) -> Res<()> {
    crate::win::recycle(&inside(&store.game_dir(id).join(kind.folder()), file)?)?;
    store.update(id, |i| i.mods.retain(|_, t| !(t.folder == kind.folder() && t.file == file))).map(|_| ())
}

pub fn jars(store: &Store, id: &str) -> Vec<Jar> {
    let files = fs::read_dir(folder(store, id)).into_iter().flatten().flatten();
    let mut all: Vec<_> = files
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|f| match f.strip_suffix(".disabled") {
            Some(n) if n.ends_with(".jar") => Some(Jar { file: n.into(), on: false }),
            None if f.ends_with(".jar") => Some(Jar { file: f, on: true }),
            _ => None,
        })
        .collect();
    all.sort_by_key(|m| m.file.to_lowercase());
    all
}

fn path(store: &Store, id: &str, jar: &Jar) -> Res<PathBuf> {
    let p = inside(&folder(store, id), &jar.file)?;
    Ok(if jar.on { p } else { p.with_added_extension("disabled") })
}

pub fn toggle(store: &Store, id: &str, file: &str, on: bool) -> Res<()> {
    let at = |on| path(store, id, &Jar { file: file.into(), on });
    let (from, to) = (at(!on)?, at(on)?);
    if to.exists() {
        return Err(format!("There are two copies of {file}. Open the folder and remove one."));
    }
    fs::rename(from, to).map_err(|e| format!("Couldn't change {file}. Close the game and try again. ({e})"))
}

/// Moves a mod to the Recycle Bin. Starter mods removed this way don't come back.
pub fn remove(store: &Store, id: &str, jar: &Jar) -> Res<()> {
    crate::win::recycle(&path(store, id, jar)?)?;
    store.update(id, |i| i.mods.retain(|_, t| !t.folder.is_empty() || t.file != jar.file)).map(|_| ())
}

/// A mod's own name and version, read from inside the file.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct About {
    pub id: String,
    pub text: String,
    /// Where its icon is inside the file.
    pub icon: String,
    pub name: String,
    pub version: String,
}

fn toml_value(text: &str, key: &str) -> Option<String> {
    let line = text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('='))?.trim();
    let quote = line.chars().next().filter(|c| "\"'".contains(*c))?;
    line[1..].split(quote).next().map(Into::into)
}

fn read_about(path: &Path) -> Option<About> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
    let mut read = |name: &str| {
        let mut text = String::new();
        zip.by_name(name).ok()?.take(1 << 20).read_to_string(&mut text).ok()?;
        Some(text)
    };
    let text = |v: &Value| v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    // One path, or one for each size.
    let icon = |v: &Value| match v.as_object() {
        Some(sizes) => {
            sizes.iter().max_by_key(|(k, _)| k.parse::<u32>().unwrap_or(0)).map_or(String::new(), |i| text(i.1))
        }
        None => text(v),
    };
    // Some mods put real line breaks inside these JSON strings, which JSON doesn't allow.
    let parse = |s: String| serde_json::from_str::<Value>(&s.replace(['\n', '\r', '\t'], " ")).ok();
    if let Some(v) = read("fabric.mod.json").and_then(parse) {
        let name = v["name"].as_str().or(v["id"].as_str())?.into();
        let (id, version, about) = (text(&v["id"]), text(&v["version"]), text(&v["description"]));
        return Some(About { id, name, version, text: about, icon: icon(&v["icon"]) });
    }
    if let Some(v) = read("quilt.mod.json").and_then(parse) {
        let (q, more) = (&v["quilt_loader"], &v["quilt_loader"]["metadata"]);
        let id = text(&q["id"]);
        let name = more["name"].as_str().unwrap_or(&id).to_string();
        let about = text(&more["description"]);
        return Some(About { id, name, version: text(&q["version"]), text: about, icon: icon(&more["icon"]) });
    }
    if let Some(t) = read("META-INF/neoforge.mods.toml").or_else(|| read("META-INF/mods.toml")) {
        let version = toml_value(&t, "version").unwrap_or_default();
        let mut jar = || toml_line(&read("META-INF/MANIFEST.MF")?, "Implementation-Version:");
        let version = if version.contains("${") { jar().unwrap_or_default() } else { version };
        let long = ["'''", "\"\"\""].iter().find_map(|q| t.split_once("description")?.1.split(q).nth(1));
        let about = long.map(String::from).or_else(|| toml_value(&t, "description")).unwrap_or_default();
        return Some(About {
            id: toml_value(&t, "modId").unwrap_or_default(),
            name: toml_value(&t, "displayName")?,
            version,
            text: about.split_whitespace().collect::<Vec<_>>().join(" "),
            icon: toml_value(&t, "logoFile").unwrap_or_default(),
        });
    }
    let v = read("mcmod.info").and_then(parse)?;
    let v = v.get(0).or(v["modList"].get(0))?;
    Some(About {
        id: text(&v["modid"]),
        name: v["name"].as_str()?.into(),
        version: text(&v["version"]),
        text: text(&v["description"]),
        icon: text(&v["logoFile"]),
    })
}

fn toml_line(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix(key)).map(|v| v.trim().into())
}

/// The names of all files inside a mod, including mods packed within it.
pub fn contents(store: &Store, id: &str, jar: &Jar) -> HashSet<String> {
    let mut all = HashSet::new();
    let Some(file) = path(store, id, jar).ok().and_then(|p| fs::File::open(p).ok()) else { return all };
    let Ok(mut zip) = zip::ZipArchive::new(file) else { return all };
    all.extend(zip.file_names().filter_map(|n| n.ok()).map(|n| n.to_string()));
    let inner: Vec<_> = all.iter().filter(|n| n.ends_with(".jar")).cloned().collect();
    for name in inner {
        let mut bytes = vec![];
        let Ok(entry) = zip.by_name(&name) else { continue };
        if entry.take(64 << 20).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if let Ok(z) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) {
            all.extend(z.file_names().filter_map(|n| n.ok()).map(|n| n.to_string()));
        }
    }
    all
}

/// Reads each file once per run.
pub fn about(store: &Store, id: &str, jar: &Jar) -> About {
    static SEEN: Mutex<Option<HashMap<(String, u64), About>>> = Mutex::new(None);
    let plain = || About { name: jar.file.trim_end_matches(".jar").into(), ..Default::default() };
    let Ok(path) = path(store, id, jar) else { return plain() };
    let key = (jar.file.clone(), fs::metadata(&path).map_or(0, |m| m.len()));
    if let Some(a) = SEEN.lock().unwrap().get_or_insert_default().get(&key) {
        return a.clone();
    }
    let a = read_about(&path).filter(|a| !a.name.trim().is_empty()).unwrap_or_else(plain);
    SEEN.lock().unwrap().get_or_insert_default().insert(key, a.clone());
    a
}

/// The icon a mod carries inside its own file.
pub fn own_icon(store: &Store, id: &str, jar: &Jar, about: &About) -> Option<Pixels> {
    let key = format!("{}!{}", jar.file, about.icon);
    icons::cached(&key).or_else(|| {
        let mut zip = zip::ZipArchive::new(fs::File::open(path(store, id, jar).ok()?).ok()?).ok()?;
        let mut bytes = vec![];
        let entry = zip.by_name(about.icon.trim_start_matches("./")).ok()?;
        entry.take(2 << 20).read_to_end(&mut bytes).ok()?;
        icons::keep(&key, &bytes)
    })
}

// Modrinth

/// What Modrinth says about a mod.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Info {
    pub title: String,
    pub text: String,
    pub icon: String,
}

static INFOS: Mutex<Option<HashMap<String, Info>>> = Mutex::new(None);

/// What is already known, by project id or short name.
pub fn info(store: &Store, project: &str) -> Option<Info> {
    let mut all = INFOS.lock().unwrap();
    all.get_or_insert_with(|| read_json(&store.home.join("cache/mods.json")).unwrap_or_default()).get(project).cloned()
}
/// Asks for the ones not known yet. Returns whether that brought anything new.
pub fn learn(store: &Store, projects: &[String]) -> bool {
    let (theirs, missing): (Vec<_>, Vec<_>) =
        projects.iter().filter(|p| info(store, p).is_none()).partition(|p| p.starts_with(curse::MARK));
    let mut news = false;
    let numbers: Vec<u64> = theirs.iter().filter_map(|p| p[curse::MARK.len()..].parse().ok()).collect();
    if !numbers.is_empty() && curse::ready(store) {
        let mut all = INFOS.lock().unwrap();
        for f in curse::titles(store, &numbers) {
            all.get_or_insert_default().insert(f.project, Info { title: f.title, text: f.text, icon: f.icon });
            news = true;
        }
    }
    for some in missing.chunks(100) {
        let Ok(found) = get_json(&format!("{API}/projects?ids={}", enc(&json!(some).to_string()))) else { break };
        let mut all = INFOS.lock().unwrap();
        let all = all.get_or_insert_default();
        for v in found.as_array().into_iter().flatten() {
            let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
            let info = Info { title: text("title"), text: text("description"), icon: text("icon_url") };
            all.insert(text("id"), info.clone());
            all.insert(text("slug"), info);
            news = true;
        }
        let _ = write_atomic(
            &store.home.join("cache/mods.json"),
            {
                let ours: HashMap<_, _> = all.iter().filter(|(k, _)| !k.starts_with(curse::MARK)).collect();
                json!(ours).to_string()
            }
            .as_bytes(),
        );
    }
    news
}

#[derive(Clone, Debug)]
pub struct Found {
    pub project: String,
    pub title: String,
    pub text: String,
    pub icon: String,
}

pub fn enc(s: &str) -> String {
    let one = |b: u8| match b {
        b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    };
    s.bytes().map(one).collect()
}

fn can_use_mods(loader: Loader) -> Res<&'static [&'static str]> {
    if loader.moddable() {
        Ok(loader.slugs())
    } else {
        Err("This instance has no mod loader, so it can't use mods.".into())
    }
}
fn fits(version: &str, loaders: &[&str]) -> String {
    format!("game_versions={}&loaders={}", enc(&json!([version]).to_string()), enc(&json!(loaders).to_string()))
}

/// Which of these mods have a version that fits, in the same order.
pub fn that_fit(version: &str, loader: Loader, slugs: &[&'static str]) -> Res<Vec<&'static str>> {
    if !loader.moddable() {
        return Ok(vec![]);
    }
    let fits = fits(version, loader.slugs());
    let ask = |slug: &str| get_json(&format!("{API}/project/{slug}/version?include_changelog=false&{fits}"));
    let found: Vec<_> = std::thread::scope(|s| {
        let asked: Vec<_> = slugs.iter().map(|slug| (*slug, s.spawn(|| ask(slug)))).collect();
        asked.into_iter().map(|(slug, t)| (slug, t.join().unwrap_or(Err("Couldn't look up mods.".into())))).collect()
    });
    let mut all = vec![];
    for (slug, versions) in found {
        if versions?.as_array().is_some_and(|v| !v.is_empty()) {
            all.push(slug);
        }
    }
    Ok(all)
}

/// One page of what fits, and how many there are in total. Without `inst`, everything counts.
pub fn search(
    store: &Store,
    inst: Option<&Instance>,
    kind: Kind,
    curseforge: bool,
    query: &str,
    offset: usize,
) -> Res<(Vec<Found>, usize)> {
    let mut facets = vec![json!([format!("project_type:{}", kind.modrinth())])];
    if let Some(i) = inst.filter(|_| kind != Kind::Modpack) {
        facets.push(json!([format!("versions:{}", i.version)]));
        if kind == Kind::Mod {
            facets.push(can_use_mods(i.loader)?.iter().map(|l| format!("categories:{l}")).collect());
            facets.push(json!(["client_side:required", "client_side:optional"]));
        }
    }
    if curseforge {
        let fit = inst.filter(|_| kind != Kind::Modpack).map(|i| (i.version.as_str(), i.loader));
        return curse::search(store, kind, fit, query, offset);
    }
    let (query, facets) = (enc(query.trim()), enc(&json!(facets).to_string()));
    let sort = if query.is_empty() { "downloads" } else { "relevance" };
    let v = get_json(&format!("{API}/search?limit={PAGE}&index={sort}&offset={offset}&query={query}&facets={facets}"))?;
    let text = |h: &Value, k: &str| h[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let hits = v["hits"].as_array().into_iter().flatten();
    let found = hits.map(|h| Found {
        project: text(h, "project_id"),
        title: text(h, "title"),
        text: text(h, "description"),
        icon: text(h, "icon_url"),
    });
    Ok((found.collect(), v["total_hits"].as_u64().unwrap_or(0) as usize))
}

/// One file to install, from either platform.
#[derive(Clone, Debug, Default)]
pub struct Pick {
    pub project: String,
    pub file: String,
    pub url: String,
    pub sha1: String,
    pub size: u64,
    /// Projects it can't do without.
    pub needs: Vec<String>,
}

/// Where the newest file that claims to fit doesn't work: project, Minecraft version, and the file that does.
const PINS: [(&str, &str, &str); 1] = [
    // MixinBooter 12 needs a newer ASM than Forge for 1.8.9 has, and ones before 11 don't start there.
    ("G1ckZuWK", "1.8.9", "mh9NHkIa"),
];

/// The best file of a project for an instance, or the newest one at all without `fit`. `None` when none fits.
pub fn best(store: &Store, project: &str, kind: Kind, fit: Option<(&str, Loader)>) -> Res<Option<Pick>> {
    if project.starts_with(curse::MARK) {
        return curse::best(store, project, kind, fit);
    }
    let all = versions(project, kind, fit)?;
    let Some(v) = all.iter().find(|v| v["version_type"] == "release").or(all.first()) else { return Ok(None) };
    read_pick(v, project).map(Some)
}
/// Everything Modrinth has of a project that fits, newest first.
fn versions(project: &str, kind: Kind, fit: Option<(&str, Loader)>) -> Res<Vec<Value>> {
    let query = match fit {
        Some((version, loader)) if kind == Kind::Mod => fits(version, can_use_mods(loader)?),
        Some((version, _)) => format!("game_versions={}", enc(&json!([version]).to_string())),
        None => String::new(),
    };
    if let Some((.., version)) = PINS.iter().find(|p| p.0 == project && fit.is_some_and(|f| f.0 == p.1)) {
        return Ok(vec![get_json(&format!("{API}/version/{version}"))?]);
    }
    let mut all = get_json(&format!("{API}/project/{}/version?include_changelog=false&{query}", enc(project)))?;
    Ok(all.as_array_mut().map(std::mem::take).unwrap_or_default())
}
fn read_pick(v: &Value, project: &str) -> Res<Pick> {
    let files = v["files"].as_array().map(Vec::as_slice).unwrap_or_default();
    let f = files.iter().find(|f| f["primary"] == true).or(files.first());
    let f = f.ok_or_else(|| format!("{} has no file to download.", title(project)))?;
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    if !text(&f["url"]).starts_with("https://cdn.modrinth.com/") {
        return Err(format!("{} points to an unexpected file, so it wasn't installed.", title(project)));
    }
    let needs = v["dependencies"].as_array().into_iter().flatten().filter(|d| d["dependency_type"] == "required");
    Ok(Pick {
        project: text(&v["project_id"]),
        file: text(&f["filename"]),
        url: text(&f["url"]),
        sha1: text(&f["hashes"]["sha1"]),
        size: f["size"].as_u64().unwrap_or(0),
        needs: needs.filter_map(|d| d["project_id"].as_str().map(Into::into)).collect(),
    })
}

// Updates

/// A newer file for something in an instance.
#[derive(Clone, Debug)]
pub struct Update {
    pub project: String,
    pub old: Tracked,
    pub pick: Pick,
}

/// The newer version worth offering. Someone on a beta hears about newer betas, everyone else only about releases.
fn newer(all: &[Value], old: &Tracked) -> Option<Value> {
    let same = |v: &Value| {
        let files = v["files"].as_array().into_iter().flatten();
        files.into_iter().any(|f| f["hashes"]["sha1"] == *old.sha1 || f["filename"] == *old.file)
    };
    let release = |v: &&Value| v["version_type"] == "release";
    match all.iter().position(same) {
        Some(at) if release(&&all[at]) => all[..at].iter().find(release).cloned(),
        Some(at) => all[..at].first().cloned(),
        None => all.iter().find(release).or(all.first()).cloned(),
    }
}
/// CurseForge numbers its files in order, and the number is part of the address.
fn file_number(url: &str) -> u64 {
    let mut parts = url.split("/files/").nth(1).unwrap_or("").split('/').map(|p| p.parse::<u64>().unwrap_or(0));
    parts.next().unwrap_or(0) * 1000 + parts.next().unwrap_or(0)
}
fn kind_of(t: &Tracked) -> Kind {
    [Kind::Resources, Kind::Shaders].into_iter().find(|k| k.folder() == t.folder).unwrap_or(Kind::Mod)
}

/// Looks for newer files of everything whose origin is known.
pub fn updates(store: &Store, id: &str) -> Res<Vec<Update>> {
    let inst = identify(store, id)?;
    let known: Vec<(&String, &Tracked)> = inst.mods.iter().collect();
    let fit = Some((inst.version.as_str(), inst.loader));
    let one = |project: &str, t: &Tracked| -> Res<Option<Pick>> {
        if project.starts_with(curse::MARK) {
            if !curse::ready(store) {
                return Ok(None);
            }
            let pick = curse::best(store, project, kind_of(t), fit)?;
            return Ok(pick.filter(|p| file_number(&p.url) > file_number(&t.url)));
        }
        newer(&versions(project, kind_of(t), fit)?, t).map(|v| read_pick(&v, project)).transpose()
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = Mutex::new((vec![], None));
    std::thread::scope(|s| {
        for _ in 0..known.len().min(8) {
            s.spawn(|| {
                while let Some((project, old)) = known.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let answer = one(project, old);
                    let mut found = found.lock().unwrap();
                    match answer {
                        Ok(Some(pick)) => {
                            found.0.push(Update { project: project.to_string(), old: (*old).clone(), pick })
                        }
                        Ok(None) => {}
                        Err(e) => found.1 = Some(e),
                    }
                }
            });
        }
    });
    match found.into_inner().unwrap() {
        (all, Some(e)) if all.is_empty() => Err(e),
        (mut all, _) => {
            all.sort_by(|a, b| a.old.file.cmp(&b.old.file));
            Ok(all)
        }
    }
}

/// Swaps in newer files. The mods as they were stay available to go back to.
pub fn update(store: &Store, task: &Task, id: &str, all: &[Update]) -> Res<()> {
    crate::setups::save(store, id, false)?;
    let mut jobs = vec![];
    for u in all {
        let right = if u.old.folder.is_empty() { ".jar" } else { ".zip" };
        if !u.pick.file.ends_with(right) || u.pick.file.contains(['/', '\\']) || u.pick.sha1.is_empty() {
            return Err(format!("{} isn't a file Strata can check and install.", u.pick.file));
        }
        let hold = store.tmp().join("updates").join(&u.pick.sha1);
        jobs.push(Job { url: u.pick.url.clone(), path: hold, sha1: Some(u.pick.sha1.clone()), size: u.pick.size });
    }
    // Everything is here and checked before the first file changes.
    task.download(&store.tmp(), "Getting updates", jobs)?;
    let mut needs = vec![];
    for u in all {
        let dir = place(store, id, &u.old);
        let (old, new) = (inside(&dir, &u.old.file)?, inside(&dir, &u.pick.file)?);
        let off = !old.exists() && old.with_added_extension("disabled").exists();
        let end = |p: PathBuf| if off { p.with_added_extension("disabled") } else { p };
        let hold = store.tmp().join("updates").join(&u.pick.sha1);
        fs::remove_file(end(old))
            .map_err(|e| format!("Couldn't replace {}. Close the game and try again. ({e})", u.old.file))?;
        fs::rename(&hold, end(new)).map_err(|e| format!("Couldn't save {}: {e}", u.pick.file))?;
        store.update(id, |i| {
            if let Some(t) = i.mods.get_mut(&u.project) {
                (t.file, t.url, t.sha1) = (u.pick.file.clone(), u.pick.url.clone(), u.pick.sha1.clone());
            }
        })?;
        needs.extend(u.pick.needs.iter().filter(|_| u.old.folder.is_empty()).cloned());
    }
    for project in needs {
        if !store.get(id)?.mods.contains_key(&project) {
            install(store, task, id, &project, true)?;
        }
    }
    Ok(())
}

/// Works out which Modrinth projects the player's own files are, so nothing gets installed twice.
pub fn identify(store: &Store, id: &str) -> Res<Instance> {
    let inst = store.get(id)?;
    let all = jars(store, id);
    let known: HashSet<&str> = inst.mods.values().filter(|t| t.folder.is_empty()).map(|t| t.file.as_str()).collect();
    let mut hashes = HashMap::new();
    for j in all.iter().filter(|j| !known.contains(j.file.as_str())) {
        hashes.extend(path(store, id, j).ok().and_then(|p| sha1_file(&p).ok()).map(|h| (h, j.file.clone())));
    }
    static UNKNOWN: Mutex<Vec<String>> = Mutex::new(vec![]);
    hashes.retain(|h, _| !UNKNOWN.lock().unwrap().contains(h));
    let gone = inst.mods.values().any(|t| !there(store, id, t));
    if hashes.is_empty() && !gone {
        return Ok(inst);
    }
    let ask = json!({ "algorithm": "sha1", "hashes": hashes.keys().collect::<Vec<_>>() });
    let found = if hashes.is_empty() {
        Value::Null
    } else {
        post_json(&format!("{API}/version_files"), &ask).unwrap_or_default()
    };
    store.update(id, |i| {
        i.mods.retain(|_, t| there(store, id, t));
        for (hash, file) in hashes {
            let project = found[&hash]["project_id"].as_str();
            if project.is_none() && found.is_object() {
                UNKNOWN.lock().unwrap().push(hash.clone());
            }
            if let Some(project) = project {
                i.mods.entry(project.into()).or_insert(Tracked {
                    file,
                    by_strata: false,
                    url: String::new(),
                    sha1: hash,
                    folder: String::new(),
                });
            }
        }
    })
}

/// Files made for several loaders also list what only the other loaders need.
fn foreign(project: &str, loader: Loader) -> bool {
    let Ok(v) = get_json(&format!("{API}/project/{}", enc(project))) else { return false };
    let theirs: Vec<&str> = v["loaders"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    !theirs.is_empty() && !theirs.iter().any(|l| loader.slugs().contains(l))
}

/// Installs a mod and what it needs. `Ok(false)` means it has no version for this instance.
pub fn install(store: &Store, task: &Task, id: &str, project: &str, by_strata: bool) -> Res<bool> {
    add(store, task, id, project, Kind::Mod, by_strata)
}
/// The same for resource packs and shaders, which need nothing else.
pub fn add(store: &Store, task: &Task, id: &str, project: &str, kind: Kind, by_strata: bool) -> Res<bool> {
    let inst = identify(store, id)?;
    if kind == Kind::Mod {
        can_use_mods(inst.loader)?;
    }
    let dir = store.game_dir(id).join(kind.folder());
    let (mut todo, mut seen, mut jobs, mut new) = (vec![(project.to_string(), true)], HashSet::new(), vec![], vec![]);
    let mut wake = vec![];
    while let Some((p, main)) = todo.pop() {
        task.check()?;
        if !seen.insert(p.clone()) {
            continue;
        }
        if let Some(t) = inst.mods.get(&p) {
            // Something the player asks for may need a mod they switched off.
            if !by_strata && t.folder.is_empty() {
                wake.push(t.file.clone());
            }
            continue;
        }
        let Some(pick) = best(store, &p, kind, Some((&inst.version, inst.loader)))? else {
            if main {
                return Ok(false);
            }
            if foreign(&p, inst.loader) {
                continue;
            }
            let name = info(store, &p).map_or_else(|| title(&p), |i| i.title);
            if by_strata {
                // One mod that lags behind shouldn't keep a preset from starting.
                crate::log::write(&format!("Left out {project}: it needs {name}, which doesn't fit"));
                return Ok(false);
            }
            return Err(format!("It needs {name}, which has no version for Minecraft {}.", inst.version));
        };
        if pick.project != p && (inst.mods.contains_key(&pick.project) || !seen.insert(pick.project.clone())) {
            continue;
        }
        let right = if kind == Kind::Mod { ".jar" } else { ".zip" };
        if !pick.file.ends_with(right) || pick.file.contains(['/', '\\']) || pick.sha1.is_empty() {
            return Err(format!("{} isn't a file Strata can check and install.", pick.file));
        }
        let source = json!({ "url": pick.url, "sha1": pick.sha1, "size": pick.size });
        jobs.push(Job::new(&source, inside(&dir, &pick.file)?)?);
        let folder = if kind == Kind::Mod { String::new() } else { kind.folder().into() };
        new.push((main, pick.project, Tracked { file: pick.file, by_strata, url: pick.url, sha1: pick.sha1, folder }));
        todo.extend(pick.needs.into_iter().filter(|_| kind == Kind::Mod).map(|n| (n, false)));
    }
    let before = if kind == Kind::Mod { jars(store, id) } else { vec![] };
    task.download(&store.tmp(), if by_strata { "Adding mods" } else { "Installing" }, jobs)?;
    // The same mod may already be there from the other platform. Two copies stop many games from starting.
    let ids: Vec<(Jar, String)> = before.into_iter().map(|j| (j.clone(), about(store, id, &j).id)).collect();
    let mut keep = vec![];
    for (main, project, t) in new {
        let jar = Jar { file: t.file.clone(), on: true };
        let own = if t.folder.is_empty() { about(store, id, &jar).id } else { String::new() };
        let twin = ids.iter().find(|(j, i)| !own.is_empty() && *i == own && j.file != t.file && j.on);
        match twin {
            Some((old, _)) if main => toggle(store, id, &old.file, false)?,
            Some(_) => {
                let _ = fs::remove_file(path(store, id, &jar)?); // Downloaded a moment ago, and not needed after all.
                continue;
            }
            None => {}
        }
        keep.push((project, t));
    }
    let off: Vec<_> = jars(store, id).into_iter().filter(|j| !j.on).map(|j| j.file).collect();
    for file in wake.iter().filter(|f| off.contains(f)) {
        toggle(store, id, file, true)?;
    }
    store.update(id, |i| i.mods.extend(keep))?;
    Ok(true)
}

fn title(project: &str) -> String {
    let v = get_json(&format!("{API}/project/{}", enc(project))).unwrap_or_default();
    v["title"].as_str().unwrap_or(project).into()
}

/// Mods Strata installed, to be checked against what Modrinth published.
pub fn known_files(store: &Store, id: &str) -> Res<Vec<Job>> {
    let inst = store.get(id)?;
    let all = jars(store, id);
    let mut jobs = vec![];
    for t in inst.mods.values().filter(|t| !t.url.is_empty()) {
        let on = Jar { file: t.file.clone(), on: true };
        let jar = if t.folder.is_empty() { all.iter().find(|j| j.file == t.file) } else { Some(&on) };
        if let Some(j) = jar.filter(|_| there(store, id, t) && !t.sha1.is_empty()) {
            let path = if t.folder.is_empty() { path(store, id, j)? } else { inside(&place(store, id, t), &t.file)? };
            jobs.push(Job { url: t.url.clone(), path, sha1: Some(t.sha1.clone()), size: 0 });
        }
    }
    Ok(jobs)
}

/// Adds the starter mods that haven't been dealt with yet. Ones without a matching version are skipped.
pub fn add_starters(store: &Store, task: &Task, id: &str) -> Res<()> {
    let inst = store.get(id)?;
    let wanted = store.pending(id, &inst);
    let total = wanted.len();
    for (i, slug) in wanted.into_iter().enumerate() {
        task.check()?;
        (task.report)("Adding mods", i as f32 / total as f32);
        if inst.loader.moddable() {
            install(store, task, id, &slug, true)?;
        }
        store.update(id, |i| i.starter.push(slug))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Loader;
    use std::io::Write;

    #[test]
    fn mods_switch_on_and_off() {
        let s = crate::store::tests::temp("mods");
        let d = folder(&s, "my-a");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.jar"), b"x").unwrap();
        fs::write(d.join("readme.txt"), b"x").unwrap();
        toggle(&s, "my-a", "a.jar", false).unwrap();
        assert_eq!(jars(&s, "my-a"), [Jar { file: "a.jar".into(), on: false }]);
        toggle(&s, "my-a", "a.jar", true).unwrap();
        assert!(jars(&s, "my-a")[0].on && toggle(&s, "my-a", "../a.jar", false).is_err());
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn only_really_newer_versions_are_offered() {
        let v = |n: &str, kind: &str| json!({ "version_number": n, "version_type": kind, "files": [{ "filename": n, "hashes": { "sha1": n } }] });
        let all = [v("5b", "beta"), v("4", "release"), v("3b", "beta"), v("2", "release")];
        let have = |n: &str| Tracked {
            file: n.into(),
            by_strata: false,
            url: String::new(),
            sha1: n.into(),
            folder: String::new(),
        };
        let offer = |n: &str| newer(&all, &have(n)).map(|v| v["version_number"].as_str().unwrap().to_string());
        assert_eq!(offer("2").as_deref(), Some("4"));
        assert_eq!(offer("4"), None, "a beta isn't pushed on someone with a release");
        assert_eq!(offer("3b").as_deref(), Some("5b"));
        assert_eq!(offer("5b"), None, "never an older one");
        assert_eq!(offer("unknown").as_deref(), Some("4"));
        assert!(
            file_number("https://edge.forgecdn.net/files/5012/34/a.jar")
                > file_number("https://edge.forgecdn.net/files/5011/999/a.jar")
        );
    }
    #[test]
    fn names_come_from_inside_the_file() {
        let s = crate::store::tests::temp("about");
        let id = s.create("A", "1.21.11", Loader::Fabric, &[]).unwrap();
        let d = folder(&s, &id);
        fs::create_dir_all(&d).unwrap();
        let make = |file: &str, entries: &[(&str, &str)]| {
            let mut z = zip::ZipWriter::new(fs::File::create(d.join(file)).unwrap());
            for (name, text) in entries {
                z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(text.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        };
        make(
            "f.jar",
            &[(
                "fabric.mod.json",
                "{\"icon\":{\"16\":\"s.png\",\"128\":\"b.png\"},\"id\":\"f\",\"name\":\"Fab\",\"version\":\"1.2\",\"description\":\"a\nb\"}",
            )],
        );
        make(
            "n.jar",
            &[
                (
                    "META-INF/neoforge.mods.toml",
                    "modId=\"n\"\nversion=\"${file.jarVersion}\"\ndisplayName = \"Neo\" #x",
                ),
                ("META-INF/MANIFEST.MF", "Implementation-Version: 3.4\r\n"),
            ],
        );
        make("o.jar", &[("mcmod.info", "[{\"modid\":\"o\",\"name\":\"Old\",\"version\":\"5\"}]")]);
        make(
            "q.jar",
            &[(
                "quilt.mod.json",
                "{\"quilt_loader\":{\"id\":\"q\",\"version\":\"6\",\"metadata\":{\"name\":\"Quilted\"}}}",
            )],
        );
        fs::write(d.join("broken.jar"), b"not a zip").unwrap();
        let f = about(&s, &id, &Jar { file: "f.jar".into(), on: true });
        assert_eq!((f.text.as_str(), f.icon.as_str()), ("a b", "b.png"));
        let names: Vec<_> = jars(&s, &id).iter().map(|j| about(&s, &id, j)).map(|a| (a.name, a.version)).collect();
        let want = [("broken", ""), ("Fab", "1.2"), ("Neo", "3.4"), ("Old", "5"), ("Quilted", "6")];
        assert_eq!(names, want.map(|(a, b)| (a.to_string(), b.to_string())));
        fs::remove_dir_all(&s.home).unwrap();
    }
}
