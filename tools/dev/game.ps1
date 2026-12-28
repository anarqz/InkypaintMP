# SPDX-License-Identifier: AGPL-3.0-or-later
<#
Inkypaint as it is, aimed at the lobby of tools/dev/lobby.ps1 by its own settings:

    tools/dev/game.ps1 -Work <prepared game folder> [-Name ann] [-Offline]

Each name has a save of its own in <work>/saves. The log is scratch/dev/game-<name>.log.
#>
param([Parameter(Mandatory)][string]$Work, [ValidatePattern('^[A-Za-z0-9_-]{1,10}$')][string]$Name = "ann", [switch]$Offline)
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path "$PSScriptRoot/../..").Path
$Work = (Resolve-Path $Work).Path
$Data = Join-Path $Root "scratch/dev/server"
$env:DM_ROMFS = "$Work\extract\RomFS.img"
$env:DM_PC_SHADER_DIR = "$Work\pc-spv-light"
$env:DM_PC_PIPELINE_CACHE = "$Work\pc\vk-pipeline-win.cache"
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
$run = @("$Work\pc\linked", "--boot", "$Work\profile\0100C2500FC20000\game.tsv")
$exe = "$Work\pc\build\aot\inkypaint-aot-run.exe"
$log = Join-Path $Root "scratch/dev/game-$Name.log"
Push-Location $Work
try {
    if ($Offline) {
        $env:INKYPAINT_GRID0_STDIN = ""
        & $exe @run *> $log
    } else {
        $env:INKYPAINT_GRID0_STDIN = "1"
        $login = & "$Root\rust\target\release\examples\dev_login.exe" "$Data\keys\seat-ed25519.key" k1 $Name
        if ($LASTEXITCODE) { throw "dev_login failed" }
        $login | & $exe @run *> $log
    }
    "game exit $LASTEXITCODE, log $log"
} finally { Pop-Location }