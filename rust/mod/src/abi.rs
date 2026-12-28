// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! The runtime's plugin API as Rust sees it: `nx_plugin.h` version 1 and `nx_online.h` version 1 of Inkypaint
//! (`dm/pc/aot/plugin/nx`), entry for entry. What the mod does not use is a bare pointer here.

use std::ffi::{c_char, c_int, c_void, CStr, CString};

pub const API_VERSION: u32 = 1;
pub const NAME_MAX: usize = 33;

type Unused = *const c_void;

#[repr(C)]
pub struct Api {
    pub size: u32,
    pub version: u32,
    pub runtime_version: *const c_char,
    pub game_id: *const c_char,
    pub game_version: *const c_char,
    pub program_id: u64,
    pub mod_name: *const c_char,
    pub mod_dir: *const c_char,
    pub data_dir: *const c_char,
    pub guest_base: u64,
    pub log: Option<unsafe extern "C" fn(*const Api, *const c_char, ...)>,
    pub notice: Option<unsafe extern "C" fn(*const c_char)>,
    pub setting_get: Option<unsafe extern "C" fn(*const Api, *const c_char, *mut c_char, usize) -> c_int>,
    pub setting_set: Unused,
    pub guest_alloc: Unused,
    pub extension: Option<unsafe extern "C" fn(*const Api, *const c_char, u32) -> *const c_void>,
    pub guest_symbol: Unused,
    pub module_base: Unused,
    pub override_symbol: Unused,
    pub on_game_loaded: Unused,
    pub on_module_loaded: Unused,
    pub on_guest_frame: Unused,
    pub on_exit: Option<unsafe extern "C" fn(unsafe extern "C" fn(*mut c_void), *mut c_void) -> c_int>,
    // (more follows: the table's size says so)
}

#[repr(C)]
pub struct Player {
    pub online: u32,
    pub reserved: u32,
    pub account: u64,
    pub name: [u8; NAME_MAX],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Friend {
    pub account: u64,
    pub state: u32,
    pub favorite: u32,
    pub name: [u8; NAME_MAX],
}

#[repr(C)]
pub struct Provider {
    pub size: u32,
    pub reserved: u32,
    pub user: *mut c_void,
    pub player: unsafe extern "C" fn(*mut c_void, *mut Player) -> c_int,
    pub id_token: unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> usize,
    pub route: unsafe extern "C" fn(*mut c_void, *const c_char, u16, *mut u8, usize, *mut u16) -> c_int,
    pub authority: unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> usize,
    pub friends: unsafe extern "C" fn(*mut c_void, *mut Friend, c_int) -> c_int,
}

#[repr(C)]
struct OnlineApi {
    size: u32,
    version: u32,
    provide: unsafe extern "C" fn(*const Api, *const Provider) -> c_int,
}

#[repr(C)]
struct DeliveryApi {
    size: u32,
    version: u32,
    provide: unsafe extern "C" fn(*const Api, *const c_char) -> c_int,
}

/// The runtime's table. It is there until the program ends, and what the mod calls of it may be called on any thread.
#[derive(Clone, Copy)]
pub struct Host(*const Api);

// SAFETY: see above; the header says so of `log`, `notice` and `setting_get`, the only entries used outside of init.
unsafe impl Send for Host {}
// SAFETY: the same.
unsafe impl Sync for Host {}

fn c_text(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap_or_default()
}

impl Host {
    /// None: a runtime this mod does not fit.
    ///
    /// # Safety
    /// `api` is null or the table given to `nx_plugin_init`.
    pub unsafe fn new(api: *const Api) -> Option<Host> {
        // SAFETY: both numbers are first in every version of the table.
        let fits = !api.is_null() && unsafe { (*api).version >= API_VERSION && (*api).size as usize >= size_of::<Api>() };
        fits.then_some(Host(api))
    }

    fn api(&self) -> &Api {
        // SAFETY: checked in `new`, and never freed.
        unsafe { &*self.0 }
    }

    fn text(&self, at: *const c_char) -> String {
        if at.is_null() {
            return String::new();
        }
        // SAFETY: the table's texts end with a 0 and stay.
        unsafe { CStr::from_ptr(at) }.to_string_lossy().into_owned()
    }

    pub fn game_id(&self) -> String {
        self.text(self.api().game_id)
    }

    pub fn data_dir(&self) -> String {
        self.text(self.api().data_dir)
    }

    pub fn log(&self, line: &str) {
        if let Some(log) = self.api().log {
            let line = c_text(line);
            // SAFETY: "%s" takes the one text that follows.
            unsafe { log(self.0, c"%s".as_ptr(), line.as_ptr()) }
        }
    }

    /// Over the game's picture, for a moment.
    pub fn notice(&self, text: &str) {
        if let Some(notice) = self.api().notice {
            // SAFETY: the runtime copies it.
            unsafe { notice(c_text(text).as_ptr()) }
        }
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        let mut out = [0u8; 512];
        // SAFETY: at most `out.len()` bytes are written, a 0 among them.
        let set = unsafe { self.api().setting_get?(self.0, c_text(key).as_ptr(), out.as_mut_ptr().cast(), out.len()) };
        let text = CStr::from_bytes_until_nul(&out).ok()?.to_str().ok()?.trim().to_owned();
        (set != 0 && !text.is_empty()).then_some(text)
    }

    fn extension(&self, name: &str) -> *const c_void {
        // SAFETY: the runtime answers with a table that stays, or with null.
        self.api().extension.map_or(std::ptr::null(), |e| unsafe { e(self.0, c_text(name).as_ptr(), 1) })
    }

    /// Only from `nx_plugin_init`, as all below.
    pub fn provide_online(&self, provider: &Provider) -> bool {
        // SAFETY: "online" version 1 is this table.
        let online = unsafe { self.extension("online").cast::<OnlineApi>().as_ref() };
        // SAFETY: the provider is copied.
        online.is_some_and(|o| unsafe { (o.provide)(self.0, provider) } == 1)
    }

    pub fn provide_delivery(&self, folder: &str) -> bool {
        // SAFETY: "delivery" version 1 is this table.
        let delivery = unsafe { self.extension("delivery").cast::<DeliveryApi>().as_ref() };
        // SAFETY: the text is copied.
        delivery.is_some_and(|d| unsafe { (d.provide)(self.0, c_text(folder).as_ptr()) } == 1)
    }

    pub fn on_exit(&self, cb: unsafe extern "C" fn(*mut c_void)) -> bool {
        // SAFETY: `cb` is a function of this library, which is never unloaded.
        self.api().on_exit.is_some_and(|on| unsafe { on(cb, std::ptr::null_mut()) } == 1)
    }
}

/// A name as the console keeps one: whole characters, with a 0 at the end.
pub fn console_name(name: &str) -> [u8; NAME_MAX] {
    let mut out = [0; NAME_MAX];
    let mut end = name.len().min(NAME_MAX - 1);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    out[..end].copy_from_slice(&name.as_bytes()[..end]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    /// Against the header, on the 64-bit computers the runtime is for.
    #[test]
    fn the_tables_are_the_headers() {
        assert_eq!((offset_of!(Api, runtime_version), offset_of!(Api, program_id), offset_of!(Api, guest_base)), (8, 32, 64));
        assert_eq!((offset_of!(Api, log), offset_of!(Api, extension), offset_of!(Api, on_exit)), (72, 112, 168));
        assert_eq!((size_of::<Player>(), size_of::<Friend>(), size_of::<Provider>()), (56, 56, 56));
    }

    #[test]
    fn a_name_is_cut_between_characters() {
        assert_eq!(&console_name("ana")[..4], b"ana\0");
        let long = console_name(&"é".repeat(20));
        assert_eq!((long[31], long[32]), ("é".as_bytes()[1], 0));
        let odd = console_name(&format!("a{}", "é".repeat(20)));
        assert_eq!((odd[30], odd[31]), ("é".as_bytes()[1], 0));
    }
}
