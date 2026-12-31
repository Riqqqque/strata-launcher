//! Instances, presets, play history and settings on disk.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub type Res<T> = Result<T, String>;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Loader {
    #[default]
    Vanilla,
    Fabric,
    NeoForge,
    Forge,
    Quilt,
    LegacyFabric,
    Ornithe,
}

impl Loader {
    /// In the order they are offered.
    pub const ALL: [Loader; 7] = [
        Loader::Fabric,
        Loader::NeoForge,
        Loader::Forge,
        Loader::Quilt,
        Loader::LegacyFabric,
        Loader::Ornithe,
        Loader::Vanilla,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Loader::Vanilla => "No loader",
            Loader::Fabric => "Fabric",
            Loader::NeoForge => "NeoForge",
            Loader::Forge => "Forge",
            Loader::Quilt => "Quilt",
            Loader::LegacyFabric => "Legacy Fabric",
            Loader::Ornithe => "Ornithe",
        }
    }
    /// One line for someone who has to choose.
    pub fn about(self) -> &'static str {
        match self {
            Loader::Vanilla => "Plain Minecraft. It can't use mods.",
            Loader::Fabric => "Light and quick to update. Most performance and PvP mods use it.",
            Loader::NeoForge => "For big content mods on newer versions.",
            Loader::Forge => "The classic one, with the most mods for older versions.",
            Loader::Quilt => "Based on Fabric. Runs most Fabric mods and its own.",
            Loader::LegacyFabric => "Fabric for old versions. Needs mods made for Legacy Fabric.",
            Loader::Ornithe => "Another Fabric for old versions. Needs mods made for Ornithe.",
        }
    }
    /// The names Modrinth uses for mods this loader can run. Empty without a loader.
    pub fn slugs(self) -> &'static [&'static str] {
        match self {
            Loader::Vanilla => &[],
            Loader::Fabric => &["fabric"],
            Loader::NeoForge => &["neoforge"],
            Loader::Forge => &["forge"],
            Loader::Quilt => &["quilt", "fabric"],
            Loader::LegacyFabric => &["legacy-fabric"],
            Loader::Ornithe => &["ornithe"],
        }
    }
    pub fn moddable(self) -> bool {
        self != Loader::Vanilla
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Instance {
    pub name: String,
    pub version: String,
    pub loader: Loader,
    /// Chosen on first launch and then kept, so an instance never changes loader by itself.
    #[serde(default)]
    pub loader_version: String,
    /// Mods an own instance was created with (Modrinth slugs). Presets take theirs from `PRESETS`.
    #[serde(default)]
    pub wanted: Vec<String>,
    /// Starter mods already dealt with. They are never added again, so a removed mod stays removed.
    #[serde(default)]
    pub starter: Vec<String>,
    /// Mods whose origin is known, by Modrinth project id.
    #[serde(default)]
    pub mods: BTreeMap<String, Tracked>,
    #[serde(default)]
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub created: u64,
    /// `scene:3` for one of Strata's scenes, `own` for the picture in the instance's folder, empty for the usual one.
    #[serde(default)]
    pub art: String,
    /// When it was last started, and how much it has been played.
    #[serde(default)]
    pub played: u64,
    #[serde(default)]
    pub stats: crate::stats::Tally,
    /// What the player filled in when exporting, or what an imported pack said about itself.
    #[serde(default)]
    pub pack: Pack,
    /// Keeps its own Minecraft settings instead of the player's shared ones.
    #[serde(default)]
    pub own_options: bool,
    /// Settings Strata has already prepared for a preset, so the player's changes are never overwritten.
    #[serde(default)]
    pub prepared: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Pack {
    pub name: String,
    pub version: String,
    pub author: String,
    pub summary: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Tracked {
    pub file: String,
    pub by_strata: bool,
    /// Where it came from, to check it or get it again.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha1: String,
    /// Empty for mods, otherwise `resourcepacks` or `shaderpacks`.
    #[serde(default)]
    pub folder: String,
}

/// Every mod Strata may add by itself: its Modrinth name, its own name and what it does.
pub const STARTERS: [(&str, &str, &str); 40] = [
    ("fabric-api", "Fabric API", "Many Fabric mods need it"),
    ("sodium", "Sodium", "Much faster world rendering"),
    ("lithium", "Lithium", "Faster game logic and mobs"),
    ("ferrite-core", "FerriteCore", "Uses less memory"),
    ("immediatelyfast", "ImmediatelyFast", "Faster menus, text and items"),
    ("entityculling", "Entity Culling", "Skips mobs and chests you can't see"),
    ("dynamic-fps", "Dynamic FPS", "Saves power while the game is in the background"),
    ("modmenu", "Mod Menu", "A list of your mods inside the game"),
    ("iris", "Iris", "Shader packs"),
    ("zoomify", "Zoomify", "Zoom in with a key"),
    ("skyblocker-liap", "Skyblocker", "Dungeon, mining and slayer tools for Hypixel SkyBlock"),
    ("skyhanni", "SkyHanni", "Hundreds of SkyBlock helpers, set with /sh"),
    ("skyocean", "SkyOcean", "More SkyBlock comfort, like item search and garden help"),
    ("skyblock-profile-viewer", "Profile Viewer", "See anyone's SkyBlock profile with /pv"),
    ("modern-warp-menu", "Modern Warp Menu", "A map to click for fast travel"),
    ("skyblock-custom-scoreboard", "Custom Scoreboard", "A cleaner SkyBlock sidebar"),
    ("better-hypixel-chat", "Better Hypixel Chat", "Fixes chat lines that break in odd places"),
    ("rei", "Roughly Enough Items", "Every item and recipe beside your inventory"),
    ("hypixel-mod-api", "Hypixel Mod API", "Tells mods which game you are in"),
    ("patcher", "PolyPatcher", "Fixes old bugs and makes 1.8.9 faster"),
    ("phosphorlegacyforge", "Phosphor", "Faster light updates"),
    ("foamfix", "FoamFix", "Uses less memory"),
    ("hybedwars", "HyBedWars", "Resources, upgrades and timers for Bed Wars"),
    ("hyinfo", "HyInfo", "Shows Bed Wars stars above players"),
    ("tntcountdown", "TNT Countdown", "Shows when TNT explodes"),
    ("vanillahud", "VanillaHUD", "Move and restyle the scoreboard, hotbar and more"),
    ("evergreenhud", "EvergreenHUD", "Your own overlays, like FPS, ping, armor and blocks"),
    ("keystrokes", "Keystrokes", "Shows your keys and clicks"),
    ("chatting", "Chatting", "Chat tabs, search and smoother chat"),
    ("polysprint", "PolySprint", "Toggle sprint and sneak"),
    ("polynametag", "PolyNametag", "Cleaner name tags"),
    ("animations", "OverflowAnimations", "The 1.7 animations"),
    ("overflowparticles", "OverflowParticles", "Change or hide particles"),
    ("hitbox", "PolyHitbox", "Hitboxes in your own colors"),
    ("damagetint", "DamageTint", "Pick the color of a hit"),
    ("crosshair", "PolyCrosshair", "Draw your own crosshair"),
    ("appleskin", "AppleSkin", "Shows what food restores"),
    ("jade", "Jade", "Names the block or mob you look at"),
    ("mouse-tweaks", "Mouse Tweaks", "Move items faster by dragging"),
    ("shulkerboxtooltip", "Shulker Box Tooltip", "Look inside shulker boxes from your inventory"),
];
/// The ones offered for a new instance, where a version of them fits.
pub const SPEED: [&str; 6] = ["fabric-api", "sodium", "lithium", "ferrite-core", "immediatelyfast", "entityculling"];

pub fn starter(slug: &str) -> (&str, &str) {
    STARTERS.iter().find(|s| s.0 == slug).map_or((slug, ""), |s| (s.1, s.2))
}

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub loader: Loader,
    pub text: &'static str,
    pub mods: &'static [&'static str],
}

pub const PRESETS: [Preset; 4] = [
    Preset {
        id: "preset-pvp",
        name: "PvP",
        version: "1.21.11",
        loader: Loader::Fabric,
        text: "Fast and steady, ready for every ranked mode.",
        mods: &["fabric-api", "sodium", "lithium", "ferrite-core", "immediatelyfast", "entityculling", "modmenu"],
    },
    Preset {
        id: "preset-skyblock",
        name: "SkyBlock",
        version: "26.3",
        loader: Loader::Fabric,
        text: "Everything SkyBlock players use, with overlays already in place.",
        mods: &[
            "fabric-api",
            "sodium",
            "lithium",
            "ferrite-core",
            "immediatelyfast",
            "entityculling",
            "dynamic-fps",
            "modmenu",
            "iris",
            "zoomify",
            "hypixel-mod-api",
            "skyblocker-liap",
            "skyhanni",
            "skyocean",
            "skyblock-custom-scoreboard",
            "skyblock-profile-viewer",
            "modern-warp-menu",
            "better-hypixel-chat",
            "rei",
        ],
    },
    Preset {
        id: "preset-bedwars",
        name: "Bed Wars",
        version: "1.8.9",
        loader: Loader::Forge,
        text: "1.8.9 with overlays, timers and faster rendering, all adjustable.",
        mods: &[
            "patcher",
            "phosphorlegacyforge",
            "foamfix",
            "entityculling",
            "hypixel-mod-api",
            "hybedwars",
            "hyinfo",
            "tntcountdown",
            "vanillahud",
            "evergreenhud",
            "keystrokes",
            "chatting",
            "polysprint",
            "polynametag",
            "animations",
            "overflowparticles",
            "hitbox",
            "damagetint",
            "crosshair",
        ],
    },
    Preset {
        id: "preset-survival",
        name: "Survival",
        version: "26.4.1",
        loader: Loader::Fabric,
        text: "The basics: smoother worlds, shaders, zoom and a few small helpers.",
        mods: &[
            "fabric-api",
            "sodium",
            "lithium",
            "ferrite-core",
            "immediatelyfast",
            "entityculling",
            "dynamic-fps",
            "modmenu",
            "iris",
            "zoomify",
            "appleskin",
            "jade",
            "mouse-tweaks",
            "shulkerboxtooltip",
        ],
    },
];

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Recent {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// 0 lets Strata choose.
    pub memory_mb: u32,
    /// 0 automatic, 1 G1, 2 ZGC
    pub collector: u8,
    pub high_priority: bool,
    /// 0 normal, 1 large, 2 full screen
    pub window: u8,
    /// 0 close, 1 hide, 2 stay open
    pub on_start: u8,
    pub show_after: bool,
    pub animations: bool,
    pub dim: u8,
    pub square: bool,
    pub scale: u8,
    /// 0 the home screen, 1 the presets
    pub start_page: u8,
    /// Where mods are looked up first: 0 Modrinth, 1 CurseForge
    pub platform: u8,
    /// Keys, sound, video and the rest are the same in every instance.
    pub same_options: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            memory_mb: 0,
            collector: 0,
            high_priority: false,
            window: 0,
            on_start: 1,
            show_after: true,
            animations: crate::win::animations(),
            dim: 92,
            square: false,
            scale: 100,
            start_page: 0,
            platform: 0,
            same_options: true,
        }
    }
}

/// What the main Play button should do.
#[derive(PartialEq, Debug)]
pub enum Next {
    Launch(Recent),
    /// The most recent entries are gone. `next` is the newest one that still exists.
    Missing {
        gone: Vec<Recent>,
        next: Option<Recent>,
    },
    NothingPlayed,
}

pub fn next_to_play(recents: &[Recent], exists: impl Fn(&str) -> bool) -> Next {
    let gone: Vec<Recent> = recents.iter().take_while(|r| !exists(&r.id)).cloned().collect();
    let next = recents.get(gone.len()).cloned();
    match (gone.is_empty(), next) {
        (true, Some(r)) => Next::Launch(r),
        (true, None) => Next::NothingPlayed,
        (false, next) => Next::Missing { gone, next },
    }
}

pub struct Store {
    pub home: PathBuf,
    edits: Mutex<()>,
}

/// Reads a file that has a sensible default. A damaged one is kept beside it instead of being overwritten.
fn read_or_default<T: DeserializeOwned + Default>(path: &Path) -> T {
    if !path.exists() {
        return T::default();
    }
    read_json(path).unwrap_or_else(|_| {
        let _ = fs::rename(path, path.with_added_extension("damaged"));
        T::default()
    })
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Res<T> {
    let bytes = fs::read(path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", path.display()))
}

/// Writes beside the target and swaps it in, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Res<()> {
    let run = || -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        let tmp = path.with_added_extension("new");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, path)
    };
    run().map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

fn write_json(path: &Path, value: &impl Serialize) -> Res<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?)
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Store {
    pub fn open() -> Res<Self> {
        let home = std::env::var_os("STRATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| Path::new(&p).join("Strata")))
            .ok_or("Windows didn't say where app data goes (LOCALAPPDATA is not set).")?;
        fs::create_dir_all(home.join("instances")).map_err(|e| format!("Couldn't create {}: {e}", home.display()))?;
        Ok(Self { home, edits: Mutex::new(()) })
    }
    pub fn dir(&self, id: &str) -> PathBuf {
        self.home.join("instances").join(id)
    }
    pub fn game_dir(&self, id: &str) -> PathBuf {
        self.dir(id).join("minecraft")
    }
    /// Unfinished downloads. Emptied when the launcher starts.
    pub fn tmp(&self) -> PathBuf {
        self.home.join("tmp")
    }
    fn file(&self, id: &str) -> PathBuf {
        self.dir(id).join("instance.json")
    }

    /// Presets always exist: their folder is made again on the next launch if it was removed.
    pub fn exists(&self, id: &str) -> bool {
        PRESETS.iter().any(|p| p.id == id) || (valid_id(id) && self.file(id).is_file())
    }
    pub fn get(&self, id: &str) -> Res<Instance> {
        if !valid_id(id) {
            return Err("That instance name isn't valid.".into());
        }
        if let Some(p) = PRESETS.iter().find(|p| p.id == id)
            && !self.file(id).is_file()
        {
            return Ok(Instance {
                name: p.name.into(),
                version: p.version.into(),
                loader: p.loader,
                created: now(),
                ..Default::default()
            });
        }
        read_json(&self.file(id))
    }
    pub fn save(&self, id: &str, inst: &Instance) -> Res<()> {
        write_json(&self.file(id), inst)
    }
    /// Changes an instance's file in one step, so the window and a download never overwrite each other.
    pub fn update(&self, id: &str, change: impl FnOnce(&mut Instance)) -> Res<Instance> {
        let _edit = self.edits.lock().unwrap();
        let mut inst = self.get(id)?;
        change(&mut inst);
        self.save(id, &inst)?;
        Ok(inst)
    }
    /// Starter mods that haven't been dealt with yet.
    pub fn pending(&self, id: &str, inst: &Instance) -> Vec<String> {
        let wanted: Vec<String> = match PRESETS.iter().find(|p| p.id == id) {
            Some(p) => p.mods.iter().map(|m| m.to_string()).collect(),
            None => inst.wanted.clone(),
        };
        wanted.into_iter().filter(|m| !inst.starter.contains(m)).collect()
    }
    /// Folders that hold an instance file Strata can't read.
    pub fn damaged(&self) -> Vec<String> {
        fs::read_dir(self.home.join("instances"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|id| self.file(id).is_file() && self.get(id).is_err())
            .collect()
    }

    /// The player's own instances, newest first. Damaged ones are skipped, never deleted.
    pub fn instances(&self) -> Vec<(String, Instance)> {
        let mut all: Vec<_> = fs::read_dir(self.home.join("instances"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|id| !PRESETS.iter().any(|p| p.id == id) && self.exists(id))
            .filter_map(|id| self.get(&id).ok().map(|i| (id, i)))
            .collect();
        all.sort_by_key(|(id, i)| (std::cmp::Reverse(i.created), id.clone()));
        all
    }
    pub fn create(&self, name: &str, version: &str, loader: Loader, mods: &[&str]) -> Res<String> {
        let name = clean_name(name)?;
        let mut slug: String =
            name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        slug = slug.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
        // The prefix keeps Windows' reserved names (con, nul) and preset ids out of reach.
        let base = format!("my-{}", if slug.is_empty() { "instance" } else { &slug });
        let id = (1..)
            .map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") })
            .find(|id| !self.dir(id).exists())
            .unwrap();
        self.save(
            &id,
            &Instance {
                name,
                version: version.into(),
                loader,
                wanted: mods.iter().map(|m| m.to_string()).collect(),
                created: now(),
                ..Default::default()
            },
        )?;
        Ok(id)
    }
    /// Copies an instance or preset, with its worlds, mods and settings, into a new instance.
    pub fn copy(&self, id: &str) -> Res<String> {
        let from = self.get(id)?;
        let taken: Vec<String> = self.instances().into_iter().map(|(_, i)| i.name).collect();
        let short: String = from.name.chars().take(32).collect();
        let name = (1..)
            .map(|n| if n == 1 { format!("{short} copy") } else { format!("{short} copy {n}") })
            .find(|n| !taken.contains(n))
            .unwrap();
        let new = self.create(&name, &from.version, from.loader, &[])?;
        let wanted = self.pending(id, &from).into_iter().chain(from.starter.iter().cloned()).collect();
        for art in ["art.jpg", "art-small.jpg"] {
            let _ = fs::copy(self.dir(id).join(art), self.dir(&new).join(art));
        }
        let result = copy_tree(&self.game_dir(id), &self.game_dir(&new))
            .map_err(|e| format!("Couldn't copy it: {e}"))
            .and_then(|_| {
                self.save(
                    &new,
                    &Instance { name, wanted, created: now(), played: 0, stats: Default::default(), ..from },
                )
            });
        // The half-made folder is ours and only seconds old.
        if result.is_err() {
            let _ = fs::remove_dir_all(self.dir(&new));
        }
        result.map(|_| new)
    }
    /// Moves the instance to the Recycle Bin. It stays in the play history so Play can say it's gone.
    pub fn remove(&self, id: &str) -> Res<()> {
        if !valid_id(id) || !self.dir(id).is_dir() {
            return Err("There's nothing left to remove.".into());
        }
        crate::win::recycle(&self.dir(id))
    }

    pub fn recents(&self) -> Vec<Recent> {
        read_or_default(&self.home.join("recents.json"))
    }
    pub fn played(&self, id: &str, name: &str) -> Res<()> {
        if self.exists(id) {
            self.update(id, |i| i.played = now())?;
        }
        let mut all = self.recents();
        all.retain(|r| r.id != id);
        all.insert(0, Recent { id: id.into(), name: name.into() });
        all.truncate(20);
        write_json(&self.home.join("recents.json"), &all)
    }
    pub fn rename(&self, id: &str, name: &str) -> Res<()> {
        let name = clean_name(name)?;
        self.update(id, |i| i.name = name.clone())?;
        let mut all = self.recents();
        for r in all.iter_mut().filter(|r| r.id == id) {
            r.name = name.clone();
        }
        write_json(&self.home.join("recents.json"), &all)
    }
    pub fn forget(&self, ids: &[String]) -> Res<()> {
        let mut all = self.recents();
        all.retain(|r| !ids.contains(&r.id));
        write_json(&self.home.join("recents.json"), &all)
    }
    pub fn settings(&self) -> Settings {
        let mut s: Settings = read_or_default(&self.home.join("settings.json"));
        if s.memory_mb != 0 {
            s.memory_mb = s.memory_mb.clamp(1024, 65536);
        }
        s.dim = s.dim.clamp(40, 98);
        s.scale = s.scale.clamp(80, 130);
        s
    }
    pub fn save_settings(&self, s: &Settings) -> Res<()> {
        write_json(&self.home.join("settings.json"), s)
    }
}

pub fn clean_name(name: &str) -> Res<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give it a name first.".into());
    }
    if name.chars().count() > 40 {
        return Err("That name is too long. Keep it to 40 characters.".into());
    }
    Ok(name.into())
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    if !from.is_dir() {
        return Ok(());
    }
    for e in fs::read_dir(from)? {
        let e = e?;
        let (kind, to) = (e.file_type()?, to.join(e.file_name()));
        if kind.is_dir() {
            if e.file_name() != "logs" {
                copy_tree(&e.path(), &to)?;
            }
        } else if kind.is_file() {
            fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    pub fn temp(tag: &str) -> Store {
        let home = std::env::temp_dir().join(format!("strata-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("instances")).unwrap();
        Store { home, edits: Mutex::new(()) }
    }
    fn r(id: &str) -> Recent {
        Recent { id: id.into(), name: id.to_uppercase() }
    }

    #[test]
    fn play_launches_the_last_played() {
        assert_eq!(next_to_play(&[r("a"), r("b")], |_| true), Next::Launch(r("a")));
        assert_eq!(next_to_play(&[], |_| true), Next::NothingPlayed);
    }
    #[test]
    fn play_offers_the_next_one_that_still_exists() {
        let all = [r("a"), r("b"), r("c")];
        assert_eq!(next_to_play(&all, |id| id != "a"), Next::Missing { gone: vec![r("a")], next: Some(r("b")) });
        assert_eq!(
            next_to_play(&all, |id| id == "c"),
            Next::Missing { gone: vec![r("a"), r("b")], next: Some(r("c")) }
        );
        assert_eq!(next_to_play(&all, |_| false), Next::Missing { gone: all.to_vec(), next: None });
    }
    #[test]
    fn history_moves_replays_to_the_front_and_forgets() {
        let s = temp("history");
        for id in ["a", "b", "a"] {
            s.played(id, &id.to_uppercase()).unwrap();
        }
        assert_eq!(s.recents(), [r("a"), r("b")]);
        s.forget(&["a".into()]).unwrap();
        assert_eq!(s.recents(), [r("b")]);
        s.save("b", &s.get("preset-pvp").unwrap()).unwrap();
        s.rename("b", " New ").unwrap();
        assert_eq!(s.recents()[0].name, "New");
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn a_deleted_folder_counts_as_missing_but_presets_never_do() {
        let s = temp("missing");
        let id = s.create("Sky: Pack!", "1.21.11", Loader::Fabric, &["sodium"]).unwrap();
        assert_eq!(id, "my-sky-pack");
        assert_eq!(s.create("sky pack", "1.21.11", Loader::Fabric, &[]).unwrap(), "my-sky-pack-2");
        s.played("preset-pvp", "PvP").unwrap();
        s.played(&id, "Sky: Pack!").unwrap();
        assert!(matches!(next_to_play(&s.recents(), |i| s.exists(i)), Next::Launch(x) if x.id == id));
        fs::remove_dir_all(s.dir(&id)).unwrap();
        assert!(
            matches!(next_to_play(&s.recents(), |i| s.exists(i)), Next::Missing { next: Some(x), .. } if x.id == "preset-pvp")
        );
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn names_and_ids_are_checked() {
        let s = temp("names");
        assert!(s.create("   ", "1.21.11", Loader::Fabric, &[]).is_err());
        assert!(s.create(&"x".repeat(41), "1.21.11", Loader::Fabric, &[]).is_err());
        assert_eq!(s.create("日本", "1.21.11", Loader::Vanilla, &[]).unwrap(), "my-instance");
        for bad in ["", "..", "a/b", "a\\b", "c:"] {
            assert!(!valid_id(bad));
            assert!(!s.exists(bad));
        }
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn damaged_files_fall_back_safely() {
        let s = temp("damaged");
        fs::write(s.home.join("recents.json"), b"{oops").unwrap();
        fs::write(s.home.join("settings.json"), br#"{"memory_mb":5,"dim":200}"#).unwrap();
        fs::create_dir_all(s.dir("my-broken")).unwrap();
        fs::write(s.dir("my-broken").join("instance.json"), b"nope").unwrap();
        assert!(s.recents().is_empty());
        assert!(s.home.join("recents.json.damaged").is_file());
        assert_eq!((s.settings().memory_mb, s.settings().dim), (1024, 98));
        assert_eq!(s.damaged(), ["my-broken"]);
        assert!(s.instances().is_empty() && s.dir("my-broken").exists());
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn a_copy_keeps_files_and_mods_but_not_logs() {
        let s = temp("copy");
        let id = s.create("Pack", "1.21.11", Loader::Fabric, &["sodium"]).unwrap();
        for d in ["mods", "logs"] {
            fs::create_dir_all(s.game_dir(&id).join(d)).unwrap();
            fs::write(s.game_dir(&id).join(d).join("x"), b"x").unwrap();
        }
        s.update(&id, |i| {
            i.starter.push("sodium".into());
            i.memory_mb = Some(2048);
        })
        .unwrap();
        let new = s.copy(&id).unwrap();
        let i = s.get(&new).unwrap();
        assert_eq!((i.name.as_str(), i.memory_mb), ("Pack copy", Some(2048)));
        assert!(s.pending(&new, &i).is_empty());
        assert!(s.game_dir(&new).join("mods/x").is_file() && !s.game_dir(&new).join("logs").exists());
        assert_eq!(s.get(&s.copy(&id).unwrap()).unwrap().name, "Pack copy 2");
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn a_starter_mod_that_was_dealt_with_never_returns() {
        let s = temp("starter");
        let all = s.pending("preset-pvp", &s.get("preset-pvp").unwrap());
        assert_eq!(all.len(), PRESETS[0].mods.len());
        let i = s.update("preset-pvp", |i| i.starter.push(all[0].clone())).unwrap();
        assert!(!s.pending("preset-pvp", &i).contains(&all[0]));
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn every_starter_mod_is_explained() {
        for slug in SPEED.iter().chain(PRESETS.iter().flat_map(|p| p.mods)) {
            assert!(!starter(slug).1.is_empty(), "{slug}");
        }
    }
}
