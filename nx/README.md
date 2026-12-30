# InkypaintMP for the Switch

The patch that lets the game on a Nintendo Switch play on InkypaintMP servers, together with the players on a PC. The
Infinity app for the Switch installs it, signs the player in and lets them choose a server.

It is for the game's version 12.0.1, on a console that runs homebrew. There is nothing of the game in this folder, and nothing
here removes a game's copy protection.

## How it works

The patch is made with the Switch kit of the [Infinity SDK](https://github.com/InfinityMP/infinity-sdk/tree/main/switch), which is
in `infinity-sdk/`. It is one code module that the game loads beside its own (`exefs/subsdk4`). It has functions under the same names as
a few of the system's, so the game calls these instead:

| What the game does | What the patch does |
|---|---|
| looks up its online servers | gives it the address of the InkypaintMP server. Every other name is refused, so the game reaches nobody else |
| asks which certificate authorities to trust | adds the InkypaintMP server's to them, for this game alone |
| asks for the player's online account | signs in to Infinity as the player who signed in to the app, and gives the game their place on the server and their gamertag |
| asks for the player's friends | gives it their friends on Infinity. The game shows a private battle to friends only |
| waits for the news of its region | gives it a folder without news. The game doesn't open its lobby without one |

It never writes to the console's memory or to the game's files, and changes nothing for other games. In any other version of
the game it stays offline.

The app leaves two small files for it: `romfs/infinity/login.txt`, a key that is good for playing only, and
`romfs/infinity/server.txt`, the server that the player chose or the closest one. No server is named in the patch: the game asks
Infinity's directory where the servers are, each time it goes online. It plays on the one from the app while that is listed, or
else on an official one.

What belongs to this game, and not to the kit, is here:

| | |
|---|---|
| `patch.toml` | which game it is, how players sign in, and what the game asks the console for |
| `facts.toml` | numbers that tell this version of the game from any other, written by `build.py look` |
| `game.h`, `game_test.h` | the rules for its names and its NAT check, and their tests |

## Known limits

- After choosing another server in the app, start the game again.
- A friend whom you add while you play can take a minute to show up.
- Both names of the NAT check lead to one address, as on the PC. So the game takes every router for an open one, and may not use the
  relay where it should.
- A console in the server's own network can't play on it.

## Build

Python 3.11 with `pip install cryptography`, and LLVM with `clang`, `ld.lld` and `llvm-ar` (the one inside Visual Studio will do):

    git submodule update --init infinity-sdk
    python infinity-sdk/switch/build.py make nx

It runs the tests (on Windows) and makes `rust/target/nx/inkypaintmp/nx-patch.zip`, with the version from `VERSION`. With
`--game <the game's ExeFS folder>` it also checks that the game will use the patch as planned. To put a build of your own on a
console, sign it with a key of your own:

    python infinity-sdk/switch/build.py key my.key
    python infinity-sdk/switch/build.py sign rust/target/nx/inkypaintmp/nx-patch.zip --key my.key

Keep that key out of any repository. The app takes updates of a patch only from the key that signed the first one.

## Licence

The files in this folder are under the GNU GPL-3.0-or-later (`LICENSE`). The Infinity SDK is MIT, and so is BearSSL, which it
contains. The zip holds all three licences.
