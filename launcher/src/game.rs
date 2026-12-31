//! Sets up the game, Java and loaders from their official sources, and starts it.
use crate::{
    auth, mods,
    net::{Job, Task, cached_json, get, get_json, inside},
    store::{Instance, Loader, Res, Settings, Store, read_json, write_atomic},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fmt::Display,
    fs,
    io::{self, Read},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const JAVA: &str =
    "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";
const NEOFORGE: &str = "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const FORGE: &str = "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";
/// Runs loader installers when the game itself uses an older Java, whose certificates have expired.
const INSTALLER_JAVA: &str = "java-runtime-gamma";
const NO_WINDOW: u32 = 0x0800_0000;
const ABOVE_NORMAL: u32 = 0x8000;
const FILE_SHARE_READ: u32 = 1;

fn list(v: &Value) -> std::slice::Iter<'_, Value> {
    v.as_array().map(Vec::as_slice).unwrap_or_default().iter()
}

/// Mojang's rules for 64-bit Windows 10 and later. `demo` is the only feature Strata sets.
fn allowed(rules: &Value, demo: bool) -> bool {
    if !rules.is_array() {
        return true;
    }
    let mut ok = false;
    for r in list(rules) {
        let os = &r["os"];
        let fits = os["name"].as_str().is_none_or(|n| n == "windows")
            && os["arch"].as_str().is_none_or(|a| a == "x86_64")
            && os["version"].as_str().is_none_or(|v| v.contains("10"))
            && os["versionRange"]["max"].is_null()
            && r["features"]
                .as_object()
                .is_none_or(|f| f.iter().all(|(k, v)| (k == "is_demo_user" && demo) == v.as_bool().unwrap_or(true)));
        if fits {
            ok = r["action"] == "allow";
        }
    }
    ok
}

/// `group:name:version[:classifier][@ext]` to its Maven path.
fn maven(name: &str) -> Res<String> {
    let (name, ext) = name.split_once('@').unwrap_or((name, "jar"));
    let p: Vec<_> = name.split(':').collect();
    if !(3..=4).contains(&p.len()) {
        return Err(format!("Unknown library name: {name}"));
    }
    let class = p.get(3).map(|c| format!("-{c}")).unwrap_or_default();
    Ok(format!("{}/{}/{}/{}-{}{class}.{ext}", p[0].replace('.', "/"), p[1], p[2], p[1], p[2]))
}

/// Old Forge's own jar comes out of its installer and can't be downloaded.
fn made_here(name: &str) -> bool {
    name.starts_with("net.minecraftforge:forge:")
}

/// Two versions of the same library must not both be on the class path.
fn library_key(name: &str) -> String {
    let parts: Vec<_> = name.split(':').enumerate().filter(|(i, _)| *i != 2).map(|(_, s)| s).collect();
    parts.join(":")
}

fn words(v: &Value, demo: bool, out: &mut Vec<String>) {
    for a in list(v) {
        let a = match a {
            Value::String(_) => a,
            _ if allowed(&a["rules"], demo) => &a["value"],
            _ => continue,
        };
        match a {
            Value::Array(l) => out.extend(l.iter().filter_map(|s| s.as_str().map(Into::into))),
            _ => out.extend(a.as_str().map(Into::into)),
        }
    }
}

fn manifest(store: &Store) -> Res<Value> {
    cached_json(MANIFEST, &store.home.join("cache/versions.json"))
}

/// Every release Strata can start, newest first.
pub fn versions(store: &Store) -> Res<Vec<String>> {
    let m = manifest(store)?;
    let ids = list(&m["versions"]).filter(|v| v["type"] == "release").filter_map(|v| v["id"].as_str());
    // Older ones keep their sounds and textures in another layout.
    Ok(ids.take_while(|v| *v != "1.7.9").map(Into::into).collect())
}

fn version_file(store: &Store, id: &str) -> Res<PathBuf> {
    inside(&store.home.join("versions"), &format!("{id}/{id}.json"))
}

fn vanilla(store: &Store, task: &Task, id: &str) -> Res<Value> {
    let path = version_file(store, id)?;
    if let Ok(v) = read_json(&path) {
        return Ok(v);
    }
    let _ = fs::remove_file(&path);
    let m = manifest(store)?;
    let entry = list(&m["versions"]).find(|v| v["id"] == id).ok_or(format!("Minecraft {id} doesn't exist."))?;
    task.download(&store.tmp(), "Getting Minecraft", vec![Job::new(entry, path.clone())?])?;
    read_json(&path)
}

/// Mojang's own Java build for a version. Returns the path to `javaw.exe`.
fn java(store: &Store, task: &Task, component: &str) -> Res<PathBuf> {
    let root = inside(&store.home.join("java"), component)?;
    let (exe, mark) = (root.join("bin/javaw.exe"), root.join(".complete"));
    if !task.deep && mark.is_file() && exe.is_file() {
        return Ok(exe);
    }
    task.say("Getting Java")?;
    let all = get_json(JAVA)?;
    let m = &all["windows-x64"][component][0]["manifest"];
    let wanted =
        Job::new(m, root.join(".files.json")).map_err(|_| format!("Mojang has no Java {component} for this PC."))?;
    let path = wanted.path.clone();
    task.download(&store.tmp(), "Getting Java", vec![wanted])?;
    let files: Value = read_json(&path)?;
    let mut jobs = vec![];
    for (rel, f) in files["files"].as_object().ok_or("The Java file list is damaged.")? {
        if f["type"] == "file" {
            jobs.push(Job::new(&f["downloads"]["raw"], inside(&root, rel)?)?);
        }
    }
    task.download(&store.tmp(), "Getting Java", jobs)?;
    write_atomic(&mark, b"")?;
    Ok(exe)
}

fn newest(all: &Value, prefix: &str) -> Option<String> {
    let all = || list(&all["versions"]).filter_map(Value::as_str).filter(|v| v.starts_with(prefix));
    all().rfind(|v| !v.contains('-')).or_else(|| all().next_back()).map(Into::into)
}

/// NeoForge drops the leading "1." from old versions: 1.21.11 is 21.11.x, 1.21 is 21.0.x and 26.3 is 26.3.0.x.
fn neoforge_prefix(mc: &str) -> String {
    let mut p: Vec<&str> = mc.strip_prefix("1.").unwrap_or(mc).split('.').collect();
    p.resize(if mc.starts_with("1.") { 2 } else { 3 }, "0");
    p.join(".") + "."
}

fn forge_build(promos: &Value, mc: &str) -> Option<String> {
    ["recommended", "latest"].iter().find_map(|k| promos["promos"][format!("{mc}-{k}")].as_str()).map(Into::into)
}

/// Fabric and its relatives share one kind of server: the address, and what it calls the loader.
fn meta(loader: Loader) -> Option<(&'static str, &'static str)> {
    Some(match loader {
        Loader::Fabric => ("https://meta.fabricmc.net/v2/versions", "loader"),
        Loader::Quilt => ("https://meta.quiltmc.org/v3/versions", "loader"),
        Loader::LegacyFabric => ("https://meta.legacyfabric.net/v2/versions", "loader"),
        Loader::Ornithe => ("https://meta.ornithemc.net/v3/versions", "fabric-loader"),
        _ => return None,
    })
}
/// For file names.
fn key(loader: Loader) -> String {
    loader.label().to_lowercase().replace(' ', "-")
}

/// The loaders that exist for a version, in the order of `Loader::ALL`.
pub fn loaders(store: &Store, mc: &str) -> Res<Vec<Loader>> {
    let fits = |l: Loader| -> Res<bool> {
        let get = |url: &str| cached_json(url, &store.home.join("cache").join(format!("{}.json", key(l))));
        Ok(match l {
            Loader::Vanilla => true,
            Loader::NeoForge => newest(&get(NEOFORGE)?, &neoforge_prefix(mc)).is_some(),
            Loader::Forge => forge_build(&get(FORGE)?, mc).is_some(),
            _ => {
                let known =
                    list(&get(&format!("{}/game", meta(l).ok_or("Unknown loader")?.0))?).any(|v| v["version"] == mc);
                // Quilt lists new versions before it can run them.
                known && (l != Loader::Quilt || profile(l, mc, &loader_version(mc, l)?).is_ok())
            }
        })
    };
    let found: Vec<_> = std::thread::scope(|s| {
        let asked: Vec<_> = Loader::ALL.iter().map(|l| (*l, s.spawn(|| fits(*l)))).collect();
        asked.into_iter().map(|(l, t)| (l, t.join().unwrap_or(Err("Couldn't look up loaders.".into())))).collect()
    });
    let mut all = vec![];
    for (l, fits) in found {
        match fits {
            Ok(true) => all.push(l),
            Ok(false) => {}
            // The small projects may be down without stopping everyone else.
            Err(e) if matches!(l, Loader::Quilt | Loader::LegacyFabric | Loader::Ornithe) => crate::log::write(&e),
            Err(e) => return Err(e),
        }
    }
    Ok(all)
}

/// The newest finished build in a list that may be in any order.
fn newest_build(all: &Value) -> Option<String> {
    let order = |v: &str| v.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    let names = || list(all).filter_map(|v| v["loader"]["version"].as_str());
    names().filter(|v| !v.contains('-')).max_by_key(|v| order(v)).or(names().next()).map(Into::into)
}

/// What Fabric and its relatives need to start, as their server describes it.
fn profile(loader: Loader, mc: &str, build: &str) -> Res<Vec<u8>> {
    let (host, name) = meta(loader).ok_or("Unknown loader")?;
    get(&format!("{host}/{name}/{mc}/{build}/profile/json")).map_err(|e| match e.contains("error 404") {
        true => format!("{} isn't ready for Minecraft {mc} yet. Pick another loader or version.", loader.label()),
        false => e,
    })
}

/// Picks a loader build once. The instance keeps it from then on.
pub fn loader_version(mc: &str, loader: Loader) -> Res<String> {
    let found = match loader {
        Loader::Vanilla => Some(String::new()),
        Loader::NeoForge => newest(&get_json(NEOFORGE)?, &neoforge_prefix(mc)),
        Loader::Forge => forge_build(&get_json(FORGE)?, mc),
        _ => {
            let (host, name) = meta(loader).ok_or("Unknown loader")?;
            newest_build(&get_json(&format!("{host}/{name}/{mc}"))?)
        }
    };
    found.ok_or_else(|| format!("{} isn't available for Minecraft {mc} yet.", loader.label()))
}

/// Forge repeated the game version at the end of its own for a while.
fn forge_name(mc: &str, build: &str) -> String {
    if ["1.7.10", "1.8.9", "1.9"].contains(&mc) { format!("{mc}-{build}-{mc}") } else { format!("{mc}-{build}") }
}

/// Makes sure the loader is installed and returns its version file.
fn loader(store: &Store, task: &Task, inst: &Instance) -> Res<Value> {
    let (mc, build) = (&inst.version, &inst.loader_version);
    let url = match inst.loader {
        Loader::Vanilla => return vanilla(store, task, mc),
        Loader::NeoForge => {
            format!(
                "https://maven.neoforged.net/releases/net/neoforged/neoforge/{build}/neoforge-{build}-installer.jar"
            )
        }
        Loader::Forge => {
            let v = forge_name(mc, build);
            format!("https://maven.minecraftforge.net/net/minecraftforge/forge/{v}/forge-{v}-installer.jar")
        }
        _ => {
            // Legacy Fabric and Ornithe call their versions the same as Fabric does.
            let file = match inst.loader {
                Loader::Fabric => format!("fabric-loader-{build}-{mc}"),
                l => format!("{}-{build}-{mc}", key(l)),
            };
            let path = version_file(store, &file)?;
            if read_json::<Value>(&path).is_err() {
                write_atomic(&path, &profile(inst.loader, mc, build)?)?;
            }
            return read_json(&path);
        }
    };
    let name = inst.loader.label();
    let id = format!("{}-{mc}-{build}", name.to_lowercase());
    let libs = store.home.join("libraries");
    // The installer builds files no server offers, so they are remembered and checked here.
    let record = inside(&store.home.join("loaders"), &format!("{id}.json"))?;
    if let Ok(r) = read_json::<Value>(&record) {
        let whole = list(&r["made"]).all(|f| {
            fs::metadata(libs.join(f[0].as_str().unwrap_or("?"))).is_ok_and(|m| Some(m.len()) == f[1].as_u64())
        });
        if whole && !task.deep {
            return Ok(r["version"].clone());
        }
    }

    let label = format!("Setting up {name}");
    let bad = |e: &dyn Display| format!("The {name} installer didn't work: {e}");
    let jar = inside(&store.tmp(), &format!("{id}-installer.jar"))?;
    task.say(&label)?;
    task.download(&store.tmp(), &label, vec![Job { url, path: jar.clone(), sha1: None, size: 0 }])?;
    let mut zip = open_zip(&jar)?;
    let mut profile = String::new();
    let entry = zip.by_name("install_profile.json").map_err(|e| bad(&e))?;
    entry.take(16 << 20).read_to_string(&mut profile).map_err(|e| bad(&e))?;
    let profile: Value = serde_json::from_str(&profile).map_err(|e| bad(&e))?;

    let mut made = vec![];
    let version: Value = if profile["versionInfo"].is_object() {
        // Old Forge: the version file is inside the profile and the Forge jar is inside the installer.
        let install = &profile["install"];
        let rel = maven(install["path"].as_str().unwrap_or(""))?;
        let mut bytes = vec![];
        let mut entry = zip.by_name(install["filePath"].as_str().unwrap_or("")).map_err(|e| bad(&e))?;
        entry.read_to_end(&mut bytes).map_err(|e| bad(&e))?;
        write_atomic(&inside(&libs, &rel)?, &bytes)?;
        made.push(rel);
        profile["versionInfo"].clone()
    } else {
        drop(zip);
        let base = vanilla(store, task, mc)?;
        let own = base["javaVersion"]["majorVersion"].as_u64().unwrap_or(8) >= 17;
        let component = base["javaVersion"]["component"].as_str().filter(|_| own).unwrap_or(INSTALLER_JAVA);
        let exe = java(store, task, component)?;
        let client = version_file(store, mc)?.with_extension("jar");
        task.download(&store.tmp(), "Getting Minecraft", vec![Job::new(&base["downloads"]["client"], client)?])?;
        task.say(&label)?;
        run_installer(store, task, &exe, &jar).map_err(|e| if e == crate::net::CANCELLED { e } else { bad(&e) })?;
        for side in profile["data"].as_object().into_iter().flat_map(|d| d.values()) {
            let coord = side["client"].as_str().and_then(|s| s.strip_prefix('[')?.strip_suffix(']'));
            made.extend(coord.map(maven).transpose()?);
        }
        let written = version_file(store, profile["version"].as_str().ok_or_else(|| bad(&"no version"))?)?;
        read_json(&written)?
    };
    for l in list(&version["libraries"]).filter(|l| l["downloads"]["artifact"]["url"] == "") {
        made.extend(l["downloads"]["artifact"]["path"].as_str().map(String::from));
    }
    let made: Vec<_> =
        made.iter().filter_map(|rel| Some(json!([rel, fs::metadata(inside(&libs, rel).ok()?).ok()?.len()]))).collect();
    write_atomic(&record, json!({ "version": version, "made": made }).to_string().as_bytes())?;
    let _ = fs::remove_file(&jar);
    Ok(version)
}

/// Runs the loader's own installer without a window, and stops it when asked to.
fn run_installer(store: &Store, task: &Task, exe: &Path, jar: &Path) -> Res<()> {
    let profiles = store.home.join("launcher_profiles.json");
    if !profiles.is_file() {
        write_atomic(&profiles, br#"{"profiles":{}}"#)?;
    }
    let log = store.home.join("cache/installer.log");
    fs::create_dir_all(store.home.join("cache")).map_err(|e| e.to_string())?;
    let out = fs::File::create(&log).map_err(|e| e.to_string())?;
    let mut child = command(&exe.with_file_name("java.exe"))
        .creation_flags(NO_WINDOW)
        .arg("-jar")
        .arg(jar)
        .arg("--installClient")
        .arg(&store.home)
        .current_dir(store.tmp())
        .stdin(Stdio::null())
        .stdout(out.try_clone().map_err(|e| e.to_string())?)
        .stderr(out)
        .spawn()
        .map_err(|e| e.to_string())?;
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let text = fs::read(&log).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no details").trim().to_string();
            if status.success() {
                return Ok(());
            }
            crate::log::write(&format!("The installer failed with {status}:\n{text}"));
            return Err(last);
        }
        if let Err(e) = task.check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Java reads extra options from these, and leftovers from other software break the game.
fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.env_remove("JAVA_TOOL_OPTIONS")
        .env_remove("_JAVA_OPTIONS")
        .env_remove("JDK_JAVA_OPTIONS")
        .env_remove("CLASSPATH");
    #[cfg(feature = "drive")]
    c.env("ALSOFT_DRIVERS", "null");
    c
}

pub fn open_zip(path: &Path) -> Res<zip::ZipArchive<fs::File>> {
    let bad = |e: &dyn Display| format!("Couldn't open {}: {e}", path.display());
    zip::ZipArchive::new(fs::File::open(path).map_err(|e| bad(&e))?).map_err(|e| bad(&e))
}

/// Old versions need their DLLs unpacked before they start.
fn unpack_natives(jars: &[PathBuf], to: &Path) -> Res<()> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for jar in jars {
        let bad = |e: &dyn Display| format!("Couldn't unpack {}: {e}", jar.display());
        let mut z = open_zip(jar)?;
        for i in 0..z.len() {
            let mut f = z.by_index(i).map_err(|e| bad(&e))?;
            let name = f.name().map_err(|e| bad(&e))?.into_owned();
            if !name.ends_with(".dll") {
                continue;
            }
            let to = inside(to, &name)?;
            if fs::metadata(&to).is_ok_and(|m| m.len() == f.size()) {
                continue;
            }
            let mut b = vec![];
            f.read_to_end(&mut b).map_err(|e| bad(&e))?;
            write_atomic(&to, &b)?;
        }
    }
    Ok(())
}

/// Memory for the game: the instance's own amount, then the launcher's, then what suits the PC and the mods.
pub fn memory(inst: &Instance, settings: &Settings, mods: usize) -> u32 {
    let auto = || {
        let want = match mods {
            0..=20 => 3072,
            21..=90 => 4096,
            _ => 6144,
        };
        want.min(crate::win::total_ram_mb() / 2).max(1024)
    };
    inst.memory_mb.or(Some(settings.memory_mb).filter(|m| *m != 0)).unwrap_or_else(auto)
}

pub const NEEDS_ACCOUNT: &str = "Joining a server needs a signed-in account.";

/// Everything needed to start the game.
pub struct Ready {
    exe: PathBuf,
    args: Vec<String>,
    dir: PathBuf,
    flags: u32,
    /// The login token among `args`, kept out of the log.
    secret: String,
}

pub fn log_path(store: &Store, id: &str) -> PathBuf {
    store.game_dir(id).join("logs/strata.log")
}

/// The running game keeps its log open, which also tells a restarted launcher that it is still going.
fn open_log(path: &Path, fresh: bool) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).create(true).truncate(fresh).share_mode(FILE_SHARE_READ).open(path)
}
pub fn is_running(store: &Store, id: &str) -> bool {
    let log = log_path(store, id);
    log.is_file() && open_log(&log, false).is_err_and(|e| e.raw_os_error() == Some(32))
}

/// The number a version gives its own files, from inside its jar. Old ones don't say.
fn data_version(jar: &Path) -> Option<u64> {
    let mut zip = open_zip(jar).ok()?;
    let v: Value = serde_json::from_reader(zip.by_name("version.json").ok()?).ok()?;
    v["world_version"].as_u64()
}

/// How a version is told to join a server right away.
fn joins(base: &Value, server: &str) -> Res<Vec<String>> {
    if base["arguments"]["game"].to_string().contains("quickPlayMultiplayer") {
        crate::servers::split(server)?;
        return Ok(vec!["--quickPlayMultiplayer".into(), server.trim().into()]);
    }
    // Before 1.20 it takes the address as it is, without looking for a note in the DNS.
    let (host, port) = crate::servers::target(server)?;
    Ok(vec!["--server".into(), host, "--port".into(), port.to_string()])
}

/// With `server`, the game joins that one as soon as it is open.
pub fn prepare(store: &Store, task: &Task, id: &str, server: Option<&str>) -> Res<Ready> {
    let settings = store.settings();
    task.say("Checking files")?;
    let mut inst = store.get(id)?;
    let build = match inst.loader_version.as_str() {
        "" => loader_version(&inst.version, inst.loader)?,
        v => v.into(),
    };
    inst = store.update(id, |i| i.loader_version = build)?;
    let base = vanilla(store, task, &inst.version)?;
    let exe = java(store, task, base["javaVersion"]["component"].as_str().unwrap_or("jre-legacy"))?;
    let child = loader(store, task, &inst)?;
    let vid = child["id"].as_str().ok_or("The version file has no name.")?.to_string();
    let lists = if inst.loader == Loader::Vanilla { vec![&base] } else { vec![&child, &base] };

    let (libs, tmp) = (store.home.join("libraries"), store.tmp());
    let (mut jobs, mut cp, mut natives, mut keys) = (vec![], vec![], vec![], HashSet::new());
    for l in lists.iter().flat_map(|v| list(&v["libraries"])) {
        if !allowed(&l["rules"], false) || l["clientreq"] == false {
            continue;
        }
        let name = l["name"].as_str().ok_or("A library has no name.")?;
        if let Some(class) = l["natives"]["windows"].as_str() {
            let d = &l["downloads"]["classifiers"][class.replace("${arch}", "64")];
            if let Some(rel) = d["path"].as_str() {
                let p = inside(&libs, rel)?;
                jobs.push(Job::new(d, p.clone())?);
                natives.push(p);
            }
        }
        let art = &l["downloads"]["artifact"];
        if l["natives"].is_object() && art.is_null() || !keys.insert(library_key(name)) {
            continue;
        }
        let rel = art["path"].as_str().map_or_else(|| maven(name), |p| Ok(p.into()))?;
        let path = inside(&libs, &rel)?;
        if !cp.contains(&path) {
            cp.push(path.clone());
        }
        if art["url"].as_str().is_some_and(|u| !u.is_empty()) {
            jobs.push(Job::new(art, path)?);
        } else if art.is_null() && !(path.is_file() && (made_here(name) || !(task.deep || l["size"].is_u64()))) {
            let host = l["url"].as_str().unwrap_or("https://libraries.minecraft.net/").replace("http://", "https://");
            let host = host.replace("files.minecraftforge.net/maven", "maven.minecraftforge.net");
            // Old Forge lists the checksum of the file first, then the one of its packed form.
            let sha1 = if l["sha1"].is_string() { &l["sha1"] } else { &l["checksums"][0] };
            let url =
                json!({ "url": format!("{}/{rel}", host.trim_end_matches('/')), "sha1": sha1, "size": l["size"] });
            jobs.push(Job::new(&url, path)?);
        }
    }
    let client = version_file(store, &inst.version)?.with_extension("jar");
    jobs.push(Job::new(&base["downloads"]["client"], client.clone())?);
    let log_cfg = &base["logging"]["client"];
    let mut log_arg = None;
    if log_cfg.is_object() {
        let p = inside(&store.home.join("assets/log_configs"), log_cfg["file"]["id"].as_str().unwrap_or(""))?;
        log_arg = Some(log_cfg["argument"].as_str().unwrap_or("").replace("${path}", &p.to_string_lossy()));
        jobs.push(Job::new(&log_cfg["file"], p)?);
    }
    task.download(&tmp, "Getting Minecraft", jobs)?;
    // Forge and NeoForge look for the game jar under their own version name.
    let jar = version_file(store, &vid)?.with_extension("jar");
    if jar != client && fs::metadata(&jar).ok().map(|m| m.len()) != fs::metadata(&client).ok().map(|m| m.len()) {
        let _ = fs::remove_file(&jar);
        fs::create_dir_all(jar.parent().unwrap())
            .and_then(|_| fs::hard_link(&client, &jar).or_else(|_| fs::copy(&client, &jar).map(|_| ())))
            .map_err(|e| format!("Couldn't prepare the game: {e}"))?;
    }
    cp.push(jar);

    let (assets, index) = (store.home.join("assets"), &base["assetIndex"]);
    let index_id = index["id"].as_str().unwrap_or("legacy");
    let index_path = inside(&assets.join("indexes"), &format!("{index_id}.json"))?;
    const LOOKS: &str = "Getting sounds and textures";
    task.download(&tmp, LOOKS, vec![Job::new(index, index_path.clone())?])?;
    let objects: Value = read_json(&index_path)?;
    let mut jobs = vec![];
    for o in objects["objects"].as_object().ok_or("The asset list is damaged.")?.values() {
        let h = o["hash"].as_str().filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let h = h.ok_or("The asset list is damaged.")?;
        let rel = format!("{}/{h}", &h[..2]);
        let url = format!("https://resources.download.minecraft.net/{rel}");
        let source = json!({ "url": url, "sha1": h, "size": o["size"] });
        jobs.push(Job::new(&source, assets.join("objects").join(rel))?);
    }
    task.download(&tmp, LOOKS, jobs)?;
    let native_dir = store.home.join("natives").join(&inst.version);
    unpack_natives(&natives, &native_dir)?;
    if task.deep {
        task.download(&tmp, "Getting mods", mods::known_files(store, id)?)?;
    }
    mods::add_starters(store, task, id)?;
    crate::defaults::write(store, id, &store.get(id)?)?;
    if !task.deep
        && let Err(e) = crate::controls::give(store, id, data_version(&client))
    {
        // The game is still worth starting with the settings it has.
        crate::log::write(&format!("{id}: the player's settings weren't put in: {e}"));
    }

    if server.is_some() {
        crate::controls::straight(store, id, data_version(&client))?;
    }

    let dir = store.game_dir(id);
    fs::create_dir_all(dir.join("logs")).map_err(|e| format!("Couldn't create the game folder: {e}"))?;
    if !task.deep && auth::needed(store) {
        return Err("Sign in first, then press Play again.".into());
    }
    // A build without its own app ID only runs Mojang's official demo.
    let account = if task.deep { None } else { auth::current(store, task)? };
    let demo = account.is_none();
    if demo && server.is_some() && !cfg!(feature = "drive") {
        return Err(NEEDS_ACCOUNT.into());
    }
    let account = account.unwrap_or_else(auth::Account::nobody);
    let (mut jvm, mut game) = (vec![], vec![]);
    if base["arguments"].is_object() {
        for v in lists.iter().rev() {
            let args = &v["arguments"];
            words(&args["default-user-jvm"], demo, &mut jvm);
            words(&args["jvm"], demo, &mut jvm);
            words(&args["game"], demo, &mut game);
        }
    } else {
        jvm.extend(["-Djava.library.path=${natives_directory}", "-cp", "${classpath}"].map(String::from));
        let old = child["minecraftArguments"].as_str().or(base["minecraftArguments"].as_str()).unwrap_or("");
        game.extend(old.split_whitespace().map(String::from));
        if demo {
            game.push("--demo".into());
        }
    }
    let java_major = base["javaVersion"]["majorVersion"].as_u64().unwrap_or(8);
    collector(settings.collector, java_major, &mut jvm);
    jvm.extend(log_arg);
    // Their error windows would keep the game half alive. Strata explains instead.
    match inst.loader {
        Loader::Quilt => jvm.push("-Dloader.noGui=true".into()),
        l if meta(l).is_some() => jvm.push("-Dfabric.noGui=true".into()),
        _ => {}
    }
    let mb = memory(&inst, &settings, mods::jars(store, id).len());
    // Mojang asks for 2 GB at once in new versions, which fails when the player allows less.
    jvm.extend([format!("-Xms{}M", mb.min(1024)), format!("-Xmx{mb}M")]);
    match settings.window {
        1 => game.extend(["--width", "1280", "--height", "720"].map(String::from)),
        2 => game.push("--fullscreen".into()),
        _ => {}
    }
    if let Some(server) = server {
        game.extend(joins(&base, server)?);
    }
    let main = child["mainClass"].as_str().ok_or("The version file doesn't say how to start.")?.to_string();
    let show = |p: &Path| p.to_string_lossy().replace('/', "\\");
    let fill = [
        ("${natives_directory}", show(&native_dir)),
        ("${launcher_name}", "Strata".into()),
        ("${launcher_version}", env!("CARGO_PKG_VERSION").into()),
        ("${classpath}", cp.iter().map(|p| show(p)).collect::<Vec<_>>().join(";")),
        ("${classpath_separator}", ";".into()),
        ("${library_directory}", show(&libs)),
        ("${auth_player_name}", account.name),
        ("${version_name}", vid),
        ("${game_directory}", show(&dir)),
        ("${assets_root}", show(&assets)),
        ("${assets_index_name}", index_id.into()),
        ("${auth_uuid}", account.uuid),
        ("${auth_access_token}", account.token.clone()),
        ("${clientid}", String::new()),
        ("${auth_xuid}", account.xuid),
        ("${user_type}", "msa".into()),
        ("${user_properties}", "{}".into()),
        ("${version_type}", "Strata".into()),
    ];
    let fill = |a: String| fill.iter().fold(a, |a, (k, v)| a.replace(k, v));
    let args = jvm.into_iter().chain([main]).chain(game).map(fill).collect();
    task.check()?;
    let secret = if demo { String::new() } else { account.token };
    Ok(Ready { exe, args, dir, secret, flags: NO_WINDOW | if settings.high_priority { ABOVE_NORMAL } else { 0 } })
}

/// 0 leaves Mojang's choice alone. Two collectors at once stop Java from starting, so the old one is taken out.
fn collector(choice: u8, java: u64, jvm: &mut Vec<String>) {
    if choice == 0 || (choice == 2 && java < 21) {
        return;
    }
    jvm.retain(|a| !(a.starts_with("-XX:+Use") && a.ends_with("GC")) && !a.starts_with("-XX:G1"));
    jvm.push(if choice == 1 { "-XX:+UseG1GC" } else { "-XX:+UseZGC" }.into());
    if choice == 2 && java < 24 {
        jvm.push("-XX:+ZGenerational".into());
    }
}

/// Test builds never make a sound: no sound device, and the volume at zero in case a version ignores that.
#[cfg(feature = "drive")]
fn mute(dir: &Path) -> io::Result<()> {
    let path = dir.join("options.txt");
    let old = fs::read_to_string(&path).unwrap_or_default();
    let keep = old.lines().filter(|l| !l.starts_with("soundCategory_"));
    let lines: Vec<_> = keep.chain(["soundCategory_master:0.0", "soundCategory_music:0.0"]).collect();
    fs::write(path, lines.join("\n") + "\n")
}

pub fn start(store: &Store, id: &str, r: &Ready) -> Res<Child> {
    let fail = |e: io::Error| format!("The game didn't start: {e}");
    if is_running(store, id) {
        return Err("It's already running.".into());
    }
    // The one before stays, for comparing a crash with a run that worked.
    let _ = fs::rename(log_path(store, id), log_path(store, id).with_file_name("strata-previous.log"));
    let shown = r.args.iter().map(|a| if !r.secret.is_empty() && a.contains(&r.secret) { "(hidden)" } else { a });
    crate::log::write(&format!("Starting {id}: {} {}", r.exe.display(), shown.collect::<Vec<_>>().join(" ")));
    #[cfg(feature = "drive")]
    mute(&r.dir).map_err(fail)?;
    if let Err(e) = crate::controls::seen(store, id) {
        crate::log::write(&format!("{id}: {e}"));
    }
    let log = open_log(&log_path(store, id), true).map_err(|e| match e.raw_os_error() {
        Some(32) => "It's already running.".into(),
        _ => fail(e),
    })?;
    command(&r.exe)
        .args(&r.args)
        .creation_flags(r.flags)
        .current_dir(&r.dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(fail)?)
        .stderr(log)
        .spawn()
        .map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_match_windows() {
        assert!(allowed(&Value::Null, true));
        assert!(!allowed(&json!([{"action":"allow","os":{"name":"osx"}}]), true));
        assert!(!allowed(&json!([{"action":"allow"},{"action":"disallow","os":{"name":"windows"}}]), true));
        assert!(!allowed(&json!([{"action":"allow","os":{"arch":"x86"}}]), true));
        assert!(!allowed(
            &json!([{"action":"allow","os":{"name":"windows","versionRange":{"max":"10.0.17134"}}}]),
            true
        ));
        assert!(allowed(
            &json!([{"action":"allow","os":{"name":"windows","versionRange":{"min":"10.0.17134"}}}]),
            true
        ));
        let demo = json!([{"action":"allow","features":{"is_demo_user":true}}]);
        assert!(allowed(&demo, true) && !allowed(&demo, false));
        assert!(!allowed(&json!([{"action":"allow","features":{"has_custom_resolution":true}}]), true));
    }
    #[test]
    fn every_version_is_told_about_a_server_in_its_own_way() {
        let new =
            json!({"arguments":{"game":[{"rules":[],"value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]}]}});
        assert_eq!(joins(&new, " play.example.com ").unwrap(), ["--quickPlayMultiplayer", "play.example.com"]);
        assert_eq!(joins(&json!({}), "10.0.0.1:99").unwrap(), ["--server", "10.0.0.1", "--port", "99"]);
        assert!(joins(&new, "--demo").is_err() && joins(&json!({}), "a b").is_err());
    }
    #[test]
    fn maven_names() {
        assert_eq!(maven("org.ow2.asm:asm:9.9").unwrap(), "org/ow2/asm/asm/9.9/asm-9.9.jar");
        assert_eq!(maven("a.b:c:1:natives-windows@zip").unwrap(), "a/b/c/1/c-1-natives-windows.zip");
        assert!(maven("nope").is_err());
        assert_eq!(library_key("a:b:1"), library_key("a:b:2"));
        assert_ne!(library_key("a:b:1:x"), library_key("a:b:1"));
    }
    #[test]
    fn neoforge_numbers() {
        assert_eq!(neoforge_prefix("1.21.11"), "21.11.");
        assert_eq!(neoforge_prefix("1.21"), "21.0.");
        assert_eq!(neoforge_prefix("26.3"), "26.3.0.");
        assert_eq!(neoforge_prefix("26.4.1"), "26.4.1.");
        let all = json!({"versions":["21.1.1","21.11.1","21.11.2","21.11.3-beta"]});
        assert_eq!(newest(&all, "21.11."), Some("21.11.2".into()));
    }
    #[test]
    fn the_newest_finished_build_wins_in_any_order() {
        let all = |v: &[&str]| json!(v.iter().map(|v| json!({"loader": {"version": v}})).collect::<Vec<_>>());
        assert_eq!(newest_build(&all(&["0.20.0-beta.9", "0.9.2", "0.30.2", "0.30.10"])), Some("0.30.10".into()));
        assert_eq!(newest_build(&all(&["1.0-beta.2", "1.0-beta.1"])), Some("1.0-beta.2".into()));
        assert_eq!(newest_build(&json!([])), None);
    }
    #[test]
    fn only_one_collector_is_ever_passed() {
        let mojang = || {
            ["-Xmx4G", "-XX:+UseZGC", "-XX:G1NewSizePercent=20", "-XX:+UseStringDeduplication"]
                .map(String::from)
                .to_vec()
        };
        let run = |choice, java| {
            let mut a = mojang();
            collector(choice, java, &mut a);
            a
        };
        assert_eq!(run(0, 25), mojang());
        assert_eq!(run(2, 8), mojang());
        assert_eq!(run(1, 25), ["-Xmx4G", "-XX:+UseStringDeduplication", "-XX:+UseG1GC"]);
        assert_eq!(run(2, 21).last().unwrap(), "-XX:+ZGenerational");
    }
    #[test]
    fn a_game_that_holds_its_log_counts_as_running() {
        let s = crate::store::tests::temp("running");
        assert!(!is_running(&s, "my-a"));
        fs::create_dir_all(s.game_dir("my-a").join("logs")).unwrap();
        let held = open_log(&log_path(&s, "my-a"), true).unwrap();
        assert!(is_running(&s, "my-a"));
        drop(held);
        assert!(!is_running(&s, "my-a"));
        fs::remove_dir_all(&s.home).unwrap();
    }
}
