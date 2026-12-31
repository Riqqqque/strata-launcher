//! Modpacks: reads and writes the formats of Modrinth, CurseForge and Prism, and Strata's own full copies.
use crate::{
    curse, game,
    mods::{self, Kind},
    net::{Job, Task, inside, post_json, sha1_hex},
    store::{Instance, Loader, Pack, Res, Store, Tracked},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// More than any real pack needs, and little enough that a bad file can't fill the drive.
const MOST_BYTES: u64 = 12 << 30;
const MOST_FILES: usize = 200_000;
/// The places Modrinth allows packs to download from.
const HOSTS: [&str; 4] = ["cdn.modrinth.com", "github.com", "raw.githubusercontent.com", "gitlab.com"];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Modrinth,
    CurseForge,
    Prism,
    Copy,
    List,
}
impl Format {
    pub const ALL: [Format; 5] = [Format::Modrinth, Format::CurseForge, Format::Prism, Format::Copy, Format::List];
    pub fn label(self) -> &'static str {
        ["Modrinth", "CurseForge", "Prism", "Full copy", "Mod list"][self as usize]
    }
    pub fn about(self) -> &'static str {
        match self {
            Format::Modrinth => {
                "An .mrpack for Modrinth and most launchers. Mods are downloaded from Modrinth, so it stays small."
            }
            Format::CurseForge => "A .zip for CurseForge and its app. Mods found there are linked, others go inside.",
            Format::Prism => "A .zip for Prism and MultiMC with every file inside.",
            Format::Copy => {
                "A .zip with every file inside, for a friend or as a backup. Strata opens it again as it was."
            }
            Format::List => "A text file with the name, version and link of every mod.",
        }
    }
    pub fn ending(self) -> &'static str {
        match self {
            Format::Modrinth => "mrpack",
            Format::List => "md",
            _ => "zip",
        }
    }
}

// Import

#[derive(Clone, Debug)]
struct Fetch {
    path: String,
    url: String,
    sha1: String,
    size: u64,
    project: Option<String>,
}

/// What a pack file says about itself, before anything is installed.
#[derive(Clone, Debug)]
pub struct Plan {
    pub format: Format,
    pub pack: Pack,
    pub version: String,
    pub loader: Loader,
    build: String,
    fetch: Vec<Fetch>,
    /// CurseForge's project and file numbers.
    curse: Vec<(u64, u64)>,
    /// Folders in the file whose content goes into the game folder, later ones on top.
    roots: Vec<String>,
    /// Which mods a full copy knew the origin of.
    tracked: Value,
    source: PathBuf,
    /// Files inside the pack itself.
    pub inside: usize,
}
impl Plan {
    /// Straight from another launcher's folder instead of a file.
    pub fn is_folder(&self) -> bool {
        self.source.is_dir()
    }
    pub fn downloads(&self) -> usize {
        self.fetch.len() + self.curse.len()
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Versions end up in addresses and file names.
fn plain(v: &str) -> Res<String> {
    let fine =
        v.len() < 60 && !v.contains("..") && v.bytes().all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b));
    if fine { Ok(v.into()) } else { Err("The pack asks for a version that doesn't exist.".into()) }
}
fn fabric_for(version: &str) -> Loader {
    let old = version.strip_prefix("1.").and_then(|v| v.split('.').next()?.parse::<u32>().ok()).is_some_and(|v| v < 14);
    if old { Loader::LegacyFabric } else { Loader::Fabric }
}

pub fn read(source: &Path) -> Res<Plan> {
    let mut zip = game::open_zip(source).map_err(|_| "That file isn't a modpack, or it is damaged.".to_string())?;
    let names: Vec<String> = zip.file_names().filter_map(|n| n.ok()).map(|n| n.replace('\\', "/")).collect();
    if names.len() > MOST_FILES {
        return Err("That pack has too many files.".into());
    }
    let mut entry = |name: &str| -> Res<Option<String>> {
        let Ok(f) = zip.by_name(name) else { return Ok(None) };
        let mut out = String::new();
        f.take(32 << 20).read_to_string(&mut out).map_err(|e| format!("The pack is damaged: {e}"))?;
        Ok(Some(out.trim_start_matches('\u{feff}').into()))
    };
    let parse = |t: String| serde_json::from_str::<Value>(&t).map_err(|e| format!("The pack is damaged: {e}"));
    // Some tools put everything into one more folder.
    let find = |file: &str| {
        let at = names.iter().filter(|n| n.rsplit('/').next() == Some(file) && n.matches('/').count() <= 1);
        at.min_by_key(|n| n.len()).map(|n| n[..n.len() - file.len()].to_string())
    };
    let mut plan = Plan {
        format: Format::Modrinth,
        pack: Pack::default(),
        version: String::new(),
        loader: Loader::Vanilla,
        build: String::new(),
        fetch: vec![],
        curse: vec![],
        roots: vec![],
        tracked: Value::Null,
        source: source.into(),
        inside: 0,
    };
    if let Some(t) = entry("modrinth.index.json")? {
        let v = parse(t)?;
        plan.pack = Pack {
            name: text(&v["name"]),
            version: text(&v["versionId"]),
            summary: text(&v["summary"]),
            author: String::new(),
        };
        let deps = &v["dependencies"];
        plan.version = plain(&text(&deps["minecraft"]))?;
        for (name, loader) in [
            ("fabric-loader", fabric_for(&plan.version)),
            ("quilt-loader", Loader::Quilt),
            ("neoforge", Loader::NeoForge),
            ("forge", Loader::Forge),
        ] {
            if deps[name].is_string() {
                (plan.loader, plan.build) = (loader, plain(&text(&deps[name]))?);
            }
        }
        for f in v["files"].as_array().into_iter().flatten().filter(|f| f["env"]["client"] != "unsupported") {
            let urls = f["downloads"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let allowed = |u: &&str| {
                u.strip_prefix("https://").and_then(|u| u.split('/').next()).is_some_and(|h| HOSTS.contains(&h))
            };
            let path = f["path"].as_str().unwrap_or("").replace('\\', "/");
            let url = urls
                .clone()
                .find(allowed)
                .ok_or(format!("{path} comes from a place packs may not use, so nothing was installed."))?;
            let project =
                url.strip_prefix("https://cdn.modrinth.com/data/").and_then(|u| u.split('/').next()).map(Into::into);
            let sha1 = f["hashes"]["sha1"]
                .as_str()
                .filter(|s| s.len() == 40)
                .ok_or(format!("{path} has no checksum, so nothing was installed."))?;
            inside(Path::new("x"), &path)?;
            plan.fetch.push(Fetch {
                path,
                url: url.into(),
                sha1: sha1.into(),
                size: f["fileSize"].as_u64().unwrap_or(0),
                project,
            });
        }
        plan.roots = vec!["overrides/".into(), "client-overrides/".into()];
    } else if let Some(base) = find("mmc-pack.json") {
        plan.format = Format::Prism;
        let v = parse(entry(&format!("{base}mmc-pack.json"))?.unwrap_or_default())?;
        let cfg = entry(&format!("{base}instance.cfg"))?.unwrap_or_default();
        prism(&mut plan, &v, &cfg)?;
        plan.roots = vec![format!("{base}minecraft/"), format!("{base}.minecraft/")];
    } else if let Some(t) = entry("strata.json")? {
        plan.format = Format::Copy;
        let v = parse(t)?;
        plan.pack = serde_json::from_value(v["pack"].clone()).unwrap_or_default();
        plan.version = plain(&text(&v["minecraft"]))?;
        plan.loader =
            serde_json::from_value(v["loader"].clone()).map_err(|_| "The pack uses a loader Strata doesn't know.")?;
        plan.build = plain(&text(&v["loader_version"]))?;
        plan.tracked = v["mods"].clone();
        plan.roots = vec!["minecraft/".into()];
    } else if let Some(t) = entry("manifest.json")? {
        plan.format = Format::CurseForge;
        let v = parse(t)?;
        if v["manifestType"] != "minecraftModpack" {
            return Err("That file isn't a modpack Strata knows.".into());
        }
        plan.pack = Pack {
            name: text(&v["name"]),
            version: text(&v["version"]),
            author: text(&v["author"]),
            summary: String::new(),
        };
        plan.version = plain(&text(&v["minecraft"]["version"]))?;
        let loaders = v["minecraft"]["modLoaders"].as_array().map(Vec::as_slice).unwrap_or_default();
        if let Some(l) = loaders.iter().find(|l| l["primary"] == true).or(loaders.first()) {
            let id = text(&l["id"]);
            let (name, build) = id.split_once('-').ok_or("The pack uses a loader Strata doesn't know.")?;
            plan.loader = match name {
                "forge" => Loader::Forge,
                "neoforge" => Loader::NeoForge,
                "fabric" => fabric_for(&plan.version),
                "quilt" => Loader::Quilt,
                _ => return Err("The pack uses a loader Strata doesn't know.".into()),
            };
            // Some packs repeat the Minecraft version in front.
            plan.build = plain(build.strip_prefix(&format!("{}-", plan.version)).unwrap_or(build))?;
        }
        let number = |v: &Value| v.as_u64();
        plan.curse = v["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| Some((number(&f["projectID"])?, number(&f["fileID"])?)))
            .collect();
        plan.roots = vec![format!("{}/", v["overrides"].as_str().unwrap_or("overrides").trim_matches('/'))];
    } else {
        return Err(
            "That file isn't a modpack Strata knows. It opens packs from Modrinth, CurseForge, Prism and Strata."
                .into(),
        );
    }
    if plan.version.is_empty() {
        return Err("The pack doesn't say which Minecraft version it needs.".into());
    }
    if plan.pack.name.is_empty() {
        plan.pack.name = source.file_stem().unwrap_or_default().to_string_lossy().into();
    }
    plan.inside = names.iter().filter(|n| !n.ends_with('/') && plan.roots.iter().any(|r| n.starts_with(r))).count();
    Ok(plan)
}

/// Reads what Prism writes about an instance.
fn prism(plan: &mut Plan, v: &Value, cfg: &str) -> Res<()> {
    for c in v["components"].as_array().into_iter().flatten() {
        let version = plain(c["version"].as_str().or(c["cachedVersion"].as_str()).unwrap_or(""))?;
        let loader = match c["uid"].as_str().unwrap_or("") {
            "net.minecraft" => {
                plan.version = version;
                continue;
            }
            "net.fabricmc.fabric-loader" => Loader::Fabric,
            "org.quiltmc.quilt-loader" => Loader::Quilt,
            "net.neoforged" => Loader::NeoForge,
            "net.minecraftforge" => Loader::Forge,
            _ => continue,
        };
        (plan.loader, plan.build) = (loader, version);
    }
    if plan.loader == Loader::Fabric {
        plan.loader = fabric_for(&plan.version);
    }
    plan.pack.name = cfg.lines().find_map(|l| l.strip_prefix("name=")).unwrap_or("").trim().into();
    Ok(())
}

/// Where Prism keeps its instances, if it is installed. Nothing else of it is ever read.
fn prism_home() -> Option<PathBuf> {
    #[cfg(any(test, feature = "drive"))]
    return std::env::var_os("STRATA_PRISM").map(PathBuf::from);
    #[cfg(not(any(test, feature = "drive")))]
    {
        let home = PathBuf::from(std::env::var_os("APPDATA")?).join("PrismLauncher");
        let settings = fs::read_to_string(home.join("prismlauncher.cfg")).unwrap_or_default();
        let dir =
            settings.lines().find_map(|l| l.strip_prefix("InstanceDir=")).unwrap_or("instances").trim().to_string();
        Some(home.join(dir))
    }
}
/// The names and folders of Prism's instances.
pub fn prism_instances() -> Vec<(String, PathBuf)> {
    let folders = prism_home().and_then(|h| fs::read_dir(h).ok()).into_iter().flatten().flatten().map(|e| e.path());
    let mut all: Vec<(String, PathBuf)> = folders
        .filter(|p| p.join("mmc-pack.json").is_file())
        .map(|p| {
            let cfg = fs::read_to_string(p.join("instance.cfg")).unwrap_or_default();
            let name = cfg.lines().find_map(|l| l.strip_prefix("name=")).map(|n| n.trim().to_string());
            let folder = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (name.filter(|n| !n.is_empty()).unwrap_or(folder), p)
        })
        .collect();
    all.sort_by_key(|a| a.0.to_lowercase());
    all
}
/// Plans a copy of an instance straight from Prism's folder, which stays as it is.
pub fn read_prism(dir: &Path) -> Res<Plan> {
    let v = crate::store::read_json(&dir.join("mmc-pack.json"))?;
    let cfg = fs::read_to_string(dir.join("instance.cfg")).unwrap_or_default();
    let root = ["minecraft", ".minecraft"].into_iter().find(|r| dir.join(r).is_dir()).unwrap_or("minecraft");
    let mut plan = Plan {
        format: Format::Prism,
        pack: Pack::default(),
        version: String::new(),
        loader: Loader::Vanilla,
        build: String::new(),
        fetch: vec![],
        curse: vec![],
        roots: vec![root.into()],
        tracked: Value::Null,
        source: dir.into(),
        inside: 0,
    };
    prism(&mut plan, &v, &cfg)?;
    if plan.version.is_empty() {
        return Err("Prism doesn't say which Minecraft version this instance needs.".into());
    }
    plan.inside = everything(&dir.join(root)).len();
    Ok(plan)
}
/// Every real file below a folder, as its path from there. Links are left alone.
fn everything(dir: &Path) -> Vec<PathBuf> {
    let (mut all, mut todo) = (vec![], vec![PathBuf::new()]);
    while let Some(folder) = todo.pop() {
        for e in fs::read_dir(dir.join(&folder)).into_iter().flatten().flatten() {
            let path = folder.join(e.file_name());
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    if !(folder.as_os_str().is_empty()
                        && ["logs", "crash-reports"].iter().any(|n| path.as_os_str() == *n))
                    {
                        todo.push(path);
                    }
                }
                Ok(t) if t.is_file() => all.push(path),
                _ => {}
            }
        }
    }
    all
}
fn copy_folder(task: &Task, from: &Path, to: &Path) -> Res<()> {
    let files = everything(from);
    for (i, f) in files.iter().enumerate() {
        task.check()?;
        (task.report)("Copying", i as f32 / files.len() as f32);
        let target = to.join(f);
        let copied = fs::create_dir_all(target.parent().unwrap_or(to)).and_then(|_| fs::copy(from.join(f), target));
        copied.map_err(|e| format!("Couldn't copy {}: {e}", f.display()))?;
    }
    Ok(())
}

/// Makes the instance a pack will be installed into.
pub fn begin(store: &Store, plan: &Plan, name: &str) -> Res<String> {
    let name: String = name.trim().chars().take(40).collect();
    let id = store.create(&name, &plan.version, plan.loader, &[])?;
    store.update(&id, |i| {
        i.loader_version = plan.build.clone();
        i.pack = plan.pack.clone();
    })?;
    Ok(id)
}

/// Fills it. Returns the CurseForge projects whose authors only allow downloads there.
pub fn fill(store: &Store, task: &Task, plan: &Plan, id: &str) -> Res<Vec<u64>> {
    let dir = store.game_dir(id);
    let (mut fetch, mut blocked) = (plan.fetch.clone(), vec![]);
    if !plan.curse.is_empty() {
        task.say("Looking up mods")?;
        let ids: Vec<u64> = plan.curse.iter().map(|c| c.1).collect();
        let kinds: HashMap<u64, Kind> =
            curse::kinds(store, &plan.curse.iter().map(|c| c.0).collect::<Vec<_>>())?.into_iter().collect();
        for p in curse::files(store, &ids)? {
            let project: u64 = p.project[curse::MARK.len()..].parse().unwrap_or(0);
            if p.url.is_empty() || p.sha1.is_empty() {
                blocked.push(project);
                continue;
            }
            let folder = kinds.get(&project).copied().unwrap_or(Kind::Mod).folder();
            fetch.push(Fetch {
                path: format!("{folder}/{}", p.file),
                url: p.url,
                sha1: p.sha1,
                size: p.size,
                project: Some(p.project),
            });
        }
    }
    let mut jobs = vec![];
    for f in &fetch {
        jobs.push(Job { url: f.url.clone(), path: inside(&dir, &f.path)?, sha1: Some(f.sha1.clone()), size: f.size });
    }
    task.download(&store.tmp(), "Getting mods", jobs)?;
    unpack(task, plan, &dir)?;
    let mut tracked: Vec<(String, Tracked)> = vec![];
    for f in fetch {
        let Some((folder, file)) = f.path.split_once('/').filter(|(_, file)| !file.contains('/')) else { continue };
        let folder = if folder == "mods" { String::new() } else { folder.into() };
        tracked.extend(
            f.project.map(|p| (p, Tracked { file: file.into(), by_strata: true, url: f.url, sha1: f.sha1, folder })),
        );
    }
    let known: HashMap<String, Tracked> = serde_json::from_value(plan.tracked.clone()).unwrap_or_default();
    store.update(id, |i| i.mods.extend(known.into_iter().chain(tracked)))?;
    Ok(blocked)
}

fn unpack(task: &Task, plan: &Plan, to: &Path) -> Res<()> {
    let bad = |e: &dyn std::fmt::Display| format!("The pack couldn't be unpacked: {e}");
    if plan.source.is_dir() {
        return plan.roots.iter().try_for_each(|r| copy_folder(task, &plan.source.join(r), to));
    }
    let mut zip = game::open_zip(&plan.source)?;
    let (count, mut total) = (zip.len(), 0u64);
    for root in &plan.roots {
        for i in 0..count {
            task.check()?;
            if i % 64 == 0 {
                (task.report)("Unpacking", i as f32 / count as f32);
            }
            let f = zip.by_index(i).map_err(|e| bad(&e))?;
            let name = f.name().map_err(|e| bad(&e))?.replace('\\', "/");
            let Some(rel) = name.strip_prefix(root.as_str()).filter(|r| !r.is_empty() && !r.ends_with('/')) else {
                continue;
            };
            let path = inside(to, rel)?;
            fs::create_dir_all(path.parent().unwrap_or(to)).map_err(|e| bad(&e))?;
            let mut out = fs::File::create(&path).map_err(|e| bad(&e))?;
            total += std::io::copy(&mut f.take(MOST_BYTES - total + 1), &mut out).map_err(|e| bad(&e))?;
            if total > MOST_BYTES {
                return Err("That pack is too big.".into());
            }
        }
    }
    Ok(())
}

// Choosing what goes into a pack

/// Which files are ticked. A folder's tick counts for everything in it that has none of its own.
#[derive(Clone, Default, Debug)]
pub struct Ticks(HashMap<String, bool>);

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub path: String,
    pub folder: bool,
    pub size: u64,
    /// 0 off, 1 on, 2 some of it
    pub state: u8,
}

impl Ticks {
    fn usual(top: &str) -> bool {
        const OUT: [&str; 16] = [
            "saves",
            "logs",
            "screenshots",
            "crash-reports",
            "downloads",
            "cache",
            ".cache",
            ".fabric",
            ".quilt",
            ".mixin.out",
            "backups",
            "servers.dat",
            "servers.dat_old",
            "usercache.json",
            "usernamecache.json",
            "replay_recordings",
        ];
        !OUT.contains(&top)
            && !top.starts_with("hs_err")
            && !top.ends_with(".log")
            && !top.starts_with("command_history")
    }
    pub fn on(&self, path: &str) -> bool {
        let mut at = path;
        loop {
            if let Some(on) = self.0.get(at) {
                return *on;
            }
            match at.rsplit_once('/') {
                Some((up, _)) => at = up,
                None => return Self::usual(at),
            }
        }
    }
    pub fn flip(&mut self, path: &str) {
        let on = !(self.state(path) == 1);
        let below = format!("{path}/");
        self.0.retain(|p, _| !p.starts_with(&below));
        self.0.insert(path.into(), on);
    }
    pub fn state(&self, path: &str) -> u8 {
        let (on, below) = (self.on(path), format!("{path}/"));
        if self.0.iter().any(|(p, o)| p.starts_with(&below) && *o != on) { 2 } else { on as u8 }
    }
    /// What is directly in a folder, folders first.
    pub fn lines(&self, game: &Path, folder: &str) -> Vec<Line> {
        let files = fs::read_dir(if folder.is_empty() { game.into() } else { game.join(folder) })
            .into_iter()
            .flatten()
            .flatten();
        let mut all: Vec<Line> = files
            .filter_map(|e| {
                let kind = e.file_type().ok().filter(|t| t.is_dir() || t.is_file())?;
                let name = e.file_name().into_string().ok()?;
                let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                let size = if kind.is_dir() { weigh(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) };
                Some(Line { state: self.state(&path), folder: kind.is_dir(), size, path })
            })
            .collect();
        all.retain(|l| !l.folder || l.size > 0);
        all.sort_by_key(|l| (!l.folder, l.path.to_lowercase()));
        all
    }
    /// Every ticked file, as its path from the game folder.
    pub fn files(&self, game: &Path) -> Vec<String> {
        let (mut all, mut todo) = (vec![], vec![String::new()]);
        while let Some(folder) = todo.pop() {
            for e in fs::read_dir(game.join(&folder)).into_iter().flatten().flatten() {
                let (Ok(kind), Ok(name)) = (e.file_type(), e.file_name().into_string()) else { continue };
                let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                if kind.is_dir() {
                    todo.push(path);
                } else if kind.is_file() && self.on(&path) {
                    all.push(path);
                }
            }
        }
        all.sort();
        all
    }
}
/// Bytes in a folder.
pub fn weigh(dir: &Path) -> u64 {
    let (mut sum, mut todo) = (0, vec![dir.to_path_buf()]);
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(e.path()),
                Ok(t) if t.is_file() => sum += e.metadata().map_or(0, |m| m.len()),
                _ => {}
            }
        }
    }
    sum
}
pub fn size(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e9 => format!("{:.1} GB", b / 1e9),
        b if b >= 1e6 => format!("{:.1} MB", b / 1e6),
        b if b >= 1e3 => format!("{:.0} KB", b / 1e3),
        b => format!("{b} bytes"),
    }
}

// Export

/// What came of an export.
pub struct Done {
    pub bytes: u64,
    /// Mods that had to go inside the pack because the platform doesn't have them.
    pub packed: Vec<String>,
}

const LINKED: [&str; 3] = ["mods/", "resourcepacks/", "shaderpacks/"];

pub fn export(
    store: &Store,
    task: &Task,
    id: &str,
    format: Format,
    pack: &Pack,
    ticks: &Ticks,
    out: &Path,
) -> Res<Done> {
    task.say("Getting everything ready")?;
    // A pack made before the first start still has its starter mods.
    mods::add_starters(store, task, id)?;
    let mut inst = mods::identify(store, id)?;
    if inst.loader != Loader::Vanilla && inst.loader_version.is_empty() {
        let build = game::loader_version(&inst.version, inst.loader)?;
        inst = store.update(id, |i| i.loader_version = build)?;
    }
    store.update(id, |i| i.pack = pack.clone())?;
    let dir = store.game_dir(id);
    let files = ticks.files(&dir);
    // Written beside the target first, so a failed export never replaces a good file.
    let tmp = out.with_added_extension("part");
    let result = write(store, task, id, &inst, format, pack, &dir, &files, &tmp).and_then(|packed| {
        fs::rename(&tmp, out).map_err(|e| format!("Couldn't save the pack: {e}"))?;
        Ok(Done { bytes: fs::metadata(out).map_or(0, |m| m.len()), packed })
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn write(
    store: &Store,
    task: &Task,
    id: &str,
    inst: &Instance,
    format: Format,
    pack: &Pack,
    dir: &Path,
    files: &[String],
    out: &Path,
) -> Res<Vec<String>> {
    let bad = |e: &dyn std::fmt::Display| format!("Couldn't save the pack: {e}");
    let read = |rel: &str| fs::read(dir.join(rel)).map_err(|e| format!("Couldn't read {rel}: {e}"));
    let json = |v: &Value| serde_json::to_vec_pretty(v).unwrap_or_default();
    if format == Format::List {
        fs::write(out, mod_list(store, id, inst, pack)).map_err(|e| bad(&e))?;
        return Ok(vec![]);
    }
    let linkable = |f: &&String| {
        LINKED.iter().any(|l| f.strip_prefix(l).is_some_and(|n| !n.contains('/')))
            && (f.ends_with(".jar") || f.ends_with(".zip"))
    };
    let candidates: Vec<&String> = files.iter().filter(linkable).collect();
    let (mut linked, mut head): (Vec<&String>, Vec<(&str, Vec<u8>)>) = (vec![], vec![]);
    let root = match format {
        Format::Modrinth => {
            let mut hashes = HashMap::new();
            for (i, f) in candidates.iter().enumerate() {
                task.check()?;
                (task.report)("Looking up mods", i as f32 / candidates.len() as f32);
                let bytes = read(f)?;
                hashes.insert(sha1_hex(&bytes), (*f, bytes.len(), format!("{:x}", Sha512::digest(&bytes))));
            }
            let ask = json!({ "algorithm": "sha1", "hashes": hashes.keys().collect::<Vec<_>>() });
            let found = if hashes.is_empty() {
                Value::Null
            } else {
                post_json("https://api.modrinth.com/v2/version_files", &ask)?
            };
            let mut list = vec![];
            for (sha1, (path, len, sha512)) in &hashes {
                let theirs = found[sha1]["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|f| f["hashes"]["sha1"] == *sha1.as_str());
                let Some(url) = theirs.and_then(|f| f["url"].as_str()) else { continue };
                linked.push(path);
                list.push(json!({
                    "path": path, "hashes": { "sha1": sha1, "sha512": sha512 }, "downloads": [url], "fileSize": len,
                    "env": { "client": "required", "server": if path.starts_with("mods/") { "optional" } else { "unsupported" } }
                }));
            }
            list.sort_by_key(|f| f["path"].as_str().unwrap_or("").to_lowercase());
            let mut deps = json!({ "minecraft": inst.version });
            let name = match inst.loader {
                Loader::Vanilla => "",
                Loader::Quilt => "quilt-loader",
                Loader::NeoForge => "neoforge",
                Loader::Forge => "forge",
                _ => "fabric-loader",
            };
            if !name.is_empty() {
                deps[name] = json!(inst.loader_version);
            }
            head.push((
                "modrinth.index.json",
                json(&json!({
                    "formatVersion": 1, "game": "minecraft", "versionId": pack.version, "name": pack.name,
                    "summary": pack.summary, "files": list, "dependencies": deps
                })),
            ));
            "overrides/"
        }
        Format::CurseForge => {
            let mut prints = HashMap::new();
            if curse::ready(store) {
                for (i, f) in candidates.iter().enumerate() {
                    task.check()?;
                    (task.report)("Looking up mods", i as f32 / candidates.len() as f32);
                    prints.insert(curse::fingerprint(&read(f)?), *f);
                }
            }
            let known = curse::recognize(store, &prints.keys().copied().collect::<Vec<_>>())?;
            linked.extend(known.iter().filter_map(|k| prints.get(&k.0)));
            let list: Vec<Value> =
                known.iter().map(|k| json!({ "projectID": k.1, "fileID": k.2, "required": true })).collect();
            let name = match inst.loader {
                Loader::Vanilla => None,
                Loader::Forge => Some("forge"),
                Loader::NeoForge => Some("neoforge"),
                Loader::Quilt => Some("quilt"),
                _ => Some("fabric"),
            };
            let loaders: Vec<Value> =
                name.iter().map(|n| json!({ "id": format!("{n}-{}", inst.loader_version), "primary": true })).collect();
            head.push(("manifest.json", json(&json!({
                "minecraft": { "version": inst.version, "modLoaders": loaders }, "manifestType": "minecraftModpack", "manifestVersion": 1,
                "name": pack.name, "version": pack.version, "author": pack.author, "files": list, "overrides": "overrides"
            }))));
            let titles = curse::titles(store, &known.iter().map(|k| k.1).collect::<Vec<_>>());
            let safe = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let rows: String = titles.iter().map(|t| format!("<li>{}</li>\r\n", safe(&t.title))).collect();
            head.push(("modlist.html", format!("<ul>\r\n{rows}</ul>\r\n").into_bytes()));
            "overrides/"
        }
        Format::Prism => {
            let mut parts = vec![json!({ "uid": "net.minecraft", "version": inst.version, "important": true })];
            let uid = match inst.loader {
                Loader::Vanilla => None,
                Loader::Forge => Some("net.minecraftforge"),
                Loader::NeoForge => Some("net.neoforged"),
                Loader::Quilt => Some("org.quiltmc.quilt-loader"),
                _ => Some("net.fabricmc.fabric-loader"),
            };
            parts.extend(uid.map(|uid| json!({ "uid": uid, "version": inst.loader_version })));
            head.push(("mmc-pack.json", json(&json!({ "formatVersion": 1, "components": parts }))));
            let line = |t: &str| t.replace(['\r', '\n'], " ");
            head.push((
                "instance.cfg",
                format!(
                    "[General]\nConfigVersion=1.2\nInstanceType=OneSix\nname={}\nnotes={}\n",
                    line(&pack.name),
                    line(&pack.summary)
                )
                .into_bytes(),
            ));
            ".minecraft/"
        }
        _ => {
            head.push(("strata.json", json(&json!({
                "format": 1, "pack": pack, "minecraft": inst.version, "loader": inst.loader, "loader_version": inst.loader_version, "mods": inst.mods
            }))));
            "minecraft/"
        }
    };
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(fs::File::create(out).map_err(|e| bad(&e))?));
    let small = zip::write::SimpleFileOptions::default();
    for (name, bytes) in head {
        zip.start_file(name, small).map_err(|e| bad(&e))?;
        zip.write_all(&bytes).map_err(|e| bad(&e))?;
    }
    let rest: Vec<&String> = files.iter().filter(|f| !linked.contains(f)).collect();
    for (i, f) in rest.iter().enumerate() {
        task.check()?;
        (task.report)("Packing", i as f32 / rest.len() as f32);
        let mut from = fs::File::open(dir.join(f)).map_err(|e| format!("Couldn't read {f}: {e}"))?;
        let big = from.metadata().map_or(0, |m| m.len()) > u32::MAX as u64;
        // Jars and pictures are packed already.
        let method = if [".jar", ".zip", ".png", ".ogg"].iter().any(|e| f.ends_with(e)) {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        zip.start_file(format!("{root}{f}"), small.large_file(big).compression_method(method)).map_err(|e| bad(&e))?;
        std::io::copy(&mut from, &mut zip).map_err(|e| bad(&e))?;
    }
    zip.finish().map_err(|e| bad(&e))?.flush().map_err(|e| bad(&e))?;
    let links = matches!(format, Format::Modrinth | Format::CurseForge);
    Ok(candidates
        .into_iter()
        .filter(|c| links && !linked.contains(c))
        .map(|c| c.rsplit('/').next().unwrap_or(c).to_string())
        .collect())
}

fn mod_list(store: &Store, id: &str, inst: &Instance, pack: &Pack) -> String {
    let mut out = format!(
        "# {}{}\n\n",
        pack.name,
        if pack.version.is_empty() { String::new() } else { format!(" {}", pack.version) }
    );
    if !pack.summary.is_empty() {
        out += &format!("{}\n\n", pack.summary);
    }
    out += &format!("Minecraft {}, {} {}\n\n", inst.version, inst.loader.label(), inst.loader_version);
    let safe = |t: &str| t.replace(['[', ']', '\n'], "");
    let mut rows: Vec<String> = vec![];
    for j in mods::jars(store, id).iter().filter(|j| j.on) {
        let a = mods::about(store, id, j);
        let project = inst.mods.iter().find(|(_, t)| t.folder.is_empty() && t.file == j.file).map(|(p, _)| p);
        rows.push(match project {
            Some(p) if p.starts_with(curse::MARK) => {
                format!("- [{}](https://www.curseforge.com/projects/{}) {}", safe(&a.name), &p[3..], a.version)
            }
            Some(p) => format!("- [{}](https://modrinth.com/mod/{p}) {}", safe(&a.name), a.version),
            None => format!("- {} {}", safe(&a.name), a.version),
        });
    }
    rows.sort_by_key(|r| r.to_lowercase());
    out + &rows.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn task() -> Task {
        Task { stop: Arc::default(), deep: false, report: Box::new(|_, _| {}) }
    }
    fn zip_of(path: &Path, files: &[(&str, &str)]) {
        let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (n, t) in files {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn every_kind_of_pack_is_recognized() {
        let s = crate::store::tests::temp("p-read");
        let f = s.home.join("a.zip");
        let mr = r#"{"name":"M","versionId":"2","dependencies":{"minecraft":"1.21.11","neoforge":"21.11.5"},"files":[{"path":"mods/a.jar","hashes":{"sha1":"0123456789012345678901234567890123456789"},"downloads":["https://cdn.modrinth.com/data/ABC/versions/1/a.jar"],"fileSize":3},{"path":"mods/s.jar","env":{"client":"unsupported"}}]}"#;
        zip_of(&f, &[("modrinth.index.json", mr), ("overrides/config/x", "1"), ("client-overrides/config/x", "2")]);
        let p = read(&f).unwrap();
        assert_eq!(
            (p.format, p.loader, p.build.as_str(), p.downloads(), p.inside),
            (Format::Modrinth, Loader::NeoForge, "21.11.5", 1, 2)
        );
        assert_eq!(p.fetch[0].project.as_deref(), Some("ABC"));
        let cf = r#"{"manifestType":"minecraftModpack","name":"C","minecraft":{"version":"1.12.2","modLoaders":[{"id":"forge-1.12.2-14.23.5.2859","primary":true}]},"files":[{"projectID":1,"fileID":2}],"overrides":"stuff"}"#;
        zip_of(&f, &[("manifest.json", cf), ("stuff/options.txt", "a")]);
        let p = read(&f).unwrap();
        assert_eq!(
            (p.loader, p.build.as_str(), p.curse.as_slice(), p.inside),
            (Loader::Forge, "14.23.5.2859", &[(1, 2)][..], 1)
        );
        let mmc = r#"{"components":[{"uid":"net.minecraft","version":"1.8.9"},{"uid":"net.fabricmc.fabric-loader","version":"0.20.1"}]}"#;
        zip_of(
            &f,
            &[
                ("My Pack/mmc-pack.json", mmc),
                ("My Pack/instance.cfg", "[General]\nname=Old one\n"),
                ("My Pack/.minecraft/mods/a.jar", "x"),
            ],
        );
        let p = read(&f).unwrap();
        assert_eq!(
            (p.format, p.loader, p.pack.name.as_str(), p.inside),
            (Format::Prism, Loader::LegacyFabric, "Old one", 1)
        );
        zip_of(&f, &[("hello.txt", "x")]);
        assert!(read(&f).unwrap_err().contains("isn't a modpack"));
        fs::write(&f, b"nope").unwrap();
        assert!(read(&f).is_err());
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn packs_that_try_something_are_refused() {
        let s = crate::store::tests::temp("p-bad");
        let f = s.home.join("a.mrpack");
        let index = |path: &str, url: &str| {
            format!(
                r#"{{"name":"M","dependencies":{{"minecraft":"1.21.11"}},"files":[{{"path":"{path}","hashes":{{"sha1":"0123456789012345678901234567890123456789"}},"downloads":["{url}"]}}]}}"#
            )
        };
        for (path, url) in [
            ("../../a.jar", "https://cdn.modrinth.com/a"),
            ("mods/a.jar", "https://evil.example/a"),
            ("C:/a.jar", "https://github.com/a"),
            ("mods/a.jar", "http://cdn.modrinth.com/a"),
        ] {
            zip_of(&f, &[("modrinth.index.json", &index(path, url))]);
            assert!(read(&f).is_err(), "{path} {url}");
        }
        zip_of(&f, &[("modrinth.index.json", r#"{"name":"M","dependencies":{"minecraft":"../x"}}"#)]);
        assert!(read(&f).is_err());
        zip_of(
            &f,
            &[
                ("modrinth.index.json", r#"{"name":"M","dependencies":{"minecraft":"1.21.11"}}"#),
                ("overrides/../../evil.txt", "x"),
            ],
        );
        let p = read(&f).unwrap();
        let id = begin(&s, &p, "M").unwrap();
        assert!(fill(&s, &task(), &p, &id).is_err() && !s.home.join("evil.txt").exists());
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn ticks_follow_their_folder_until_they_have_their_own() {
        let s = crate::store::tests::temp("p-ticks");
        for f in ["config/a.json", "config/b/c.json", "saves/w/level.dat", "options.txt", "logs/latest.log"] {
            fs::create_dir_all(s.home.join(f).parent().unwrap()).unwrap();
            fs::write(s.home.join(f), b"x").unwrap();
        }
        let mut t = Ticks::default();
        assert_eq!(t.files(&s.home), ["config/a.json", "config/b/c.json", "options.txt"]);
        t.flip("config/b");
        t.flip("saves");
        assert_eq!((t.state("config"), t.state("config/b"), t.state("saves/w")), (2, 0, 1));
        assert_eq!(t.files(&s.home), ["config/a.json", "options.txt", "saves/w/level.dat"]);
        t.flip("config");
        assert_eq!((t.state("config"), t.state("config/b")), (1, 1), "ticking a folder ticks all of it");
        let lines = t.lines(&s.home, "");
        assert!(lines[0].folder && lines.last().unwrap().path == "options.txt");
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn a_full_copy_and_a_prism_pack_open_again_as_they_were() {
        let s = crate::store::tests::temp("p-round");
        let id = s.create("Mine", "1.21.11", Loader::Fabric, &[]).unwrap();
        s.update(&id, |i| i.loader_version = "0.20.1".into()).unwrap();
        for f in ["config/a.json", "saves/w/level.dat", "options.txt"] {
            fs::create_dir_all(s.game_dir(&id).join(f).parent().unwrap()).unwrap();
            fs::write(s.game_dir(&id).join(f), f).unwrap();
        }
        let pack = Pack { name: "Mine & more".into(), version: "1.2".into(), author: "Me".into(), summary: "S".into() };
        for (format, name) in [(Format::Copy, "c.zip"), (Format::Prism, "p.zip")] {
            let out = s.home.join(name);
            export(&s, &task(), &id, format, &pack, &Ticks::default(), &out).unwrap();
            let p = read(&out).unwrap();
            assert_eq!(
                (p.format, p.pack.name.as_str(), p.loader, p.build.as_str(), p.inside),
                (format, "Mine & more", Loader::Fabric, "0.20.1", 2)
            );
            let new = begin(&s, &p, &p.pack.name).unwrap();
            assert!(fill(&s, &task(), &p, &new).unwrap().is_empty());
            assert_eq!(fs::read_to_string(s.game_dir(&new).join("config/a.json")).unwrap(), "config/a.json");
            assert!(!s.game_dir(&new).join("saves").exists() && !out.with_added_extension("part").exists());
        }
        assert_eq!(s.get(&id).unwrap().pack, pack);
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn prism_instances_are_copied_and_left_alone() {
        let s = crate::store::tests::temp("prism");
        let from = s.home.join("theirs/One");
        for (file, text) in [
            ("instance.cfg", "[General]\nname=My One\n"),
            (
                "mmc-pack.json",
                r#"{"components":[{"uid":"net.minecraft","version":"1.21.11"},{"uid":"net.fabricmc.fabric-loader","version":"0.18.4"}]}"#,
            ),
            (".minecraft/mods/a.jar", "a"),
            (".minecraft/saves/w/level.dat", "w"),
            (".minecraft/logs/latest.log", "l"),
        ] {
            fs::create_dir_all(from.join(file).parent().unwrap()).unwrap();
            fs::write(from.join(file), text).unwrap();
        }
        let plan = read_prism(&from).unwrap();
        assert_eq!(
            (plan.pack.name.as_str(), plan.version.as_str(), plan.loader, plan.inside),
            ("My One", "1.21.11", Loader::Fabric, 2)
        );
        let task = Task { stop: Default::default(), deep: false, report: Box::new(|_, _| {}) };
        let id = begin(&s, &plan, "Copied").unwrap();
        fill(&s, &task, &plan, &id).unwrap();
        let game = s.game_dir(&id);
        assert!(
            game.join("mods/a.jar").is_file()
                && game.join("saves/w/level.dat").is_file()
                && !game.join("logs").exists()
        );
        assert!(from.join(".minecraft/logs/latest.log").is_file());
        assert_eq!(s.get(&id).unwrap().loader_version, "0.18.4");
        fs::remove_dir_all(&s.home).unwrap();
    }
}
