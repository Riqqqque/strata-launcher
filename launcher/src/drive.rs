//! Test control: real clicks, keys and pictures of the window, over a local socket.
//! Only built with `--features drive`, and only listens when STRATA_DRIVE holds a port.
use crate::App;
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::mpsc,
};

thread_local!(static FRAMES: std::cell::RefCell<Vec<std::time::Instant>> = const { std::cell::RefCell::new(vec![]) });

pub fn listen(ui: &App) {
    let _ = ui.window().set_rendering_notifier(|state, _| {
        if matches!(state, slint::RenderingState::AfterRendering) {
            FRAMES.with_borrow_mut(|f| f.push(std::time::Instant::now()));
        }
    });
    let Some(port) = std::env::var("STRATA_DRIVE").ok().and_then(|p| p.parse::<u16>().ok()) else { return };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let server = TcpListener::bind(("127.0.0.1", port)).expect("the test port is taken");
        for mut peer in server.incoming().flatten() {
            for line in BufReader::new(peer.try_clone().unwrap()).lines().map_while(Result::ok) {
                let (tx, rx) = mpsc::channel();
                let sent = weak.upgrade_in_event_loop(move |ui| {
                    let _ = tx.send(act(&ui, &line).unwrap_or_else(|e| format!("error {e}")));
                });
                let answer =
                    if sent.is_ok() { rx.recv().unwrap_or("error gone".into()) } else { "error closed".into() };
                if writeln!(peer, "{}", answer.replace('\n', " ")).is_err() {
                    break;
                }
            }
        }
    });
}

fn act(ui: &App, line: &str) -> Result<String, String> {
    let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
    let num: Vec<f32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
    let at = || num.get(..2).map(|p| LogicalPosition::new(p[0], p[1])).ok_or("needs x and y");
    let send = |e| ui.window().dispatch_event(e);
    let button = PointerEventButton::Left;
    match verb {
        "move" => send(WindowEvent::PointerMoved { position: at()? }),
        "down" => send(WindowEvent::PointerPressed { position: at()?, button }),
        "up" => send(WindowEvent::PointerReleased { position: at()?, button }),
        "click" => {
            send(WindowEvent::PointerMoved { position: at()? });
            send(WindowEvent::PointerPressed { position: at()?, button });
            send(WindowEvent::PointerReleased { position: at()?, button });
        }
        "rclick" => {
            let button = PointerEventButton::Right;
            send(WindowEvent::PointerMoved { position: at()? });
            send(WindowEvent::PointerPressed { position: at()?, button });
            send(WindowEvent::PointerReleased { position: at()?, button });
        }
        // Ctrl with a letter
        "ctrl" => {
            send(WindowEvent::KeyPressed { text: Key::Control.into() });
            send(WindowEvent::KeyPressed { text: rest.into() });
            send(WindowEvent::KeyReleased { text: rest.into() });
            send(WindowEvent::KeyReleased { text: Key::Control.into() });
        }
        "drop" => ui.global::<crate::Extra>().invoke_dropped(rest.into()),
        "tiles" => {
            let all = ui.global::<crate::Shelf>().get_tiles();
            let one = |t: crate::Tile| format!("{}@{},{}", t.id, t.x + t.w / 2.0, t.y + t.h / 2.0);
            return Ok(slint::Model::iter(&all).map(one).collect::<Vec<_>>().join(" "));
        }
        "scroll" => send(WindowEvent::PointerScrolled {
            position: at()?,
            delta_x: 0.0,
            delta_y: *num.get(2).ok_or("needs dy")?,
        }),
        "type" => {
            for c in rest.chars() {
                send(WindowEvent::KeyPressed { text: c.into() });
                send(WindowEvent::KeyReleased { text: c.into() });
            }
        }
        "key" => {
            let key = match rest {
                "tab" => Key::Tab,
                "enter" => Key::Return,
                "escape" => Key::Escape,
                "left" => Key::LeftArrow,
                "right" => Key::RightArrow,
                "back" => Key::Backspace,
                _ => return Err("unknown key".into()),
            };
            send(WindowEvent::KeyPressed { text: key.into() });
            send(WindowEvent::KeyReleased { text: key.into() });
        }
        "size" => {
            let (w, h) = (num.first().ok_or("needs w")?, num.get(1).ok_or("needs h")?);
            ui.window().set_size(slint::LogicalSize::new(*w, *h));
        }
        "shot" => {
            let p = ui.window().take_snapshot().map_err(|e| e.to_string())?;
            let mut out = format!("P6\n{} {}\n255\n", p.width(), p.height()).into_bytes();
            out.extend(p.as_slice().iter().flat_map(|c| [c.r, c.g, c.b]));
            std::fs::write(rest, out).map_err(|e| e.to_string())?;
        }
        // How many frames were drawn since the last time this was asked, and the longest wait between two.
        "frames" => {
            let all = FRAMES.take();
            let gaps: Vec<_> = all.windows(2).map(|w| w[1] - w[0]).collect();
            let (sum, worst) =
                (gaps.iter().sum::<std::time::Duration>(), gaps.iter().max().copied().unwrap_or_default());
            let average = gaps.len() as f32 / sum.as_secs_f32().max(0.001);
            return Ok(format!("{} frames, {average:.0} a second, longest wait {} ms", all.len(), worst.as_millis()));
        }
        "panic" => panic!("asked to by a test"),
        "quit" => {
            let _ = slint::quit_event_loop();
        }
        "state" => {
            let i = ui.window();
            return Ok(format!(
                "player={} max={} page={} open={} busy={}|{}|{:.2} notice={} visible={} edit={}",
                ui.get_player(),
                ui.get_is_maximized(),
                ui.get_page(),
                ui.get_open_world(),
                ui.get_busy_id(),
                ui.get_busy_text(),
                ui.get_busy_part(),
                ui.get_notice(),
                i.is_visible(),
                ui.get_edit_name()
            ));
        }
        _ => return Err("unknown command".into()),
    }
    Ok("ok".into())
}
