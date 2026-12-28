# InkypaintMP for the Switch

The code of a patch that would let the game on a Nintendo Switch play on InkypaintMP servers, together with the players on
a PC. **It is not finished, and no release has it.** Nobody has run it on a console. What is here has only passed the kit's
tests on a computer.

There is nothing of the game in this folder, and nothing here removes a game's copy protection.

## What there is

The patch is made with the Switch kit of the [Infinity SDK](https://github.com/InfinityMP/infinity-sdk/tree/main/switch), which
is in `infinity-sdk/`. The kit has all that is the same for every game: the sign-in, the seat on the server that the player
chose, and the server's certificate. What belongs to this game is here:

| | |
|---|---|
| `patch.toml` | which game it is, and how players sign in |
| `game.h` | which of the game's names lead to the server. Every other name is refused, so the game reaches nobody else |
| `game_test.h` | the tests of those rules |

## What is missing

1. **`facts.toml`**, the numbers that tell this version of the game from any other. `build.py look` writes it, but it can't read
   this game yet: some of its modules have their names in a newer kind of table only (`DT_GNU_HASH`).
2. **Functions the kit doesn't replace yet.** This game also calls `nn::ssl::BuiltInManager::GetBuiltInCertificates` (it checks the
   server's certificate with a TLS of its own), `nn::nsd::ResolveEx`, `nnsocketSendMsg`, `nnsocketRecvMsg`, and the newer forms of
   `nn::socket::GetAddrInfo`, `SendTo` and `RecvFrom`. The kit rightly refuses to build a patch without them: the game could reach
   another server than yours.
3. **Friends.** The kit has none, and this game shows a friend's private battle only to the console's friends.
4. **A test on a console.**

The first three belong in the kit, where every game of this kind would have them. Help is welcome there.

One thing to know when it works: both names of the NAT check lead to the server itself, as on the PC. The game drops packets of
players that come from that address, so a player can't play directly from the network where the server is.

## Licence

The files in this folder are under the GNU GPL-3.0-or-later (`LICENSE`). The Infinity SDK is MIT, and so is BearSSL, which it
contains.
