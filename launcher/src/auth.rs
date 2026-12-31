//! Signing in: Microsoft in the player's own browser, then Xbox, then Minecraft.
//! Strata never sees the password. What it keeps is encrypted for this Windows user.
use crate::{
    log,
    net::{CANCELLED, Task, agent, get},
    store::{Res, Store, write_atomic},
    win,
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Strata's own Microsoft app, see docs/SIGN-IN.md. Not a secret. A fork needs its own, or an empty one for demo mode.
const CLIENT_ID: &str = "7ba0b0fd-5bbc-4687-afe8-60165d25b207";
const PATIENCE: Duration = Duration::from_secs(600);
const AGAIN: &str = "Your sign-in has ended. Sign in again under Settings, Account.";

/// Where each step happens. Tests put their own server here.
struct Services {
    client: String,
    microsoft: String,
    xbox: String,
    xsts: String,
    minecraft: String,
}

fn services() -> Option<Services> {
    #[cfg(any(test, feature = "drive"))]
    if let Ok(url) = std::env::var("STRATA_AUTH_TEST") {
        return Some(Services::all_at(&url));
    }
    (!CLIENT_ID.is_empty()).then(|| Services {
        client: CLIENT_ID.into(),
        microsoft: "https://login.microsoftonline.com/consumers/oauth2/v2.0".into(),
        xbox: "https://user.auth.xboxlive.com".into(),
        xsts: "https://xsts.auth.xboxlive.com".into(),
        minecraft: "https://api.minecraftservices.com".into(),
    })
}

/// Mojang asks launchers to check who owns the game before anything starts. Only our own tests may use the demo.
pub fn needed(store: &Store) -> bool {
    available() && !cfg!(feature = "drive") && load(store).is_none()
}

/// Whether this build can sign in at all.
pub fn available() -> bool {
    services().is_some()
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Account {
    pub name: String,
    pub uuid: String,
    pub token: String,
    pub xuid: String,
    refresh: String,
    /// When `token` runs out, in seconds since 1970.
    until: u64,
}

impl Account {
    /// What the demo is started with.
    pub fn nobody() -> Self {
        Self { name: "Player".into(), uuid: "0".repeat(32), token: "0".into(), ..Default::default() }
    }
}

fn file(store: &Store) -> PathBuf {
    store.home.join("account.dat")
}
/// The player's skin, for the small face next to the name.
pub fn skin(store: &Store) -> PathBuf {
    store.home.join("cache/skin.png")
}
pub fn load(store: &Store) -> Option<Account> {
    let bytes = win::unlock(&fs::read(file(store)).ok()?)?;
    serde_json::from_slice(&bytes).ok()
}
fn save(store: &Store, a: &Account) -> Res<()> {
    write_atomic(&file(store), &win::lock(&serde_json::to_vec(a).map_err(|e| e.to_string())?)?)
}
pub fn sign_out(store: &Store) -> Res<()> {
    let _ = fs::remove_file(skin(store));
    match fs::remove_file(file(store)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("Couldn't sign out: {e}")),
        _ => Ok(()),
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn enc(s: &str) -> String {
    crate::mods::enc(s)
}

enum Body<'a> {
    None,
    Form(&'a [(&'a str, &'a str)]),
    Json(Value),
}

/// Sends one step and returns its status and answer. `Err` only means the service couldn't be reached.
fn call(url: &str, bearer: Option<&str>, body: Body) -> Res<(u16, Value)> {
    let auth = bearer.map(|b| format!("Bearer {b}")).unwrap_or_default();
    let sent = match body {
        Body::None => {
            let r = agent().get(url).config().http_status_as_error(false).build();
            r.header("Authorization", &auth).call()
        }
        Body::Form(f) => agent().post(url).config().http_status_as_error(false).build().send_form(f.iter().copied()),
        Body::Json(v) => {
            let r = agent().post(url).config().http_status_as_error(false).build();
            r.header("Accept", "application/json").send_json(v)
        }
    };
    let host = url.split('/').nth(2).unwrap_or(url);
    let reach = |e| format!("Couldn't reach {host} to sign in. Check your connection and try again. ({e})");
    let mut r = sent.map_err(reach)?;
    let code = r.status().as_u16();
    let text = r.body_mut().with_config().limit(1 << 20).read_to_vec().map_err(reach)?;
    if code >= 500 || code == 429 {
        return Err(format!("{host} is having trouble right now. Try again in a few minutes. (error {code})"));
    }
    Ok((code, serde_json::from_slice(&text).unwrap_or_default()))
}

/// Something a service didn't accept. Only the error's own name is logged, never the answer.
fn refused(step: &str, code: u16, v: &Value) -> String {
    let why =
        ["error", "XErr", "errorMessage"].iter().find_map(|k| v.get(*k)).map(Value::to_string).unwrap_or_default();
    log::write(&format!("Sign-in: {step} answered {code} {why}"));
    format!("{step} didn't accept the sign-in. Try again. (error {code} {})", why.trim_matches('"')).replace(" )", ")")
}

fn text(v: &Value, what: &str) -> Res<String> {
    v.as_str().filter(|s| !s.is_empty()).map(Into::into).ok_or(format!("The sign-in answer has no {what}. Try again."))
}

impl Services {
    #[cfg(any(test, feature = "drive"))]
    fn all_at(url: &str) -> Self {
        let url = url.trim_end_matches('/').to_string();
        Self { client: "test".into(), microsoft: url.clone(), xbox: url.clone(), xsts: url.clone(), minecraft: url }
    }

    fn page(&self, back: &str, state: &str, proof: &str) -> String {
        let query = [
            ("client_id", self.client.as_str()),
            ("response_type", "code"),
            ("redirect_uri", back),
            ("scope", "XboxLive.signin offline_access"),
            ("state", state),
            ("code_challenge", &B64.encode(Sha256::digest(proof))),
            ("code_challenge_method", "S256"),
            ("prompt", "select_account"),
        ];
        let query: Vec<_> = query.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect();
        format!("{}/authorize?{}", self.microsoft, query.join("&"))
    }

    fn microsoft(&self, form: &[(&str, &str)]) -> Res<(String, String)> {
        let all: Vec<_> = [("client_id", self.client.as_str()), ("scope", "XboxLive.signin offline_access")]
            .into_iter()
            .chain(form.iter().copied())
            .collect();
        let (code, v) = call(&format!("{}/token", self.microsoft), None, Body::Form(&all))?;
        if v["error"] == "invalid_grant" {
            log::write(&"Sign-in: Microsoft says the saved sign-in is no longer valid");
            return Err(AGAIN.into());
        }
        if code != 200 {
            return Err(refused("Microsoft", code, &v));
        }
        Ok((text(&v["access_token"], "token")?, text(&v["refresh_token"], "refresh token")?))
    }

    /// From a Microsoft token to a Minecraft account.
    fn minecraft(&self, (token, refresh): (String, String)) -> Res<(Account, Option<String>)> {
        let ask = json!({
            "Properties": { "AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": format!("d={token}") },
            "RelyingParty": "http://auth.xboxlive.com", "TokenType": "JWT"
        });
        let (code, xbox) = call(&format!("{}/user/authenticate", self.xbox), None, Body::Json(ask))?;
        if code != 200 {
            return Err(refused("Xbox", code, &xbox));
        }
        let ask = json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [text(&xbox["Token"], "Xbox token")?] },
            "RelyingParty": "rp://api.minecraftservices.com/", "TokenType": "JWT"
        });
        let (code, xsts) = call(&format!("{}/xsts/authorize", self.xsts), None, Body::Json(ask))?;
        if code != 200 {
            let e = refused("Xbox", code, &xsts);
            return Err(match xsts["XErr"].as_u64() {
                Some(2148916233) => {
                    "This Microsoft account has no Xbox profile yet. Sign in once at xbox.com, then try again.".into()
                }
                Some(2148916235) => {
                    "Xbox isn't available in this account's country, so Minecraft can't sign in.".into()
                }
                Some(2148916236 | 2148916237) => {
                    "Xbox needs this account's age to be confirmed. Do that at xbox.com, then try again.".into()
                }
                Some(2148916238) => {
                    "This is a child account. An adult has to add it to a Microsoft family first.".into()
                }
                _ => e,
            });
        }
        let claims = &xsts["DisplayClaims"]["xui"][0];
        let identity = format!("XBL3.0 x={};{}", text(&claims["uhs"], "user")?, text(&xsts["Token"], "Xbox token")?);
        let url = format!("{}/authentication/login_with_xbox", self.minecraft);
        let (code, mc) = call(&url, None, Body::Json(json!({ "identityToken": identity })))?;
        if code != 200 {
            let e = refused("Minecraft", code, &mc);
            return Err(if code == 403 { "Mojang hasn't approved Strata for sign-in yet.".into() } else { e });
        }
        let token = text(&mc["access_token"], "Minecraft token")?;
        let (code, me) = call(&format!("{}/minecraft/profile", self.minecraft), Some(&token), Body::None)?;
        if code == 404 {
            return Err("This account doesn't have Minecraft: Java Edition, or hasn't chosen a player name yet.".into());
        }
        if code != 200 {
            return Err(refused("Minecraft", code, &me));
        }
        let skins = me["skins"].as_array().map(Vec::as_slice).unwrap_or_default();
        let skin = skins.iter().find(|s| s["state"] == "ACTIVE").and_then(|s| s["url"].as_str());
        let account = Account {
            name: text(&me["name"], "player name")?,
            uuid: text(&me["id"], "player id")?,
            token,
            xuid: claims["xid"].as_str().unwrap_or("").into(),
            refresh,
            until: now() + mc["expires_in"].as_u64().unwrap_or(0),
        };
        Ok((account, skin.map(|s| s.replace("http://", "https://"))))
    }

    fn finish(&self, store: &Store, tokens: (String, String)) -> Res<Account> {
        let (account, face) = self.minecraft(tokens)?;
        save(store, &account)?;
        // Only decoration, so a problem here is no reason to fail.
        if let Some(png) = face.and_then(|url| get(&url).ok()) {
            let _ = write_atomic(&skin(store), &png);
        }
        Ok(account)
    }
}

/// Opens Microsoft's page in the browser and waits for the player to come back.
pub fn sign_in(store: &Store, task: &Task, open: impl Fn(&str) -> Res<()>) -> Res<Account> {
    let s = services().ok_or("Strata can't sign in yet.")?;
    let (state, proof) = (B64.encode(win::random()?), B64.encode(win::random()?));
    let busy = |e| format!("Couldn't listen for the browser: {e}");
    let ear = TcpListener::bind("127.0.0.1:0").map_err(busy)?;
    let port = ear.local_addr().map_err(busy)?.port();
    // "localhost" can mean either address, depending on the browser.
    let ears: Vec<_> = [Some(ear), TcpListener::bind(("::1", port)).ok()].into_iter().flatten().collect();
    for e in &ears {
        e.set_nonblocking(true).map_err(busy)?;
    }
    let back = format!("http://localhost:{port}");
    log::write(&"Sign-in: waiting for the browser");
    open(&s.page(&back, &state, &proof))?;
    let began = Instant::now();
    let code = loop {
        task.check()?;
        if began.elapsed() > PATIENCE {
            return Err("Signing in took too long. Try again.".into());
        }
        if let Some(answer) = ears.iter().filter_map(|e| e.accept().ok()).find_map(|(peer, _)| hear(peer, &state)) {
            break answer?;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    task.say("Signing in")?;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", &back),
        ("code_verifier", &proof),
    ];
    let account = s.finish(store, s.microsoft(&form)?)?;
    log::write(&"Sign-in: done");
    Ok(account)
}

/// Reads one request from the browser. `None` when it isn't the answer to this sign-in.
fn hear(mut peer: TcpStream, state: &str) -> Option<Res<String>> {
    let _ = peer.set_nonblocking(false);
    let _ = peer.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = peer.set_write_timeout(Some(Duration::from_secs(2)));
    let (mut head, mut buf) = (vec![], [0; 4096]);
    while head.len() < 32 << 10 && !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match peer.read(&mut buf) {
            Ok(n) if n > 0 => head.extend(&buf[..n]),
            _ => break,
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let query = head.strip_prefix("GET ").and_then(|h| h.split(' ').next()?.split_once('?')).map_or("", |q| q.1);
    let value = |key: &str| query.split('&').find_map(|p| p.strip_prefix(key)?.strip_prefix('=')).map(decode);
    let ours = value("state").is_some_and(|s| s == state);
    let answer = match (ours, value("code"), value("error")) {
        (true, Some(code), _) => Some(Ok(code)),
        (true, _, Some(e)) if e == "access_denied" => Some(Err(CANCELLED.to_string())),
        (true, _, Some(e)) => Some(Err(refused("Microsoft", 400, &json!({ "error": e })))),
        _ => None,
    };
    let (status, title, note) = match &answer {
        Some(Ok(_)) => {
            ("200 OK", "You can go back to Strata", "Strata is finishing the sign-in. You can close this tab.")
        }
        Some(Err(_)) => ("200 OK", "Nothing was signed in", "Go back to Strata to try again. You can close this tab."),
        None => ("404 Not Found", "Nothing here", "This page only answers Strata's own sign-in."),
    };
    let page = include_str!("../assets/signed-in.html").replace("{title}", title).replace("{note}", note);
    let _ = write!(
        peer,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    answer
}

fn decode(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok())).flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The account to play with, renewed when it is about to run out. `None` when nobody is signed in.
pub fn current(store: &Store, task: &Task) -> Res<Option<Account>> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap();
    let (Some(s), Some(a)) = (services(), load(store)) else { return Ok(None) };
    if a.until > now() + 3600 {
        return Ok(Some(a));
    }
    task.say("Signing in")?;
    let tokens = s.microsoft(&[("grant_type", "refresh_token"), ("refresh_token", &a.refresh)]);
    match tokens.and_then(|t| s.finish(store, t)) {
        Ok(new) => Ok(Some(new)),
        // Without a connection the game still opens your own worlds.
        Err(e) if e.starts_with("Couldn't reach") => {
            log::write(&format!("Playing with the saved sign-in: {e}"));
            Ok(Some(a))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicU16, Ordering::Relaxed},
    };

    /// Plays all four services. `trouble` makes one of them refuse.
    fn server(trouble: &'static str) -> Services {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut p in l.incoming().flatten() {
                let (mut got, mut buf) = (vec![], [0; 8192]);
                let _ = p.set_read_timeout(Some(Duration::from_millis(60)));
                while let Ok(n @ 1..) = p.read(&mut buf) {
                    got.extend(&buf[..n]);
                }
                let got = String::from_utf8_lossy(&got).into_owned();
                let path = got.split(' ').nth(1).unwrap_or("").to_string();
                let (code, body) = match path.as_str() {
                    "/token" if trouble == "expired" => (400, json!({"error": "invalid_grant"})),
                    "/token" => {
                        let right = got.contains("client_id=test")
                            && (got.contains("code=c%2F1&") || got.contains("refresh_token=r"));
                        (if right { 200 } else { 400 }, json!({"access_token": "ms", "refresh_token": "r2"}))
                    }
                    "/user/authenticate" => (if got.contains("d=ms") { 200 } else { 400 }, json!({"Token": "xbl"})),
                    "/xsts/authorize" if trouble == "child" => (401, json!({"XErr": 2148916238u64})),
                    "/xsts/authorize" => {
                        (200, json!({"Token": "xsts", "DisplayClaims": {"xui": [{"uhs": "h", "xid": "7"}]}}))
                    }
                    "/authentication/login_with_xbox" if trouble == "unapproved" => {
                        (403, json!({"errorMessage": "Invalid app registration"}))
                    }
                    "/authentication/login_with_xbox" => (
                        if got.contains("XBL3.0 x=h;xsts") { 200 } else { 401 },
                        json!({"access_token": "mc", "expires_in": 86400}),
                    ),
                    "/minecraft/profile" if trouble == "unowned" => (404, json!({"error": "NOT_FOUND"})),
                    "/minecraft/profile" => (
                        if got.to_lowercase().contains("bearer mc") { 200 } else { 401 },
                        json!({"id": "abc", "name": "Steve"}),
                    ),
                    _ => (404, Value::Null),
                };
                let body = body.to_string();
                let _ =
                    write!(p, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        Services::all_at(&base)
    }
    fn run(trouble: &'static str) -> Res<Account> {
        let s = server(trouble);
        let form = [("grant_type", "authorization_code"), ("code", "c/1"), ("x", "y")];
        s.microsoft(&form).and_then(|t| s.minecraft(t)).map(|a| a.0)
    }

    #[test]
    fn every_step_leads_to_a_player() {
        let a = run("").unwrap();
        assert_eq!((a.name.as_str(), a.uuid.as_str(), a.token.as_str(), a.xuid.as_str()), ("Steve", "abc", "mc", "7"));
        assert!(a.refresh == "r2" && a.until > now() + 80_000);
    }
    #[test]
    fn refusals_are_explained() {
        for (trouble, words) in [
            ("expired", "Sign in again"),
            ("child", "child account"),
            ("unapproved", "hasn't approved Strata"),
            ("unowned", "doesn't have Minecraft: Java Edition"),
        ] {
            let e = run(trouble).err().unwrap();
            assert!(e.contains(words), "{trouble}: {e}");
        }
    }
    #[test]
    fn a_saved_account_is_encrypted_and_goes_away() {
        let store = crate::store::tests::temp("auth");
        let a = Account {
            name: "Steve".into(),
            token: "very-secret".into(),
            refresh: "also-secret".into(),
            ..Default::default()
        };
        save(&store, &a).unwrap();
        let raw = fs::read(file(&store)).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("secret"));
        assert_eq!(load(&store).unwrap().token, "very-secret");
        fs::write(file(&store), b"damaged").unwrap();
        assert!(load(&store).is_none());
        sign_out(&store).unwrap();
        assert!(!file(&store).exists() && sign_out(&store).is_ok());
        fs::remove_dir_all(&store.home).unwrap();
    }
    #[test]
    fn only_our_own_answer_from_the_browser_counts() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = Arc::new(AtomicU16::new(l.local_addr().unwrap().port()));
        let ask = |query: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", port.load(Relaxed))).unwrap();
            write!(c, "GET /?{query} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            let answer = hear(l.accept().unwrap().0, "s1");
            let mut page = String::new();
            c.read_to_string(&mut page).unwrap();
            (answer, page)
        };
        let (a, page) = ask("code=a%2Bb&state=s1");
        assert_eq!(a.unwrap().unwrap(), "a+b");
        assert!(page.contains("go back to Strata") && !page.contains("a+b"));
        assert!(ask("code=evil&state=other").0.is_none());
        assert!(ask("").0.is_none());
        assert_eq!(ask("error=access_denied&state=s1").0.unwrap().unwrap_err(), CANCELLED);
    }
    #[test]
    fn the_browser_gets_a_proof_and_never_the_secret() {
        let url = Services::all_at("https://x").page(
            "http://localhost:5",
            "st",
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        );
        // The example from the PKCE standard, RFC 7636.
        assert!(url.contains("code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"), "{url}");
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A5") && !url.contains("dBjftJeZ"));
    }
}
