//! Minimal JNI bindings (no NDK headers required).
//!
//! The JNI function table is a plain array of function pointers; the indices
//! below come from AOSP's `libnativehelper/include_jni/jni.h` (the four
//! reserved slots included). `JNIEnv` in native method signatures is a pointer
//! to the table pointer, so one dereference yields the table.

use core::ffi::{c_char, c_void};

pub type Jint = i32;
pub type Jboolean = u8;
pub type Jlong = i64;
pub type Jobject = *mut c_void;
pub type Jclass = *mut c_void;
pub type Jstring = *mut c_void;
pub type JmethodID = *mut c_void;

/// Pointer to the JNI function table (C's `JNIEnv`).
pub type JniTable = *const *const c_void;
/// C's `JNIEnv*`: pointer to the table pointer.
pub type JniEnv = *mut JniTable;

pub const JNI_FALSE: Jboolean = 0;
pub const JNI_TRUE: Jboolean = 1;

// --- JNINativeInterface slot numbers (AOSP jni.h) -------------------------
const IDX_FIND_CLASS: usize = 6;
const IDX_EXCEPTION_CLEAR: usize = 17;
const IDX_NEW_GLOBAL_REF: usize = 21;
const IDX_DELETE_LOCAL_REF: usize = 23;
const IDX_GET_OBJECT_CLASS: usize = 31;
const IDX_GET_METHOD_ID: usize = 33;
const IDX_CALL_OBJECT_METHOD: usize = 34;
const IDX_CALL_INT_METHOD: usize = 49;
const IDX_CALL_VOID_METHOD: usize = 61;
const IDX_GET_STATIC_METHOD_ID: usize = 113;
const IDX_CALL_STATIC_VOID_METHOD: usize = 141;
const IDX_GET_STRING_UTF_CHARS: usize = 169;
const IDX_RELEASE_STRING_UTF_CHARS: usize = 170;
const IDX_EXCEPTION_CHECK: usize = 228;

type FindClassFn = unsafe extern "C" fn(JniEnv, *const c_char) -> Jclass;
type ExceptionClearFn = unsafe extern "C" fn(JniEnv);
type ExceptionCheckFn = unsafe extern "C" fn(JniEnv) -> Jboolean;
type NewGlobalRefFn = unsafe extern "C" fn(JniEnv, Jobject) -> Jobject;
type DeleteLocalRefFn = unsafe extern "C" fn(JniEnv, Jobject);
type GetObjectClassFn = unsafe extern "C" fn(JniEnv, Jobject) -> Jclass;
type GetMethodIDFn =
    unsafe extern "C" fn(JniEnv, Jclass, *const c_char, *const c_char) -> JmethodID;
type GetStaticMethodIDFn =
    unsafe extern "C" fn(JniEnv, Jclass, *const c_char, *const c_char) -> JmethodID;
type CallObjectMethod0Fn = unsafe extern "C" fn(JniEnv, Jobject, JmethodID) -> Jobject;
type CallIntMethod0Fn = unsafe extern "C" fn(JniEnv, Jobject, JmethodID) -> Jint;
type CallVoidMethod1IntFn = unsafe extern "C" fn(JniEnv, Jobject, JmethodID, Jint);
type CallStaticVoidMethod4Fn =
    unsafe extern "C" fn(JniEnv, Jclass, JmethodID, Jlong, Jlong, Jint, Jint);
type GetStringUTFCharsFn =
    unsafe extern "C" fn(JniEnv, Jstring, *mut Jboolean) -> *const c_char;
type ReleaseStringUTFCharsFn = unsafe extern "C" fn(JniEnv, Jstring, *const c_char);

unsafe fn raw_slot(env: JniEnv, index: usize) -> *const c_void {
    if env.is_null() {
        return core::ptr::null();
    }
    let table = *env;
    if table.is_null() {
        return core::ptr::null();
    }
    *table.add(index)
}

macro_rules! fetch {
    ($env:expr, $idx:expr, $ty:ty) => {{
        let p = unsafe { raw_slot($env, $idx) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { core::mem::transmute::<*const c_void, $ty>(p) })
        }
    }};
}

pub fn find_class(env: JniEnv, name: &[u8]) -> Jclass {
    let Some(f) = fetch!(env, IDX_FIND_CLASS, FindClassFn) else {
        return core::ptr::null_mut();
    };
    unsafe { f(env, name.as_ptr() as *const c_char) }
}

pub fn get_object_class(env: JniEnv, obj: Jobject) -> Jclass {
    let Some(f) = fetch!(env, IDX_GET_OBJECT_CLASS, GetObjectClassFn) else {
        return core::ptr::null_mut();
    };
    unsafe { f(env, obj) }
}

pub fn get_method_id(env: JniEnv, cls: Jclass, name: &[u8], sig: &[u8]) -> JmethodID {
    let Some(f) = fetch!(env, IDX_GET_METHOD_ID, GetMethodIDFn) else {
        return core::ptr::null_mut();
    };
    unsafe { f(env, cls, name.as_ptr() as *const c_char, sig.as_ptr() as *const c_char) }
}

pub fn get_static_method_id(
    env: JniEnv,
    cls: Jclass,
    name: &[u8],
    sig: &[u8],
) -> JmethodID {
    let Some(f) = fetch!(env, IDX_GET_STATIC_METHOD_ID, GetStaticMethodIDFn) else {
        return core::ptr::null_mut();
    };
    unsafe { f(env, cls, name.as_ptr() as *const c_char, sig.as_ptr() as *const c_char) }
}

pub fn call_int_method0(env: JniEnv, obj: Jobject, mid: JmethodID) -> Jint {
    let Some(f) = fetch!(env, IDX_CALL_INT_METHOD, CallIntMethod0Fn) else {
        return 0;
    };
    unsafe { f(env, obj, mid) }
}

pub fn call_object_method0(env: JniEnv, obj: Jobject, mid: JmethodID) -> Jobject {
    let Some(f) = fetch!(env, IDX_CALL_OBJECT_METHOD, CallObjectMethod0Fn) else {
        return core::ptr::null_mut();
    };
    unsafe { f(env, obj, mid) }
}

pub fn call_void_method1_int(env: JniEnv, obj: Jobject, mid: JmethodID, arg: Jint) {
    let Some(f) = fetch!(env, IDX_CALL_VOID_METHOD, CallVoidMethod1IntFn) else {
        return;
    };
    unsafe { f(env, obj, mid, arg) }
}

pub fn call_static_void_method4(
    env: JniEnv,
    cls: Jclass,
    mid: JmethodID,
    a0: Jlong,
    a1: Jlong,
    a2: Jint,
    a3: Jint,
) {
    let Some(f) = fetch!(env, IDX_CALL_STATIC_VOID_METHOD, CallStaticVoidMethod4Fn) else {
        return;
    };
    unsafe { f(env, cls, mid, a0, a1, a2, a3) }
}

pub fn new_global_ref(env: JniEnv, obj: Jobject) -> Jobject {
    let Some(f) = fetch!(env, IDX_NEW_GLOBAL_REF, NewGlobalRefFn) else {
        return core::ptr::null_mut();
    };
    unsafe { f(env, obj) }
}

pub fn delete_local_ref(env: JniEnv, obj: Jobject) {
    let Some(f) = fetch!(env, IDX_DELETE_LOCAL_REF, DeleteLocalRefFn) else {
        return;
    };
    unsafe { f(env, obj) }
}

pub fn exception_check(env: JniEnv) -> bool {
    let Some(f) = fetch!(env, IDX_EXCEPTION_CHECK, ExceptionCheckFn) else {
        return false;
    };
    unsafe { f(env) != 0 }
}

pub fn exception_clear(env: JniEnv) {
    let Some(f) = fetch!(env, IDX_EXCEPTION_CLEAR, ExceptionClearFn) else {
        return;
    };
    unsafe { f(env) }
}

pub fn get_string_utf_chars(env: JniEnv, s: Jstring) -> Option<*const c_char> {
    let f = fetch!(env, IDX_GET_STRING_UTF_CHARS, GetStringUTFCharsFn)?;
    let p = unsafe { f(env, s, core::ptr::null_mut()) };
    if p.is_null() {
        None
    } else {
        Some(p)
    }
}

pub fn release_string_utf_chars(env: JniEnv, s: Jstring, chars: *const c_char) {
    let Some(f) = fetch!(env, IDX_RELEASE_STRING_UTF_CHARS, ReleaseStringUTFCharsFn) else {
        return;
    };
    unsafe { f(env, s, chars) }
}

/// A Java string copied into `buf`. NUL terminated when it fits; returns the
/// slice length (modelled after the original `copyJavaString`).
pub fn copy_java_string<'a>(env: JniEnv, s: Jstring, buf: &'a mut [u8]) -> Option<&'a [u8]> {
    if s.is_null() || buf.is_empty() {
        return None;
    }
    let chars = get_string_utf_chars(env, s)?;
    let mut len = 0usize;
    unsafe {
        while *chars.add(len) != 0 {
            len += 1;
        }
        let n = len.min(buf.len() - 1);
        core::ptr::copy_nonoverlapping(chars as *const u8, buf.as_mut_ptr(), n);
        buf[n] = 0;
        release_string_utf_chars(env, s, chars);
        return Some(&buf[..n]);
    }
}

/// JNINativeMethod, matching the C layout.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct JniNativeMethod {
    pub name: *const c_char,
    pub signature: *const c_char,
    pub fn_ptr: *mut c_void,
}

unsafe impl Sync for JniNativeMethod {}
