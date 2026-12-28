# SPDX-License-Identifier: AGPL-3.0-or-later
<#
Everything two players need, on this PC only and with made-up accounts: tools/dev/network.ps1

    127.0.0.1:7971  Identity Provider (Infinity's own code): PlayerOne, PIN 111111, and PlayerTwo, PIN 222222, friends
    127.0.0.1:7972  the server directory, in Beholder's place
    127.0.0.1:7970  the seat server
    127.0.0.1:8905  the lobby

Then a game for each: tools/dev/game.ps1 -Work <folder> -Name PlayerOne -Pin 111111. Logs: scratch/dev/{network,seat,lobby}.log.
Ctrl-C ends all of it. The data is that of lobby.ps1, which must not run at the same time.
#>
param([string[]]$Players = @("PlayerOne:111111", "PlayerTwo:222222"))
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path "$PSScriptRoot/../..").Path
$Dev = Join-Path $Root "scratch/dev"
$Data = Join-Path $Dev "server"
$Server = Join-Path $Root "rust/target/release/server.exe"
$Network = Join-Path $Root "rust/target/release/examples/dev_network.exe"
$Seat = "http://127.0.0.1:7970"
if (-not (Test-Path (Join-Path $Data "server.toml"))) {
    & $Server host --public-ip 127.0.0.1 --name dev --seat-bind 127.0.0.1:7000 --identity none --beholder none --data $Data --init-only 2>&1 | Out-Null
    if ($LASTEXITCODE) { throw "server host --init-only failed" }
}
$toml = (Get-Content (Join-Path $Data "server.toml") -Raw).Replace("0.0.0.0", "127.0.0.1").Replace("127.0.0.1:7000", "127.0.0.1:7970")
$toml = $toml -replace '(?m)^\[lobby\]\s*$', "[lobby]`nnpln_port = 8905`ngamesync_port = 8905`nban_enforce = false`nroster_secs = 3"
$toml = $toml -replace '(?ms)^\[(identity|announce)\].*?(?=^\[|\z)', ''
$toml += "`n[identity]`nurl = `"http://127.0.0.1:7971`"`n`n[announce]`nendpoint = `"$Seat`"`n"
Set-Content (Join-Path $Data "network.toml") $toml
if (-not $env:RUST_LOG) { $env:RUST_LOG = "info,lobby=debug,gateway=debug" }

$started = @()
function Start-Part([string]$Name, [string]$File, [string[]]$With) {
    $p = Start-Process $File -ArgumentList $With -WorkingDirectory $Data -NoNewWindow -PassThru `
        -RedirectStandardOutput (Join-Path $Dev "$Name.log") -RedirectStandardError (Join-Path $Dev "$Name.err.log")
    Start-Sleep -Milliseconds 700
    if ($p.HasExited) { throw "$Name ended at once: see scratch/dev/$Name.err.log" }
    $p
}
Push-Location $Data
try {
    $started += Start-Part "network" $Network (@("127.0.0.1:7971", "127.0.0.1:7972", $Seat) + $Players)
    $started += Start-Part "seat" $Server @("seat", "network.toml")
    & $Server lobby network.toml 2>&1 | Tee-Object -FilePath (Join-Path $Dev "lobby.log")
} finally {
    $started | Where-Object { -not $_.HasExited } | Stop-Process -Force
    Pop-Location
}
