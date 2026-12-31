#![cfg_attr(all(not(debug_assertions), not(feature = "drive")), windows_subsystem = "windows")]
mod amount;
mod app;
mod art;
mod auth;
mod controls;
mod crash;
mod curse;
mod defaults;
#[cfg(feature = "drive")]
mod drive;
mod frame;
mod game;
mod icons;
mod library;
mod log;
mod mods;
mod net;
mod packs;
mod servers;
mod setups;
mod stats;
mod store;
mod win;

use slint::ComponentHandle;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    let ui = App::new()?;
    let store = match store::Store::open() {
        Ok(s) => s,
        Err(e) => {
            ui.set_notice_bad(true);
            ui.set_notice(e.into());
            return ui.run();
        }
    };
    let Some(only) = win::Only::claim(&store.home) else { return Ok(()) };
    let crashed = log::start(&store);
    let launcher = app::Launcher::new(store, &ui);
    app::connect(&ui, &launcher);
    launcher.refresh(true);
    launcher.catch_up();
    if crashed {
        launcher.tell_crash();
    }

    let weak = ui.as_weak();
    std::thread::spawn(move || {
        while only.wait() {
            let _ = weak.upgrade_in_event_loop(|ui| app::reveal(&ui));
        }
    });
    #[cfg(feature = "drive")]
    drive::listen(&ui);

    let place = launcher.place_file();
    frame::put_back(&ui, &place);
    ui.show()?;
    app::dress(&ui);
    let ended = slint::run_event_loop_until_quit();
    frame::remember(&ui, &place);
    ended
}
