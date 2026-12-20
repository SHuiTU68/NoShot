//! Zygisk module ABI.
//!
//! The module registers API v4 first, which provides the dev/inode based PLT
//! hook table and `hookJniNativeMethods`, and falls back to v3 where the host
//! only implements the older table.

use core::ffi::{c_char, c_int, c_long, c_void};

use crate::jni::{Jboolean, Jint, JniEnv, JniNativeMethod, Jobject, Jstring};

pub const API_VERSION: c_long = 4;

#[repr(C)]
pub struct AppSpecializeArgs {
    pub uid: *mut Jint,
    pub gid: *mut Jint,
    pub gids: *mut Jobject,
    pub runtime_flags: *mut Jint,
    pub rlimits: *mut Jobject,
    pub mount_external: *mut Jint,
    pub se_info: *mut Jstring,
    pub nice_name: *mut Jstring,
    pub instruction_set: *mut Jstring,
    pub app_data_dir: *mut Jstring,

    pub fds_to_ignore: *mut Jobject,
    pub is_child_zygote: *mut Jboolean,
    pub is_top_app: *mut Jboolean,
    pub pkg_data_info_list: *mut Jobject,
    pub whitelisted_data_info_list: *mut Jobject,
    pub mount_data_dirs: *mut Jboolean,
    pub mount_storage_dirs: *mut Jboolean,
}

#[repr(C)]
pub struct ServerSpecializeArgs {
    pub uid: *mut Jint,
    pub gid: *mut Jint,
    pub gids: *mut Jobject,
    pub runtime_flags: *mut Jint,
    pub permitted_capabilities: *mut i64,
    pub effective_capabilities: *mut i64,
}

pub type PreAppSpecializeFn =
    unsafe extern "C" fn(impl_: *mut c_void, args: *mut AppSpecializeArgs);
pub type PostAppSpecializeFn =
    unsafe extern "C" fn(impl_: *mut c_void, args: *const AppSpecializeArgs);
pub type PreServerSpecializeFn =
    unsafe extern "C" fn(impl_: *mut c_void, args: *mut ServerSpecializeArgs);
pub type PostServerSpecializeFn =
    unsafe extern "C" fn(impl_: *mut c_void, args: *const ServerSpecializeArgs);

#[repr(C)]
pub struct ModuleAbi {
    pub api_version: c_long,
    pub impl_: *mut c_void,
    pub pre_app_specialize: PreAppSpecializeFn,
    pub post_app_specialize: PostAppSpecializeFn,
    pub pre_server_specialize: PreServerSpecializeFn,
    pub post_server_specialize: PostServerSpecializeFn,
}

pub type RegisterModuleFn = unsafe extern "C" fn(*mut ApiTable, *mut ModuleAbi) -> bool;
pub type HookJniNativeMethodsFn =
    unsafe extern "C" fn(JniEnv, *const c_char, *mut JniNativeMethod, c_int);
pub type PltHookRegisterFn = unsafe extern "C" fn(
    usize,
    usize,
    *const c_char,
    *mut c_void,
    *mut *mut c_void,
);
pub type ExemptFdFn = unsafe extern "C" fn(c_int) -> bool;
pub type PltHookCommitFn = unsafe extern "C" fn() -> bool;
pub type ConnectCompanionFn = unsafe extern "C" fn(*mut c_void) -> c_int;
pub type SetOptionFn = unsafe extern "C" fn(*mut c_void, c_int);
pub type GetModuleDirFn = unsafe extern "C" fn(*mut c_void) -> c_int;
pub type GetFlagsFn = unsafe extern "C" fn(*mut c_void) -> u32;

#[repr(C)]
pub struct ApiTable {
    pub impl_: *mut c_void,
    pub register_module: RegisterModuleFn,
    pub hook_jni_native_methods: Option<HookJniNativeMethodsFn>,
    pub plt_hook_register: Option<PltHookRegisterFn>,
    pub exempt_fd: Option<ExemptFdFn>,
    pub plt_hook_commit: Option<PltHookCommitFn>,
    pub connect_companion: Option<ConnectCompanionFn>,
    pub set_option: Option<SetOptionFn>,
    pub get_module_dir: Option<GetModuleDirFn>,
    pub get_flags: Option<GetFlagsFn>,
}

pub const OPTION_DLCLOSE: c_int = 1;
