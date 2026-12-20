//! SurfaceControl secure-flag suppression (in-process half).
//!
//! Some apps (video players, DRM clients) do not rely on the window's
//! FLAG_SECURE only: they call `SurfaceControl.Transaction.setSecure(true)`
//! which ends up in the JNI native method `SurfaceControl.nativeSetFlags`, and
//! `SurfaceControl.Builder.setSecure(true)` which puts the same bit straight
//! into the `nativeCreate` flags. Clearing SECURE (0x80) from those arguments
//! keeps every other flag intact and stops the surface from becoming
//! unreadable.

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;

use crate::abi::{ApiTable, HookJniNativeMethodsFn};
use crate::jni::{self, Jclass, Jint, JniEnv, Jlong, Jobject, Jstring};
use crate::log;

const SECURE: i32 = 0x0000_0080;

type SetFlagsFn =
    unsafe extern "C" fn(JniEnv, Jclass, Jlong, Jlong, Jint, Jint);
/// @CriticalNative call shape: no JNIEnv, no jclass.
type SetFlagsCriticalFn = unsafe extern "C" fn(Jlong, Jlong, Jint, Jint);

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum SetFlagsAbi {
    Jni,
    Critical,
}

static mut ORIG_SET_FLAGS: *mut c_void = null_mut();
static mut ORIG_CREATE: *mut c_void = null_mut();
static mut INSTALLED: bool = false;
static mut CLEARED: usize = 0;

static mut SET_FLAGS_ABI: SetFlagsAbi = SetFlagsAbi::Jni;
static mut PROBE_ARGS: [i64; 4] = [0; 4];
static mut PROBE_SEEN: bool = false;

pub fn install(api_table: &ApiTable, env: JniEnv) -> bool {
    unsafe {
        if INSTALLED {
            return true;
        }
    }
    let Some(hook) = api_table.hook_jni_native_methods else {
        return false;
    };

    let orig_set_flags = detect_set_flags_abi(env, hook);
    unsafe {
        ORIG_SET_FLAGS = orig_set_flags;
    }

    let set_flags_hook: *mut c_void = unsafe {
        match SET_FLAGS_ABI {
            SetFlagsAbi::Critical => hook_native_set_flags_critical as *mut c_void,
            SetFlagsAbi::Jni => hook_native_set_flags as *mut c_void,
        }
    };
    let mut methods = [
        jni::JniNativeMethod {
            name: b"nativeSetFlags\0".as_ptr() as *const c_char,
            signature: b"(JJII)V\0".as_ptr() as *const c_char,
            fn_ptr: set_flags_hook,
        },
        jni::JniNativeMethod {
            name: b"nativeCreate\0".as_ptr() as *const c_char,
            signature:
                b"(Landroid/view/SurfaceSession;Ljava/lang/String;IIIIJLandroid/os/Parcel;)J\0"
                    .as_ptr() as *const c_char,
            fn_ptr: hook_native_create as *mut c_void,
        },
    ];
    unsafe {
        hook(
            env,
            b"android/view/SurfaceControl\0".as_ptr() as *const c_char,
            methods.as_mut_ptr(),
            2,
        );
    }
    unsafe {
        ORIG_CREATE = methods[1].fn_ptr;
        INSTALLED = !ORIG_SET_FLAGS.is_null() && !ORIG_CREATE.is_null();

        if INSTALLED {
            let abi = match SET_FLAGS_ABI {
                SetFlagsAbi::Jni => "jni",
                SetFlagsAbi::Critical => "critical",
            };
            log::info(format_args!(
                "hook installed: SurfaceControl.nativeSetFlags ({}) + nativeCreate",
                abi
            ));
        } else {
            log::warn(format_args!(
                "hook skipped: SurfaceControl (setFlags={} create={})",
                if ORIG_SET_FLAGS.is_null() { 0 } else { 1 },
                if ORIG_CREATE.is_null() { 0 } else { 1 },
            ));
        }
        INSTALLED
    }
}

/// `nativeSetFlags` is `@CriticalNative` on some ROMs, in which case a
/// JNI-shaped hook is never entered. Probe once with all-zero arguments (the
/// probe swallows them) and pick the matching shape.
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
        SET_FLAGS_ABI = if !PROBE_SEEN
            || (PROBE_ARGS[0] == 0 && PROBE_ARGS[1] == 0)
        {
            SetFlagsAbi::Critical
        } else {
            SetFlagsAbi::Jni
        };
    }
    original
}

unsafe extern "C" fn probe_set_flags(a0: i64, a1: i64, a2: i64, a3: i64) {
    PROBE_ARGS = [a0, a1, a2, a3];
    PROBE_SEEN = true;
}

unsafe extern "C" fn hook_native_set_flags(
    env: JniEnv,
    cls: Jclass,
    transaction: Jlong,
    surface: Jlong,
    flags: Jint,
    mask: Jint,
) {
    let mut f = flags;
    if (mask & SECURE) != 0 {
        f &= !SECURE;
        CLEARED += 1;
        if CLEARED <= 4 {
            log::info(format_args!(
                "SurfaceControl SECURE suppressed (flags=0x{:x} mask=0x{:x})",
                flags, mask
            ));
        }
    }
    if ORIG_SET_FLAGS.is_null() {
        return;
    }
    let orig: SetFlagsFn = core::mem::transmute(ORIG_SET_FLAGS);
    orig(env, cls, transaction, surface, f, mask);
}

unsafe extern "C" fn hook_native_set_flags_critical(
    transaction: Jlong,
    surface: Jlong,
    flags: Jint,
    mask: Jint,
) {
    let mut f = flags;
    if (mask & SECURE) != 0 {
        f &= !SECURE;
        CLEARED += 1;
        if CLEARED <= 4 {
            log::info(format_args!(
                "SurfaceControl SECURE suppressed (flags=0x{:x} mask=0x{:x})",
                flags, mask
            ));
        }
    }
    if ORIG_SET_FLAGS.is_null() {
        return;
    }
    let orig: SetFlagsCriticalFn = core::mem::transmute(ORIG_SET_FLAGS);
    orig(transaction, surface, f, mask);
}

unsafe extern "C" fn hook_native_create(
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
    let orig_fn: CreateFn = core::mem::transmute(ORIG_CREATE);
    let mut f = flags;
    if (f & SECURE) != 0 {
        f &= !SECURE;
        CLEARED += 1;
        if CLEARED <= 4 {
            log::info(format_args!(
                "SurfaceControl create flag SECURE suppressed (flags=0x{:x})",
                flags
            ));
        }
    }
    orig_fn(env, cls, session, name, w, h, format, f, parent, metadata)
}
