// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! For tests on this computer: what a launcher does for a player, without its window. It signs in with gamertag and
//! PIN, finds the server in the directory, takes a seat with a token of the Identity Provider's, starts the game with
//! the seat's ticket on its standard input, and holds the seat until the game ends.
//!
//!   dev_player <identity url> <directory url> <gamertag> <pin> [-- <program> <arguments>...]
//!
//! Without a program it takes the seat, says so and gives it back.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

struct Web(reqwest::Client);

impl Web {
    async fn ask(&self, method: &str, url: &str, bearer: Option<&str>, body: Option<Value>) -> Res<Value> {
        let mut r = self.0.request(method.parse()?, url).timeout(Duration::from_secs(10));
        if let Some(b) = bearer {
            r = r.bearer_auth(b);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let r = r.send().await?;
        let status = r.status();
        let text = r.text().await?;
        if !status.is_success() {
            return Err(format!("{method} {url}: {status}: {text}").into());
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

fn text(v: &Value, what: &str) -> Res<String> {
    v.as_str().map(str::to_owned).ok_or_else(|| format!("no {what} in the answer").into())
}

async fn play(args: &[String], program: Option<&[String]>) -> Res<i32> {
    let [identity, directory, name, pin] = args else {
        return Err("usage: dev_player <identity url> <directory url> <gamertag> <pin> [-- <program> <arguments>...]".into());
    };
    let web = Web(reqwest::Client::new());
    let game = inkypaintmp_rules::PRODUCT.game;

    let signed_in = web.ask("POST", &format!("{identity}/identity/v1/presence"), None, Some(json!({"name": name, "pin": pin}))).await?;
    let signed_in = text(&signed_in["token"], "sign-in token")?;
    let list = web.ask("GET", &format!("{directory}/v2/{game}/listings"), None, None).await?;
    let server = text(&list["items"][0]["endpoint"], "server")?;
    let token = web.ask("POST", &format!("{identity}/identity/v1/tokens"), Some(&signed_in), Some(json!({"aud": server}))).await?;
    let token = text(&token["token"], "identity token")?;
    let seat = web.ask("POST", &format!("{server}/seat/v1/sessions"), None, Some(json!({"identityToken": token, "modVersion": "dev"}))).await?;
    let (id, key) = (text(&seat["sessionId"], "session")?, text(&seat["sessionKey"], "session key")?);
    let mine = format!("{server}/seat/v1/sessions/{id}");
    if seat["state"] != "seated" {
        web.ask("DELETE", &mine, Some(&key), None).await?;
        return Err(format!("no seat free: {}", seat["state"]).into());
    }
    let ticket = text(&seat["ticket"]["token"], "ticket")?;
    let exp = seat["ticket"]["expiresAt"].as_u64().ok_or("no end of the ticket")?;
    // The account's name is the ticket's; the lobby makes the game's account id of it, and the game is told the same.
    let named = text(&seat["name"], "name")?;
    let account = lobby::account_id(&lobby::users::ticket_user_id(&named));
    eprintln!("{named}: seated at {server} ({}), account {account:016x}", list["items"][0]["name"]);

    let code = match program {
        None => 0,
        Some(program) => {
            let mut child = Command::new(&program[0]).args(&program[1..]).stdin(Stdio::piped()).spawn().map_err(|e| format!("{}: {e}", program[0]))?;
            // Dropped at once: the game reads to the end.
            write!(child.stdin.take().expect("piped"), "{account:016x}\n{exp}\n{ticket}\n")?;
            let mut last = tokio::time::Instant::now();
            loop {
                if let Some(status) = child.try_wait()? {
                    break status.code().unwrap_or(1);
                }
                if last.elapsed() >= Duration::from_secs(15) {
                    last = tokio::time::Instant::now();
                    if let Err(e) = web.ask("GET", &mine, Some(&key), None).await {
                        eprintln!("{named}: the seat: {e}");
                    }
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    };
    let _ = web.ask("DELETE", &mine, Some(&key), None).await;
    let _ = web.ask("DELETE", &format!("{identity}/identity/v1/presence"), Some(&signed_in), None).await;
    Ok(code)
}

#[tokio::main]
async fn main() {
    product::install(inkypaintmp_rules::PRODUCT);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (own, program) = match args.iter().position(|a| a == "--") {
        Some(at) => (&args[..at], Some(&args[at + 1..]).filter(|p| !p.is_empty())),
        None => (&args[..], None),
    };
    match play(own, program).await {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("dev_player: {e}");
            std::process::exit(1);
        }
    }
}
