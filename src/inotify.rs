//! Screenshot-detection guard.
//!
//! On Android 9..13 the common detection trick is a FileObserver on the
//! screenshots directory (WhatsApp, Snapchat, ...). The watch is created via
//! `inotify_add_watch` inside libandroid_runtime's FileObserver native code.
//! We PLT-hook that one import and refuse watches whose path mentions
//! "screenshot". Everything else passes through untouched.
//!
//! Android 14+ added the official screen-capture callback APIs; those are
//! backed by binder callbacks and are handled by `outbound`.

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use crate::abi::ApiTable;
use crate::fs;
use crate::log;

type OrigFn = unsafe extern "C" fn(c_int, *const c_char, u32) -> c_int;

static mut ORIG: *mut c_void = core::ptr::null_mut();
static mut INSTALLED: bool = false;
static mut DENIED: usize = 0;

fn makedev(major: u64, minor: u64) -> usize {
    let d: u64 = ((major & 0xffff_f000) << 32)
        | ((major & 0x0fff) << 8)
        | ((minor & 0xffff_ff00) << 12)
        | (minor & 0x0000_00ff);
    d as usize
}

struct DevIno {
    dev: usize,
    ino: usize,
}

/// Next space-separated token in `line[..end]`.
fn next_token<'a>(line: &'a [u8], pos: &mut usize, end: usize) -> Option<&'a [u8]> {
    while *pos < end && line[*pos] == b' ' {
        *pos += 1;
    }
    if *pos >= end {
        return None;
    }
    let start = *pos;
    while *pos < end && line[*pos] != b' ' {
        *pos += 1;
    }
    Some(&line[start..*pos])
}

/// Find the dev/inode pair of a mapped ELF in /proc/self/maps.
fn find_mapped(needle: &[u8]) -> Option<DevIno> {
    let fd = fs::open_read(b"/proc/self/maps");
    if fd < 0 {
        return None;
    }

    let mut line = [0u8; 2048];
    let mut line_len = 0usize;
    let mut overflow = false;
    let mut found: Option<DevIno> = None;
    let mut chunk = [0u8; 4096];

    'outer: loop {
        let r = fs::read(fd, &mut chunk);
        if r <= 0 {
            break;
        }
        for &b in &chunk[..r as usize] {
            if b == b'\n' {
                if !overflow && line_len > 0 {
                    if let Some(di) = parse_maps_line(&line[..line_len], needle) {
                        found = Some(di);
                        break 'outer;
                    }
                }
                line_len = 0;
                overflow = false;
                continue;
            }
            if line_len < line.len() {
                line[line_len] = b;
                line_len += 1;
            } else {
                overflow = true;
            }
        }
    }
    fs::close(fd);
    found
}

fn parse_maps_line(line: &[u8], needle: &[u8]) -> Option<DevIno> {
    let line = crate::config::trim(line, b"\r");
    let sep = line.iter().position(|&c| c == b'/')?;
    let path = &line[sep..];
    // match "/libandroid_runtime.so" suffix
    if path.len() < needle.len() || &path[path.len() - needle.len()..] != needle {
        return None;
    }

    let end = sep;
    let mut pos = 0usize;
    // start-end perms offset dev inode
    let _addr = next_token(line, &mut pos, end)?;
    let _perms = next_token(line, &mut pos, end)?;
    let _offset = next_token(line, &mut pos, end)?;
    let dev_s = next_token(line, &mut pos, end)?;
    let ino_s = next_token(line, &mut pos, end)?;

    let colon = dev_s.iter().position(|&c| c == b':')?;
    let major = parse_hex_u64(&dev_s[..colon])?;
    let minor = parse_hex_u64(&dev_s[colon + 1..])?;
    let ino = parse_dec_u64(ino_s)?;
    Some(DevIno {
        dev: makedev(major, minor),
        ino: ino as usize,
    })
}

fn parse_hex_u64(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &c in s {
        let d = match c {
            b'0'..=b'9' => (c - b'0') as u64,
            b'a'..=b'f' => (c - b'a' + 10) as u64,
            b'A'..=b'F' => (c - b'A' + 10) as u64,
            _ => return None,
        };
        v = v.checked_mul(16)?.checked_add(d)?;
    }
    Some(v)
}

fn parse_dec_u64(s: &[u8]) -> Option<u64> {
    crate::config::parse_u64(s)
}

pub fn install(api_table: &ApiTable) -> bool {
    unsafe {
        if INSTALLED {
            return true;
        }
    }
    let Some(register) = api_table.plt_hook_register else {
        log::warn(format_args!(
            "PLT hook API unavailable (api<4 host), detect guard off"
        ));
        return false;
    };

    let Some(target) = find_mapped(b"/libandroid_runtime.so") else {
        log::warn(format_args!(
            "libandroid_runtime.so not mapped, detect guard off"
        ));
        return false;
    };

    let mut orig: *mut c_void = null_mut();
    unsafe {
        register(
            target.dev,
            target.ino,
            b"inotify_add_watch\0".as_ptr() as *const c_char,
            hook_inotify_add_watch as *mut c_void,
            &mut orig,
        );
    }
    unsafe {
        ORIG = orig;
        INSTALLED = true;
        log::info(format_args!(
            "PLT hook registered: inotify_add_watch (dev={:x} ino={})",
            target.dev, target.ino
        ));
    }
    true
}

pub fn contains_screenshot(path: &[u8]) -> bool {
    let needle = b"screenshot";
    if path.len() < needle.len() {
        return false;
    }
    let mut i = 0usize;
    while i + needle.len() <= path.len() {
        let mut ok = true;
        for (j, &c) in needle.iter().enumerate() {
            if path[i + j].to_ascii_lowercase() != c {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
        i += 1;
    }
    false
}

unsafe extern "C" fn hook_inotify_add_watch(
    fd: c_int,
    path: *const c_char,
    mask: u32,
) -> c_int {
    if !path.is_null() {
        let mut len = 0usize;
        while *path.add(len) != 0 {
            len += 1;
        }
        let p = core::slice::from_raw_parts(path as *const u8, len);
        if contains_screenshot(p) {
            DENIED += 1;
            if DENIED <= 8 {
                log::info(format_args!(
                    "screenshot watch denied: {}",
                    core::str::from_utf8(p).unwrap_or("<non-utf8>")
                ));
            }
            return -1;
        }
    }
    if ORIG.is_null() {
        return -1;
    }
    let orig_fn: OrigFn = core::mem::transmute(ORIG);
    orig_fn(fd, path, mask)
}

pub fn is_installed() -> bool {
    unsafe { INSTALLED }
}
