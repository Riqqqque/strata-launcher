//! The servers in every instance's own list, put together: who has them, what they say about themselves, and which
//! instance joins them.
use crate::store::{Instance, PRESETS, Res, Store, read_json, write_atomic};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    time::{Duration, Instant},
};

// Minecraft's own file format, as far as a server list needs it

/// Text stays as bytes, because Java writes some of it differently and nothing may get lost.
#[derive(Clone, PartialEq, Debug)]
enum Tag {
    /// A number of any kind: its type and its bytes.
    Plain(u8, Vec<u8>),
    Text(Vec<u8>),
    List(u8, Vec<Tag>),
    Group(Vec<(Vec<u8>, Tag)>),
}
struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        let (now, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(now.to_vec())
    }
    fn number(&mut self, n: usize) -> Option<usize> {
        Some(self.take(n)?.iter().fold(0, |a, b| a << 8 | *b as usize))
    }
    fn text(&mut self) -> Option<Vec<u8>> {
        let n = self.number(2)?;
        self.take(n)
    }
    fn tag(&mut self, kind: u8, deep: u8) -> Option<Tag> {
        if deep > 32 {
            return None;
        }
        Some(match kind {
            1 => Tag::Plain(kind, self.take(1)?),
            2 => Tag::Plain(kind, self.take(2)?),
            3 | 5 => Tag::Plain(kind, self.take(4)?),
            4 | 6 => Tag::Plain(kind, self.take(8)?),
            7 | 11 | 12 => {
                let mut head = self.take(4)?;
                let n = head.iter().fold(0usize, |a, b| a << 8 | *b as usize);
                head.extend(self.take(n.checked_mul(if kind == 7 { 1 } else { 4 * (kind as usize - 10) })?)?);
                Tag::Plain(kind, head)
            }
            8 => Tag::Text(self.text()?),
            9 => {
                let (of, n) = (self.number(1)? as u8, self.number(4)?);
                if of == 0 && n > 0 {
                    return None;
                }
                let mut all = vec![];
                for _ in 0..n {
                    all.push(self.tag(of, deep + 1)?);
                }
                Tag::List(of, all)
            }
            10 => {
                let mut all = vec![];
                loop {
                    match self.number(1)? as u8 {
                        0 => break Tag::Group(all),
                        k => {
                            let name = self.text()?;
                            all.push((name, self.tag(k, deep + 1)?));
                        }
                    }
                }
            }
            _ => return None,
        })
    }
}
impl Tag {
    fn kind(&self) -> u8 {
        match self {
            Tag::Plain(k, _) => *k,
            Tag::Text(_) => 8,
            Tag::List(..) => 9,
            Tag::Group(_) => 10,
        }
    }
    fn write(&self, out: &mut Vec<u8>) {
        let text = |t: &[u8], out: &mut Vec<u8>| {
            out.extend((t.len() as u16).to_be_bytes());
            out.extend(t);
        };
        match self {
            Tag::Plain(_, b) => out.extend(b),
            Tag::Text(t) => text(t, out),
            Tag::List(of, all) => {
                out.push(*of);
                out.extend((all.len() as u32).to_be_bytes());
                all.iter().for_each(|t| t.write(out));
            }
            Tag::Group(all) => {
                for (name, t) in all {
                    out.push(t.kind());
                    text(name, out);
                    t.write(out);
                }
                out.push(0);
            }
        }
    }
    fn get(&self, name: &str) -> Option<&Tag> {
        match self {
            Tag::Group(all) => all.iter().find(|(n, _)| n == name.as_bytes()).map(|(_, t)| t),
            _ => None,
        }
    }
    fn text(&self, name: &str) -> String {
        match self.get(name) {
            Some(Tag::Text(t)) => String::from_utf8_lossy(t).into_owned(),
            _ => String::new(),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Entry {
    name: String,
    address: String,
    icon: String,
}
fn parse(bytes: &[u8]) -> Option<(Vec<u8>, Tag)> {
    let mut r = Reader(bytes);
    if r.number(1)? != 10 {
        return None;
    }
    Some((r.text()?, r.tag(10, 0)?))
}
fn entries(bytes: &[u8]) -> Vec<Entry> {
    let Some((_, root)) = parse(bytes) else { return vec![] };
    let Some(Tag::List(_, all)) = root.get("servers") else { return vec![] };
    let one = |t: &Tag| Entry { name: t.text("name"), address: t.text("ip"), icon: t.text("icon") };
    // Hidden ones are what the player typed under "Direct connection".
    let hidden = |t: &&Tag| matches!(t.get("hidden"), Some(Tag::Plain(1, b)) if b[0] != 0);
    all.iter().filter(|t| !hidden(t)).map(one).filter(|e| !e.address.trim().is_empty()).collect()
}
/// The list with one more server at its end. Everything that was in it stays as it was.
fn with(bytes: Option<&[u8]>, name: &str, address: &str) -> Res<Vec<u8>> {
    let (root_name, mut root) = match bytes {
        None => (vec![], Tag::Group(vec![])),
        Some(b) => parse(b).ok_or("That instance's server list is damaged.")?,
    };
    let text = |s: &str| Tag::Text(s.as_bytes().to_vec());
    let new = Tag::Group(vec![(b"name".to_vec(), text(name)), (b"ip".to_vec(), text(address))]);
    let Tag::Group(all) = &mut root else { return Err("That instance's server list is damaged.".into()) };
    match all.iter_mut().find(|(n, _)| n == b"servers") {
        Some((_, Tag::List(of, servers))) => {
            *of = 10;
            servers.push(new);
        }
        _ => all.push((b"servers".to_vec(), Tag::List(10, vec![new]))),
    }
    let mut out = vec![10];
    out.extend((root_name.len() as u16).to_be_bytes());
    out.extend(&root_name);
    root.write(&mut out);
    Ok(out)
}

// All of them together

/// What the player did with a server from here.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct Known {
    /// The instance chosen for it. Empty lets Strata choose.
    with: String,
    joined: u64,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Server {
    pub name: String,
    pub address: String,
    pub icon: Vec<u8>,
    /// Instances that have it, the one that joins first.
    pub instances: Vec<String>,
    pub joined: u64,
}

/// The same server, however it was typed.
pub fn key(address: &str) -> String {
    let a = address.trim().to_lowercase();
    a.strip_suffix(":25565").unwrap_or(&a).trim_end_matches('.').to_string()
}
fn known(store: &Store) -> BTreeMap<String, Known> {
    read_json(&store.home.join("servers.json")).unwrap_or_default()
}
fn remember(store: &Store, address: &str, change: impl FnOnce(&mut Known)) -> Res<()> {
    let mut all = known(store);
    change(all.entry(key(address)).or_default());
    write_atomic(&store.home.join("servers.json"), &serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?)
}
pub fn choose(store: &Store, address: &str, id: &str) -> Res<()> {
    remember(store, address, |k| k.with = id.into())
}
pub fn joined(store: &Store, address: &str) -> Res<()> {
    remember(store, address, |k| k.joined = crate::store::now())
}

/// Every instance that can be played: presets first.
pub fn everyone(store: &Store) -> Vec<(String, Instance)> {
    let presets = PRESETS.iter().filter_map(|p| store.get(p.id).ok().map(|i| (p.id.to_string(), i)));
    presets.chain(store.instances()).collect()
}
fn list_of(store: &Store, id: &str) -> Option<Vec<u8>> {
    let file = fs::read(store.game_dir(id).join("servers.dat")).ok();
    // A preset that was never started will bring these.
    file.or_else(|| crate::defaults::servers(id).filter(|_| !store.game_dir(id).exists()).map(Vec::from))
}
pub fn all(store: &Store) -> Vec<Server> {
    let known = known(store);
    let mut all: BTreeMap<String, Server> = BTreeMap::new();
    let everyone = everyone(store);
    for (id, _) in &everyone {
        for e in list_of(store, id).map(|b| entries(&b)).unwrap_or_default() {
            let k = key(&e.address);
            let icon = STANDARD.decode(e.icon.trim_start_matches("data:image/png;base64,").trim()).unwrap_or_default();
            let s = all.entry(k.clone()).or_insert_with(|| Server {
                name: e.name.clone(),
                address: e.address.trim().into(),
                icon: vec![],
                instances: vec![],
                joined: known.get(&k).map_or(0, |k| k.joined),
            });
            if s.icon.is_empty() {
                s.icon = icon;
            }
            // Minecraft calls everything this until someone gives it a name.
            if s.name.trim().is_empty() || s.name == "Minecraft Server" {
                s.name = e.name;
            }
            if !s.instances.contains(id) {
                s.instances.push(id.clone());
            }
        }
    }
    let played = |id: &str| everyone.iter().find(|e| e.0 == id).map_or(0, |e| e.1.played);
    let mut out: Vec<Server> = all
        .into_iter()
        .map(|(k, mut s)| {
            s.instances.sort_by_key(|id| std::cmp::Reverse(played(id)));
            if let Some(with) = known.get(&k).map(|k| &k.with).filter(|w| store.exists(w)) {
                s.instances.retain(|id| id != with);
                s.instances.insert(0, with.clone());
            }
            if s.name.trim().is_empty() || s.name == "Minecraft Server" {
                s.name = s.address.clone();
            }
            s
        })
        .collect();
    out.sort_by_key(|s| (std::cmp::Reverse(s.joined), s.name.to_lowercase()));
    out
}

/// Adds a server to an instance's own list, where the game shows it too.
pub fn add(store: &Store, id: &str, name: &str, address: &str) -> Res<()> {
    let (name, address) = (name.trim(), address.trim());
    split(address)?;
    if crate::game::is_running(store, id) {
        return Err("That instance is running and would undo this. Close it first.".into());
    }
    let had = list_of(store, id);
    if had.as_deref().map(entries).unwrap_or_default().iter().any(|e| key(&e.address) == key(address)) {
        return Err("That instance already has this server.".into());
    }
    let new = with(had.as_deref(), if name.is_empty() { address } else { name }, address)?;
    let path = store.game_dir(id).join("servers.dat");
    fs::create_dir_all(store.game_dir(id)).map_err(|e| e.to_string())?;
    if path.is_file() {
        // The game keeps one of these as well.
        fs::copy(&path, path.with_file_name("servers.dat_old")).map_err(|e| e.to_string())?;
    }
    write_atomic(&path, &new)?;
    choose(store, address, id)
}

// Addresses

/// The host and, if there is one, the port.
pub fn split(address: &str) -> Res<(String, Option<u16>)> {
    const WRONG: &str = "That isn't a server address. It looks like play.example.com or 203.0.113.7:25570.";
    let a = address.trim();
    let (host, port) = if let Some(rest) = a.strip_prefix('[') {
        let (host, rest) = rest.split_once(']').ok_or(WRONG)?;
        (host, rest.strip_prefix(':'))
    } else if a.matches(':').count() == 1 {
        a.split_once(':').map(|(h, p)| (h, Some(p))).unwrap()
    } else {
        (a, None)
    };
    let fine = |c: char| c.is_alphanumeric() || ".-_:".contains(c);
    if host.is_empty() || host.len() > 253 || host.starts_with('-') || !host.chars().all(fine) {
        return Err(WRONG.into());
    }
    let port = port.map(|p| p.parse::<u16>().ok().filter(|p| *p > 0).ok_or(WRONG)).transpose()?;
    Ok((host.into(), port))
}
/// Where a server really is. Many have a note in the DNS that points somewhere else.
pub fn target(address: &str) -> Res<(String, u16)> {
    Ok(match split(address)? {
        (host, Some(port)) => (host, port),
        (host, None) => crate::win::srv(&format!("_minecraft._tcp.{host}")).unwrap_or((host, 25565)),
    })
}

// Asking a server how it is

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Status {
    pub online: u64,
    pub most: u64,
    pub ms: u32,
    pub says: String,
    pub icon: Vec<u8>,
}
fn var(mut n: u32, out: &mut Vec<u8>) {
    while n > 127 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn packet(body: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    var(body.len() as u32, &mut out);
    out.extend(body);
    out
}
fn read_var(from: &mut impl Read) -> Option<u32> {
    let mut n = 0;
    for i in 0..5 {
        let mut b = [0];
        from.read_exact(&mut b).ok()?;
        n |= u32::from(b[0] & 127) << (7 * i);
        if b[0] < 128 {
            return Some(n);
        }
    }
    None
}
fn read_packet(from: &mut impl Read, id: u32) -> Option<Vec<u8>> {
    let n = read_var(from)? as usize;
    if n > 2 << 20 {
        return None;
    }
    let mut body = vec![0; n];
    from.read_exact(&mut body).ok()?;
    let mut rest = &body[..];
    (read_var(&mut rest)? == id).then(|| rest.to_vec())
}
/// The same question Minecraft's own list asks.
pub fn ask(address: &str) -> Option<Status> {
    let (host, port) = target(address).ok()?;
    let wait = Duration::from_secs(5);
    let mut stream =
        (host.as_str(), port).to_socket_addrs().ok()?.find_map(|a| TcpStream::connect_timeout(&a, wait).ok())?;
    stream.set_read_timeout(Some(wait)).ok()?;
    stream.set_write_timeout(Some(wait)).ok()?;
    stream.set_nodelay(true).ok()?;
    let mut hello = vec![0];
    var(774, &mut hello);
    var(host.len() as u32, &mut hello);
    hello.extend(host.as_bytes());
    hello.extend(port.to_be_bytes());
    hello.push(1);
    let mut first = packet(&hello);
    first.extend(packet(&[0]));
    stream.write_all(&first).ok()?;
    // Slow drips must not hold this up forever.
    let mut limited = (&stream).take(4 << 20);
    let body = read_packet(&mut limited, 0)?;
    let mut rest = &body[..];
    let n = read_var(&mut rest)? as usize;
    let v: Value = serde_json::from_slice(rest.get(..n)?).ok()?;
    let sent = Instant::now();
    stream.write_all(&packet(&[&[1][..], &[0; 8]].concat())).ok()?;
    let pong = read_packet(&mut (&stream).take(64), 1);
    let ms = if pong.is_some() { sent.elapsed().as_millis() as u32 } else { 0 };
    let icon = v["favicon"].as_str().unwrap_or("").trim_start_matches("data:image/png;base64,").replace('\n', "");
    Some(Status {
        online: v["players"]["online"].as_u64().unwrap_or(0),
        most: v["players"]["max"].as_u64().unwrap_or(0),
        ms,
        says: line(&v["description"]),
        icon: STANDARD.decode(icon).unwrap_or_default(),
    })
}
/// A server's message as one plain line.
fn line(v: &Value) -> String {
    fn add(v: &Value, out: &mut String, deep: u8) {
        if deep > 16 {
            return;
        }
        match v {
            Value::String(s) => out.push_str(s),
            Value::Array(all) => all.iter().for_each(|v| add(v, out, deep + 1)),
            Value::Object(o) => {
                for key in ["text", "translate", "extra"] {
                    o.get(key).into_iter().for_each(|v| add(v, out, deep + 1));
                }
            }
            _ => {}
        }
    }
    let mut all = String::new();
    add(v, &mut all, 0);
    let mut out = String::new();
    let mut chars = all.chars();
    while let Some(c) = chars.next() {
        match c {
            '§' => drop(chars.next()),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Loader, tests::temp};
    use std::net::TcpListener;

    #[test]
    fn lists_are_read_and_added_to_without_losing_anything() {
        let first = with(None, "Practice", "Play.Example.com").unwrap();
        let mut second = with(Some(&first), "Ünïcode ✦", "203.0.113.7:25570").unwrap();
        assert_eq!(entries(&second).len(), 2);
        assert_eq!(entries(&second)[1].name, "Ünïcode ✦");
        // The game's own extras survive.
        let (_, mut root) = parse(&second).unwrap();
        if let Tag::Group(g) = &mut root {
            g.push((b"later".to_vec(), Tag::Plain(12, [vec![0, 0, 0, 2], vec![7; 16]].concat())));
            if let Tag::List(_, s) = &mut g[0].1
                && let Tag::Group(one) = &mut s[0]
            {
                one.push((b"hidden".to_vec(), Tag::Plain(1, vec![1])));
            }
        }
        second = vec![10, 0, 0];
        root.write(&mut second);
        let third = with(Some(&second), "C", "c.example").unwrap();
        assert_eq!(entries(&third).iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Ünïcode ✦", "C"]);
        assert!(parse(&third).unwrap().1.get("later") == root.get("later"));
        for n in 0..third.len() {
            assert!(parse(&third[..n]).is_none(), "cut off at {n}");
        }
        assert!(with(Some(b"junk"), "A", "a").is_err());
        assert!(entries(&[10, 0, 0, 9, 0, 1, b'x', 10, 255, 255, 255, 255]).is_empty());
    }
    #[test]
    fn the_same_server_is_listed_once_and_joins_with_the_right_instance() {
        let s = temp("servers");
        let a = s.create("A", "1.21.11", Loader::Fabric, &[]).unwrap();
        let b = s.create("B", "1.8.9", Loader::Forge, &[]).unwrap();
        add(&s, &a, "Practice", "play.example.com").unwrap();
        add(&s, &b, "", "PLAY.example.com:25565").unwrap();
        add(&s, &b, "Only B", "b.example.com").unwrap();
        assert!(add(&s, &a, "again", "play.example.com.").is_err());
        assert!(add(&s, &a, "bad", "not an address").is_err());
        let find = |k: &str| all(&s).into_iter().find(|x| key(&x.address) == k).unwrap();
        assert_eq!(find("play.example.com").instances, [b.clone(), a.clone()], "the last one chosen");
        choose(&s, "play.example.com", &a).unwrap();
        assert_eq!(find("play.example.com").instances[0], a);
        choose(&s, "play.example.com", "gone").unwrap();
        s.update(&b, |i| i.played = 50).unwrap();
        assert_eq!(find("play.example.com").instances[0], b, "the one played last");
        choose(&s, "b.example.com", &a).unwrap();
        assert_eq!(find("b.example.com").instances, [a, b], "one that doesn't have it can join too");
        joined(&s, "b.example.com").unwrap();
        assert_eq!(all(&s)[0].name, "Only B");
        assert!(all(&s).iter().any(|x| key(&x.address).contains("hypixel")), "from presets that were never started");
        fs::remove_dir_all(&s.home).unwrap();
    }
    #[test]
    fn addresses() {
        assert_eq!(split(" mc.example.net ").unwrap(), ("mc.example.net".into(), None));
        assert_eq!(split("1.2.3.4:99").unwrap(), ("1.2.3.4".into(), Some(99)));
        assert_eq!(split("[::1]:5").unwrap(), ("::1".into(), Some(5)));
        for bad in ["", "a b", "a:0", "a:x", "a:99999", "--demo", "a\"b", "http://x.y/z"] {
            assert!(split(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn a_server_is_asked_like_minecraft_does() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            assert!(read_packet(&mut s, 0).unwrap().ends_with(&[1]));
            assert!(read_packet(&mut s, 0).unwrap().is_empty());
            let json = r#"{"players":{"online":42,"max":100},"description":{"text":"§aHello  ","extra":[{"text":"wor"},"ld\n§lnow"]},"favicon":"data:image/png;base64,aGk="}"#;
            let mut body = vec![0];
            var(json.len() as u32, &mut body);
            body.extend(json.as_bytes());
            s.write_all(&packet(&body)).unwrap();
            let pong = read_packet(&mut s, 1).unwrap();
            s.write_all(&packet(&[&[1][..], &pong].concat())).unwrap();
        });
        let got = ask(&address).unwrap();
        assert_eq!(
            (got.online, got.most, got.says.as_str(), got.icon.as_slice()),
            (42, 100, "Hello world now", &b"hi"[..])
        );
        // One that answers with nonsense, and one that isn't there.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || listener.accept().unwrap().0.write_all(&[255; 64]).unwrap());
        assert!(ask(&address).is_none());
    }
}
