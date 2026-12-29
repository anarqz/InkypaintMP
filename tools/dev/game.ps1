# SPDX-License-Identifier: AGPL-3.0-or-later
<#
Inkypaint as it is, aimed at the lobby of tools/dev/lobby.ps1 by its own settings:

    tools/dev/game.ps1 -Work <prepared game folder> [-Name ann] [-Offline]

With the network of tools/dev/network.ps1, which has accounts and seats, a player signs in as in a launcher:

    tools/dev/game.ps1 -Work <prepared game folder> -Name PlayerOne -Pin 111111

Two games at once: one for each name. A controller plays in every window, even one behind; the keyboard and mouse only in
the window in front. So for two players on one PC, no controller.

With -Mod the game goes online by the mod itself (rust/mod, built before) and not by those settings: the runtime loads it as
in a release, with a made-up account and the test network's server chosen as the launcher would. -Script and -Frames are
the runtime's own scripted buttons and saved frames (DM_PC_INPUT_SCRIPT, DM_PC_DUMP_FRAMES), into scratch/dev/frames-<name>.

Each name has a save of its own in <work>/saves. The log is scratch/dev/game-<name>.log.
#>
param([Parameter(Mandatory)][string]$Work, [ValidatePattern('^[A-Za-z0-9_-]{1,16}$')][string]$Name = "ann", [string]$Pin, [switch]$Offline, [switch]$Mod, [string]$Script, [string]$Frames, [int]$StopFrame)
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path "$PSScriptRoot/../..").Path
$Work = (Resolve-Path $Work).Path
$Data = Join-Path $Root "scratch/dev/server"
$env:DM_ROMFS = "$Work\extract\RomFS.img"
$env:DM_PC_SHADER_DIR = "$Work\pc-spv-light"
$env:DM_PC_PIPELINE_CACHE = "$Work\pc\vk-pipeline-win.cache"
if ($Pin) {
    # Two games would write the one file: each has a copy. A new one every time: the copy PlayerTwo's game had saved lost
    # the graphics device twice, in the same place, and no game that started from the first file did (2026-12-27).
    $cache = "$Work\pc\vk-pipeline-$Name.cache"
    if (Test-Path $env:DM_PC_PIPELINE_CACHE) { Copy-Item $env:DM_PC_PIPELINE_CACHE $cache -Force }
    $env:DM_PC_PIPELINE_CACHE = $cache
    $env:DM_PC_TV_RESOLUTION = "720p"
    $env:DM_PC_TITLE = $Name
}
$env:DM_PC_ASYNC_PIPELINES = "1"
$env:DM_PC_FPS = "60"
$env:DM_PC_WINDOW = "1"
$env:DM_SAVE = "$Work\saves\$Name"
$env:DM_NICK = $Name
# Set in every case: without it the runtime would look for another network's server.
$env:DM_GRID0_SERVER = "127.0.0.1:8905"
$env:DM_GRID0_CA_FILE = "$Data\keys\lobby-cert.pem"
# Not DM_PC_NET_TRACE=1: on Windows its log line clears the "in progress" of a connect, and the game takes it for a failure.
$env:DM_GRID0_PIA_TRACE = "1"
New-Item -ItemType Directory -Force $env:DM_SAVE | Out-Null
if ($Script) { $env:DM_PC_INPUT_SCRIPT = $Script }
if ($StopFrame) { $env:DM_PC_STOP_FRAME = $StopFrame }
if ($Frames) {
    $shots = Join-Path $Root "scratch/dev/frames-$Name"
    New-Item -ItemType Directory -Force $shots | Out-Null
    $env:DM_PC_DUMP_FRAME = "$shots\f"
    $env:DM_PC_DUMP_FRAMES = $Frames
}
$run = @("$Work\pc\linked", "--boot", "$Work\profile\0100C2500FC20000\game.tsv")
$exe = "$Work\pc\build\aot\inkypaint-aot-run.exe"
$log = Join-Path $Root "scratch/dev/game-$Name.log"
Push-Location $Work
try {
    if ($Mod) {
        if (-not $Pin) { throw "-Mod needs -Pin: the account of tools/dev/network.ps1" }
        $data_ = Join-Path $Root "scratch/dev/mod-$Name"
        $plugin = "$data_\mods\inkypaintmp\plugin"
        New-Item -ItemType Directory -Force $plugin, "$data_\mod-settings" | Out-Null
        Copy-Item "$Root\rust\target\release\inkypaintmp_mod.dll" $plugin -Force
        Set-Content "$data_\mod-settings\inkypaintmp.ini" "server=http://127.0.0.1:7970"
        & "$Root\rust\target\release\examples\dev_account.exe" "$data_\accounts" "http://127.0.0.1:7971" $Name $Pin
        if ($LASTEXITCODE) { throw "dev_account failed" }
        $env:DM_MODS_DIR = "$data_\mods"
        $env:DM_PLUGINS = "inkypaintmp"
        $env:INFINITY_ACCOUNTS_DIR = "$data_\accounts"
        $env:INFINITY_IDENTITY = "http://127.0.0.1:7971"
        $env:INFINITY_BEHOLDER = "http://127.0.0.1:7972"
        # Nothing answers there: what goes online goes by the mod.
        $env:DM_GRID0_SERVER = "127.0.0.1:9"
        $env:DM_GRID0_CA_FILE = ""
        $env:DM_NICK = "Player" # as the launcher says it: the mod must win
        $env:INKYPAINT_GRID0_STDIN = ""
        & $exe @run *> $log
    } elseif ($Offline) {
        $env:INKYPAINT_GRID0_STDIN = ""
        & $exe @run *> $log
    } else {
        # What Inkypaint's own launcher gives an online game. Without them its friends and news calls fail, and the game
        # shows a communication error at the door of its lobby (2026-12-27). No friends; and no news, but the folder of
        # its region has to be there with a file in it.
        $online = Join-Path $Root "scratch/dev/online-$Name"
        New-Item -ItemType Directory -Force "$online\images" | Out-Null
        foreach ($region in "us", "eu", "jp", "ap") {
            New-Item -ItemType Directory -Force "$online\bcat\$region-default" | Out-Null
            Set-Content "$online\bcat\$region-default\none.txt" "no news"
        }
        # The console's own friend list: the game shows a friend's room only if the friend is in it, whatever the server
        # says. One record of 248 bytes each: account, title, state (2: playing), favourite, name; the rest is zero.
        # The accounts are those the network of network.ps1 gives its two players.
        $accounts = [ordered]@{ PlayerOne = "212e5ad90d5f5e69"; PlayerTwo = "7f891319729a51bc" }
        $records = [System.Collections.Generic.List[byte]]::new()
        if ($Pin) {
            foreach ($friend in $accounts.Keys | Where-Object { $_ -ne $Name }) {
                $record = [byte[]]::new(248)
                [BitConverter]::GetBytes([Convert]::ToUInt64($accounts[$friend], 16)).CopyTo($record, 0)
                [BitConverter]::GetBytes([uint64]0x0100C2500FC20000).CopyTo($record, 8)
                [BitConverter]::GetBytes([uint32]2).CopyTo($record, 16)
                [Text.Encoding]::UTF8.GetBytes($friend).CopyTo($record, 21)
                $records.AddRange($record)
            }
        }
        [IO.File]::WriteAllBytes("$online\friends.bin", $records.ToArray())
        $env:DM_GRID0_FRIENDS = "$online\friends.bin"
        $env:DM_GRID0_IMAGES = "$online\images"
        $env:DM_GRID0_BCAT = "$online\bcat"
        $env:DM_GRID0_BCAT_SYNC = "1"
        $env:INKYPAINT_GRID0_STDIN = "1"
        if ($Pin) {
            & "$Root\rust\target\release\examples\dev_player.exe" "http://127.0.0.1:7971" "http://127.0.0.1:7972" $Name $Pin -- $exe @run *> $log
            "game exit $LASTEXITCODE, log $log"
            return
        }
        $login = & "$Root\rust\target\release\examples\dev_login.exe" "$Data\keys\seat-ed25519.key" k1 $Name
        if ($LASTEXITCODE) { throw "dev_login failed" }
        $login | & $exe @run *> $log
    }
    "game exit $LASTEXITCODE, log $log"
} finally { Pop-Location }