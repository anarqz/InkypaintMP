// SPDX-License-Identifier: GPL-3.0-or-later
// This game's part of the SDK's tests: its names, its port and the UDP that is left alone.
#define TEST_NAME "t-dce9377b-lp1.lp1.t.npln.srv.nintendo.net"
#define TEST_PORT 443

static void our_names(void) {
    static const char *const to_server[] = {
        "t-dce9377b-lp1.lp1.t.npln.srv.nintendo.net", "t-dce9377b-%.%.t.npln.srv.nintendo.net", "gamesync.npln.nintendo.net",
        "nncs1-lp1.n.n.srv.nintendo.net", "nncs2-%.n.n.srv.nintendo.net"};
    static const char *const refused[] = {
        "", "api-lp1.znc.srv.nintendo.net", "nintendo.net", "gamesync.npln.nintendo.net.example.com", "example.com",
        "t-dce9377b-lp1.dd1.t.npln.srv.nintendo.net", ".lp1.t.npln.srv.nintendo.net", "a.b.lp1.t.npln.srv.nintendo.net",
        "t-dce9377b-lp1.lp1.t.npln.srv.nintendo.net.example.com", "nncs3-lp1.n.n.srv.nintendo.net", "nncs1-", "nncs1-dd1.n.n.srv.nintendo.net"};
    void *out;
    for (u32 i = 0; i < sizeof to_server / sizeof *to_server; i++) {
        CHECK(!inf_address_info(to_server[i], "443", 0, &out) && same(asked_name, "203.0.113.20"));
        copy_name("");
        CHECK(inf_host_by_name_with(to_server[i], 0, 0) && same(asked_name, "203.0.113.20"));
        copy_name("");
        CHECK(inf_host_by_name(to_server[i]) && same(asked_name, "203.0.113.20"));
    }
    CHECK(!inf_address_info("10.0.0.7", 0, 0, &out) && same(asked_name, "10.0.0.7"));
    copy_name("untouched");
    for (u32 i = 0; i < sizeof refused / sizeof *refused; i++) {
        out = &out;
        CHECK(inf_address_info(refused[i], 0, 0, &out) == 4 && !out);
        CHECK(!inf_host_by_name_with(refused[i], 0, 0) && !inf_host_by_name(refused[i]));
    }
    CHECK(same(asked_name, "untouched"));  // no refused name reached the system
}

static void our_ports(void) {
    CHECK(!try_connect(1, INF_SERVER_IP, 443) && reached.ip == INF_SERVER_IP && reached.port == 44300);
    CHECK(!try_connect(1, INF_SERVER_IP, 44300) && reached.port == 44300);
    int before = connect_calls;
    last_error = 0;
    CHECK(try_connect(1, 0x08080808, 443) == -1 && last_error == 111 && connect_calls == before);

    static const Endpoint left_alone[] = {{INF_SERVER_IP, 10025}, {INF_SERVER_IP, 50000}, {0x0A000007, 10025}};
    u8 a[16], data[16];
    for (u32 i = 0; i < sizeof left_alone / sizeof *left_alone; i++) {
        make_address(a, left_alone[i]);
        CHECK(inf_send_to(5, "hello", 5, 0, a, 16) == 5 && reached.ip == left_alone[i].ip && reached.port == left_alone[i].port);
        incoming_from = left_alone[i];
        u32 size = 16;
        Endpoint seen;
        CHECK(inf_receive_from(5, data, 16, 0, a, &size) == 16 && read_address(a, size, &seen));
        CHECK(seen.ip == left_alone[i].ip && seen.port == left_alone[i].port);
    }
}

static void game_tests(void) { our_names(), our_ports(); }
