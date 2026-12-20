//! FLAG_SECURE removal at the binder boundary.
//!
//! We intercept `android.os.BinderProxy.transactNative` and patch the
//! outgoing `IWindowSession` transaction: the `LayoutParams` parcel carries
//! `flags`; clearing bit 13 (FLAG_SECURE) there means WindowManager never
//! learns that the window is secure, so screenshots and screen recording work
//! while every other window flag is preserved.
//!
//! The parcel is written by AIDL as:
//!
//! ```text
//! int32  strict-mode policy
//! string16 "android.view.IWindowSession"
//! flat_binder_object window
//! int32  1 (attrs != null)
//! int32  width
//! int32  height
//! int32  x
//! int32  y
//! int32  type
//! int32  flags          <-- we clear FLAG_SECURE here
//! ...
//! ```
//!
//! Every field is validated before anything is touched, so a format change
//! simply makes the hook a no-op instead of corrupting a transaction.

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;

use crate::abi::ApiTable;
use crate::config::FLAG_SECURE;
use crate::jni::{
    self, Jclass, Jint, JniEnv, JmethodID, Jobject, Jstring,
};
use crate::log;

const TOKEN: &[u8] = b"android.view.IWindowSession";

static mut CLS_PARCEL: Jclass = null_mut();
static mut MID_DATA_POSITION: JmethodID = null_mut();
static mut MID_SET_POSITION: JmethodID = null_mut();
static mut MID_DATA_SIZE: JmethodID = null_mut();
static mut MID_READ_INT: JmethodID = null_mut();
static mut MID_WRITE_INT: JmethodID = null_mut();
static mut MID_READ_STRING: JmethodID = null_mut();

static mut ORIG_TRANSACT: *mut c_void = null_mut();
static mut INSTALLED: bool = false;
static mut STRIPPED: usize = 0;

type OrigTransactFn = unsafe extern "C" fn(
    JniEnv,
    Jobject,
    Jint,
    Jobject,
    Jobject,
    Jint,
) -> jni::Jboolean;

fn in_dim(n: i32) -> bool {
    n == -1 || n == -2 || (n >= 0 && n <= 20000)
}

/// width, height, x, y, type, flags. Window flags legitimately use the sign
/// bit, so only the SECURE bit is required there.
fn plausible(w: i32, h: i32, x: i32, y: i32, ty: i32, flags: i32) -> bool {
    if !in_dim(w) || !in_dim(h) {
        return false;
    }
    if x < -20000 || x > 20000 {
        return false;
    }
    if y < -20000 || y > 20000 {
        return false;
    }
    if ty < 1 || ty > 3000 {
        return false;
    }
    (flags & FLAG_SECURE) != 0
}

/// Transactions that carry a LayoutParams: addToDisplay*, relayout*.
fn carries_params(code: i32) -> bool {
    code >= 1 && code <= 7 && code != 3
}

pub fn install(api_table: &ApiTable, env: JniEnv) -> bool {
    unsafe {
        if INSTALLED {
            return true;
        }
    }

    let cls = jni::find_class(env, b"android/os/Parcel\0");
    if cls.is_null() {
        if jni::exception_check(env) {
            jni::exception_clear(env);
        }
        log::err(format_args!("Parcel class not found"));
        return false;
    }
    let gcls = jni::new_global_ref(env, cls);
    jni::delete_local_ref(env, cls);
    if gcls.is_null() {
        return false;
    }

    unsafe {
        CLS_PARCEL = gcls;
        MID_DATA_POSITION = jni::get_method_id(env, gcls, b"dataPosition\0", b"()I\0");
        MID_SET_POSITION = jni::get_method_id(env, gcls, b"setDataPosition\0", b"(I)V\0");
        MID_DATA_SIZE = jni::get_method_id(env, gcls, b"dataSize\0", b"()I\0");
        MID_READ_INT = jni::get_method_id(env, gcls, b"readInt\0", b"()I\0");
        MID_WRITE_INT = jni::get_method_id(env, gcls, b"writeInt\0", b"(I)V\0");
        MID_READ_STRING = jni::get_method_id(
            env,
            gcls,
            b"readString\0",
            b"()Ljava/lang/String;\0",
        );
        if MID_DATA_POSITION.is_null()
            || MID_SET_POSITION.is_null()
            || MID_DATA_SIZE.is_null()
            || MID_READ_INT.is_null()
            || MID_WRITE_INT.is_null()
            || MID_READ_STRING.is_null()
        {
            if jni::exception_check(env) {
                jni::exception_clear(env);
            }
            log::err(format_args!("Parcel method lookup failed"));
            return false;
        }
    }

    let Some(hook) = api_table.hook_jni_native_methods else {
        log::err(format_args!("host has no hookJniNativeMethods"));
        return false;
    };

    let mut methods = [jni::JniNativeMethod {
        name: b"transactNative\0".as_ptr() as *const c_char,
        signature: b"(ILandroid/os/Parcel;Landroid/os/Parcel;I)Z\0".as_ptr() as *const c_char,
        fn_ptr: hook_transact_native as *mut c_void,
    }];
    unsafe {
        hook(
            env,
            b"android/os/BinderProxy\0".as_ptr() as *const c_char,
            methods.as_mut_ptr(),
            1,
        );
    }

    unsafe {
        ORIG_TRANSACT = methods[0].fn_ptr;
        INSTALLED = !ORIG_TRANSACT.is_null();
        if INSTALLED {
            log::info(format_args!("hook installed: BinderProxy.transactNative"));
        } else {
            log::err(format_args!("hook failed: BinderProxy.transactNative"));
        }
        INSTALLED
    }
}

unsafe extern "C" fn hook_transact_native(
    env: JniEnv,
    this: Jobject,
    code: Jint,
    data: Jobject,
    reply: Jobject,
    flags: Jint,
) -> jni::Jboolean {
    if !data.is_null() {
        patch_parcel(env, data, code);
    }

    let orig_ptr = ORIG_TRANSACT;
    if orig_ptr.is_null() {
        return jni::JNI_FALSE;
    }
    let orig: OrigTransactFn = core::mem::transmute(orig_ptr);
    orig(env, this, code, data, reply, flags)
}

fn read_int(env: JniEnv, parcel: Jobject) -> i32 {
    unsafe { jni::call_int_method0(env, parcel, MID_READ_INT) }
}

fn set_pos(env: JniEnv, parcel: Jobject, pos: i32) {
    unsafe { jni::call_void_method1_int(env, parcel, MID_SET_POSITION, pos) };
}

fn token_matches_at(env: JniEnv, parcel: Jobject, off: i32, out_pos: &mut i32) -> bool {
    set_pos(env, parcel, off);
    let name: Jstring = unsafe { jni::call_object_method0(env, parcel, MID_READ_STRING) };
    if name.is_null() {
        if jni::exception_check(env) {
            jni::exception_clear(env);
        }
        return false;
    }
    let mut ok = false;
    if let Some(chars) = jni::get_string_utf_chars(env, name) {
        let mut len = 0usize;
        unsafe {
            while *chars.add(len) != 0 {
                len += 1;
            }
            let s = core::slice::from_raw_parts(chars as *const u8, len);
            ok = crate::config::starts_with(s, TOKEN);
        }
        jni::release_string_utf_chars(env, name, chars);
    }
    jni::delete_local_ref(env, name);
    if jni::exception_check(env) {
        jni::exception_clear(env);
    }
    if ok {
        *out_pos = unsafe { jni::call_int_method0(env, parcel, MID_DATA_POSITION) };
    }
    ok
}

fn patch_parcel(env: JniEnv, parcel: Jobject, code: i32) {
    if !carries_params(code) {
        return;
    }
    let saved = unsafe { jni::call_int_method0(env, parcel, MID_DATA_POSITION) };
    patch_parcel_inner(env, parcel, code);
    set_pos(env, parcel, saved);
}

fn patch_parcel_inner(env: JniEnv, parcel: Jobject, code: i32) {
    // Legacy binder parcel: [strictMode][string16 token]  (token at 4)
    // Android 17 kernel-binder parcel: [strictMode][workSource][header][token]
    // (token at 12). Try both; readString() rejects the wrong slot safely.
    let mut start: i32 = -1;
    if !token_matches_at(env, parcel, 4, &mut start)
        && !token_matches_at(env, parcel, 12, &mut start)
    {
        return;
    }

    let size = unsafe { jni::call_int_method0(env, parcel, MID_DATA_SIZE) };
    if size < 32 || size > (16 << 20) || start < 0 || start >= size {
        return;
    }

    // LayoutParams block, verified on this ROM (Android 17):
    // start+24 binder handle, start+28 presence, start+32 width,
    // start+52 flags. A different layout simply fails validation.
    let lp = start + 32;
    if lp + 24 > size {
        return;
    }
    set_pos(env, parcel, start + 28);
    if read_int(env, parcel) != 1 {
        return;
    }

    set_pos(env, parcel, lp);
    let mut v = [0i32; 6];
    for slot in v.iter_mut() {
        *slot = read_int(env, parcel);
    }
    if jni::exception_check(env) {
        jni::exception_clear(env);
        return;
    }
    if !plausible(v[0], v[1], v[2], v[3], v[4], v[5]) {
        return;
    }

    set_pos(env, parcel, lp + 20);
    unsafe {
        jni::call_void_method1_int(env, parcel, MID_WRITE_INT, v[5] & !FLAG_SECURE);
        STRIPPED += 1;
        if STRIPPED <= 4 {
            log::info(format_args!(
                "FLAG_SECURE stripped (transact={} off={} w={} h={} type={} flags=0x{:x})",
                code, lp, v[0], v[1], v[4], v[5]
            ));
        }
    }
}

pub fn is_installed() -> bool {
    unsafe { INSTALLED }
}
