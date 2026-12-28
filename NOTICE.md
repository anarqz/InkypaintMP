# Notice

InkypaintMP, Copyright (C) 2026 its contributors (anarqz). GNU AGPL-3.0-or-later (`LICENSE`), without any warranty. The source is
at https://github.com/anarqz/InkypaintMP.

**Additional permission for the mod** (section 7 of the AGPL): you may link or combine `rust/mod/` with a program that contains
code translated from a game, and convey the result, without placing that program's code under the AGPL. `rust/mod/` itself and your
changes to it stay under the AGPL.

What it is built with:

- `npln-protocol/` (https://github.com/anarqz/npln-protocol) and `npln/`, which is NobodyPlaysLonelyNow by anarqz
  (https://github.com/InfinityMP/NobodyPlaysLonelyNow), are git submodules under the GNU AGPL-3.0-or-later with the additional
  terms in their `ADDITIONAL-TERMS.md`. The server is built on them. The mod has nothing of them in it.
- `infinity-sdk/` is the Infinity SDK (https://github.com/InfinityMP/infinity-sdk), a git submodule, under the MIT licence. The mod
  and the Switch code use it.
- `rust/mod/src/abi.rs` follows the plugin headers of https://github.com/anarqz/Inkypaint (`dm/pc/aot/plugin/nx`, MIT).
- `nx/` is under the GNU GPL-3.0-or-later (`nx/LICENSE`).
- `compose.yaml`, `.env.example` and `deploy/docker/` come from NobodyPlaysLonelyNow's template.
- The Rust packages in the mod are under licences of their own. Their texts are in `LICENSES.txt` beside the mod; `rust/Cargo.lock`
  lists all packages.

There is nothing of the game in this repository or in a release.
