# Changelog

## Next

- **Splatfests on the server.** `server fest` makes a festival; players pick a team once, matches count for their teams, and the
  results come halfway and at the end. Inkypaint's overlay shows them. Only festival battles that matchmaking made count, with whole
  teams, as most of the players' consoles report them. The game itself shows a festival only with its pack, which nobody can make yet.
- **Inkypaint's overlay shows this server.** The lobby serves the pages of its Matchmaking, Friends and Splatfest tabs, in the shapes
  LinkSol Network's server gives them. Whoever runs a server of their own needs the new Caddyfile.
- **The overlay's tabs show the server you play on.** While the mod holds a seat it tells Inkypaint's launcher which server and
  with which pass (`mod-settings/inkypaintmp-online.json`), and the launcher's overlay shows that server's matchmaking, friends
  and festivals instead of only the Quick tab. This needs the Inkypaint this version comes with.
- **The delivery cache comes from the server.** The mod fetches what the server delivers (its news, a festival's pack) into the
  game's delivery folder, as Inkypaint's launcher fetches LinkSol's: up to 256 MiB, and what the server no longer delivers goes.
- **Linux.** The mod's archive has its plugin for Linux too, and the Infinity Launcher installs Inkypaint's AppImage there.
- This version comes with a new Inkypaint, 0.4.1-infinity.4, for Windows and Linux. A game that is set up already does not have to be
  built again.
- **Drawings in the plaza.** Post a drawing, and everybody on the server sees it, your friends' first. You can like and report posts.
  The server has to have this version too.
- **The server keeps everything in one database**, `inkypaintmp.db`, and takes the players' saves of the versions before into it at the
  first start. `server plaza` lists and removes posts, and blocks who posts what they should not. The README says what is kept.
- **The server says who plays on a console**, and the launcher shows it beside the player's name in the lobbies. The patch for the
  Switch stays as it is; whoever runs a server of their own needs this version.

## 0.2.0

- **A patch for the Nintendo Switch.** Consoles play on the same servers as PCs, with the same Infinity account and friends. It is for
  the game's version 12.0.1, and the [Infinity app for the Switch](https://github.com/InfinityMP/infinity-switch) installs it.
- **Battles between players far from each other start.** One player's game could miss that the battle had begun, and both ended with a
  communication error. The official server has this since 29 December; whoever runs a server of their own needs this version.

## 0.1.1

- **Inkypaint's in-game overlay works.** Press Shift+Tab, or Home on a controller: the frame rate display, the logs, the launcher,
  and a button that closes the game.
- **Open Inkypaint's own launcher** from the arrow beside Play in the Infinity Launcher, for the controls, the graphics and the
  rest of its settings. Play still goes straight into the game, with what you set there.
- **There is an official server**, "Infinity Official" in the launcher.
- This version comes with a new Inkypaint, 0.4.1-infinity.2. A game that is set up already does not have to be built again.

## 0.1.0

The first version, for Windows.

- Go online from the game's own menus, with your Infinity account: the plaza, the lobby and private battles.
- Your friends on Infinity are your friends in the game, and you see each other's private battles.
- There is no official server. Anybody can run one: the README says how. You choose it in the launcher.
- If your private battles are locked the first time, close the game and start it again.
- Tested with two players on one PC. A full room, players in different places and the relay are not tested yet.
