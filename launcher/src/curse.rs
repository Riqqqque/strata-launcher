//! CurseForge. Its API needs a key, which is confidential: it is never in the source, and answers aren't stored.
use crate::{
    mods::{Found, Kind, PAGE, Pick, enc},
    net::ask_json,
    store::{Loader, Res, Store, write_atomic},
    win,
};
use serde_json::{Value, json};
use std::fs;

const GAME: u32 = 432;
pub const APPLY: &str = "https://forms.monday.com/forms/dce5ccb7afda9a1c21dab1a1aa1d84eb?r=use1";
const NO_KEY: &str = "CurseForge needs an API key. Add one under Settings, Mods.";
/// How the error ends when only CurseForge itself may offer the file.
pub const ONLY_THERE: &str = "only allows downloads from CurseForge itself.";
/// Projects from here are written as `cf:123`, so they never mix with Modrinth's.
pub const MARK: &str = "cf:";

fn base() -> String {
    #[cfg(any(test, feature = "drive"))]
    if let Ok(url) = std::env::var("STRATA_CURSE_TEST") {
        return url;
    }
    "https://api.curseforge.com".into()
}

/// The player's own key first, then the one an official build was made with.
fn key(store: &Store) -> Option<String> {
    let own = fs::read(store.home.join("curseforge.dat")).ok().and_then(|b| win::unlock(&b));
    let own = own.and_then(|b| String::from_utf8(b).ok());
    own.or(option_env!("STRATA_CURSEFORGE_KEY").map(Into::into)).filter(|k| !k.is_empty())
}
pub fn ready(store: &Store) -> bool {
    key(store).is_some()
}
/// Keeps a key encrypted for this Windows user, after checking that CurseForge accepts it. Empty forgets it.
pub fn set_key(store: &Store, new: &str) -> Res<()> {
    let (file, new) = (store.home.join("curseforge.dat"), new.trim());
    if new.is_empty() {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't remove the key: {e}")),
            _ => Ok(()),
        };
    }
    if !new.is_ascii() || new.contains(char::is_whitespace) {
        return Err("That doesn't look like a CurseForge key.".into());
    }
    ask(new, &format!("/v1/games/{GAME}"), None).map_err(|e| {
        match e.contains("error 403") || e.contains("error 401") {
            true => "CurseForge didn't accept that key.".into(),
            false => e,
        }
    })?;
    write_atomic(&file, &win::lock(new.as_bytes())?)
}

fn ask(key: &str, path: &str, body: Option<&Value>) -> Res<Value> {
    ask_json(&format!("{}{path}", base()), body, &[("x-api-key", key), ("accept", "application/json")])
}
fn call(store: &Store, path: &str, body: Option<&Value>) -> Res<Value> {
    let key = key(store).ok_or(NO_KEY)?;
    ask(&key, path, body).map(|mut v| v["data"].take())
}

fn class(kind: Kind) -> u32 {
    match kind {
        Kind::Mod => 6,
        Kind::Resources => 12,
        Kind::Shaders => 6552,
        Kind::Modpack => 4471,
    }
}
/// The numbers CurseForge uses for loaders. Legacy Fabric and Ornithe have none.
fn loader_number(loader: Loader) -> Option<u32> {
    match loader {
        Loader::Forge => Some(1),
        Loader::Fabric | Loader::LegacyFabric => Some(4),
        Loader::Quilt => Some(5),
        Loader::NeoForge => Some(6),
        _ => None,
    }
}

pub fn search(
    store: &Store,
    kind: Kind,
    fit: Option<(&str, Loader)>,
    query: &str,
    at: usize,
) -> Res<(Vec<Found>, usize)> {
    let key = key(store).ok_or(NO_KEY)?;
    let mut path = format!(
        "/v1/mods/search?gameId={GAME}&classId={}&searchFilter={}&index={at}&pageSize={PAGE}&sortField=2&sortOrder=desc",
        class(kind),
        enc(query.trim())
    );
    if let Some((version, loader)) = fit {
        path += &format!("&gameVersion={}", enc(version));
        if let Some(n) = loader_number(loader).filter(|_| kind == Kind::Mod) {
            path += &format!("&modLoaderType={n}");
        }
    }
    let v = ask(&key, &path, None)?;
    let found = v["data"].as_array().into_iter().flatten().map(found).collect();
    // The API stops at 10,000 results.
    Ok((found, v["pagination"]["totalCount"].as_u64().unwrap_or(0).min(10_000 - PAGE as u64) as usize))
}
fn found(v: &Value) -> Found {
    let text = |v: &Value| v.as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    Found {
        project: format!("{MARK}{}", v["id"]),
        title: text(&v["name"]),
        text: text(&v["summary"]),
        icon: v["logo"]["thumbnailUrl"].as_str().or(v["logo"]["url"].as_str()).unwrap_or("").into(),
    }
}

fn number(project: &str) -> Res<u64> {
    project.strip_prefix(MARK).unwrap_or(project).parse().map_err(|_| "That isn't a CurseForge project.".into())
}
pub fn page(store: &Store, project: u64) -> String {
    let v = call(store, &format!("/v1/mods/{project}"), None).unwrap_or_default();
    let link = v["links"]["websiteUrl"].as_str().filter(|u| u.starts_with("https://www.curseforge.com/"));
    link.map_or(format!("https://www.curseforge.com/projects/{project}"), Into::into)
}
pub fn titles(store: &Store, projects: &[u64]) -> Vec<Found> {
    let v = call(store, "/v1/mods", Some(&json!({ "modIds": projects }))).unwrap_or_default();
    v.as_array().into_iter().flatten().map(found).collect()
}

/// The best file of a project for this instance. `None` when none fits.
pub fn best(store: &Store, project: &str, kind: Kind, fit: Option<(&str, Loader)>) -> Res<Option<Pick>> {
    let id = number(project)?;
    let mut path = format!("/v1/mods/{id}/files?pageSize=50");
    if let Some((version, loader)) = fit {
        path += &format!("&gameVersion={}", enc(version));
        if let Some(n) = loader_number(loader).filter(|_| kind == Kind::Mod) {
            path += &format!("&modLoaderType={n}");
        }
    }
    let v = call(store, &path, None)?;
    let mut all: Vec<&Value> = v.as_array().into_iter().flatten().filter(|f| f["isAvailable"] != false).collect();
    all.sort_by_key(|f| std::cmp::Reverse(f["fileDate"].as_str().unwrap_or("").to_string()));
    let Some(f) = all.iter().find(|f| f["releaseType"] == 1).or(all.first()) else { return Ok(None) };
    let deps = f["dependencies"].as_array().into_iter().flatten().filter(|d| d["relationType"] == 3);
    let mut pick = file(f)?;
    pick.needs = deps.map(|d| format!("{MARK}{}", d["modId"])).collect();
    if pick.url.is_empty() {
        let name = titles(store, &[id]).pop().map_or("This one".into(), |t| t.title);
        return Err(format!("{name}'s author {ONLY_THERE}"));
    }
    Ok(Some(pick))
}

/// Reads one file. Its address stays empty when the author doesn't allow other launchers.
fn file(f: &Value) -> Res<Pick> {
    let sha1 = f["hashes"].as_array().into_iter().flatten().find(|h| h["algo"] == 1);
    let url = f["downloadUrl"].as_str().unwrap_or("");
    let host = url.strip_prefix("https://").and_then(|u| u.split('/').next()).unwrap_or("");
    let ours =
        host.ends_with(".forgecdn.net") || (cfg!(any(test, feature = "drive")) && url.starts_with("http://127.0.0.1:"));
    if !url.is_empty() && !ours {
        return Err("CurseForge pointed to an unexpected address, so nothing was installed.".into());
    }
    Ok(Pick {
        project: format!("{MARK}{}", f["modId"]),
        file: f["fileName"].as_str().unwrap_or("").into(),
        url: url.replace(' ', "%20"),
        sha1: sha1.and_then(|h| h["value"].as_str()).unwrap_or("").to_lowercase(),
        size: f["fileLength"].as_u64().unwrap_or(0),
        needs: vec![],
    })
}
/// Looks up the exact files a modpack lists.
pub fn files(store: &Store, ids: &[u64]) -> Res<Vec<Pick>> {
    let mut all = vec![];
    for some in ids.chunks(50) {
        let v = call(store, "/v1/mods/files", Some(&json!({ "fileIds": some })))?;
        for f in v.as_array().into_iter().flatten() {
            all.push(file(f)?);
        }
    }
    Ok(all)
}
/// What kind each project is, so a pack's shaders and resource packs land in the right folder.
pub fn kinds(store: &Store, projects: &[u64]) -> Res<Vec<(u64, Kind)>> {
    let mut all = vec![];
    for some in projects.chunks(50) {
        let v = call(store, "/v1/mods", Some(&json!({ "modIds": some })))?;
        for m in v.as_array().into_iter().flatten() {
            let of = [Kind::Resources, Kind::Shaders].into_iter().find(|k| m["classId"] == class(*k));
            all.push((m["id"].as_u64().unwrap_or(0), of.unwrap_or(Kind::Mod)));
        }
    }
    Ok(all)
}

/// Finds which of these files CurseForge has. Returns their fingerprint with the project and file number.
pub fn recognize(store: &Store, prints: &[u32]) -> Res<Vec<(u32, u64, u64)>> {
    if prints.is_empty() {
        return Ok(vec![]);
    }
    let v = call(store, &format!("/v1/fingerprints/{GAME}"), Some(&json!({ "fingerprints": prints })))?;
    let hits = v["exactMatches"].as_array().into_iter().flatten().map(|m| &m["file"]);
    let one = |f: &Value| Some((f["fileFingerprint"].as_u64()? as u32, f["modId"].as_u64()?, f["id"].as_u64()?));
    Ok(hits.filter_map(one).collect())
}

/// CurseForge's own checksum: MurmurHash2 over the file without its white space.
pub fn fingerprint(bytes: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let data: Vec<u8> = bytes.iter().copied().filter(|b| ![9, 10, 13, 32].contains(b)).collect();
    let mut h = 1 ^ data.len() as u32;
    let (parts, rest) = data.as_chunks::<4>();
    for p in parts {
        let mut k = u32::from_le_bytes(*p).wrapping_mul(M);
        k = (k ^ (k >> 24)).wrapping_mul(M);
        h = h.wrapping_mul(M) ^ k;
    }
    if !rest.is_empty() {
        rest.iter().enumerate().for_each(|(i, b)| h ^= (*b as u32) << (8 * i));
        h = h.wrapping_mul(M);
    }
    h = (h ^ (h >> 13)).wrapping_mul(M);
    h ^ (h >> 15)
}

/// Icons may only be shown, not kept on disk.
pub fn is_icon(url: &str) -> bool {
    url.starts_with("https://media.forgecdn.net/")
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_ignore_white_space() {
        assert_eq!(fingerprint(b"hello world\r\n"), fingerprint(b"helloworld"));
        assert_ne!(fingerprint(b"hello"), fingerprint(b"hellp"));
        // Known values of MurmurHash2 with seed 1.
        assert_eq!(fingerprint(b""), 1540447798);
    }
    #[test]
    fn only_their_own_servers_are_used() {
        let f = |url: &str| {
            file(&json!({ "id": 5, "modId": 7, "fileName": "a b.jar", "downloadUrl": url,
            "hashes": [{ "algo": 2, "value": "m" }, { "algo": 1, "value": "ABC" }] }))
        };
        let ok = f("https://edge.forgecdn.net/files/1/2/a b.jar").unwrap();
        assert_eq!((ok.project.as_str(), ok.sha1.as_str()), ("cf:7", "abc"));
        assert!(ok.url.ends_with("a%20b.jar"));
        assert!(f("https://evil.example/a.jar").is_err() && f("https://forgecdn.net.evil.example/a.jar").is_err());
        assert_eq!(file(&json!({ "downloadUrl": null })).unwrap().url, "");
    }
}
