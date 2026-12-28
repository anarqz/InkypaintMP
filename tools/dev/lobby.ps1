# SPDX-License-Identifier: AGPL-3.0-or-later
<#
The lobby alone, on this PC only, for learning what the game asks for: tools/dev/lobby.ps1

It listens on 127.0.0.1 and has no seat server: players come in with a ticket of tools/dev/game.ps1. One port serves both
NPLN and Gamesync, because Inkypaint has one setting for the server. Its log is scratch/dev/lobby.log.
#>
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path "$PSScriptRoot/../..").Path
$Server = Join-Path $Root "rust/target/release/server.exe"
$Data = Join-Path $Root "scratch/dev/server"
if (-not (Test-Path (Join-Path $Data "server.toml"))) {
    & $Server host --public-ip 127.0.0.1 --name dev --seat-bind 127.0.0.1:7000 --identity none --beholder none --data $Data --init-only 2>&1 | Out-Null
    if ($LASTEXITCODE) { throw "server host --init-only failed" }
}
$toml = (Get-Content (Join-Path $Data "server.toml") -Raw).Replace('0.0.0.0', '127.0.0.1')
$toml = $toml -replace '(?m)^(roster_url|roster_token_file|ban_queue_file) = .*\r?\n', ''
$toml = $toml -replace '(?m)^\[lobby\]\s*$', "[lobby]`nnpln_port = 8905`ngamesync_port = 8905`nban_enforce = false"
Set-Content (Join-Path $Data "dev.toml") $toml
if (-not $env:RUST_LOG) { $env:RUST_LOG = "info,lobby=debug,gateway=debug" }
Push-Location $Data
try { & $Server lobby dev.toml 2>&1 | Tee-Object -FilePath (Join-Path $Root "scratch/dev/lobby.log") } finally { Pop-Location }