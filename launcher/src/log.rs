//! What the launcher did, in `logs/launcher.log`. The last five runs are kept.
use crate::store::Store;
use std::{
    fmt::Display,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

static FILE: Mutex<Option<fs::File>> = Mutex::new(None);
const KEEP: usize = 5;

pub fn folder(store: &Store) -> PathBuf {
    store.home.join("logs")
}
pub fn path(store: &Store) -> PathBuf {
    folder(store).join("launcher.log")
}
/// Written when the launcher itself crashes, and moved aside once the player has been told.
fn crash_mark(store: &Store) -> PathBuf {
    folder(store).join("launcher-crash.txt")
}

/// Starts a fresh log and catches crashes of the launcher. Returns whether the last run ended in one.
pub fn start(store: &Store) -> bool {
    let dir = folder(store);
    let _ = fs::create_dir_all(&dir);
    let old = |n: usize| if n == 0 { path(store) } else { dir.join(format!("launcher-{n}.log")) };
    for n in (0..KEEP - 1).rev() {
        let _ = fs::rename(old(n), old(n + 1));
    }
    *FILE.lock().unwrap() = fs::File::create(path(store)).ok();
    write(&format!(
        "Strata {} on {}, {} MB of memory, data in {}",
        env!("CARGO_PKG_VERSION"),
        crate::win::version(),
        crate::win::total_ram_mb(),
        store.home.display()
    ));
    let mark = crash_mark(store);
    let crashed = mark.is_file();
    if crashed {
        write(&"The last run ended in a crash. Details are in launcher-crash-last.txt and launcher-1.log.");
        let _ = fs::rename(&mark, dir.join("launcher-crash-last.txt"));
    }
    std::panic::set_hook(Box::new(move |info| {
        let trace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let text = format!("Strata {} crashed in thread {thread}: {info}\n{trace}", env!("CARGO_PKG_VERSION"));
        let _ = fs::write(&mark, clean(&text));
        write(&text);
    }));
    crashed
}

/// Adds a line with the time. Safe to call from anywhere, including a crash.
pub fn write(text: &dyn Display) {
    let line = format!("[{}] {}\r\n", crate::win::clock(), clean(&text.to_string()));
    if cfg!(debug_assertions) && !cfg!(test) {
        eprint!("{line}");
    }
    // Never wait here: the crash handler may run while this is locked.
    if let Ok(mut f) = FILE.try_lock()
        && let Some(f) = f.as_mut()
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Takes out what nobody should share by accident: the Windows user name and login tokens.
pub fn clean(text: &str) -> String {
    let mut out = text.to_string();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = home.to_string_lossy().into_owned();
        for h in [home.replace('\\', "\\\\"), home.replace('\\', "/"), home] {
            if h.len() > 3 {
                out = out.replace(&h, "%USERPROFILE%");
            }
        }
    }
    for key in ["--accessToken ", "accessToken=", "access_token\":\"", "Session ID is ", "Bearer ", "SignedJWT: "] {
        let mut from = 0;
        while let Some(at) = out[from..].find(key).map(|i| i + from + key.len()) {
            let end = out[at..].find(|c: char| c.is_whitespace() || "\"',&)".contains(c)).map_or(out.len(), |i| i + at);
            out.replace_range(at..end, "(hidden)");
            from = at;
        }
    }
    // Any other login token, wherever a game or mod printed it: they all start like this.
    let mut from = 0;
    while let Some(at) = out[from..].find("eyJ").map(|i| i + from) {
        let end =
            out[at..].find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c))).map_or(out.len(), |i| i + at);
        if end - at > 40 {
            out.replace_range(at..end, "(hidden)");
        }
        from = at + 3;
    }
    out
}

/// The end of a text file, at most `limit` bytes, starting at a whole line.
pub fn tail(path: &Path, limit: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = fs::File::open(path)?;
        let len = f.metadata()?.len();
        let mut b = vec![];
        f.seek(SeekFrom::Start(len.saturating_sub(limit)))?;
        f.take(limit).read_to_end(&mut b)?;
        if len > limit {
            let cut = b.iter().position(|c| *c == b'\n').map_or(0, |i| i + 1);
            b.drain(..cut);
        }
        Ok(b)
    };
    String::from_utf8_lossy(&read().unwrap_or_default()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_tokens_are_taken_out() {
        let home = std::env::var("USERPROFILE").unwrap();
        let text = format!(
            "at {home}\\x and {} --accessToken eyJ.abc --demo Session ID is token:1:2)",
            home.replace('\\', "/")
        );
        let out = clean(&text);
        assert!(!out.contains(&home) && !out.contains("eyJ") && !out.contains("token:1"), "{out}");
        assert!(out.contains("--accessToken (hidden) --demo"), "{out}");
        let token = format!("eyJ{}.sig-_1", "a".repeat(50));
        assert_eq!(clean(&format!("mod says '{token}' and eyJshort")), "mod says '(hidden)' and eyJshort");
    }
    #[test]
    fn a_tail_starts_at_a_whole_line() {
        let s = crate::store::tests::temp("tail");
        let p = s.home.join("a.log");
        fs::write(&p, "first line\nsecond\nthird").unwrap();
        assert_eq!(tail(&p, 16), "second\nthird");
        assert_eq!(tail(&p, 999), "first line\nsecond\nthird");
        assert_eq!(tail(&s.home.join("none"), 9), "");
        fs::remove_dir_all(&s.home).unwrap();
    }
}
