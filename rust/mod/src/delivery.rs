// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! The delivery cache: what the server delivers to the game (its news, a festival's pack), fetched into the folder the
//! runtime gives the game as its delivery directories, as Inkypaint's launcher fetches LinkSol's. The launcher does
//! not when a mod takes the game online, so the mod does.
//!
//! The server lists it at `/emulator/v1/bcat/<title>`: `{"directories": [{"name", "files": [{"name", "sha256"}]}]}`, and
//! each file is at `/emulator/v1/bcat/<title>/<directory>/<file>`, for the pass the seat uses. A file is fetched when
//! the folder has none of that content, checked against its SHA-256, and put in place whole. Nothing else in the
//! folder is taken away: the mod's own files (`none.txt`) stay. What is fetched during a game is there for the next one
//! at least; whether the runtime reads the folder again while the game runs is not known.

use std::path::Path;

use infinity::http::{Http, Method, QUICK};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Splatoon 3, as the server names it.
const TITLE: &str = "0100c2500fc20000";
/// The limits of the launcher's delivery cache.
const MAX_FOLDERS: usize = 64;
const MAX_FILES: usize = 256;
const MAX_FILE: u64 = 16 << 20;
/// How long a file may take to come.
const FILE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether a name may be one of the delivery cache's: no path, nothing hidden.
pub fn cache_name(n: &str) -> bool {
    (1..=31).contains(&n.len()) && n != "." && n != ".." && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The files of a list the server gave: `(directory, file, sha256)`, of those whose names are good.
pub fn wanted(list: &Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for dir in list["directories"].as_array().into_iter().flatten().take(MAX_FOLDERS) {
        let Some(d) = dir["name"].as_str().filter(|d| cache_name(d)) else { continue };
        for file in dir["files"].as_array().into_iter().flatten().take(MAX_FILES) {
            let (Some(f), Some(sha)) = (file["name"].as_str().filter(|f| cache_name(f)), file["sha256"].as_str()) else { continue };
            let sha = sha.to_ascii_lowercase();
            if sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                out.push((d.to_owned(), f.to_owned(), sha));
            }
        }
    }
    out
}

/// Whether `file` holds the content of `sha`.
fn has(file: &Path, sha: &str) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.len() <= MAX_FILE) && std::fs::read(file).is_ok_and(|b| hex(&Sha256::digest(b)) == sha)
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

/// Fetches what `server` delivers into `folder`, with `pass`. Returns how many files are new; `Err`: why not, for the
/// log. A server that delivers nothing (404) is no error.
pub fn fetch(http: &Http, server: &str, pass: &str, folder: &Path) -> Result<usize, String> {
    let bearer = format!("Bearer {pass}");
    let auth = [("Authorization", bearer.as_str())];
    let r = http.send(Method::Get, &format!("{server}/emulator/v1/bcat/{TITLE}"), &auth, None, QUICK)?;
    if r.status == 404 {
        return Ok(0);
    }
    if !r.ok() {
        return Err(r.why());
    }
    let mut new = 0;
    for (dir, name, sha) in wanted(&r.body) {
        let file = folder.join(&dir).join(&name);
        if has(&file, &sha) {
            continue;
        }
        let (status, bytes) = http.fetch(&format!("{server}/emulator/v1/bcat/{TITLE}/{dir}/{name}"), &auth, MAX_FILE, FILE_WAIT)?;
        if !(200..300).contains(&status) {
            return Err(format!("{dir}/{name}: HTTP {status}"));
        }
        if hex(&Sha256::digest(&bytes)) != sha {
            return Err(format!("{dir}/{name}: not the content the list names"));
        }
        put(&file, &bytes).map_err(|e| format!("{}: {e}", file.display()))?;
        new += 1;
    }
    Ok(new)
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
            ]},
            {"name": "..", "files": [{"name": "a", "sha256": sha}]},
        ]});
        assert_eq!(wanted(&list), [("us-default".to_owned(), "news.bin".to_owned(), sha)]);
        assert!(wanted(&json!({})).is_empty());
    }

    #[test]
    fn a_file_is_put_whole_and_known_by_its_content() {
        let dir = std::env::temp_dir().join(format!("inkypaintmp-delivery-{}", std::process::id()));
        let file = dir.join("us-default").join("news.bin");
        put(&file, b"x").unwrap();
        assert!(has(&file, &hex(&Sha256::digest(b"x"))));
        assert!(!has(&file, &hex(&Sha256::digest(b"y"))));
        assert!(!file.with_extension("part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
