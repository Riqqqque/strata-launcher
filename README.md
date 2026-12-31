# Strata

A fast, open source Minecraft launcher. It works on Windows with Fabric, NeoForge, Forge, Quilt, Legacy Fabric and Ornithe. You sign in on Microsoft's own page, and it checks that the account owns Minecraft: Java Edition before a game starts. Strata is waiting for [Mojang's approval](docs/SIGN-IN.md), so sign-in doesn't work yet and there is no release.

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
