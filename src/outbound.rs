//! Capture/recording detection callbacks that leave `system_server`.
//!
//! Android 14+ detection callbacks are ordinary oneway binder transactions
//! sent from system_server to the app, so they can be seen from inside
//! system_server: `BinderProxy.transactNative` is still a JNI method there
//! (unlike `Binder.execTransact`, which is Java on recent releases).
//!
//! ```text
//! android.app.IScreenCaptureObserver.onScreenCaptured()              (API 34+)
//! android.window.IScreenRecordingCallback.onScreenRecordingStateChanged(bool)
//! ```
//!
//! Two levels, both off by default:
//!   observe — count and record only, nothing is altered;
//!   on      — drop the "capture happened" notice, and drop the recording
//!             notice only while it reports "visible".
//!
//! The parcel is matched on its bytes, not by calling back into Java: a
//! callback parcel is tiny, so the whole buffer is copied out once and the
//! offsets are validated before anything is touched.

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;

use crate::abi::ApiTable;
use crate::jni::{self, Jclass, Jint, JniEnv, JmethodID, Jobject};
use crate::log;
use crate::state;

pub const CAPTURE_TOKEN: &[u8] = b"android.app.IScreenCaptureObserver";
pub const RECORDING_TOKEN: &[u8] = b"android.window.IScreenRecordingCallback";

const FLAG_ONEWAY: jni::Jint = 1;

/// Sanity bound on a callback parcel: with the kernel header the capture
/// callback is 88 bytes and the recording one 96..100, without it 80..92.
/// Anything outside this window is forwarded untouched.
pub const MIN_SIZE: i32 = 64;
pub const MAX_SIZE: i32 = 160;

/// Interface-token slots: kernel-binder parcel (strictMode, workSource,
/// header, token) and the legacy one (strictMode, token).
pub const TOKEN_SLOT_NEW: i32 = 12;
pub const TOKEN_SLOT_OLD: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Capture,
    Recording,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Observe,
    Suppress,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Observe => "observe",
            Mode::Suppress => "suppress",
        }
    }
}

static mut CLS_PARCEL: Jclass = null_mut();
static mut MID_POS: JmethodID = null_mut();
static mut MID_SET_POS: JmethodID = null_mut();
static mut MID_SIZE: JmethodID = null_mut();
static mut MID_READ_INT: JmethodID = null_mut();

static mut ORIG_TRANSACT: *mut c_void = null_mut();
static mut INSTALLED: bool = false;
/// The hook was asked for but this process refused it (no host API, no
/// Parcel bindings). Distinct from "not installed yet", which a restart fixes.
static mut REJECTED: bool = false;

static mut MODE: Mode = Mode::Off;
static mut CAPTURE_SEEN: usize = 0;
static mut CAPTURE_DROPPED: usize = 0;
static mut RECORDING_SEEN: usize = 0;
static mut RECORDING_DROPPED: usize = 0;
static mut LAST_CODE: i32 = 0;

type OrigTransactFn = unsafe extern "C" fn(
    JniEnv,
    Jobject,
    Jint,
    Jobject,
    Jobject,
    Jint,
) -> jni::Jboolean;

pub fn kind_of(descriptor: &[u8]) -> Kind {
    if descriptor == CAPTURE_TOKEN {
        Kind::Capture
    } else if descriptor == RECORDING_TOKEN {
        Kind::Recording
    } else {
        Kind::Other
    }
}

/// Bytes a `string16` of `len` characters occupies, length prefix and padding
/// included. -1 is the null string.
pub fn string16_bytes(len: i32) -> i32 {
    if len < 0 {
        return 4;
    }
    4 + ((len + 1) * 2 + 3) / 4 * 4
}

#[derive(Clone, Copy)]
pub struct Found {
    pub kind: Kind,
    /// Offset of the payload int (recording state).
    pub value_at: usize,
    pub value: i32,
}

fn read_int_at(bytes: &[u8], off: usize) -> Option<i32> {
    if off + 4 > bytes.len() {
        return None;
    }
    Some(i32::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
    ]))
}

fn token_at(bytes: &[u8], slot: usize, expected: &[u8]) -> bool {
    let Some(len) = read_int_at(bytes, slot) else {
        return false;
    };
    if len != expected.len() as i32 {
        return false;
    }
    let chars = slot + 4;
    if chars + expected.len() * 2 > bytes.len() {
        return false;
    }
    for (i, &c) in expected.iter().enumerate() {
        let off = chars + i * 2;
        let unit = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
        if unit != c as u16 {
            return false;
        }
    }
    true
}

/// Pure matcher over a callback-sized parcel buffer.
pub fn locate_in(bytes: &[u8]) -> Option<Found> {
    for slot in [TOKEN_SLOT_NEW as usize, TOKEN_SLOT_OLD as usize] {
        if token_at(bytes, slot, CAPTURE_TOKEN) {
            return Some(Found {
                kind: Kind::Capture,
                value_at: 0,
                value: 0,
            });
        }
        if token_at(bytes, slot, RECORDING_TOKEN) {
            let at = slot + string16_bytes(RECORDING_TOKEN.len() as i32) as usize;
            return Some(Found {
                kind: Kind::Recording,
                value_at: at,
                value: read_int_at(bytes, at).unwrap_or(0),
            });
        }
    }
    None
}

pub fn install(api_table: &ApiTable, env: JniEnv, requested: Mode) -> bool {
    unsafe {
        MODE = requested;
        if INSTALLED {
            return true;
        }
        if requested == Mode::Off {
            return false;
        }
    }

    let cls = jni::find_class(env, b"android/os/Parcel\0");
    if cls.is_null() {
        if jni::exception_check(env) {
            jni::exception_clear(env);
        }
        log::warn(format_args!("callback guard: Parcel not found"));
        state::note(format_args!("callback guard off: no Parcel"));
        unsafe {
            REJECTED = true;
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
        MID_SIZE = jni::get_method_id(env, gcls, b"dataSize\0", b"()I\0");
        MID_READ_INT = jni::get_method_id(env, gcls, b"readInt\0", b"()I\0");
    }
    if jni::exception_check(env) {
        jni::exception_clear(env);
    }
    unsafe {
        if MID_POS.is_null()
            || MID_SET_POS.is_null()
            || MID_SIZE.is_null()
            || MID_READ_INT.is_null()
        {
            log::warn(format_args!("callback guard: Parcel bindings unavailable"));
            state::note(format_args!("callback guard off: no Parcel bindings"));
            REJECTED = true;
            return false;
        }
    }

    let Some(hook) = api_table.hook_jni_native_methods else {
        log::warn(format_args!(
            "callback guard: host has no hookJniNativeMethods"
        ));
        state::note(format_args!("callback guard off: no hook API"));
        unsafe {
            REJECTED = true;
        }
        return false;
    };

    let mut methods = [jni::JniNativeMethod {
        name: b"transactNative\0".as_ptr() as *const c_char,
        signature: b"(ILandroid/os/Parcel;Landroid/os/Parcel;I)Z\0".as_ptr() as *const c_char,
        fn_ptr: hook_transact as *mut c_void,
    }];
    unsafe {
        hook(
            env,
            b"android/os/BinderProxy\0".as_ptr() as *const c_char,
            methods.as_mut_ptr(),
            1,
        );
    }
    // A rejected hook can leave a pending FindClass exception behind.
    if jni::exception_check(env) {
        jni::exception_clear(env);
    }

    unsafe {
        ORIG_TRANSACT = methods[0].fn_ptr;
        INSTALLED = !ORIG_TRANSACT.is_null();
        if INSTALLED {
            log::info(format_args!("callback guard installed ({})", MODE.as_str()));
            state::note(format_args!("callback guard {}", MODE.as_str()));
        } else {
            log::err(format_args!(
                "callback guard failed: BinderProxy.transactNative"
            ));
            state::note(format_args!("callback guard off: hook rejected"));
            REJECTED = true;
        }
        INSTALLED
    }
}

/// Switches an already installed hook between observe and suppress.
pub fn set_mode(requested: Mode) {
    unsafe {
        MODE = requested;
    }
}

unsafe extern "C" fn hook_transact(
    env: JniEnv,
    this: Jobject,
    code: Jint,
    data: Jobject,
    reply: Jobject,
    flags: Jint,
) -> jni::Jboolean {
    if ORIG_TRANSACT.is_null() {
        return jni::JNI_FALSE;
    }
    let orig: OrigTransactFn = core::mem::transmute(ORIG_TRANSACT);
    if MODE == Mode::Off || data.is_null() || (flags & FLAG_ONEWAY) == 0 {
        return orig(env, this, code, data, reply, flags);
    }
    match classify(env, data, code) {
        Verdict::Drop => jni::JNI_TRUE,
        Verdict::Pass => orig(env, this, code, data, reply, flags),
    }
}

enum Verdict {
    Drop,
    Pass,
}

/// Copies the parcel out, then decides. Any failure falls through to the
/// original method, so a layout this build does not know simply passes.
fn classify(env: JniEnv, parcel: Jobject, code: i32) -> Verdict {
    let size = unsafe { jni::call_int_method0(env, parcel, MID_SIZE) };
    if size < MIN_SIZE || size > MAX_SIZE || size % 4 != 0 {
        return Verdict::Pass;
    }

    // Reading moves the parcel's own position, which the native side uses.
    let saved = unsafe { jni::call_int_method0(env, parcel, MID_POS) };
    if jni::exception_check(env) {
        jni::exception_clear(env);
        return Verdict::Pass;
    }
    let verdict = classify_inner(env, parcel, code, size);
    unsafe {
        jni::call_void_method1_int(env, parcel, MID_SET_POS, saved);
    }
    verdict
}

fn classify_inner(env: JniEnv, parcel: Jobject, code: i32, size: i32) -> Verdict {
    // Cheap prefilter: two ints. Only a parcel whose token length at a known
    // slot is exactly one of the two descriptors gets copied out.
    if !plausible(env, parcel, size) {
        return Verdict::Pass;
    }

    let mut buf = [0u8; MAX_SIZE as usize];
    let bytes = &mut buf[..size as usize];
    if !copy_out(env, parcel, bytes) {
        return Verdict::Pass;
    }

    let Some(found) = locate_in(bytes) else {
        return Verdict::Pass;
    };
    match found.kind {
        Kind::Capture => unsafe {
            CAPTURE_SEEN += 1;
            if MODE == Mode::Suppress {
                CAPTURE_DROPPED += 1;
                if CAPTURE_DROPPED <= 4 || CAPTURE_DROPPED % 100 == 0 {
                    record("capture", code, CAPTURE_DROPPED, -1);
                }
                return Verdict::Drop;
            }
            if CAPTURE_SEEN <= 4 || CAPTURE_SEEN % 100 == 0 {
                record("capture", code, CAPTURE_SEEN, -1);
            }
            Verdict::Pass
        },
        Kind::Recording => unsafe {
            RECORDING_SEEN += 1;
            let visible = found.value > 0;
            if MODE == Mode::Suppress && visible {
                RECORDING_DROPPED += 1;
                if RECORDING_DROPPED <= 4 || RECORDING_DROPPED % 100 == 0 {
                    record("recording", code, RECORDING_DROPPED, 1);
                }
                return Verdict::Drop;
            }
            if RECORDING_SEEN <= 4 || RECORDING_SEEN % 100 == 0 {
                record(
                    "recording",
                    code,
                    RECORDING_SEEN,
                    if visible { 1 } else { 0 },
                );
            }
            Verdict::Pass
        },
        Kind::Other => Verdict::Pass,
    }
}

fn plausible(env: JniEnv, parcel: Jobject, size: i32) -> bool {
    for slot in [TOKEN_SLOT_NEW, TOKEN_SLOT_OLD] {
        if slot + 4 > size {
            continue;
        }
        if let Some(len) = read_int_at_parcel(env, parcel, slot) {
            if len == CAPTURE_TOKEN.len() as i32 || len == RECORDING_TOKEN.len() as i32 {
                return true;
            }
        }
    }
    false
}

fn read_int_at_parcel(env: JniEnv, parcel: Jobject, off: i32) -> Option<i32> {
    unsafe {
        jni::call_void_method1_int(env, parcel, MID_SET_POS, off);
        let v = jni::call_int_method0(env, parcel, MID_READ_INT);
        if jni::exception_check(env) {
            jni::exception_clear(env);
            return None;
        }
        Some(v)
    }
}

/// Reads the parcel into `out` (as ints). The caller restores the position.
fn copy_out(env: JniEnv, parcel: Jobject, out: &mut [u8]) -> bool {
    let words = out.len() / 4;
    unsafe {
        jni::call_void_method1_int(env, parcel, MID_SET_POS, 0);
    }
    for i in 0..words {
        let v = unsafe { jni::call_int_method0(env, parcel, MID_READ_INT) };
        if jni::exception_check(env) {
            jni::exception_clear(env);
            return false;
        }
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    true
}

fn record(what: &str, code: i32, n: usize, visible: i32) {
    unsafe {
        LAST_CODE = code;
    }
    if visible < 0 {
        log::info(format_args!(
            "{} callback (transact={} n={})",
            what, code, n
        ));
        state::note(format_args!("{} n={} code={}", what, n, code));
    } else {
        log::info(format_args!(
            "{} callback (transact={} n={} visible={})",
            what, code, n, visible
        ));
        state::note(format_args!(
            "{} n={} code={} visible={}",
            what, n, code, visible
        ));
    }
}

/// `on|observe|off|restart|unsupported`, published for the WebUI. `restart`
/// means the level is saved but the hook was not installed this boot.
pub fn state_word() -> &'static str {
    unsafe {
        if MODE == Mode::Off {
            return "off";
        }
        if INSTALLED {
            return if MODE == Mode::Observe {
                "observe"
            } else {
                "on"
            };
        }
        if REJECTED {
            "unsupported"
        } else {
            "restart"
        }
    }
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn build_parcel(descriptor: &[u8], payload: i32) -> Vec<u8> {
        let token = string16_bytes(descriptor.len() as i32) as usize;
        let total = TOKEN_SLOT_NEW as usize + token + 4;
        let mut buf = vec![0u8; total];
        buf[8..12].copy_from_slice(&0x53595354i32.to_le_bytes()); // kernel header
        let slot = TOKEN_SLOT_NEW as usize;
        buf[slot..slot + 4].copy_from_slice(&(descriptor.len() as i32).to_le_bytes());
        for (i, &c) in descriptor.iter().enumerate() {
            let at = slot + 4 + i * 2;
            buf[at..at + 2].copy_from_slice(&(c as u16).to_le_bytes());
        }
        let at = TOKEN_SLOT_NEW as usize + token;
        buf[at..at + 4].copy_from_slice(&payload.to_le_bytes());
        buf
    }

    #[test]
    fn callback_descriptors() {
        assert_eq!(kind_of(b"android.app.IScreenCaptureObserver"), Kind::Capture);
        assert_eq!(kind_of(b"android.window.IScreenRecordingCallback"), Kind::Recording);
        assert_eq!(kind_of(b"android.app.IActivityManager"), Kind::Other);
        assert_eq!(kind_of(b""), Kind::Other);
        assert_eq!(kind_of(b"android.app.IScreenCaptureObserverX"), Kind::Other);
    }

    #[test]
    fn string16_sizes() {
        assert_eq!(string16_bytes(34), 4 + 72);
        assert_eq!(string16_bytes(39), 4 + 80);
        assert_eq!(string16_bytes(-1), 4);
    }

    #[test]
    fn capture_parcel_is_recognised() {
        let buf = build_parcel(CAPTURE_TOKEN, 0);
        let found = locate_in(&buf).expect("not found");
        assert_eq!(found.kind, Kind::Capture);
        assert!(buf.len() as i32 >= MIN_SIZE);
        assert!(buf.len() as i32 <= MAX_SIZE);
    }

    #[test]
    fn recording_parcel_reports_its_state() {
        let on = build_parcel(RECORDING_TOKEN, 1);
        let visible = locate_in(&on).expect("not found");
        assert_eq!(visible.kind, Kind::Recording);
        assert_eq!(visible.value, 1);

        let off = build_parcel(RECORDING_TOKEN, 0);
        let hidden = locate_in(&off).expect("not found");
        assert_eq!(hidden.value, 0);
    }

    #[test]
    fn payload_offset_lands_right_after_the_token() {
        let buf = build_parcel(RECORDING_TOKEN, 1);
        let found = locate_in(&buf).expect("not found");
        assert_eq!(
            found.value_at,
            TOKEN_SLOT_NEW as usize + string16_bytes(39) as usize
        );
        assert_eq!(found.value_at + 4, buf.len());
    }

    #[test]
    fn legacy_parcel_without_work_source_is_recognised() {
        let token = string16_bytes(CAPTURE_TOKEN.len() as i32) as usize;
        let mut buf = vec![0u8; TOKEN_SLOT_OLD as usize + token];
        let slot = TOKEN_SLOT_OLD as usize;
        buf[slot..slot + 4].copy_from_slice(&(CAPTURE_TOKEN.len() as i32).to_le_bytes());
        for (i, &c) in CAPTURE_TOKEN.iter().enumerate() {
            let at = slot + 4 + i * 2;
            buf[at..at + 2].copy_from_slice(&(c as u16).to_le_bytes());
        }
        let found = locate_in(&buf).expect("not found");
        assert_eq!(found.kind, Kind::Capture);
    }

    #[test]
    fn other_interfaces_and_truncated_buffers_are_ignored() {
        let buf = build_parcel(b"android.app.IActivityManagerX", 0);
        assert!(locate_in(&buf).is_none());

        let short = build_parcel(CAPTURE_TOKEN, 0);
        assert!(locate_in(&short[..56]).is_none());
    }
}
