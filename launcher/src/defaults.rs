//! Settings a preset starts with: overlays in their place, and no two mods doing the same thing.
//! Each file only holds what differs from the mod's own defaults, and is written once, where none exists yet.
use crate::store::{Instance, Res, Store, write_atomic};

/// Goes up when files are added. Presets from before then get the new ones, never a file they already have.
const NOW: u32 = 1;

macro_rules! file {
    ($preset:literal, $from:literal, $to:literal) => {
        (concat!("preset-", $preset), $to, include_bytes!(concat!("../presets/", $from)))
    };
}
const FILES: [(&str, &str, &[u8]); 16] = [
    file!("skyblock", "hypixel.dat", "servers.dat"),
    file!("skyblock", "skyblock/options.txt", "options.txt"),
    file!("skyblock", "skyblock/skyblocker.json", "config/skyblocker.json"),
    file!("skyblock", "skyblock/hud_widgets.json", "config/skyblocker/hud_widgets.json"),
    file!("skyblock", "skyblock/skyhanni.json", "config/skyhanni/config.json"),
    file!("skyblock", "skyblock/skyocean.json", "config/skyocean/config.jsonc"),
    file!("bedwars", "hypixel.dat", "servers.dat"),
    file!("bedwars", "bedwars/options.txt", "options.txt"),
    file!("bedwars", "bedwars/hybedwars.json", "OneConfig/profiles/Default Profile/hybedwars.json"),
    file!("bedwars", "bedwars/keystrokes.json", "OneConfig/profiles/Default Profile/keystrokes.json"),
    file!("bedwars", "bedwars/patcher.json", "OneConfig/profiles/Default Profile/patcher.json"),
    file!("bedwars", "bedwars/fps.json", "OneConfig/profiles/Default Profile/evergreenhud/fps.json"),
    file!("bedwars", "bedwars/cps.json", "OneConfig/profiles/Default Profile/evergreenhud/cps.json"),
    file!("bedwars", "bedwars/armour.json", "OneConfig/profiles/Default Profile/evergreenhud/armour.json"),
    file!("bedwars", "bedwars/coordinates.json", "OneConfig/profiles/Default Profile/evergreenhud/coordinates.json"),
    file!("survival", "survival.txt", "options.txt"),
];

/// The server list a preset starts with.
pub fn servers(id: &str) -> Option<&'static [u8]> {
    FILES.iter().find(|f| f.0 == id && f.1 == "servers.dat").map(|f| f.2)
}

pub fn write(store: &Store, id: &str, inst: &Instance) -> Res<()> {
    if inst.prepared >= NOW || !FILES.iter().any(|f| f.0 == id) {
        return Ok(());
    }
    for (_, to, bytes) in FILES.iter().filter(|f| f.0 == id) {
        let path = store.game_dir(id).join(to);
        if !path.exists() {
            write_atomic(&path, bytes)?;
        }
    }
    store.update(id, |i| i.prepared = NOW).map(|_| ())
}

/// Moves a preset's settings to the Recycle Bin, so the next start writes ours again. Worlds and mods stay.
pub fn reset(store: &Store, id: &str) -> Res<()> {
    for name in ["config", "OneConfig", "options.txt"] {
        let path = store.game_dir(id).join(name);
        if path.exists() {
            crate::win::recycle(&path)?;
        }
    }
    store.update(id, |i| i.prepared = 0).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Loader, PRESETS, tests::temp};

    #[test]
    fn presets_get_their_settings_once_and_keep_the_players() {
        let s = temp("defaults");
        let (id, dir) = ("preset-skyblock", s.game_dir("preset-skyblock"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("options.txt"), "mine").unwrap();
        write(&s, id, &s.get(id).unwrap()).unwrap();
        assert_eq!(std::fs::read(dir.join("options.txt")).unwrap(), b"mine");
        let theirs = dir.join("config/skyblocker.json");
        assert!(theirs.is_file());
        std::fs::remove_file(&theirs).unwrap();
        write(&s, id, &s.get(id).unwrap()).unwrap();
        assert!(!theirs.exists(), "a file the player removed stays away");
        let own = s.create("A", "26.3", Loader::Fabric, &[]).unwrap();
        write(&s, &own, &s.get(&own).unwrap()).unwrap();
        assert!(!s.game_dir(&own).exists());
        std::fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn every_file_is_valid_and_belongs_to_a_preset() {
        for (id, to, bytes) in FILES {
            assert!(PRESETS.iter().any(|p| p.id == id), "{id}");
            if to.contains(".json") {
                assert!(serde_json::from_slice::<serde_json::Value>(bytes).is_ok(), "{to}");
            }
        }
    }
}
