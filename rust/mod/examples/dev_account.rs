// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! For tests on this computer: a made-up account as the launcher would leave it, in a folder of its own. The game reads
//! it with INFINITY_ACCOUNTS_DIR set to that folder.
//!
//!   dev_account <folder> <identity url on this computer> <gamertag> <pin>

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, identity, name, pin] = args.as_slice() else {
        eprintln!("usage: dev_account <folder> <identity url on this computer> <gamertag> <pin>");
        std::process::exit(2);
    };
    assert!(infinity::http::is_local(identity), "{identity}: this computer only");
    let folder = std::path::Path::new(folder);
    std::fs::create_dir_all(folder).expect("the folder");
    infinity::account::write_test_store(folder, identity, name, pin);
}
