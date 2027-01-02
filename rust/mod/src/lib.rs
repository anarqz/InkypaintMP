// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! InkypaintMP in the game: a plugin of Inkypaint's runtime that stands in for the console's account and network. The game
//! itself is not changed. It signs in with the ticket of a seat on the server the player chose, finds that server's lobby
//! behind every one of the console's host names, and sees the player's Infinity friends as the console's.
//!
//! - [`abi`]: the runtime's plugin API;
//! - [`delivery`]: what the server delivers to the game, fetched into its delivery folder;
//! - [`seat`]: the thread that signs in, takes the seat and keeps it;
//! - [`shown`]: what the game is told, at once and from what is known.

mod abi;
mod delivery;
mod seat;
mod shown;

use std::ffi::{c_char, c_int, c_void, CStr};
use std::path::Path;
use std::sync::OnceLock;

use abi::{Friend, Host, Player, Provider};
use seat::Seat;

/// The mod in this game. Set once, before the runtime can ask anything.
static SEAT: OnceLock<Seat> = OnceLock::new();

/// The console's delivery directories. The game wants to find the one of its region with a file in it, and reports a
/// communication error at the door of its lobby otherwise.
const NEWS: [&str; 4] = ["us-default", "eu-default", "jp-default", "ap-default"];

fn make_news(folder: &Path) -> std::io::Result<()> {
    for region in NEWS {
        std::fs::create_dir_all(folder.join(region))?;
        std::fs::write(folder.join(region).join(delivery::OWN), "no news\n")?;
    }
    Ok(())
}

unsafe extern "C" fn player(_: *mut c_void, out: *mut Player) -> c_int {
    let (Some(p), false) = (SEAT.get().and_then(|s| s.shown().player(shown::unix())), out.is_null()) else { return 0 };
    // SAFETY: the runtime's own struct, not null.
    unsafe { out.write(p) };
    1
}

/// Hands `bytes` over, or only says how many there are when they do not fit.
///
/// # Safety
/// `out` takes `cap` bytes.
unsafe fn give(bytes: &[u8], out: *mut u8, cap: usize) -> usize {
    if bytes.len() <= cap && !out.is_null() {
        // SAFETY: there is room, and the two are different memory.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    }
    bytes.len()
}

unsafe extern "C" fn id_token(_: *mut c_void, out: *mut u8, cap: usize) -> usize {
    // SAFETY: the runtime's buffer and its size.
    SEAT.get().map_or(0, |s| unsafe { give(s.shown().token.as_bytes(), out, cap) })
}

unsafe extern "C" fn authority(_: *mut c_void, out: *mut u8, cap: usize) -> usize {
    // SAFETY: the runtime's buffer and its size.
    SEAT.get().map_or(0, |s| unsafe { give(&s.shown().authority, out, cap) })
}

unsafe extern "C" fn route(
    _: *mut c_void,
    host: *const c_char,
    port: u16,
    out: *mut u8,
    cap: usize,
    to_port: *mut u16,
) -> c_int {
    if host.is_null() || out.is_null() || to_port.is_null() {
        return 0;
    }
    // SAFETY: a text of the runtime's, with a 0 at its end.
    let host = unsafe { CStr::from_ptr(host) }.to_string_lossy();
    let Some((mut to, at)) = SEAT.get().and_then(|s| s.shown().route(&host, port)) else { return 0 };
    to.push('\0');
    if to.len() > cap {
        return 0;
    }
    // SAFETY: there is room for all of it, and `to_port` is not null.
    unsafe {
        give(to.as_bytes(), out, cap);
        to_port.write(at);
    }
    1
}

unsafe extern "C" fn friends(_: *mut c_void, out: *mut Friend, cap: c_int) -> c_int {
    let Some(list) = SEAT.get().and_then(|s| s.shown().friends.clone()) else { return -1 };
    let n = list.len().min(usize::try_from(cap).unwrap_or(0));
    if out.is_null() {
        return 0;
    }
    for (i, f) in list.into_iter().take(n).enumerate() {
        // SAFETY: `i` is below `cap`.
        unsafe { out.add(i).write(f) };
    }
    n as c_int
}

unsafe extern "C" fn exit(_: *mut c_void) {
    if let Some(s) = SEAT.get() {
        s.end();
    }
}

fn start(host: Host) -> Result<(), &'static CStr> {
    if host.game_id() != "splatoon3" {
        return Err(c"InkypaintMP is for Inkypaint");
    }
    let folder = Path::new(&host.data_dir()).join("inkypaintmp");
    let news = folder.join("news");
    if let Err(e) = make_news(&news) {
        host.log(&format!("{}: {e}", news.display()));
        return Err(c"InkypaintMP cannot write to its data folder");
    }
    let provider = Provider {
        size: size_of::<Provider>() as u32,
        reserved: 0,
        user: std::ptr::null_mut(),
        player,
        id_token,
        route,
        authority,
        friends,
    };
    if !host.provide_online(&provider) {
        return Err(c"InkypaintMP needs a newer Inkypaint, and to be the only mod for online play");
    }
    if !host.provide_delivery(&news.to_string_lossy()) || !host.on_exit(exit) {
        return Err(c"InkypaintMP needs a newer Inkypaint");
    }
    if SEAT.set(Seat::new(host, folder)).is_err() {
        return Err(c"InkypaintMP is already running");
    }
    let seat = SEAT.get().expect("just set");
    if std::thread::Builder::new().name("inkypaintmp".into()).spawn(|| seat.run()).is_err() {
        return Err(c"InkypaintMP could not start its thread");
    }
    host.log(&format!("InkypaintMP {}", env!("CARGO_PKG_VERSION")));
    Ok(())
}

/// The plugin's one export.
///
/// # Safety
/// The runtime calls it, as its header says.
#[no_mangle]
pub unsafe extern "C" fn nx_plugin_init(api: *const abi::Api, message: *mut *const c_char) -> c_int {
    // SAFETY: the runtime's table.
    let started = unsafe { Host::new(api) }.ok_or(c"InkypaintMP needs a newer Inkypaint").and_then(start);
    let Err(why) = started else { return 0 };
    if !message.is_null() {
        // SAFETY: the runtime's own pointer; the text is static.
        unsafe { message.write(why.as_ptr()) };
    }
    1
}
