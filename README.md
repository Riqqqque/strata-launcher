# Strata

A fast, open source Minecraft launcher. It works on Windows with Fabric, NeoForge, Forge, Quilt, Legacy Fabric and Ornithe. You sign in on Microsoft's own page, and it checks that the account owns Minecraft: Java Edition before a game starts. Strata is waiting for [Mojang's approval](docs/SIGN-IN.md), so sign-in doesn't work yet and there is no release.

## What it does

- Four presets with their mods and settings ready: PvP, SkyBlock, Bed Wars and Survival.
- Your own instances, in folders and sections that you drag around, with your own artwork. Every move can be undone.
- All your servers on one page, with players and ping. Click one, and the right instance starts and joins it.
- Keys, mouse, sound and video settings that follow you into every instance, also between old and new versions.
- Mods, resource packs, shaders and modpacks from Modrinth and CurseForge.
- Modpacks: open and make packs for Modrinth, CurseForge and Prism, or a full copy of an instance.
- Mod updates only when you ask, and a way back to the mods that worked before.
- Copies instances over from Prism, which stays as it is.
- Play time and other stats, for each instance and in total. They stay on your PC.
- Clear crash messages that name the mod behind it and offer a fix.

CurseForge needs an API key. Add your own under Settings, Mods. A build can carry one through the `STRATA_CURSEFORGE_KEY` environment variable at compile time. Never commit a key.

## Build the launcher

Windows with Rust (rustup picks the right version):

    cd launcher
    cargo test
    cargo build --release

Data goes to `%LOCALAPPDATA%\Strata`, or to the folder in `STRATA_HOME`.

To test it without windows or sound, build with `--features drive` and start it with `tools/hidden-desktop.py`. `launcher/src/drive.rs` lists the commands it takes. Never ship that build.

## License

[GPL-3.0](LICENSE). The Onest font is under the [SIL Open Font License](launcher/assets/OFL.txt).

Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft.
