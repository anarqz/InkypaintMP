#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP: https://github.com/anarqz/InkypaintMP
# Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
set -euo pipefail

data=${INKYPAINTMP_DATA:-/data}
config=$data/server.toml
uid=${PUID:-10001}
gid=${PGID:-10001}

fail() {
  printf 'inkypaintmp: %s\n' "$*" >&2
  exit 1
}

[[ $uid =~ ^[0-9]+$ ]] || fail "PUID must be a number"
[[ $gid =~ ^[0-9]+$ ]] || fail "PGID must be a number"

run=()
if [ "$(id -u)" -eq 0 ]; then
  mkdir -p "$data"
  find "$data" \( ! -user "$uid" -o ! -group "$gid" \) -exec chown -h "$uid:$gid" {} +
  run=(setpriv --reuid="$uid" --regid="$gid" --clear-groups --)
fi

if [ $# -gt 0 ]; then
  exec "${run[@]}" "$@"
fi

case ${INKYPAINTMP_ANNOUNCE:-false} in
  [Tt]rue) beholder=${INKYPAINTMP_BEHOLDER:-https://beholder.infinitymp.dev} ;;
  [Ff]alse) beholder=none ;;
  *) fail "INKYPAINTMP_ANNOUNCE must be true or false" ;;
esac

privacy=none
if [ -s "$data/privacy.md" ]; then
  privacy=privacy.md
fi

if [ -n "${INKYPAINTMP_DOMAIN:-}" ]; then
  export INKYPAINTMP_ENDPOINT=${INKYPAINTMP_ENDPOINT:-https://$INKYPAINTMP_DOMAIN}
  export INKYPAINTMP_SEAT_BIND=${INKYPAINTMP_SEAT_BIND:-127.0.0.1:7000}
fi
export INKYPAINTMP_SEAT_BIND=${INKYPAINTMP_SEAT_BIND:-0.0.0.0:7000}
export INKYPAINTMP_ENDPOINT=${INKYPAINTMP_ENDPOINT:-none}
# The mod signs players in with Infinity, so a server without it would let nobody in.
export INKYPAINTMP_IDENTITY=${INKYPAINTMP_IDENTITY:-https://id.infinitymp.dev}

# The launcher's pages, beside the lobby, behind Caddy on the seat's own address (Caddyfile). The passes they take are
# the seat's.
if [ "$INKYPAINTMP_ENDPOINT" != none ]; then
  export INKYPAINTMP_WEB_LISTEN=${INKYPAINTMP_WEB_LISTEN:-127.0.0.1:7020}
  export INKYPAINTMP_IDENTITY_URL=${INKYPAINTMP_IDENTITY_URL:-$INKYPAINTMP_IDENTITY}
  export INKYPAINTMP_WEB_AUDIENCE=${INKYPAINTMP_WEB_AUDIENCE:-$INKYPAINTMP_ENDPOINT}
  export INKYPAINTMP_BCAT=${INKYPAINTMP_BCAT:-$data/bcat}
fi

# Regenerates server.toml from env/host.toml and merges $data/server.local.toml on every start.
"${run[@]}" server host --init-only --data "$data" \
  --beholder "$beholder" --region "${INKYPAINTMP_REGION:-none}" --privacy "$privacy"

"${run[@]}" server seat "$config" &
"${run[@]}" server lobby "$config" &
wait -n
