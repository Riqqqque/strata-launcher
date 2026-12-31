//! Makes the borderless window act like any other: Windows itself moves, resizes, snaps and animates it.
use crate::App;
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, PhysicalPosition, PhysicalSize, Weak, winit_030::WinitWindowAccessor};
use std::{cell::RefCell, path::Path, time::Duration};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect, ScreenToClient},
    UI::{
        Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

/// Slint turns every animation off when Windows' own effects are off, and looks again each time the window gets
/// focus. Strata has its own switch for this, so that one decides.
fn own_motion() {
    use i_slint_core::{MotionPreference, with_existing_context};
    let _ = with_existing_context(|c| c.set_motion_preference(MotionPreference::NoPreference));
}

/// How close to the edge a drag resizes, before screen scaling.
const EDGE: f32 = 6.0;

thread_local!(static UI: RefCell<Weak<App>> = RefCell::default());

fn ui() -> Option<App> {
    UI.with(|u| u.borrow().upgrade())
}

fn handle(ui: &App) -> Option<HWND> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let found = ui.window().with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    });
    found.flatten()
}

/// Safe to call again whenever the window comes back.
pub fn attach(ui: &App) {
    UI.with(|u| *u.borrow_mut() = ui.as_weak());
    own_motion();
    if let Some(hwnd) = handle(ui) {
        // SAFETY: the window belongs to this thread, and `proc` lives as long as the program.
        unsafe { SetWindowSubclass(hwnd, Some(proc), 1, 0) };
    }
}

fn command(ui: &App, what: u32) {
    if let Some(hwnd) = handle(ui) {
        // SAFETY: posting a message has no further requirements.
        unsafe { PostMessageW(hwnd, WM_SYSCOMMAND, what as WPARAM, 0) };
    }
}
pub fn minimize(ui: &App) {
    command(ui, SC_MINIMIZE);
}
pub fn maximize_or_restore(ui: &App) {
    command(ui, if ui.window().is_maximized() { SC_RESTORE } else { SC_MAXIMIZE });
}

/// Which part of a normal window the point stands for. `None` leaves it to the interface.
fn part(ui: &App, hwnd: HWND, at: LPARAM) -> Option<u32> {
    let mut p = POINT { x: at as i16 as i32, y: (at >> 16) as i16 as i32 };
    let mut size = RECT::default();
    // SAFETY: both structs live through the calls.
    unsafe {
        ScreenToClient(hwnd, &mut p);
        GetClientRect(hwnd, &mut size);
    }
    let window = ui.window();
    let edge = (EDGE * window.with_winit_window(|w| w.scale_factor() as f32).unwrap_or(1.0)) as i32;
    if !window.is_maximized() {
        let (left, right) = (p.x < edge, p.x >= size.right - edge);
        let (top, bottom) = (p.y < edge, p.y >= size.bottom - edge);
        match (left, right, top, bottom) {
            (true, _, true, _) => return Some(HTTOPLEFT),
            (_, true, true, _) => return Some(HTTOPRIGHT),
            (true, _, _, true) => return Some(HTBOTTOMLEFT),
            (_, true, _, true) => return Some(HTBOTTOMRIGHT),
            (true, ..) => return Some(HTLEFT),
            (_, true, ..) => return Some(HTRIGHT),
            (_, _, true, _) => return Some(HTTOP),
            (.., true) => return Some(HTBOTTOM),
            _ => {}
        }
    }
    let scale = window.scale_factor();
    let (x, y) = (p.x as f32 / scale, p.y as f32 / scale);
    if y >= ui.get_bar_height() {
        return None;
    }
    let within = |from: f32, wide: f32| x >= from && x < from + wide;
    if window.is_maximized() && x >= ui.get_max_x() + ui.get_max_wide() && y < ui.get_bar_bottom() {
        return None; // The corner closes the window.
    }
    if !(ui.get_bar_top()..ui.get_bar_bottom()).contains(&y) {
        return Some(HTCAPTION);
    }
    if within(ui.get_max_x(), ui.get_max_wide()) {
        return Some(HTMAXBUTTON); // Windows 11 shows its layouts here.
    }
    let used = within(ui.get_nav_x(), ui.get_nav_wide()) || x >= ui.get_account_x();
    if used { None } else { Some(HTCAPTION) }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    let on_max = w == HTMAXBUTTON as WPARAM;
    // SAFETY: everything not handled here goes on unchanged, as subclassing asks for.
    let next = || unsafe { DefSubclassProc(hwnd, msg, w, l) };
    let hover = |on| {
        if let Some(ui) = ui().filter(|ui| ui.get_max_hover() != on) {
            ui.set_max_hover(on);
        }
    };
    match msg {
        WM_NCHITTEST => ui().and_then(|ui| part(&ui, hwnd, l)).map_or_else(next, |p| p as LRESULT),
        WM_NCMOUSEMOVE => {
            hover(on_max);
            if on_max {
                let size = size_of::<TRACKMOUSEEVENT>() as u32;
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: `t` is filled in and lives through the call.
                unsafe { TrackMouseEvent(&mut t) };
            }
            next()
        }
        WM_NCMOUSELEAVE => {
            hover(false);
            next()
        }
        // Windows would draw an old button over ours.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_max => 0,
        WM_NCLBUTTONUP if on_max => {
            hover(false);
            if let Some(ui) = ui() {
                maximize_or_restore(&ui);
            }
            0
        }
        WM_SIZE => {
            let done = next();
            if let Some(ui) = ui().filter(|_| w != SIZE_MINIMIZED as WPARAM) {
                ui.set_is_maximized(w == SIZE_MAXIMIZED as WPARAM);
            }
            done
        }
        WM_SETFOCUS | WM_ACTIVATE => {
            let done = next();
            own_motion();
            slint::Timer::single_shot(Duration::ZERO, own_motion);
            done
        }
        WM_DPICHANGED => {
            let done = next();
            // Another screen brings its own scale. The player's choice goes back on top of it.
            slint::Timer::single_shot(Duration::ZERO, || {
                if let Some(ui) = ui() {
                    crate::app::apply_scale(&ui);
                }
            });
            done
        }
        _ => next(),
    }
}

/// Where the window was, for the next start.
#[derive(Serialize, Deserialize)]
struct Place {
    x: i32,
    y: i32,
    wide: u32,
    high: u32,
    maximized: bool,
}

pub fn remember(ui: &App, file: &Path) {
    let Some(hwnd) = handle(ui) else { return };
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: `p` has its length set and lives through the call.
    if unsafe { GetWindowPlacement(hwnd, &mut p) } == 0 {
        return;
    }
    let r = p.rcNormalPosition;
    let maximized = p.showCmd == SW_SHOWMAXIMIZED as u32 || p.flags & WPF_RESTORETOMAXIMIZED != 0;
    let place =
        Place { x: r.left, y: r.top, wide: (r.right - r.left) as u32, high: (r.bottom - r.top) as u32, maximized };
    if let Ok(text) = serde_json::to_vec(&place) {
        let _ = crate::store::write_atomic(file, &text);
    }
}

/// Call before the window is first shown. Ignores places on a screen that isn't there anymore.
pub fn put_back(ui: &App, file: &Path) {
    let Ok(p) = crate::store::read_json::<Place>(file) else { return };
    let sane = (400..20_000).contains(&p.wide) && (300..20_000).contains(&p.high);
    if !sane || p.x.abs() > 100_000 || p.y.abs() > 100_000 {
        return;
    }
    // The top bar has to be reachable.
    let bar = RECT { left: p.x + 60, top: p.y + 10, right: p.x + p.wide as i32 - 60, bottom: p.y + 40 };
    // SAFETY: `bar` lives through the call.
    if unsafe { MonitorFromRect(&bar, MONITOR_DEFAULTTONULL) }.is_null() {
        return;
    }
    ui.window().set_position(PhysicalPosition::new(p.x, p.y));
    ui.window().set_size(PhysicalSize::new(p.wide, p.high));
    ui.window().set_maximized(p.maximized);
}
