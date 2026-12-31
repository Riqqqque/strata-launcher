//! Finds out why a game stopped: what happened, which mod is likely behind it, and what to try.
use crate::{
    game,
    log::{clean, tail},
    mods::{self, Jar},
    store::Store,
};
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// A next step the launcher can take for the player.
#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    None,
    TurnOff {
        file: String,
        name: String,
    },
    MoreMemory,
    CheckFiles,
    TurnOn {
        file: String,
        name: String,
    },
    /// The mods from the last run that worked.
    GoBack,
    /// Look for this on Modrinth.
    FindMod(String),
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub what: String,
    pub advice: String,
    pub fix: Fix,
    /// The most useful file to open.
    pub file: PathBuf,
}

pub struct Ended {
    pub code: i32,
    pub pid: u32,
    pub since: SystemTime,
    /// The window had opened before it stopped.
    pub opened: bool,
}

fn fresh(path: &Path, since: SystemTime) -> bool {
    fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t >= since)
}

/// The crash report Minecraft or a loader wrote during this run.
fn newest_report(dir: &Path, since: SystemTime) -> Option<PathBuf> {
    let files = fs::read_dir(dir.join("crash-reports")).ok()?.flatten().map(|e| e.path());
    files
        .filter(|p| p.extension().is_some_and(|e| e == "txt") && fresh(p, since))
        .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
}

fn after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.split_once(key).map(|(_, rest)| rest)
}
fn line_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    after(text, key)?.lines().next().map(str::trim).filter(|l| !l.is_empty())
}
fn short(text: &str, most: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most { one } else { one.chars().take(most).collect::<String>() + "..." }
}

/// Class names and mixin owners in a stack trace, from the top.
fn frames(text: &str) -> Vec<(String, Option<String>)> {
    let lines = text.lines().filter_map(|l| l.trim().strip_prefix("at "));
    lines
        .take(400)
        .filter_map(|l| {
            let call = l.split('(').next()?;
            // Loaders put their own names in front: `knot//a.b.C.run` or `TRANSFORMER/mod@1.0/a.b.C.run`.
            let call = call.rsplit('/').next()?;
            let (class, method) = call.rsplit_once('.')?;
            // Code a mod adds to the game is named like `handler$abc000$modid$method`.
            let owner = method.split('$').nth(2).filter(|_| method.matches('$').count() >= 3).map(String::from);
            Some((class.split('$').next()?.replace('.', "/") + ".class", owner))
        })
        .collect()
}

/// Mods whose own code shows up in the stack trace, the closest to the crash first.
fn suspects(store: &Store, id: &str, text: &str) -> Vec<(Jar, String)> {
    let frames = frames(text);
    let known =
        ["java/", "javax/", "jdk/", "sun/", "net/minecraft/", "com/mojang/", "org/lwjgl/", "net/fabricmc/loader/"];
    let mut found: Vec<(usize, Jar, String)> = vec![];
    for jar in mods::jars(store, id).into_iter().filter(|j| j.on) {
        let about = mods::about(store, id, &jar);
        let names = mods::contents(store, id, &jar);
        let at = frames.iter().position(|(class, owner)| {
            owner.as_ref().is_some_and(|o| !about.id.is_empty() && *o == about.id)
                || (!known.iter().any(|k| class.starts_with(k)) && names.contains(class))
        });
        found.extend(at.map(|at| (at, jar, about.name)));
    }
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|(_, jar, name)| (jar, name)).collect()
}

fn by_id(store: &Store, id: &str, wanted: &str) -> Option<(Jar, String)> {
    let same = |a: &mods::About| a.id.eq_ignore_ascii_case(wanted) || a.name.eq_ignore_ascii_case(wanted);
    let on = mods::jars(store, id).into_iter().filter(|j| j.on);
    on.map(|j| (mods::about(store, id, &j), j)).find(|(a, _)| same(a)).map(|(a, j)| (j, a.name))
}

fn turn_off(found: Option<&(Jar, String)>) -> Fix {
    found.map_or(Fix::None, |(j, name)| Fix::TurnOff { file: j.file.clone(), name: name.clone() })
}

/// `None` when the game was simply closed.
pub fn examine(store: &Store, id: &str, end: &Ended) -> Option<Finding> {
    let dir = store.game_dir(id);
    let report = newest_report(&dir, end.since);
    let native = Some(dir.join(format!("hs_err_pid{}.log", end.pid))).filter(|p| p.is_file());
    let latest = Some(dir.join("logs/latest.log")).filter(|p| fresh(p, end.since));
    let raw = game::log_path(store, id);
    let log = latest.as_deref().map(|p| tail(p, 1 << 20)).unwrap_or_default();
    let out = tail(&raw, 1 << 20);
    let crash = report.as_deref().map(|p| tail(p, 1 << 20)).unwrap_or_default();
    let java = native.as_deref().map(|p| tail(p, 1 << 20)).unwrap_or_default();

    let closed = log.contains("Stopping!") && report.is_none() && native.is_none();
    if (end.code == 0 && end.opened) || closed {
        return None;
    }
    let all = [crash.as_str(), java.as_str(), log.as_str(), out.as_str()];
    let has = |key: &str| all.iter().any(|t| t.contains(key));
    let find = |key: &str| all.iter().find_map(|t| line_after(t, key));
    let file = report.or(native).or(latest).unwrap_or(raw);
    let say = |what: &str, advice: &str, fix: Fix| {
        Some(Finding { what: what.into(), advice: advice.into(), fix, file: file.clone() })
    };

    if has("Could not reserve enough space") || has("insufficient memory for the Java Runtime") {
        let advice = "Close other apps, or lower the memory this game may use in its Options.";
        return say("Your PC didn't have enough free memory to start it.", advice, Fix::None);
    }
    if has("java.lang.OutOfMemoryError") {
        let advice = "Giving it 2 GB more usually helps. If it comes back, a mod may be using too much.";
        return say("The game ran out of memory.", advice, Fix::MoreMemory);
    }
    // Fabric lists every problem on its own line.
    let quilt = after(&crash, "Quilt Loader: Failed to load").and_then(|t| t.split("-- Plugin State").next());
    if let Some(list) = quilt
        .or_else(|| all.iter().find_map(|t| after(t, "ncompatible mods found!").or(after(t, "mods are incompatible"))))
    {
        let lines = list.lines().map(|l| l.trim().trim_start_matches("- ").trim());
        let telling = |l: &&str| {
            (quilt.is_some() || l.starts_with("Mod '"))
                && ["requires", "incompatible", "breaks", "conflicts"].iter().any(|w| l.contains(w))
        };
        let problems: Vec<_> = lines.take(60).filter(telling).collect();
        let first = problems.first().copied().unwrap_or("Some mods don't fit together.");
        // Fabric writes `Mod 'Name' (id) 1.0 requires`, Quilt writes `Name requires`.
        let words = [" requires ", " breaks ", " is incompatible ", " conflicts "];
        let plain = words.iter().find_map(|w| first.split_once(w)).map_or("", |(name, _)| name);
        let name = after(first, "Mod '").and_then(|r| r.split('\'').next()).unwrap_or(plain);
        let mut what = short(first, 220);
        if problems.len() > 1 {
            let _ = write!(what, " There are {} problems like this in total.", problems.len());
        }
        let found = by_id(store, id, name);
        // `... requires any version of fabric-api, which is missing!`
        let missing = first.split_once(", which is missing").and_then(|(l, _)| l.rsplit(' ').next());
        let Some(missing) = missing else {
            return say(&what, "Turn this mod off, or replace it with a version that fits.", turn_off(found.as_ref()));
        };
        let off = mods::jars(store, id).into_iter().filter(|j| !j.on).map(|j| (mods::about(store, id, &j), j));
        return match off.into_iter().find(|(a, _)| a.id == missing) {
            Some((a, j)) => {
                let advice = format!("{} is installed but switched off. Turn it on again.", a.name);
                say(&what, &advice, Fix::TurnOn { file: j.file, name: a.name })
            }
            None => say(&what, "Install what's missing, or turn this mod off.", Fix::FindMod(missing.into())),
        };
    }
    if let Some(list) = all.iter().find_map(|t| after(t, "Missing or unsupported mandatory dependencies:")) {
        let quoted = |l: &str, key: &str| after(l, key).and_then(|r| r.split('\'').nth(1)).map(String::from);
        let line = list.lines().find(|l| l.contains("Requested by")).unwrap_or("");
        let (needs, by) = (quoted(line, "Mod ID:"), quoted(line, "Requested by:"));
        if let (Some(needs), Some(by)) = (needs, by) {
            let found = by_id(store, id, &by);
            let name = found.as_ref().map_or(by, |f| f.1.clone());
            let what = format!("{name} needs {needs}, which is missing or the wrong version.");
            return say(&what, "Install it, or turn this mod off.", turn_off(found.as_ref()));
        }
    }
    if has("DuplicateModsFoundException") || has("Found duplicate mods") {
        return say("The same mod is installed twice.", "Open the mods folder and remove one of the two.", Fix::None);
    }
    if has("UnsupportedClassVersionError") {
        let text = find("UnsupportedClassVersionError:").map(|l| short(l, 160)).unwrap_or_default();
        let found = suspects(store, id, all.iter().find(|t| t.contains("UnsupportedClassVersionError")).unwrap_or(&""));
        let what = "A mod was made for a newer Java than this Minecraft version uses.";
        return say(what, &format!("Use an older version of that mod. {text}"), turn_off(found.first()));
    }
    let mixin = find("Mixin apply for mod ").and_then(|l| l.split_once(" failed")).map(|(m, _)| m);
    let mixin = mixin.or_else(|| {
        find("Critical injection failure").and_then(|l| after(l, "from mod ")?.split(&[' ', ']', ')'][..]).next())
    });
    if let Some(owner) = mixin {
        let found = by_id(store, id, owner);
        let name = found.as_ref().map_or(owner, |f| &f.1);
        let what = format!("{name} doesn't work with this Minecraft version or with another mod.");
        return say(&what, "Turn it off, or replace it with a version that fits.", turn_off(found.as_ref()));
    }
    if let Some(frame) = after(&java, "Problematic frame:").and_then(|r| r.lines().nth(1)) {
        let part = after(frame, "[").and_then(|r| r.split(&['+', ']'][..]).next()).unwrap_or("Java").to_lowercase();
        let driver =
            ["nvoglv", "nvwgf", "atio", "atig", "amdvlk", "amdxc", "ig4", "ig7", "ig8", "ig9", "igxe", "igc", "igd"];
        return if driver.iter().any(|d| part.starts_with(d)) {
            say(
                &format!("The graphics driver crashed ({part})."),
                "Update your graphics driver, then try without shaders.",
                Fix::None,
            )
        } else {
            say(
                &format!("Java itself crashed inside {part}."),
                "Checking every file rules out a damaged download. Overlays and recorders can also cause this.",
                Fix::CheckFiles,
            )
        };
    }
    if has("Pixel format not accelerated") || has("does not appear to support OpenGL") || has("GLFW error 65542") {
        let advice = "Install the newest driver from NVIDIA, AMD or Intel.";
        return say("Windows has no working graphics driver for Minecraft.", advice, Fix::None);
    }
    if has("zip END header not found")
        || has("ZipException")
        || has("Invalid or corrupt jarfile")
        || has("Could not find or load main class")
    {
        return say("A game or mod file is damaged.", "Check every file, then try again.", Fix::CheckFiles);
    }
    let trace =
        if crash.is_empty() { all.iter().rev().find(|t| t.contains("\tat ")).copied().unwrap_or("") } else { &crash };
    let found = suspects(store, id, if crash.is_empty() { last_trace(trace) } else { trace });
    let doing = line_after(&crash, "Description:").map(|d| short(d, 90));
    let error = after(&crash, "Description:").and_then(|r| r.lines().skip(1).map(str::trim).find(|l| !l.is_empty()));
    let error = error.or_else(|| find("Exception in thread \"main\" ")).filter(|e| !e.starts_with('<'));
    let error = error.or_else(|| all.iter().find_map(|t| t.lines().find_map(thrown))).map(|e| short(e, 180));
    let what = match (doing, error) {
        (Some(d), Some(e)) => format!("The game crashed. {d}: {e}"),
        (_, Some(e)) => format!("The game couldn't start: {e}"),
        _ if end.code == -1073741819 => "The game crashed without leaving a reason (Windows access violation).".into(),
        _ if end.code == 1 || end.code == -1 => {
            "It was closed from outside, for example in Task Manager, or stopped without leaving a reason.".into()
        }
        _ => format!("It stopped with code {} and left no reason.", end.code),
    };
    let names: Vec<_> = found.iter().take(3).map(|f| f.1.as_str()).collect();
    let advice = match names.as_slice() {
        [] => "The log may say more. Copy the report if you want to ask someone for help.".into(),
        [one] => format!("{one} was involved. Try once without it."),
        [first, rest @ ..] => {
            format!("{first} was closest to the crash, then {}. Try once without {first}.", rest.join(" and "))
        }
    };
    say(&what, &advice, turn_off(found.first()))
}

/// The last error in a log, from its message to the end.
/// The error on a log line that names one, like `java.lang.NoSuchMethodError: ...`.
fn thrown(line: &str) -> Option<&str> {
    let text = line.rsplit_once("]: ").map_or(line, |l| l.1).trim();
    let name = text.split([':', ' ']).next()?;
    (name.contains('.') && (name.ends_with("Error") || name.ends_with("Exception"))).then_some(text)
}

fn last_trace(text: &str) -> &str {
    let at = text.rfind("Exception").or_else(|| text.rfind("Error")).unwrap_or(0);
    let start = text[..at].rfind("\n\n").unwrap_or_else(|| text[..at].rfind('\n').unwrap_or(0));
    &text[start..]
}

/// Everything someone needs to help, without the player's name or login.
pub fn report(store: &Store, id: &str, finding: Option<&Finding>) -> String {
    let mut out = format!("Strata {} on {}\n", env!("CARGO_PKG_VERSION"), crate::win::version());
    let dir = store.game_dir(id);
    if let Ok(i) = store.get(id) {
        let settings = store.settings();
        let mb = game::memory(&i, &settings, mods::jars(store, id).len());
        let loader = format!("{} {}", i.loader.label(), i.loader_version);
        let _ = writeln!(out, "{} (Minecraft {}, {})", i.name, i.version, loader.trim());
        let _ = writeln!(out, "Memory: {mb} MB for the game, {} MB in the PC", crate::win::total_ram_mb());
    }
    if let Some(f) = finding {
        let _ = writeln!(out, "\nWhat happened: {}\n{}", f.what, f.advice);
    }
    let _ = writeln!(out, "\nMods:");
    for j in mods::jars(store, id) {
        let a = mods::about(store, id, &j);
        let _ = writeln!(out, "{} {} {} ({})", if j.on { "+" } else { "-" }, a.name, a.version, j.file);
    }
    let latest = dir.join("logs/latest.log");
    if let Some(f) = finding.filter(|f| f.file != latest && f.file.is_file()) {
        let text = fs::read(&f.file).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let name = f.file.file_name().unwrap_or_default().to_string_lossy();
        let _ = writeln!(out, "\n{name}:\n{}", text.lines().take(250).collect::<Vec<_>>().join("\n"));
    }
    let end = tail(&if latest.is_file() { latest } else { game::log_path(store, id) }, 40_000);
    let lines: Vec<_> = end.lines().collect();
    let _ = writeln!(out, "\nEnd of the log:\n{}", lines[lines.len().saturating_sub(200)..].join("\n"));
    clean(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Loader;
    use std::io::Write as _;

    struct Case {
        store: Store,
        id: String,
        since: SystemTime,
    }
    /// An instance with two mods: `alpha` owns `a/Alpha`, `beta` owns `b/Beta`.
    fn case(tag: &str) -> Case {
        let store = crate::store::tests::temp(tag);
        let id = store.create("T", "1.21.11", Loader::Fabric, &[]).unwrap();
        let dir = store.game_dir(&id);
        for d in ["mods", "logs", "crash-reports"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        for (mod_id, name, class) in [("alpha", "Alpha Mod", "a/Alpha.class"), ("beta", "Beta Mod", "b/Beta.class")] {
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join(format!("mods/{mod_id}.jar"))).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("fabric.mod.json", o).unwrap();
            write!(z, r#"{{"id":"{mod_id}","name":"{name}","version":"1"}}"#).unwrap();
            z.start_file(class, o).unwrap();
            z.finish().unwrap();
        }
        Case { store, id, since: SystemTime::now() - std::time::Duration::from_secs(5) }
    }
    impl Case {
        fn put(&self, file: &str, text: &str) {
            fs::write(self.store.game_dir(&self.id).join(file), text).unwrap();
        }
        fn end(&self, code: i32) -> Option<Finding> {
            examine(&self.store, &self.id, &Ended { code, pid: 7, since: self.since, opened: true })
        }
        fn off(&self) -> Option<String> {
            match self.end(-1)?.fix {
                Fix::TurnOff { name, .. } => Some(name),
                _ => None,
            }
        }
    }
    impl Drop for Case {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.store.home);
        }
    }

    #[test]
    fn closing_the_game_is_not_a_crash() {
        let c = case("c-closed");
        assert!(c.end(0).is_none());
        c.put("logs/latest.log", "[Render thread/INFO]: Stopping!\n");
        assert!(c.end(1).is_none());
        // It never opened, so even a clean exit is worth explaining.
        c.put("logs/latest.log", "hm\n");
        let early = Ended { code: 0, pid: 7, since: c.since, opened: false };
        assert!(examine(&c.store, &c.id, &early).is_some());
    }
    #[test]
    fn a_stack_trace_points_at_the_closest_mod() {
        let c = case("c-stack");
        let head =
            "---- Minecraft Crash Report ----\nDescription: Rendering overlay\n\njava.lang.NullPointerException: x\n";
        c.put("crash-reports/crash-1.txt", &format!("{head}\tat knot//net.minecraft.class_1.run(A.java:1)\n\tat knot//b.Beta$Inner.go(B.java:2)\n\tat knot//a.Alpha.go(A.java:3)\n"));
        let f = c.end(-1).unwrap();
        assert!(f.what.contains("Rendering overlay: java.lang.NullPointerException"), "{}", f.what);
        assert!(f.advice.starts_with("Beta Mod was closest"), "{}", f.advice);
        assert_eq!(c.off().unwrap(), "Beta Mod");
        c.put(
            "crash-reports/crash-1.txt",
            &format!(
                "{head}\tat net.minecraft.class_1.handler$abc000$alpha$tick(A.java:1)\n\tat b.Beta.go(B.java:2)\n"
            ),
        );
        assert_eq!(c.off().unwrap(), "Alpha Mod");
        let neo_style = format!("{head}\tat TRANSFORMER/beta@1.0/b.Beta.go(B.java:2)\n");
        c.put("crash-reports/crash-1.txt", &neo_style);
        assert_eq!(c.off().unwrap(), "Beta Mod");
    }
    #[test]
    fn known_problems_get_a_plain_reason() {
        let c = case("c-known");
        c.put("logs/latest.log", "java.lang.OutOfMemoryError: Java heap space\n");
        assert_eq!(c.end(-1).unwrap().fix, Fix::MoreMemory);
        c.put("logs/latest.log", "Incompatible mods found!\nnet.fabricmc.loader.impl.FormattedException: Some of your mods are incompatible with the game or each other!\n\t - Mod 'Alpha Mod' (alpha) 1 requires any version of cloth-config, which is missing!\n\tat x\n");
        let f = c.end(1).unwrap();
        assert!(f.what.starts_with("Mod 'Alpha Mod' (alpha) 1 requires any version of cloth-config"), "{}", f.what);
        assert_eq!(f.fix, Fix::FindMod("cloth-config".into()));
        c.put("logs/latest.log", "Incompatible mods found!\n\t - Mod 'Alpha Mod' (alpha) 1 requires any version of beta, which is missing!\n");
        mods::toggle(&c.store, &c.id, "beta.jar", false).unwrap();
        assert_eq!(c.end(1).unwrap().fix, Fix::TurnOn { file: "beta.jar".into(), name: "Beta Mod".into() });
        mods::toggle(&c.store, &c.id, "beta.jar", true).unwrap();
        c.put("logs/latest.log", "Incompatible mods found!\n\t - Mod 'Alpha Mod' (alpha) 1 is incompatible with any version of mod 'Beta Mod' (beta)!\n");
        assert_eq!(c.off().unwrap(), "Alpha Mod");
        c.put("crash-reports/q.txt", "---- Quilt Loader: Failed to load ----\n-- Error 1 --\n\nAlpha Mod requires any version of fabric-api, which is missing!\n\nAlpha Mod is loaded from <mods>/alpha.jar\n\n-- Plugin State --\nx requires y\n");
        let f = c.end(1).unwrap();
        assert_eq!(
            (f.what.as_str(), &f.fix),
            ("Alpha Mod requires any version of fabric-api, which is missing!", &Fix::FindMod("fabric-api".into()))
        );
        c.put(
            "crash-reports/q.txt",
            "---- Quilt Loader: Failed to load ----\n-- Error 1 --\n\nBeta Mod breaks all versions of alpha!\n",
        );
        assert_eq!(c.off().unwrap(), "Beta Mod");
        fs::remove_file(c.store.game_dir(&c.id).join("crash-reports/q.txt")).unwrap();
        c.put("logs/latest.log", "Missing or unsupported mandatory dependencies:\n\tMod ID: 'geckolib', Requested by: 'beta', Expected range: '[4,)'\n");
        assert!(c.end(1).unwrap().what.starts_with("Beta Mod needs geckolib"));
        c.put("logs/latest.log", "Mixin apply for mod beta failed beta.mixins.json:X from mod beta -> net.minecraft\n");
        assert_eq!(c.off().unwrap(), "Beta Mod");
        c.put("logs/latest.log", "nothing\n");
        c.put("hs_err_pid7.log", "# Problematic frame:\n# C  [nvoglv64.dll+0x12]\n");
        assert!(c.end(1).unwrap().what.contains("graphics driver"));
    }
    #[test]
    fn old_reports_are_ignored() {
        let mut c = case("c-old");
        c.put("crash-reports/crash-old.txt", "Description: Old\n\njava.lang.Error: old\n");
        c.since = SystemTime::now() + std::time::Duration::from_secs(60);
        assert!(!c.end(1).unwrap().what.contains("Old"));
    }
    #[test]
    fn a_report_has_the_mods_and_no_user_name() {
        let c = case("c-report");
        let home = std::env::var("USERPROFILE").unwrap();
        c.put("logs/latest.log", &format!("loading {home}\\x\nboom\n"));
        let r = report(&c.store, &c.id, c.end(1).as_ref());
        assert!(r.contains("+ Alpha Mod 1 (alpha.jar)") && r.contains("boom") && !r.contains(&home), "{r}");
    }
}
