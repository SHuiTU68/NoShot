//! NoShot Zygisk: per-app FLAG_SECURE remover.
//!
//! Native side: Zygisk entry points, per-process gating, JNI hooks and a root
//! companion. Selected apps are handled inside system_server (no code change in
//! the app at all); the in-process binder hook remains for the apps that opt
//! into it. Rust owns the module logic while c/runtime.c provides the
//! freestanding syscall and logd layer, keeping DT_NEEDED empty.

#![cfg_attr(target_os = "android", no_std)]
#![allow(static_mut_refs)]
#![allow(dead_code)]

mod abi;
mod config;
mod fs;
mod inotify;
mod jni;
mod log;
mod outbound;
mod parcel;
mod state;
mod surface;
mod system;

use core::ffi::{c_int, c_void};
#[cfg(target_os = "android")]
use core::panic::PanicInfo;
use core::ptr::null_mut;

use abi::{
    ApiTable, AppSpecializeArgs, ModuleAbi, ServerSpecializeArgs, OPTION_DLCLOSE,
};
use config::{Mode, Settings, TargetSet, DEFAULT_SETTINGS, EMPTY_TARGETS};
use jni::JniEnv;

const COMPANION_CONF: &[u8] = b"CONF";
const COMPANION_SETTINGS: &[u8] = b"SETTINGS";

static mut G_TABLE: *mut ApiTable = null_mut();
static mut G_ENV: JniEnv = null_mut();

static mut G_SETTINGS: Settings = DEFAULT_SETTINGS;
static mut G_IS_TARGET: bool = false;
static mut G_APP_MODE: Mode = Mode::System;
static mut G_CLIENT_HOOKS: bool = true;
/// True only when the host accepted API v4 (dev/inode PLT table).
static mut G_PLT_AVAILABLE: bool = false;

const MAX_PROCESS: usize = 256;
static mut G_PROCESS: [u8; MAX_PROCESS] = [0; MAX_PROCESS];
static mut G_PROCESS_LEN: usize = 0;

/// Hosts reject a module whose `impl` is null (Magisk's `valid()` checks it),
/// silently: registration succeeds and the specialize callbacks never run.
static mut MODULE_IMPL: u8 = 0;

static mut MODULE_ABI_V4: ModuleAbi = ModuleAbi {
    api_version: 4,
    impl_: null_mut(),
    pre_app_specialize: pre_app_specialize,
    post_app_specialize: post_app_specialize,
    pre_server_specialize: pre_server_specialize,
    post_server_specialize: post_server_specialize,
};

// Hosts that only implement Zygisk API v3 get the JNI half of the module
// but not the dev/inode PLT guard.
static mut MODULE_ABI_V3: ModuleAbi = ModuleAbi {
    api_version: 3,
    impl_: null_mut(),
    pre_app_specialize: pre_app_specialize,
    post_app_specialize: post_app_specialize,
    pre_server_specialize: pre_server_specialize,
    post_server_specialize: post_server_specialize,
};

static mut CONFIG_BUF: [u8; config::MAX_CONFIG_BYTES] = [0; config::MAX_CONFIG_BYTES];
static mut TARGET_LIST: TargetSet = EMPTY_TARGETS;
static mut SETTINGS_BUF: [u8; 1 << 16] = [0; 1 << 16];

extern "C" {
    fn noshot_exit(code: c_int) -> !;
}

#[panic_handler]
#[cfg(target_os = "android")]
fn panic(_info: &PanicInfo) -> ! {
    unsafe { noshot_exit(101) }
}

/// `core` references this symbol even with `panic = "abort"`; an empty stub
/// keeps the shared object free of libgcc/unwind dependencies.
#[no_mangle]
#[cfg(target_os = "android")]
pub extern "C" fn rust_eh_personality() {}

// ---------------------------------------------------------------------------
// Zygisk entry points
// ---------------------------------------------------------------------------

#[no_mangle]
pub unsafe extern "C" fn zygisk_module_entry(table: *mut ApiTable, env: JniEnv) {
    G_TABLE = table;
    G_ENV = env;
    if table.is_null() {
        return;
    }
    let t = &*table;
    MODULE_ABI_V4.impl_ = &raw mut MODULE_IMPL as *mut c_void;
    if (t.register_module)(table, &raw mut MODULE_ABI_V4) {
        G_PLT_AVAILABLE = true;
        log::info(format_args!(
            "module loaded pid={} api=4",
            fs::noshot_getpid()
        ));
        return;
    }
    MODULE_ABI_V3.impl_ = &raw mut MODULE_IMPL as *mut c_void;
    if (t.register_module)(table, &raw mut MODULE_ABI_V3) {
        G_PLT_AVAILABLE = false;
        log::warn(format_args!(
            "module loaded pid={} api=3 (inotify PLT guard unavailable)",
            fs::noshot_getpid()
        ));
        return;
    }
    log::err(format_args!(
        "register_module rejected (need Zygisk API v3 or v4)"
    ));
}

#[no_mangle]
pub unsafe extern "C" fn zygisk_companion_entry(client: c_int) {
    let fd = client;
    let mut lenbuf = [0u8; 4];
    if fs::read_some(fd, &mut lenbuf) != 4 {
        return;
    }
    let len = u32::from_le_bytes(lenbuf) as usize;
    if len == 0 || len > 64 {
        return;
    }

    let mut reqbuf = [0u8; 64];
    if fs::read_some(fd, &mut reqbuf[..len]) != len {
        return;
    }
    let req = &reqbuf[..len];

    let reply: &[u8] = if req == COMPANION_CONF {
        match load_valid_config_text() {
            Some(n) => &CONFIG_BUF[..n],
            None => &[],
        }
    } else if req == COMPANION_SETTINGS {
        match load_newest_settings_text() {
            Some(n) => &CONFIG_BUF[..n],
            None => &[],
        }
    } else if req == b"PING" {
        b"PONG"
    } else {
        &[]
    };

    let out_len = (reply.len() as u32).to_le_bytes();
    if !fs::write_all_fd(fd, &out_len) {
        return;
    }
    if !reply.is_empty() {
        let _ = fs::write_all_fd(fd, reply);
    }
}

// ---------------------------------------------------------------------------
// Specialization
// ---------------------------------------------------------------------------

unsafe extern "C" fn pre_app_specialize(
    _impl: *mut c_void,
    args: *mut AppSpecializeArgs,
) {
    let env = G_ENV;
    let table = G_TABLE;
    if env.is_null() || table.is_null() || args.is_null() {
        return;
    }

    let mut name_buf = [0u8; MAX_PROCESS];
    let mut pkg: &[u8] = &[];
    let args_ref = &*args;
    if !args_ref.nice_name.is_null() {
        let jstr = *args_ref.nice_name;
        if let Some(s) = jni::copy_java_string(env, jstr, &mut name_buf) {
            pkg = config::package_of(s);
        }
    }
    if pkg.is_empty() || pkg.len() >= MAX_PROCESS {
        log::debug(format_args!("unnamed process, skipped"));
        return;
    }
    G_PROCESS[..pkg.len()].copy_from_slice(pkg);
    G_PROCESS_LEN = pkg.len();

    let uid: i32 = *args_ref.uid;

    G_SETTINGS = load_settings();
    log::set_enabled(G_SETTINGS.log);

    let text_len = load_targets();
    let (is_target, app_mode) = match text_len {
        Some(n) => {
            let text = &CONFIG_BUF[..n];
            let m = TARGET_LIST.mode_of(text, pkg, uid);
            (m.is_some(), m.unwrap_or(Mode::System))
        }
        None => (false, Mode::System),
    };
    G_IS_TARGET = is_target;
    G_APP_MODE = app_mode;
    // The app's credentials are still privileged here; postAppSpecialize can no
    // longer read /data/adb, so the decision is taken now.
    G_CLIENT_HOOKS = client_hooks_needed();

    log::info(format_args!(
        "pre proc={} uid={} target={} mode={} client={} cfg=(flag={} surface={} detect={} system={} log={})",
        core::str::from_utf8(pkg).unwrap_or(""),
        uid,
        if G_IS_TARGET { 1 } else { 0 },
        G_APP_MODE.as_str(),
        if G_CLIENT_HOOKS { 1 } else { 0 },
        if G_SETTINGS.flag_secure { 1 } else { 0 },
        if G_SETTINGS.surface_secure { 1 } else { 0 },
        if G_SETTINGS.detect_guard { 1 } else { 0 },
        if G_SETTINGS.system_hook { 1 } else { 0 },
        if G_SETTINGS.log { 1 } else { 0 },
    ));

    if !G_IS_TARGET {
        let t = &*table;
        if let Some(set) = t.set_option {
            set(t.impl_, OPTION_DLCLOSE);
        }
    }
}

unsafe extern "C" fn post_app_specialize(
    _impl: *mut c_void,
    _args: *const AppSpecializeArgs,
) {
    let table = G_TABLE;
    let env = G_ENV;
    if table.is_null() || env.is_null() || !G_IS_TARGET {
        return;
    }

    if !G_CLIENT_HOOKS {
        log::info(format_args!(
            "post proc={} handled by system_server",
            core::str::from_utf8(&G_PROCESS[..G_PROCESS_LEN]).unwrap_or("")
        ));
        return;
    }

    let t = &*table;
    let mut hooks: usize = 0;
    if G_SETTINGS.flag_secure && parcel::install(t, env) {
        hooks += 1;
    }
    if G_SETTINGS.surface_secure && surface::install(t, env) {
        hooks += 1;
    }
    if G_SETTINGS.detect_guard && G_PLT_AVAILABLE && inotify::install(t) {
        hooks += 1;
        if let Some(commit) = t.plt_hook_commit {
            if !commit() {
                log::warn(format_args!("pltHookCommit failed"));
            }
        }
    }

    log::info(format_args!(
        "post proc={} hooks={}",
        core::str::from_utf8(&G_PROCESS[..G_PROCESS_LEN]).unwrap_or(""),
        hooks
    ));
}

unsafe extern "C" fn pre_server_specialize(
    _impl: *mut c_void,
    _args: *mut ServerSpecializeArgs,
) {
}

unsafe extern "C" fn post_server_specialize(
    _impl: *mut c_void,
    _args: *const ServerSpecializeArgs,
) {
    let table = G_TABLE;
    let env = G_ENV;
    if table.is_null() || env.is_null() {
        return;
    }
    let _ = system::install(&*table, env);
}

/// `pkg|client` apps, and every app when the system side is unavailable, keep
/// the in-process hook. The system side publishes its state to
/// `/data/adb/noshot_zygisk/mode` through the root scripts.
fn client_hooks_needed() -> bool {
    unsafe {
        if G_APP_MODE == Mode::Client {
            return true;
        }
        if !G_SETTINGS.system_hook {
            log::warn(format_args!(
                "system_hook=0, falling back to the in-process hook"
            ));
            return true;
        }
    }
    let mut buf = [0u8; 16];
    for path in config::APP_MODE_PATHS {
        let Some(n) = fs::read_fixed(path, &mut buf) else {
            continue;
        };
        let text = config::trim(&buf[..n], b" \t\r\n");
        if text == b"system" {
            return false;
        }
        break;
    }
    log::warn(format_args!(
        "system_server side inactive or unknown, falling back to the in-process hook"
    ));
    true
}

// ---------------------------------------------------------------------------
// Configuration loading
// ---------------------------------------------------------------------------

/// Orders paths by modification time, newest first; ties keep the original
/// order (matching the old "strictly greater mtime wins" rule).
fn candidate_order(paths: &[&str], order: &mut [usize]) {
    let n = paths.len();
    let mut mtimes = [0i64; 4];
    for i in 0..n {
        mtimes[i] = fs::mtime_nanos(paths[i]).unwrap_or(0);
        order[i] = i;
    }
    for a in 0..n {
        for b in (a + 1)..n {
            if mtimes[order[b]] > mtimes[order[a]] {
                order.swap(a, b);
            }
        }
    }
}

/// Newest file that parses as a complete `allow.list`. Used by the companion,
/// which hands the whole text back to the injected process.
unsafe fn load_valid_config_text() -> Option<usize> {
    let mut order = [0usize; 4];
    let paths = &config::TARGET_PATHS;
    candidate_order(paths, &mut order);
    for &idx in order.iter().take(paths.len()) {
        let path = paths[idx];
        let Some(len) = fs::read_bounded(path, &mut CONFIG_BUF) else {
            continue;
        };
        if len == 0 {
            continue;
        }
        let r = config::parse_targets(&CONFIG_BUF[..len], &mut TARGET_LIST);
        if !r.valid {
            continue;
        }
        return Some(len);
    }
    None
}

/// Newest readable, non-empty settings text; used by the companion.
unsafe fn load_newest_settings_text() -> Option<usize> {
    let mut order = [0usize; 4];
    let paths = &config::SETTINGS_PATHS;
    candidate_order(paths, &mut order);
    for &idx in order.iter().take(paths.len()) {
        let path = paths[idx];
        if let Some(len) = fs::read_bounded(path, &mut CONFIG_BUF) {
            if len > 0 {
                return Some(len);
            }
        }
    }
    None
}

/// Reads the selection into TARGET_LIST (text kept in CONFIG_BUF). Returns
/// the text length, or None when nothing usable is available.
unsafe fn load_targets() -> Option<usize> {
    let mut order = [0usize; 4];
    let paths = &config::TARGET_PATHS;
    candidate_order(paths, &mut order);
    for &idx in order.iter().take(paths.len()) {
        let path = paths[idx];
        let Some(len) = fs::read_bounded(path, &mut CONFIG_BUF) else {
            continue;
        };
        let r = config::parse_targets(&CONFIG_BUF[..len], &mut TARGET_LIST);
        if !r.valid {
            log::debug(format_args!("config ignored (invalid/truncated): {}", path));
            continue;
        }
        log::debug(format_args!(
            "config: {} ({} entries)",
            path, TARGET_LIST.len
        ));
        return Some(len);
    }

    // Root companion fallback: some ROMs deny zygote access to /data/adb.
    if let Some(len) = read_companion(COMPANION_CONF, &mut CONFIG_BUF) {
        let r = config::parse_targets(&CONFIG_BUF[..len], &mut TARGET_LIST);
        if r.valid {
            log::info(format_args!(
                "config via root companion ({} entries)",
                TARGET_LIST.len
            ));
            return Some(len);
        }
    }
    None
}

unsafe fn load_settings() -> Settings {
    for path in config::SETTINGS_PATHS {
        if let Some(len) = fs::read_bounded(path, &mut SETTINGS_BUF) {
            if len > 0 {
                return config::parse_settings(&SETTINGS_BUF[..len]);
            }
        }
    }
    if let Some(len) = read_companion(COMPANION_SETTINGS, &mut SETTINGS_BUF) {
        return config::parse_settings(&SETTINGS_BUF[..len]);
    }
    DEFAULT_SETTINGS
}

unsafe fn read_companion(request: &[u8], out: &mut [u8]) -> Option<usize> {
    let table = G_TABLE;
    if table.is_null() {
        return None;
    }
    let connect = (*table).connect_companion.or_else(|| {
        log::warn(format_args!(
            "companion {}: no connect_companion",
            core::str::from_utf8(request).unwrap_or("?")
        ));
        None
    })?;
    let fd = connect((*table).impl_);
    if fd < 0 {
        log::warn(format_args!(
            "companion {}: connect failed ({})",
            core::str::from_utf8(request).unwrap_or("?"),
            fd
        ));
        return None;
    }

    let lenbuf = (request.len() as u32).to_le_bytes();
    if !fs::write_all_fd(fd, &lenbuf) {
        fs::close(fd);
        return None;
    }
    if !fs::write_all_fd(fd, request) {
        fs::close(fd);
        return None;
    }

    let mut rlenbuf = [0u8; 4];
    if fs::read_some(fd, &mut rlenbuf) != 4 {
        log::warn(format_args!(
            "companion {}: no reply length",
            core::str::from_utf8(request).unwrap_or("?")
        ));
        fs::close(fd);
        return None;
    }
    let len = u32::from_le_bytes(rlenbuf) as usize;
    if len == 0 || len > out.len() {
        log::warn(format_args!(
            "companion {}: reply length {}",
            core::str::from_utf8(request).unwrap_or("?"),
            len
        ));
        fs::close(fd);
        return None;
    }

    let got = fs::read_some(fd, &mut out[..len]);
    fs::close(fd);
    if got != len {
        return None;
    }
    Some(len)
}
