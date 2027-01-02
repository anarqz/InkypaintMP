# InkypaintMP

Online play for [Inkypaint](https://github.com/anarqz/Inkypaint), through the game's own menus: the plaza, the lobby and
private battles, with your Infinity account and your Infinity friends. This repository has the mod, the server, and
the patch for the Nintendo Switch. Part of [InfinityMP](https://github.com/InfinityMP).

**There is an official server**, "Infinity Official" in the launcher: `https://inkypaintmp.anarqz.dev`, in São Paulo, with 50 places. [You can run one too](#run-a-server), for your friends or for everybody.

This is a first version. Two players on one PC have met in the lobby and played a whole private battle. Nobody has tried a
full room of eight yet, two players at home in different places, or the relay for players who can't reach each other directly.

## Play

You need Windows and [this project's version of Inkypaint](https://github.com/anarqz/Inkypaint/releases), set up with update 12.0.1. The usual one can't load this mod yet.

**With the [Infinity Launcher](https://infinitymp.dev)**: install the game there, sign in, choose a server, press Play.

**On a Nintendo Switch** that runs homebrew, with the game's version 12.0.1: install the patch in the
[Infinity app for the Switch](https://github.com/InfinityMP/infinity-switch), and sign in there.

**By hand:**

1. Unpack `InkypaintMP-<version>.zip` from [Releases](https://github.com/anarqz/InkypaintMP/releases) into the `mods` folder of
   the game's data.
2. Write `inkypaintmp` into `plugins.txt` beside `mods`. Without that line the mod does not run.
3. Write `server=https://inkypaintmp.anarqz.dev`, or another server's address, into `mod-settings/inkypaintmp.ini`, also beside `mods`.
4. Sign in to Infinity in the launcher once.

**In the game**, Shift+Tab (or Home on a controller) opens Inkypaint's overlay. **For the controls and more settings**, open
Inkypaint's own launcher from the arrow beside Play. Play itself goes straight into the game, with the same settings.

The game says "InkypaintMP: online." when you have a place on the server. Then go to the lobby. Friends on Infinity are friends in
the game, and see each other's private battles there.

### Known issues

- **A new player's private battles are locked** the first time they come to the lobby. Close the game and start it again: then
  they are open.
- Only private battles are tested. The other modes need as many players as the game always asks for, all on the same server.
- The Shoal (local play) makes Inkypaint crash.
- A friend whom you add while you play shows up after you start the game again.

## Run a server

On a Linux computer with a public IPv4 address, Docker, and a domain that points to it:

    git clone --recurse-submodules https://github.com/anarqz/InkypaintMP
    cd InkypaintMP
    cp .env.example .env      # set INKYPAINTMP_PUBLIC_IP and INKYPAINTMP_DOMAIN
    docker compose --profile https up -d --build

Players then choose `https://<your domain>`. With `INKYPAINTMP_ANNOUNCE=true` it is in every player's launcher.

These ports have to be open:

| Port | What for |
|---|---|
| TCP 80 and 443 | places on the server, over HTTPS |
| TCP 8905 and 8906 | the lobby |
| UDP 10025 | finding out how players reach each other |
| UDP 3478 and 49152 to 49407 | the relay |

Three things to know:

- **HTTPS is needed.** The mod asks for a place over HTTPS only. `INKYPAINTMP_ENDPOINT` in `.env.example` is for a proxy of your
  own.
- **Players sign in with Infinity.** A server with accounts of its own does not work with this mod.
- Battles go from player to player. The server brings the players together, and relays only what can't go directly.

Without Docker, build `rust/` and run `server host --help`. Settings of your own go into `server.local.toml` in the data folder.
Keep that folder safe: it has the server's keys.

### What the server keeps

One SQLite database, `inkypaintmp.db`, in the folder `saves` where the server runs. `INKYPAINTMP_SAVES` names another folder, which a
service that may not write there needs. In it are each player's Infinity name and id, when they first and last played, their save, their
records, their plaza posts with the drawings, their likes and their reports. The save files of version 0.2.0 and before are taken into it
at the first start, and stay where they are.

**Plaza posts are seen by everybody on the server.** The server keeps the last 20 of each player and the last 2,000 of all. To look after
them, also while the server runs (with Docker: `docker compose exec server inkypaintmp-entrypoint server plaza list`):

    server plaza list                   # the posts, the newest first
    server plaza picture <post> <file>  # write a post's picture into a file
    server plaza remove <post>
    server plaza block <player>         # nobody sees the player's posts, and they can write no more; also: unblock, blocked
    server plaza reports                # what players reported
    server plaza backup <file>          # a copy of the database: don't copy the file itself while the server runs

### Splatfests

A festival is made from a file of `key = value` lines, and the database keeps it with the teams players pick and what comes of their
matches:

    server fest put <file>    # make a festival, or change one (one with a pack: add --with-pack)
    server fest list
    server fest show <id>     # its count so far; its keys are never shown
    server fest remove <id>   # with its picks and matches

```
id = JUEA-00001
title = Which is best?
alpha = Hot Chocolate | 🍫
bravo = Candy Cane
charlie = Gingerbread
open = 2027-01-10T00:00:00Z
start = 2027-01-12T16:00:00Z
mid = 2027-01-13T16:00:00Z
end = 2027-01-14T16:00:00Z
close = 2027-01-14T16:10:00Z
```

Without a `pack`, a festival is one of the web alone: Inkypaint's overlay shows it, with its results. The game shows one only with its
pack and the keys of each part of it (`notice_key`, `start_key`, `alpha_key`, `bravo_key`, `charlie_key`, `winners_key`). Every game is
then told of it and fetches the pack from its delivery cache. The mod (0.3.0 and newer) fills that from the server's delivery folder,
`INKYPAINTMP_BCAT`, as `0100c2500fc20000/<folder>/<file>` (the title in lower case), up to 256 MiB. So `put` takes a festival with
a pack only with `--with-pack`: give it once the pack is in that folder and the players have a mod that fetches it. Nobody has made
such a pack of their own yet.

Only the matches of festival battles count (their mode is `fest_match_*`), for the players the lobby had in them, with the winner most of
their consoles report.

### Inkypaint's overlay

The lobby also serves the pages Inkypaint's overlay reads (matchmaking, friends, festivals) when `INKYPAINTMP_WEB_LISTEN` says where,
with `INKYPAINTMP_IDENTITY_URL` and `INKYPAINTMP_WEB_AUDIENCE` (the seat's address). Docker sets them, and its Caddy sends
`/matchmaking/*`, `/emulator/v1/*` and `/api/v1/inklink/*` there. Without Docker, a reverse proxy of your own has to do the same.
`INKYPAINTMP_MODERATORS` names the moderators. A server with other addresses, or an Identity Provider with other URLs, names them in
`INKYPAINTMP_WEB_ALSO_ACCEPT` and `INKYPAINTMP_IDENTITY_ALSO_ISSUER` (by commas), as the seat's `also_accept` and `also_issuer`.

## Build

    git submodule update --init
    cargo test --manifest-path rust/Cargo.toml
    cargo build --release --manifest-path rust/Cargo.toml
    python tools/release/package.py          # dist/InkypaintMP-<version>.zip, on Windows

- `rust/mod/` is the mod, a [plugin](https://github.com/anarqz/Inkypaint/blob/main/dm/pc/PLUGINS.md) of Inkypaint.
- `rust/rules/` has what this game needs from a server; `rust/server/` is the server. They are built on
  [npln-protocol](https://github.com/anarqz/npln-protocol) and
  [NobodyPlaysLonelyNow](https://github.com/InfinityMP/NobodyPlaysLonelyNow).
- `nx/` is [the patch for the Switch](nx/README.md).
- `tools/dev/` starts a whole network on your own PC, with made-up players: `network.ps1`, then `game.ps1` for each of them.

## Rules

- No game data in this repository: code only.
- Nothing here contacts the official servers of a platform or a game studio.
- Not affiliated with, endorsed by or connected to the game's platform holder, publisher or developer.

## License

GNU AGPL-3.0-or-later (`LICENSE`), and GPL-3.0-or-later for `nx/`. `NOTICE.md` says where the code comes from. A server that you run
from this code is under the AGPL: players who use it over the network must be offered its source.
