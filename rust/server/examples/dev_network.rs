// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! For tests on this computer: a network of its own, with made-up players.
//!
//! - An Identity Provider: Infinity's own code, with the players given here, all friends of each other. Nothing is kept.
//! - A server directory in Beholder's place, which takes no server on a private address: it lists the one seat server
//!   given here, as Beholder would.
//!
//!   dev_network <identity ip:port> <directory ip:port> <seat server url> <gamertag:pin>...

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use identity::http::{system_clock, Accounts, NoSeats};
use identity::privacy::Policy;
use identity::provider::{router, Provider};
use identity::registry::Registry;
use identity::token::Issuer;
use serde_json::{json, Value};

const USAGE: &str = "usage: dev_network <identity ip:port> <directory ip:port> <seat server url> <gamertag:pin>...";

/// The directory: the seat server's address, and how to ask it who plays.
#[derive(Clone)]
struct Directory {
    seat: String,
    http: reqwest::Client,
}

async fn games() -> Json<Value> {
    let p = inkypaintmp_rules::PRODUCT;
    Json(json!({"items": [{"id": p.game, "title": p.name, "kind": "server", "listed": 1}]}))
}

async fn listings(State(d): State<Directory>, Path(game): Path<String>) -> Result<Json<Value>, StatusCode> {
    if game != inkypaintmp_rules::PRODUCT.game {
        return Err(StatusCode::NOT_FOUND);
    }
    let status: Option<Value> = match d.http.get(format!("{}/seat/v1/status", d.seat)).send().await {
        Ok(r) => r.json().await.ok(),
        Err(_) => None,
    };
    // A server that does not answer is not listed, as one that stopped announcing.
    let items: Vec<Value> = status
        .iter()
        .map(|s| {
            json!({
                "id": "dev", "name": s["name"], "region": "local", "version": inkypaintmp_rules::PRODUCT.version,
                "players": s["seated"], "capacity": s["seatsTotal"], "meta": {"queued": s["queued"]},
                "endpoint": d.seat, "identity": s["identity"],
            })
        })
        .collect();
    Ok(Json(json!({"game": game, "kind": "server", "items": items})))
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [identity_at, directory_at, seat, players @ ..] = args.as_slice() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let at = |a: &str| -> SocketAddr {
        let at: SocketAddr = a.parse().expect(USAGE);
        // The PINs are no secret here.
        assert!(at.ip().is_loopback(), "{a}: this computer only (127.0.0.1)");
        at
    };
    let (identity_at, directory_at) = (at(identity_at), at(directory_at));
    let url = format!("http://{identity_at}");

    let clock = system_clock();
    let now = clock() / 1000;
    let registry = Registry::open(None, &[], 365).expect("the accounts");
    let mut names: Vec<&str> = Vec::new();
    for player in players {
        let (name, pin) = player.split_once(':').expect(USAGE);
        registry.register_with(name, Some(pin), now, true).unwrap_or_else(|e| panic!("{name}: {e}"));
        for other in &names {
            registry.request_friend(name, other, now).expect("a friend request");
            registry.accept_friend(other, name, now).expect("a friend");
        }
        names.push(name);
    }
    let accounts = Accounts::new(registry, None, clock, Arc::new(NoSeats)).with_privacy(Policy::new("Nothing is kept: it all goes when this program ends.", false));
    let issuer = Issuer::new(&url, "dev1", ed25519_dalek::SigningKey::from_bytes(&rand_seed()), 600);
    let provider = router(Provider::new(accounts, issuer, "Dummy network"));

    let directory = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/v2/games", get(games))
        .route("/v2/:game/listings", get(listings))
        .with_state(Directory { seat: seat.trim_end_matches('/').to_owned(), http: reqwest::Client::new() });

    let one = tokio::net::TcpListener::bind(identity_at).await.expect("the Identity Provider's port");
    let two = tokio::net::TcpListener::bind(directory_at).await.expect("the directory's port");
    println!("identity on {url}\ndirectory on http://{directory_at}\nplayers: {}", names.join(", "));
    let (one, two) = tokio::join!(
        async { axum::serve(one, provider.into_make_service_with_connect_info::<SocketAddr>()).await },
        async { axum::serve(two, directory).await },
    );
    one.and(two).expect("served");
}

/// A new key for each run.
fn rand_seed() -> [u8; 32] {
    ticket::Issuer::generate().to_bytes()
}
