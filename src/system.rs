//! system_server side of the module: make the SECURE flag ineffective for the
//! surfaces of selected apps without touching those apps.
//!
//! WindowManager builds the layer tree, so both places that can put SECURE on
//! a layer are JNI calls into `android.view.SurfaceControl`:
//!
//! ```text
//! nativeCreate(session, name, w, h, format, flags, parent, metadata)
//! nativeSetFlags(transaction, surface, flags, mask)
//! ```
//!
//! Ownership is resolved once, when the layer is created: the metadata parcel
//! carries the owning uid (written by WindowStateAnimator from the app's
//! Session), a child inherits from its parent layer, and the layer name
//! contains the package as a last resort. Everything else is left alone.

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::abi::{ApiTable, HookJniNativeMethodsFn};
use crate::config::{self, CaptureGuard, SystemConf};
use crate::fs;
use crate::jni::{self, Jclass, Jint, Jlong, JniEnv, JmethodID, Jobject, Jstring};
use crate::log;
use crate::outbound;
use crate::state;

/// SurfaceControl.SECURE, used both as a builder flag and in setSecure().
const SECURE: i32 = 0x80;

/// Marker uid for a layer whose name matched a selected package.
const SEL_ALL: u32 = u32::MAX;

type CreateFn = unsafe extern "C" fn(
    JniEnv,
    Jclass,
    Jobject,
    Jstring,
    Jint,
    Jint,
    Jint,
    Jint,
    Jlong,
    Jobject,
) -> Jlong;

type SetFlagsFn = unsafe extern "C" fn(JniEnv, Jclass, Jlong, Jlong, Jint, Jint);
/// @CriticalNative call shape: no JNIEnv, no jclass.
type SetFlagsCriticalFn = unsafe extern "C" fn(Jlong, Jlong, Jint, Jint);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SetFlagsAbi {
    Jni,
    Critical,
}

static mut SET_FLAGS_ABI: SetFlagsAbi = SetFlagsAbi::Jni;
static mut PROBE_ARGS: [i64; 4] = [0; 4];
static mut PROBE_SEEN: bool = false;

const MAP_CAP: usize = 8192;
const CHECK_SPAN_NS: i64 = 2 * 1_000_000_000;
const RX_MAX: usize = 16 * 1024;

static mut ORIG_CREATE: *mut c_void = null_mut();
static mut ORIG_SET_FLAGS: *mut c_void = null_mut();
static mut INSTALLED: bool = false;

static mut CONF: SystemConf = config::EMPTY_SYSTEM_CONF;
static mut CONF_GEN: i64 = -1;
static mut PLAN_OK: bool = false;
static mut MODE_WRITTEN: i8 = -1;
static mut LAST_CHECK_NS: i64 = 0;
static mut RX: [u8; RX_MAX] = [0; RX_MAX];

/// Last published capture-guard word; the file is rewritten only on change.
const GUARD_PATH: &str = "/data/system/noshot_guard";
static mut GUARD_WRITTEN: &str = "";

static mut MAP_KEY: [i64; MAP_CAP] = [0; MAP_CAP];
static mut MAP_UID: [u32; MAP_CAP] = [0; MAP_CAP];
static mut MAP_USED: [bool; MAP_CAP] = [false; MAP_CAP];
static MAP_LOCK: AtomicBool = AtomicBool::new(false);

static mut CREATES_LOGGED: usize = 0;
static mut FLAGS_LOGGED: usize = 0;
static mut CLEARS_LOGGED: usize = 0;
static mut CLEARS_TOTAL: usize = 0;

static mut CLS_PARCEL: Jclass = null_mut();
static mut MID_POS: JmethodID = null_mut();
static mut MID_SET_POS: JmethodID = null_mut();
static mut MID_READ_INT: JmethodID = null_mut();

fn lock() {
    while MAP_LOCK.swap(true, Ordering::Acquire) {
        core::hint::spin_loop();
    }
}

fn unlock() {
    MAP_LOCK.store(false, Ordering::Release);
}

fn slot_of(key: i64) -> usize {
    let mut x = key as u64;
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 31;
    (x & (MAP_CAP - 1) as u64) as usize
}

/// Only layers with a known owner are stored; a create without an owner
/// poisons the slot instead, so a reused address cannot inherit a stale uid.
fn record(key: i64, uid: u32) {
    if key == 0 {
        return;
    }
    lock();
    unsafe {
        let mut i = slot_of(key);
        for _ in 0..MAP_CAP {
            if !MAP_USED[i] {
                if uid == 0 {
                    unlock();
                    return;
                }
                MAP_USED[i] = true;
                MAP_KEY[i] = key;
                MAP_UID[i] = uid;
                unlock();
                return;
            }
            if MAP_KEY[i] == key {
                MAP_UID[i] = uid;
                unlock();
                return;
            }
            i = (i + 1) & (MAP_CAP - 1);
        }
    }
    unlock();
}

fn lookup(key: i64) -> Option<u32> {
    if key == 0 {
        return None;
    }
    lock();
    unsafe {
        let mut i = slot_of(key);
        for _ in 0..MAP_CAP {
            if !MAP_USED[i] {
                unlock();
                return None;
            }
            if MAP_KEY[i] == key {
                let uid = MAP_UID[i];
                unlock();
                return Some(uid);
            }
            i = (i + 1) & (MAP_CAP - 1);
        }
    }
    unlock();
    None
}

fn selected(uid: u32) -> bool {
    unsafe {
        if !CONF.hook {
            return false;
        }
        if uid == SEL_ALL {
            return true;
        }
        CONF.has_uid(uid)
    }
}

fn now_nanos() -> i64 {
    fs::now_monotonic_nanos()
}

/// Re-reads the resolved selection the root side keeps in /data/system.
fn refresh(force: bool) {
    let now = now_nanos();
    unsafe {
        if !force && LAST_CHECK_NS != 0 && now - LAST_CHECK_NS < CHECK_SPAN_NS {
            return;
        }
        LAST_CHECK_NS = now;
    }

    let text_len = fs::read_fixed(config::PLAN_PATH, unsafe { &mut RX });
    let Some(len) = text_len else {
        if force {
            log::warn(format_args!(
                "selection plan unreadable: {}",
                config::PLAN_PATH
            ));
        }
        state::note(format_args!(
            "refresh failed: {} unreadable",
            config::PLAN_PATH
        ));
        unsafe {
            PLAN_OK = false;
        }
        publish_mode();
        return;
    };

    let fresh = config::parse_system_conf(unsafe { &RX[..len] });
    unsafe {
        PLAN_OK = fresh.uid_count > 0;
        let changed = fresh.gen != CONF_GEN
            || fresh.hook != CONF.hook
            || fresh.uid_count != CONF.uid_count
            || fresh.capture != CONF.capture;
        CONF_GEN = fresh.gen;
        CONF = fresh;
        // Kept in sync even when the hook is not installed: the published word
        // then says "restart" instead of silently claiming the level is active.
        outbound::set_mode(guard_mode(CONF.capture));
        publish_guard();
        if !changed && !force {
            publish_mode();
            return;
        }
        publish_mode();
        log::set_enabled(CONF.log);
        log::info(format_args!(
            "system config: {} uids, {} names, hook={}",
            CONF.uid_count,
            CONF.pkg_count,
            if CONF.hook { 1 } else { 0 }
        ));
        let first = if CONF.uid_count > 0 { CONF.uids[0] } else { 0 };
        state::note(format_args!(
            "refresh gen={} hook={} uids={} pkgs={} first={}",
            CONF.gen,
            if CONF.hook { 1 } else { 0 },
            CONF.uid_count,
            CONF.pkg_count,
            first
        ));
    }
}

fn set_pos(env: JniEnv, parcel: Jobject, pos: i32) {
    unsafe { jni::call_void_method1_int(env, parcel, MID_SET_POS, pos) };
}

fn metadata_uid(env: JniEnv, parcel: Jobject) -> u32 {
    unsafe {
        if parcel.is_null()
            || MID_READ_INT.is_null()
            || MID_POS.is_null()
            || MID_SET_POS.is_null()
        {
            return 0;
        }

        let saved = jni::call_int_method0(env, parcel, MID_POS);
        if jni::exception_check(env) {
            jni::exception_clear(env);
            return 0;
        }
        if saved != 0 {
            set_pos(env, parcel, 0);
        }
        let uid = metadata_uid_inner(env, parcel);
        set_pos(env, parcel, saved);
        uid
    }
}

fn metadata_uid_inner(env: JniEnv, parcel: Jobject) -> u32 {
    unsafe {
        let count = jni::call_int_method0(env, parcel, MID_READ_INT);
        if jni::exception_check(env) {
            jni::exception_clear(env);
            return 0;
        }
        if count <= 0 || count > 16 {
            return 0;
        }

        let mut uid: u32 = 0;
        for _ in 0..count {
            let key = jni::call_int_method0(env, parcel, MID_READ_INT);
            let len = jni::call_int_method0(env, parcel, MID_READ_INT);
            if len != 4 {
                if jni::exception_check(env) {
                    jni::exception_clear(env);
                }
                return 0;
            }
            let val = jni::call_int_method0(env, parcel, MID_READ_INT);
            if jni::exception_check(env) {
                jni::exception_clear(env);
                return 0;
            }
            // METADATA_OWNER_UID == 1
            if key == 1 && uid == 0 {
                uid = val as u32;
            }
        }
        uid
    }
}

fn resolve_parcel(env: JniEnv) -> bool {
    let cls = jni::find_class(env, b"android/os/Parcel\0");
    if cls.is_null() {
        if jni::exception_check(env) {
            jni::exception_clear(env);
        }
        return false;
    }
    let gcls = jni::new_global_ref(env, cls);
    jni::delete_local_ref(env, cls);
    if gcls.is_null() {
        return false;
    }
    unsafe {
        CLS_PARCEL = gcls;
        MID_POS = jni::get_method_id(env, gcls, b"dataPosition\0", b"()I\0");
        MID_SET_POS = jni::get_method_id(env, gcls, b"setDataPosition\0", b"(I)V\0");
        MID_READ_INT = jni::get_method_id(env, gcls, b"readInt\0", b"()I\0");
    }
    if jni::exception_check(env) {
        jni::exception_clear(env);
    }
    unsafe { !MID_POS.is_null() && !MID_SET_POS.is_null() && !MID_READ_INT.is_null() }
}

fn write_mode(system_side: bool) -> bool {
    fs::write_file(
        config::MODE_PATH,
        if system_side { b"system\n" } else { b"client\n" },
    )
}

/// Publishes the side app processes should use. Only claims `system` while the
/// hooks are installed *and* a selection has been resolved, so a first boot
/// without a plan keeps working through the in-process hook.
fn publish_mode() {
    unsafe {
        let active = INSTALLED && PLAN_OK && CONF.hook;
        let value: i8 = if active { 1 } else { 0 };
        if MODE_WRITTEN == value {
            return;
        }
        if write_mode(active) {
            MODE_WRITTEN = value;
        }
    }
}

/// Capture-callback status, read back by the WebUI. Separate from the mode file
/// so existing one-word parsers keep working.
fn publish_guard() {
    let word = outbound::state_word();
    unsafe {
        if GUARD_WRITTEN == word {
            return;
        }
    }
    let mut buf = [0u8; 32];
    let n = crate::log::format_into(&mut buf, format_args!("{}\n", word));
    if n == 0 {
        return;
    }
    if fs::write_file(GUARD_PATH, &buf[..n]) {
        unsafe {
            GUARD_WRITTEN = word;
        }
    }
}

/// Counts hook installations per boot. A system_server that dies right after
/// the hook is installed comes back in the same boot, so three quick attempts
/// disable the system side instead of risking a loop.
///
/// Only quick retries count: an install that follows a stretch of healthy
/// uptime is a deliberate restart (`ctl.restart zygote`), not a crash loop, and
/// must not burn the fuse — that restart is the documented way to turn the
/// capture guard on.
const STABLE_GAP_S: u64 = 120;

fn uptime_seconds() -> u64 {
    (now_nanos() / 1_000_000_000) as u64
}

fn attempt_allowed() -> bool {
    if fs::exists(config::DISABLE_PATH) {
        return false;
    }

    let mut boot_buf = [0u8; 64];
    let Some(boot_len) = fs::read_fixed("/proc/sys/kernel/random/boot_id", &mut boot_buf)
    else {
        return true;
    };
    let boot_id = config::trim(&boot_buf[..boot_len], b" \t\r\n");
    if boot_id.is_empty() {
        return true;
    }

    let now = uptime_seconds();
    let mut stored = [0u8; 128];
    let mut count: u32 = 0;
    if let Some(text_len) = fs::read_fixed(config::ATTEMPT_PATH, &mut stored) {
        let saved = config::trim(&stored[..text_len], b" \t\r\n");
        if config::starts_with(saved, boot_id) {
            let rest = &saved[boot_id.len()..];
            let mut toks = rest.split(|&c| c == b' ').filter(|t| !t.is_empty());
            count = toks.next().and_then(config::parse_u32).unwrap_or(0);
            let last = toks.next().and_then(config::parse_u64).unwrap_or(0);
            if now > last && now - last > STABLE_GAP_S {
                count = 0;
            }
        }
    }

    if count >= 3 {
        let _ = fs::write_file(
            config::DISABLE_PATH,
            b"system_server hook failed three times in one boot\n",
        );
        log::err(format_args!(
            "system hook disabled after {} attempts in this boot",
            count
        ));
        return false;
    }

    let mut out = [0u8; 160];
    let n = crate::log::format_into(
        &mut out,
        format_args!(
            "{} {} {}\n",
            core::str::from_utf8(boot_id).unwrap_or(""),
            count + 1,
            now
        ),
    );
    if n > 0 {
        let _ = fs::write_file(config::ATTEMPT_PATH, &out[..n]);
    }
    true
}

/// `SurfaceControl.nativeSetFlags` is annotated `@CriticalNative` on some
/// vendor ROMs: it is then called without JNIEnv/jclass and a JNI-shaped hook
/// is never entered. Probe it once with all-zero arguments, which the probe
/// swallows, and pick the matching hook shape.
fn detect_set_flags_abi(env: JniEnv, hook: HookJniNativeMethodsFn) -> *mut c_void {
    let cls = jni::find_class(env, b"android/view/SurfaceControl\0");
    if cls.is_null() {
        if jni::exception_check(env) {
            jni::exception_clear(env);
        }
        return null_mut();
    }
    let mid = jni::get_static_method_id(env, cls, b"nativeSetFlags\0", b"(JJII)V\0");
    if mid.is_null() {
        if jni::exception_check(env) {
            jni::exception_clear(env);
        }
        jni::delete_local_ref(env, cls);
        return null_mut();
    }

    let mut methods = [jni::JniNativeMethod {
        name: b"nativeSetFlags\0".as_ptr() as *const c_char,
        signature: b"(JJII)V\0".as_ptr() as *const c_char,
        fn_ptr: probe_set_flags as *mut c_void,
    }];
    unsafe {
        hook(
            env,
            b"android/view/SurfaceControl\0".as_ptr() as *const c_char,
            methods.as_mut_ptr(),
            1,
        );
    }
    let original = methods[0].fn_ptr;

    unsafe {
        PROBE_SEEN = false;
    }
    jni::call_static_void_method4(env, cls, mid, 0, 0, 0, 0);
    if jni::exception_check(env) {
        jni::exception_clear(env);
    }
    jni::delete_local_ref(env, cls);

    unsafe {
        SET_FLAGS_ABI =
            if !PROBE_SEEN || (PROBE_ARGS[0] == 0 && PROBE_ARGS[1] == 0) {
                SetFlagsAbi::Critical
            } else {
                SetFlagsAbi::Jni
            };
        let abi = match SET_FLAGS_ABI {
            SetFlagsAbi::Jni => "jni",
            SetFlagsAbi::Critical => "critical",
        };
        log::info(format_args!(
            "nativeSetFlags abi: {} (seen={})",
            abi,
            if PROBE_SEEN { 1 } else { 0 }
        ));
        state::note(format_args!(
            "abi={} seen={} args={},{},{},{}",
            abi,
            if PROBE_SEEN { 1 } else { 0 },
            PROBE_ARGS[0],
            PROBE_ARGS[1],
            PROBE_ARGS[2],
            PROBE_ARGS[3]
        ));
    }
    original
}

unsafe extern "C" fn probe_set_flags(a0: i64, a1: i64, a2: i64, a3: i64) {
    PROBE_ARGS = [a0, a1, a2, a3];
    PROBE_SEEN = true;
}

/// Turns a requested level into the hook's own mode.
pub fn guard_mode(requested: CaptureGuard) -> outbound::Mode {
    match requested {
        CaptureGuard::Off => outbound::Mode::Off,
        CaptureGuard::Observe => outbound::Mode::Observe,
        CaptureGuard::On => outbound::Mode::Suppress,
    }
}

pub fn install(table: &ApiTable, env: JniEnv) -> bool {
    unsafe {
        if INSTALLED {
            return true;
        }
    }

    // Read the plan first: even when the hooks are skipped this boot, the
    // published guard word then says "restart" instead of a stale level.
    refresh(true);

    if !attempt_allowed() {
        log::warn(format_args!(
            "system hook skipped ({} or too many attempts)",
            config::DISABLE_PATH
        ));
        unsafe {
            PLAN_OK = false;
        }
        publish_mode();
        publish_guard();
        return false;
    }

    let Some(hook) = table.hook_jni_native_methods else {
        log::err(format_args!("host has no hookJniNativeMethods"));
        publish_mode();
        publish_guard();
        return false;
    };

    // Independent of the surface hooks: detection callbacks are a separate
    // concern and stay available while `system_hook=0`.
    let _ = outbound::install(table, env, guard_mode(unsafe { CONF.capture }));
    publish_guard();

    unsafe {
        if !CONF.hook {
            log::info(format_args!(
                "system hook off (settings or {})",
                config::USER_DISABLE_PATH
            ));
            publish_mode();
            return false;
        }
    }
    if !resolve_parcel(env) {
        log::warn(format_args!(
            "Parcel bindings unavailable, owner uid falls back to names"
        ));
    }

    unsafe {
        ORIG_SET_FLAGS = detect_set_flags_abi(env, hook);
    }

    let set_flags_hook: *mut c_void = unsafe {
        match SET_FLAGS_ABI {
            SetFlagsAbi::Critical => hook_set_flags_critical as *mut c_void,
            SetFlagsAbi::Jni => hook_set_flags as *mut c_void,
        }
    };
    let mut methods = [
        jni::JniNativeMethod {
            name: b"nativeCreate\0".as_ptr() as *const c_char,
            signature:
                b"(Landroid/view/SurfaceSession;Ljava/lang/String;IIIIJLandroid/os/Parcel;)J\0"
                    .as_ptr() as *const c_char,
            fn_ptr: hook_create as *mut c_void,
        },
        jni::JniNativeMethod {
            name: b"nativeSetFlags\0".as_ptr() as *const c_char,
            signature: b"(JJII)V\0".as_ptr() as *const c_char,
            fn_ptr: set_flags_hook,
        },
    ];
    unsafe {
        hook(
            env,
            b"android/view/SurfaceControl\0".as_ptr() as *const c_char,
            methods.as_mut_ptr(),
            2,
        );
        ORIG_CREATE = methods[0].fn_ptr;
        INSTALLED = !ORIG_CREATE.is_null() && !ORIG_SET_FLAGS.is_null();
        publish_mode();

        if INSTALLED {
            log::info(format_args!(
                "system hook installed: create={:x} setFlags={:x} selected={}",
                ORIG_CREATE as usize, ORIG_SET_FLAGS as usize, CONF.uid_count
            ));
        } else {
            log::err(format_args!(
                "system hook failed: create={} setFlags={}",
                if ORIG_CREATE.is_null() { 0 } else { 1 },
                if ORIG_SET_FLAGS.is_null() { 0 } else { 1 }
            ));
        }
        state::note(format_args!(
            "install hook={} uids={} pkgs={} create={} setFlags={}",
            if CONF.hook { 1 } else { 0 },
            CONF.uid_count,
            CONF.pkg_count,
            if ORIG_CREATE.is_null() { 0 } else { 1 },
            if ORIG_SET_FLAGS.is_null() { 0 } else { 1 }
        ));
        INSTALLED
    }
}

unsafe extern "C" fn hook_create(
    env: JniEnv,
    cls: Jclass,
    session: Jobject,
    name: Jstring,
    w: Jint,
    h: Jint,
    format: Jint,
    flags: Jint,
    parent: Jlong,
    metadata: Jobject,
) -> Jlong {
    if ORIG_CREATE.is_null() {
        return 0;
    }
    let orig: CreateFn = core::mem::transmute(ORIG_CREATE);
    refresh(false);

    let mut uid = metadata_uid(env, metadata);
    let mut buf = [0u8; 160];
    let mut label: &[u8] = &[];
    if uid == 0 && parent != 0 {
        if let Some(inherited) = lookup(parent) {
            uid = inherited;
        }
    }
    if uid == 0 || CREATES_LOGGED < 8 {
        if let Some(s) = jni::copy_java_string(env, name, &mut buf) {
            label = s;
        }
    }
    if uid == 0 && !label.is_empty() && CONF.name_matches(label) {
        uid = SEL_ALL;
    }
    if uid != 0 && parent != 0 {
        record(parent, uid);
    }

    let mut f = flags;
    let hit = uid != 0 && selected(uid);
    if hit {
        f &= !SECURE;
    }

    let handle = orig(env, cls, session, name, w, h, format, f, parent, metadata);
    if handle != 0 {
        record(handle, uid);
    }

    if CREATES_LOGGED < 8 {
        CREATES_LOGGED += 1;
        log::info(format_args!(
            "layer create name={} uid={} surface={:x} parent={:x} flags=0x{:x}{}",
            core::str::from_utf8(label).unwrap_or(""),
            uid,
            handle,
            parent,
            flags,
            if hit { " secure-cleared" } else { "" }
        ));
    }
    handle
}

unsafe extern "C" fn hook_set_flags(
    env: JniEnv,
    cls: Jclass,
    transaction: Jlong,
    surface: Jlong,
    flags: Jint,
    mask: Jint,
) {
    if ORIG_SET_FLAGS.is_null() {
        return;
    }
    let orig: SetFlagsFn = core::mem::transmute(ORIG_SET_FLAGS);
    orig(env, cls, transaction, surface, adjust(surface, flags, mask), mask);
}

unsafe extern "C" fn hook_set_flags_critical(
    transaction: Jlong,
    surface: Jlong,
    flags: Jint,
    mask: Jint,
) {
    if ORIG_SET_FLAGS.is_null() {
        return;
    }
    let orig: SetFlagsCriticalFn = core::mem::transmute(ORIG_SET_FLAGS);
    orig(transaction, surface, adjust(surface, flags, mask), mask);
}

fn adjust(surface: i64, flags: i32, mask: i32) -> i32 {
    if (mask & SECURE) == 0 {
        return flags;
    }

    let owner = lookup(surface);
    unsafe {
        if FLAGS_LOGGED < 8 {
            FLAGS_LOGGED += 1;
            match owner {
                Some(u) => log::info(format_args!(
                    "secure set surface={:x} owner={} sel={}",
                    surface,
                    u,
                    if selected(u) { 1 } else { 0 }
                )),
                None => log::info(format_args!(
                    "secure set surface={:x} owner=null sel=0",
                    surface
                )),
            }
        }
    }
    let Some(uid) = owner else {
        return flags;
    };
    if !selected(uid) {
        return flags;
    }

    unsafe {
        CLEARS_TOTAL += 1;
        if CLEARS_LOGGED < 8 {
            CLEARS_LOGGED += 1;
            log::info(format_args!(
                "secure cleared uid={} surface={:x} flags=0x{:x} mask=0x{:x}",
                uid, surface, flags, mask
            ));
        }
    }
    flags & !SECURE
}

pub fn is_installed() -> bool {
    unsafe { INSTALLED }
}

pub fn selected_count() -> usize {
    unsafe { CONF.uid_count }
}

pub fn cleared_count() -> usize {
    unsafe { CLEARS_TOTAL }
}
