// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! The delivery cache: what the server delivers to the game (its news, a festival's pack), fetched into the folder the
//! runtime gives the game as its delivery directories, as Inkypaint's launcher fetches LinkSol's. The launcher does
//! not when a mod takes the game online, so the mod does. The runtime reads the folder each time the game asks, so
//! what comes during a game is seen in it.
//!
//! The server lists it at `/emulator/v1/bcat/<title>`: `{"directories": [{"name", "files": [{"name", "sha256"}]}]}`, and
//! each file is at `/emulator/v1/bcat/<title>/<directory>/<file>`, for the pass the seat uses. A file is fetched when
//! the folder has none of that content, checked against its SHA-256, and put in place whole.
//!
//! The folder holds what the server the player plays on delivers, and nothing else: after a list (or a 404, nothing),
//! the files and folders the list does not name go, so another server's news never stays. The mod's own files stay:
//! [`OWN`] in each region's folder, which the game needs to find, and anything at the folder's top. A server gets
//! [`MAX_TOTAL`] of the player's disk at most.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use infinity::http::{Http, Method, QUICK};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Splatoon 3, as the server names it.
const TITLE: &str = "0100c2500fc20000";
/// The limits of the delivery cache: folders, files in all, the size of one file and of all of them.
const MAX_FOLDERS: usize = 64;
const MAX_FILES: usize = 512;
const MAX_FILE: u64 = 16 << 20;
pub const MAX_TOTAL: u64 = 256 << 20;
/// The file the mod puts in each region's folder (`us-default/none.txt`): the game wants one there.
pub const OWN: &str = "none.txt";
/// How often a busy server is asked again for a file, and how long apart.
const BUSY_TRIES: usize = 3;
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a file may take to come.
const FILE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// What the mod knows of the files it holds, so that each is hashed once: by path, its length, time and SHA-256.
pub type Known = HashMap<PathBuf, (u64, SystemTime, String)>;

/// Whether a name may be one of the delivery cache's: no path, nothing hidden, no name Windows keeps for a device.
pub fn cache_name(n: &str) -> bool {
    const DEVICES: [&str; 6] = ["con", "prn", "aux", "nul", "com", "lpt"];
    let stem = n.split('.').next().unwrap_or_default().to_ascii_lowercase();
    let device = DEVICES[..4].contains(&stem.as_str())
        || (stem.len() == 4 && DEVICES[4..].contains(&&stem[..3]) && stem.as_bytes()[3].is_ascii_digit());
    (1..=31).contains(&n.len())
        && !n.starts_with('.')
        && !n.ends_with('.')
        && !device
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The files of a list the server gave: `(directory, file, sha256)`, of those whose names are good, at most
/// [`MAX_FILES`] in all. `None` when it is no list.
pub fn wanted(list: &Value) -> Option<Vec<(String, String, String)>> {
    let mut out = Vec::new();
    for dir in list.get("directories")?.as_array()?.iter().take(MAX_FOLDERS) {
        let Some(d) = dir["name"].as_str().filter(|d| cache_name(d)) else { continue };
        for file in dir["files"].as_array().into_iter().flatten() {
            let (Some(f), Some(sha)) = (file["name"].as_str().filter(|f| cache_name(f)), file["sha256"].as_str()) else { continue };
            let sha = sha.to_ascii_lowercase();
            if sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && out.len() < MAX_FILES {
                out.push((d.to_owned(), f.to_owned(), sha));
            }
        }
    }
    Some(out)
}

/// The SHA-256 of `file`, from what is known of it when its length and time are the same; `None` when it is not there.
fn sha_of(file: &Path, known: &mut Known) -> Option<(u64, String)> {
    let meta = std::fs::symlink_metadata(file).ok().filter(|m| m.is_file() && m.len() <= MAX_FILE)?;
    let time = meta.modified().ok()?;
    if let Some((len, _, sha)) = known.get(file).filter(|(len, at, _)| *len == meta.len() && *at == time) {
        return Some((*len, sha.clone()));
    }
    let sha = hex(&Sha256::digest(std::fs::read(file).ok()?));
    known.insert(file.to_owned(), (meta.len(), time, sha.clone()));
    Some((meta.len(), sha))
}

/// Puts `bytes` in `file` whole: into another file first, then in its place.
fn put(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension("part");
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, file)
}

/// Takes away what is in `folder`'s folders but not in `keep` (`(directory, file)`), and the folders left empty. The
/// mod's own files ([`OWN`], and the files at its top) stay. Links are taken away, never followed.
fn prune(folder: &Path, keep: &HashSet<(String, String)>, known: &mut Known) {
    let Ok(dirs) = std::fs::read_dir(folder) else { return };
    for dir in dirs.flatten() {
        let (path, name) = (dir.path(), dir.file_name().to_string_lossy().into_owned());
        let Ok(kind) = dir.file_type() else { continue };
        if kind.is_symlink() {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if !kind.is_dir() {
            continue;
        }
        let mut left = 0;
        for file in std::fs::read_dir(&path).into_iter().flatten().flatten() {
            let f = file.file_name().to_string_lossy().into_owned();
            let is_dir = file.file_type().is_ok_and(|t| t.is_dir());
            if !is_dir && (f == OWN || keep.contains(&(name.clone(), f))) {
                left += 1;
                continue;
            }
            known.remove(&file.path());
            let _ = if is_dir { std::fs::remove_dir_all(file.path()) } else { std::fs::remove_file(file.path()) };
        }
        if left == 0 {
            let _ = std::fs::remove_dir(&path);
        }
    }
}

/// Fetches what `server` delivers into `folder`, with `pass`, and takes away what it no longer delivers. Returns how
/// many files are new; `Err`: why not all, for the log (the files that could be fetched are there all the same).
pub fn fetch(http: &Http, server: &str, pass: &str, folder: &Path, known: &mut Known) -> Result<usize, String> {
    let bearer = format!("Bearer {pass}");
    let auth = [("Authorization", bearer.as_str())];
    let r = http.send(Method::Get, &format!("{server}/emulator/v1/bcat/{TITLE}"), &auth, None, QUICK)?;
    let list = match r.status {
        404 => Vec::new(),
        _ if !r.ok() => return Err(r.why()),
        _ => wanted(&r.body).ok_or("the list is not one (not JSON, or over 1 MiB)")?,
    };
    prune(folder, &list.iter().map(|(d, f, _)| (d.clone(), f.clone())).collect(), known);
    // What is there already counts first: the budget is for all the server delivers.
    let mut missing = Vec::new();
    let mut total = 0u64;
    for (dir, name, sha) in list {
        match sha_of(&folder.join(&dir).join(&name), known) {
            Some((len, got)) if got == sha => total += len,
            _ => missing.push((dir, name, sha)),
        }
    }
    let (mut new, mut first_error) = (0, None);
    for (dir, name, sha) in missing {
        let file = folder.join(&dir).join(&name);
        let left = MAX_FILE.min(MAX_TOTAL.saturating_sub(total));
        if left == 0 {
            first_error.get_or_insert(format!("{dir}/{name}: over the {} MiB the server may fill", MAX_TOTAL >> 20));
            continue;
        }
        let url = format!("{server}/emulator/v1/bcat/{TITLE}/{dir}/{name}");
        // A busy server (503) is asked again a few times, a few seconds apart.
        let mut asked = http.fetch(&url, &auth, left, FILE_WAIT);
        for _ in 0..BUSY_TRIES {
            if !matches!(asked, Ok((503, _))) {
                break;
            }
            std::thread::sleep(BUSY_WAIT);
            asked = http.fetch(&url, &auth, left, FILE_WAIT);
        }
        let got = asked
            .and_then(|(status, bytes)| match status {
                200..=299 if hex(&Sha256::digest(&bytes)) == sha => Ok(bytes),
                200..=299 => Err("not the content the list names".to_owned()),
                _ => Err(format!("HTTP {status}")),
            })
            .and_then(|bytes| put(&file, &bytes).map(|()| bytes.len() as u64).map_err(|e| e.to_string()));
        match got {
            Ok(len) => {
                total += len;
                new += 1;
            }
            Err(e) => {
                let _ = std::fs::remove_file(file.with_extension("part"));
                first_error.get_or_insert(format!("{dir}/{name}: {e}"));
            }
        }
    }
    first_error.map_or(Ok(new), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_good_names_and_hashes_are_taken() {
        let sha = hex(&Sha256::digest(b"x"));
        let list = json!({"directories": [
            {"name": "us-default", "files": [
                {"name": "news.bin", "sha256": sha},
                {"name": "../up", "sha256": sha},
                {"name": "short", "sha256": "abc"},
                {"name": "CON.txt", "sha256": sha},
                {"name": "lpt1", "sha256": sha},
                {"name": ".hidden", "sha256": sha},
            ]},
            {"name": "..", "files": [{"name": "a", "sha256": sha}]},
        ]});
        assert_eq!(wanted(&list), Some(vec![("us-default".to_owned(), "news.bin".to_owned(), sha)]));
        assert_eq!(wanted(&json!({})), None, "no list");
        assert!(cache_name("console.bin") && cache_name("lpt") && !cache_name("nul"));
    }

    #[test]
    fn a_file_is_put_whole_and_known_by_its_content() {
        let dir = std::env::temp_dir().join(format!("inkypaintmp-delivery-{}", std::process::id()));
        let file = dir.join("us-default").join("news.bin");
        put(&file, b"x").unwrap();
        let mut known = Known::new();
        assert_eq!(sha_of(&file, &mut known), Some((1, hex(&Sha256::digest(b"x")))));
        assert!(known.contains_key(&file), "hashed once");
        assert!(!file.with_extension("part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_the_server_no_longer_delivers_goes_and_the_mods_own_files_stay() {
        let dir = std::env::temp_dir().join(format!("inkypaintmp-prune-{}", std::process::id()));
        put(&dir.join("top.txt"), b"mine").unwrap();
        put(&dir.join("eu-default").join(OWN), b"no news").unwrap();
        put(&dir.join("us-default").join(OWN), b"no news").unwrap();
        put(&dir.join("us-default").join("news.bin"), b"kept").unwrap();
        put(&dir.join("us-default").join("old.bin"), b"gone").unwrap();
        put(&dir.join("other-server").join("pack.bin"), b"gone").unwrap();
        let keep = HashSet::from([("us-default".to_owned(), "news.bin".to_owned())]);
        prune(&dir, &keep, &mut Known::new());
        assert!(dir.join("top.txt").exists() && dir.join("us-default").join("news.bin").exists());
        assert!(!dir.join("us-default").join("old.bin").exists() && !dir.join("other-server").exists());
        prune(&dir, &HashSet::new(), &mut Known::new());
        assert!(!dir.join("us-default").join("news.bin").exists(), "a server that delivers nothing");
        for region in ["us-default", "eu-default"] {
            assert!(dir.join(region).join(OWN).exists(), "the game needs a file in {region}");
        }
        assert!(dir.join("top.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
