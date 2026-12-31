//! Downloads. Every file is checked against its published checksum before it is put in place.
use crate::{
    log,
    store::{Res, read_json, write_atomic},
};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

pub const CANCELLED: &str = "Cancelled.";
const WORKERS: usize = 16;
const STALLED: Duration = Duration::from_secs(45);

pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .https_only(!cfg!(any(test, feature = "drive")))
            .user_agent(concat!("Strata/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(900)))
            .max_idle_connections_per_host(WORKERS)
            .build()
            .into()
    })
}

fn trouble(url: &str, e: impl std::fmt::Display) -> String {
    let host = url.split('/').nth(2).unwrap_or(url);
    let file = url.split('?').next().and_then(|u| u.rsplit('/').next()).unwrap_or("");
    format!("Couldn't download {file} from {host}. Check your connection and try again. ({e})")
}

/// Runs a request, trying again after short waits when the problem may pass.
fn request(url: &str, body: Option<&Value>, headers: &[(&str, &str)]) -> Res<Vec<u8>> {
    let mut last = String::new();
    for wait in [0, 1, 3] {
        std::thread::sleep(Duration::from_secs(wait));
        let sent = match body {
            None => headers.iter().fold(agent().get(url), |r, (k, v)| r.header(*k, *v)).call(),
            Some(b) => headers.iter().fold(agent().post(url), |r, (k, v)| r.header(*k, *v)).send_json(b),
        };
        match sent.and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec()) {
            Ok(b) => return Ok(b),
            Err(ureq::Error::StatusCode(c)) if c < 500 && c != 429 => return Err(trouble(url, format!("error {c}"))),
            Err(e) => {
                last = trouble(url, e);
                log::write(&last);
            }
        }
    }
    Err(last)
}

pub fn get(url: &str) -> Res<Vec<u8>> {
    request(url, None, &[])
}
pub fn get_json(url: &str) -> Res<Value> {
    serde_json::from_slice(&get(url)?).map_err(|e| trouble(url, e))
}
pub fn post_json(url: &str, body: &Value) -> Res<Value> {
    ask_json(url, Some(body), &[])
}
pub fn ask_json(url: &str, body: Option<&Value>, headers: &[(&str, &str)]) -> Res<Value> {
    serde_json::from_slice(&request(url, body, headers)?).map_err(|e| trouble(url, e))
}

/// Uses the saved copy when offline.
pub fn cached_json(url: &str, path: &Path) -> Res<Value> {
    match get_json(url) {
        Ok(v) => {
            write_atomic(path, v.to_string().as_bytes())?;
            Ok(v)
        }
        Err(e) => read_json(path).map_err(|_| e),
    }
}

/// Joins a path that came from a downloaded file, refusing anything that could leave `root`.
pub fn inside(root: &Path, rel: &str) -> Res<PathBuf> {
    let p = Path::new(rel);
    if rel.is_empty() || rel.contains(':') || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("Refused an unsafe path: {rel}"));
    }
    Ok(root.join(p))
}

fn hex(hash: Sha1) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
pub fn sha1_hex(bytes: &[u8]) -> String {
    hex(Sha1::new_with_prefix(bytes))
}
pub fn sha1_file(path: &Path) -> io::Result<String> {
    let (mut f, mut hash, mut buf) = (fs::File::open(path)?, Sha1::new(), vec![0; 256 << 10]);
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(hex(hash)),
            n => hash.update(&buf[..n]),
        }
    }
}
fn is_sha1(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone, Debug)]
pub struct Job {
    pub url: String,
    pub path: PathBuf,
    /// Without one, the `.sha1` file Maven servers publish next to each file is used.
    pub sha1: Option<String>,
    /// 0 when unknown.
    pub size: u64,
}

impl Job {
    /// From the `url`, `sha1` and `size` fields Mojang uses everywhere.
    pub fn new(v: &Value, path: PathBuf) -> Res<Self> {
        Ok(Self {
            url: v["url"].as_str().ok_or("A download is missing its address.")?.into(),
            path,
            sha1: v["sha1"].as_str().filter(|s| is_sha1(s)).map(Into::into),
            size: v["size"].as_u64().unwrap_or(0),
        })
    }
    fn ready(&self, deep: bool) -> bool {
        fs::metadata(&self.path).is_ok_and(|m| m.is_file() && (self.size == 0 || m.len() == self.size))
            && (!deep
                || self.published().is_ok_and(|s| sha1_file(&self.path).is_ok_and(|h| h.eq_ignore_ascii_case(&s))))
    }
    fn published(&self) -> Res<String> {
        if let Some(s) = &self.sha1 {
            return Ok(s.clone());
        }
        let text = String::from_utf8(get(&format!("{}.sha1", self.url))?).unwrap_or_default();
        let sum = text.split_whitespace().next().filter(|s| is_sha1(s));
        sum.map(Into::into).ok_or(format!("{} has no checksum, so it wasn't installed.", self.url))
    }
}

struct Batch {
    jobs: Vec<Job>,
    tmp: PathBuf,
    next: AtomicUsize,
    left: AtomicUsize,
    done: AtomicU64,
    halt: AtomicBool,
    failed: Mutex<Option<String>>,
}

impl Batch {
    fn work(&self) {
        while let Some(j) = self.jobs.get(self.next.fetch_add(1, Relaxed)) {
            let mut result = Ok(());
            for wait in [0, 1, 3] {
                std::thread::sleep(Duration::from_secs(wait));
                if self.halt.load(Relaxed) {
                    break;
                }
                result = self.fetch(j);
                if result.is_ok() {
                    break;
                }
            }
            if let Err(e) = result {
                if e != CANCELLED {
                    log::write(&format!("Download failed: {} -> {}: {e}", j.url, j.path.display()));
                }
                self.failed.lock().unwrap().get_or_insert(e);
                self.halt.store(true, Relaxed);
            }
            if self.halt.load(Relaxed) {
                break;
            }
        }
        self.left.fetch_sub(1, Relaxed);
    }

    fn fetch(&self, j: &Job) -> Res<()> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = j.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let want = j.published()?;
        let tmp = self.tmp.join(format!("{}.part", COUNT.fetch_add(1, Relaxed)));
        let mut len = 0;
        let mut run = || -> Res<()> {
            let save = |e: io::Error| format!("Couldn't save {}: {e}", j.path.display());
            let mut resp = agent().get(&j.url).call().map_err(|e| trouble(&j.url, e))?;
            let mut body = resp.body_mut().as_reader();
            fs::create_dir_all(&self.tmp).map_err(save)?;
            let (mut out, mut hash, mut buf) = (fs::File::create(&tmp).map_err(save)?, Sha1::new(), vec![0; 64 << 10]);
            loop {
                if self.halt.load(Relaxed) {
                    return Err(CANCELLED.into());
                }
                let n = body.read(&mut buf).map_err(|e| trouble(&j.url, e))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).map_err(save)?;
                hash.update(&buf[..n]);
                len += n as u64;
                self.done.fetch_add(n as u64, Relaxed);
                if j.size > 0 && len > j.size {
                    break;
                }
            }
            drop(out);
            if (j.size > 0 && len != j.size) || !hex(hash).eq_ignore_ascii_case(&want) {
                return Err(format!("{name} arrived damaged. Try again."));
            }
            fs::create_dir_all(j.path.parent().unwrap_or(Path::new("."))).map_err(save)?;
            fs::rename(&tmp, &j.path).map_err(save)
        };
        let result = run();
        if result.is_err() {
            self.done.fetch_sub(len, Relaxed);
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

/// Hears what is happening and how far along it is.
pub type Report = Box<dyn Fn(&str, f32) + Send>;

/// Reports progress and carries the cancel flag.
pub struct Task {
    pub stop: Arc<AtomicBool>,
    /// Hash every file again instead of trusting its size.
    pub deep: bool,
    pub report: Report,
}

impl Task {
    pub fn check(&self) -> Res<()> {
        if self.stop.load(Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
    }
    pub fn say(&self, text: &str) -> Res<()> {
        self.check()?;
        log::write(&text);
        (self.report)(text, 0.0);
        Ok(())
    }

    /// Downloads whatever isn't there yet. Finished files stay, so trying again picks up where it stopped.
    pub fn download(&self, tmp: &Path, label: &str, mut jobs: Vec<Job>) -> Res<()> {
        self.check()?;
        let mut seen = HashSet::new();
        jobs.retain(|j| seen.insert(j.path.clone()));
        if self.deep {
            let mut bad = vec![];
            for (i, j) in jobs.iter().enumerate() {
                self.check()?;
                if i % 32 == 0 {
                    (self.report)("Checking every file", i as f32 / jobs.len() as f32);
                }
                if !j.ready(true) {
                    bad.push(j.clone());
                }
            }
            jobs = bad;
        } else {
            jobs.retain(|j| !j.ready(false));
        }
        if jobs.is_empty() {
            return Ok(());
        }
        let total = jobs.iter().map(|j| j.size).sum::<u64>().max(1);
        let workers = WORKERS.min(jobs.len());
        let (count, began) = (jobs.len(), Instant::now());
        let batch = Arc::new(Batch {
            jobs,
            tmp: tmp.into(),
            next: AtomicUsize::new(0),
            left: AtomicUsize::new(workers),
            done: AtomicU64::new(0),
            halt: AtomicBool::new(false),
            failed: Mutex::new(None),
        });
        // Not scoped: a connection that hangs must never keep Cancel waiting.
        for _ in 0..workers {
            let b = batch.clone();
            std::thread::spawn(move || b.work());
        }
        let (mut last, mut moved) = ((0, 0), Instant::now());
        while batch.left.load(Relaxed) > 0 {
            if self.stop.load(Relaxed) {
                batch.halt.store(true, Relaxed);
                return Err(CANCELLED.into());
            }
            if let Some(e) = batch.failed.lock().unwrap().take() {
                return Err(e);
            }
            let now = (batch.done.load(Relaxed), batch.next.load(Relaxed));
            if now != last {
                (last, moved) = (now, Instant::now());
            } else if moved.elapsed() > STALLED {
                batch.halt.store(true, Relaxed);
                return Err("The download stopped moving. Check your connection and try again.".into());
            }
            (self.report)(label, (now.0 as f32 / total as f32).min(1.0));
            std::thread::sleep(Duration::from_millis(50));
        }
        batch.failed.lock().unwrap().take().map_or(Ok(()), Err)?;
        let (mb, time) = (batch.done.load(Relaxed) as f32 / 1048576.0, began.elapsed().as_secs_f32());
        log::write(&format!("{label}: {count} files, {mb:.1} MB in {time:.1} s"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Serves one fixed answer per path. `/stall` sends headers and then nothing.
    fn server() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                std::thread::spawn(move || {
                    let mut buf = [0; 2048];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = text.split(' ').nth(1).unwrap_or("").to_string();
                    let (code, body) = match path.as_str() {
                        "/good" | "/side" => ("200 OK", "hello".to_string()),
                        "/side.sha1" => ("200 OK", sha1_hex(b"hello")),
                        "/stall" => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhe");
                            std::thread::sleep(Duration::from_secs(20));
                            return;
                        }
                        _ => ("404 Not Found", String::new()),
                    };
                    let head =
                        format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all((head + &body).as_bytes());
                });
            }
        });
        base
    }
    fn task() -> Task {
        Task { stop: Arc::default(), deep: false, report: Box::new(|_, _| {}) }
    }
    fn job(base: &str, path: &str, to: &Path, sha1: Option<String>) -> Job {
        Job { url: format!("{base}{path}"), path: to.join("out.bin"), sha1, size: 0 }
    }

    #[test]
    fn only_files_that_match_their_checksum_are_kept() {
        let (s, base) = (crate::store::tests::temp("net"), server());
        let out = s.home.join("out.bin");
        let run = |j: Job| task().download(&s.home.join("tmp"), "x", vec![j]);
        assert!(run(job(&base, "/good", &s.home, Some("0".repeat(40)))).unwrap_err().contains("damaged"));
        assert!(!out.exists());
        // No checksum anywhere means it isn't installed.
        assert!(run(job(&base, "/good", &s.home, None)).is_err() && !out.exists());
        run(job(&base, "/side", &s.home, None)).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"hello");
        assert_eq!(fs::read_dir(s.home.join("tmp")).unwrap().count(), 0, "no leftovers");
        // Same size but changed: only the full check notices.
        fs::write(&out, b"jello").unwrap();
        let j = job(&base, "/good", &s.home, Some(sha1_hex(b"hello")));
        run(j.clone()).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"jello");
        Task { deep: true, ..task() }.download(&s.home.join("tmp"), "x", vec![j]).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"hello");
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn cancel_works_while_a_connection_hangs() {
        let (s, base) = (crate::store::tests::temp("stall"), server());
        let t = task();
        let stop = t.stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            stop.store(true, Relaxed);
        });
        let start = Instant::now();
        let e = t.download(&s.home.join("tmp"), "x", vec![job(&base, "/stall", &s.home, Some("0".repeat(40)))]);
        assert_eq!(e.unwrap_err(), CANCELLED);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    #[test]
    fn unsafe_paths_are_refused() {
        let root = Path::new("C:/x");
        for bad in ["", "../a", "a/../../b", "/a", "C:/a", "a:b", "\\\\srv\\a", "a/..\\..\\b"] {
            assert!(inside(root, bad).is_err(), "{bad}");
        }
        assert!(inside(root, "org/a/a-1.jar").is_ok());
    }
}
