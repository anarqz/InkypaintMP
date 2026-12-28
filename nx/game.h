// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include "infinity_switch.h"

// The lobby has every one of the game's services on one port. The NAT check answers on its own, 10025/UDP, at the same
// address: both of its names lead there, as they do on the PC.

// "%" (filled in later by the system) or "lp1", then exactly `rest`.
static int environment_then(const char *s, const char *rest) {
    const char *t = skip(s, "%");
    if (!t) t = skip(s, "lp1");
    if (t) t = skip(t, rest);
    return t && !*t;
}

// A tenant of the lobby service: letters, digits and "-", or "%", up to the first dot. Returns what follows the dot.
static const char *after_tenant(const char *s) {
    const char *from = s;
    while ((*s >= 'a' && *s <= 'z') || (*s >= '0' && *s <= '9') || *s == '-' || *s == '%') s++;
    return s > from && *s == '.' ? s + 1 : 0;
}

static int name_rule(const char *name) {
    const char *s = name;
    if (!*s) return NAME_REFUSED;
    while ((*s >= '0' && *s <= '9') || *s == '.') s++;
    if (!*s) return NAME_NUMERIC;
    if ((s = skip(name, "gamesync.npln.nintendo.net"))) return *s ? NAME_REFUSED : NAME_SERVER;
    if ((s = skip(name, "nncs1-")) || (s = skip(name, "nncs2-")))
        return environment_then(s, ".n.n.srv.nintendo.net") ? NAME_SERVER : NAME_REFUSED;
    if ((s = after_tenant(name)) && environment_then(s, ".t.npln.srv.nintendo.net")) return NAME_SERVER;
    return NAME_REFUSED;
}

static u32 name_address(Endpoint server, int rule) { return (void)rule, server.ip; }

// TCP goes to the server only. Returns 0 when the connection must be refused.
static _Bool tcp_out(Endpoint server, Endpoint *to) {
    if (to->ip != server.ip) return 0;
    if (to->port == 443) to->port = server.port;
    return 1;
}

// UDP is the NAT check, the other players and the relay: all of it at its real address and port.
static _Bool udp_out(Endpoint server, Endpoint *to) { return (void)server, (void)to, 0; }

static _Bool udp_in(Endpoint server, Endpoint *from, u8 *data, i64 size) {
    return (void)server, (void)from, (void)data, (void)size, 0;
}
