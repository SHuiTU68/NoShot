//! Thin wrappers over the freestanding C runtime (c/runtime.c).
//!
//! Every syscall is issued by C directly, so the resulting `.so` has no
//! DT_NEEDED entries and can be injected into any Android process.

extern "C" {
    fn noshot_open_read(path: *const u8, len: usize) -> i32;
    fn noshot_close(fd: i32);
    fn noshot_read(fd: i32, buf: *mut u8, len: usize) -> isize;
    fn noshot_write_all(fd: i32, buf: *const u8, len: usize) -> i32;
    fn noshot_write_file(path: *const u8, plen: usize, buf: *const u8, len: usize) -> i32;
    fn noshot_append_file(path: *const u8, plen: usize, buf: *const u8, len: usize) -> i32;
    fn noshot_exists(path: *const u8, plen: usize) -> i32;
    fn noshot_mtime_ns(path: *const u8, plen: usize) -> i64;
    fn noshot_clock_monotonic_ns() -> i64;
    pub fn noshot_getpid() -> i64;
    pub fn noshot_log_send(prio: i32, msg: *const u8, len: usize);
}

pub fn open_read(path: &[u8]) -> i32 {
    unsafe { noshot_open_read(path.as_ptr(), path.len()) }
}

pub fn close(fd: i32) {
    unsafe { noshot_close(fd) }
}

/// Reads once, retrying EINTR; returns bytes read or -1 on error.
pub fn read(fd: i32, buf: &mut [u8]) -> isize {
    unsafe { noshot_read(fd, buf.as_mut_ptr(), buf.len()) }
}

pub fn write_all_fd(fd: i32, bytes: &[u8]) -> bool {
    unsafe { noshot_write_all(fd, bytes.as_ptr(), bytes.len()) != 0 }
}

/// Reads up to `buf.len()` bytes, stopping at EOF or error; returns count.
pub fn read_some(fd: i32, buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    while n < buf.len() {
        let r = read(fd, &mut buf[n..]);
        if r <= 0 {
            break;
        }
        n += r as usize;
    }
    n
}

/// Create or truncate `path` and write `bytes`.
pub fn write_file(path: &str, bytes: &[u8]) -> bool {
    let p = path.as_bytes();
    unsafe { noshot_write_file(p.as_ptr(), p.len(), bytes.as_ptr(), bytes.len()) != 0 }
}

pub fn exists(path: &str) -> bool {
    let p = path.as_bytes();
    unsafe { noshot_exists(p.as_ptr(), p.len()) != 0 }
}

/// Append diagnostics without disturbing existing content.
pub fn append_file(path: &str, bytes: &[u8]) -> bool {
    let p = path.as_bytes();
    unsafe { noshot_append_file(p.as_ptr(), p.len(), bytes.as_ptr(), bytes.len()) != 0 }
}

/// Read a small file into `out`; returns the valid length or None.
pub fn read_fixed(path: &str, out: &mut [u8]) -> Option<usize> {
    let fd = open_read(path.as_bytes());
    if fd < 0 {
        return None;
    }
    let mut n = 0usize;
    while n < out.len() {
        let r = read(fd, &mut out[n..]);
        if r < 0 {
            close(fd);
            return None;
        }
        if r == 0 {
            break;
        }
        n += r as usize;
    }
    close(fd);
    Some(n)
}

/// Read a whole file up to `out.len()`; None when it cannot be opened, fails
/// to read, or is larger than `out` (mirrors the old `TooBig` behaviour).
pub fn read_bounded(path: &str, out: &mut [u8]) -> Option<usize> {
    let fd = open_read(path.as_bytes());
    if fd < 0 {
        return None;
    }
    let mut n = 0usize;
    while n < out.len() {
        let r = read(fd, &mut out[n..]);
        if r < 0 {
            close(fd);
            return None;
        }
        if r == 0 {
            close(fd);
            return Some(n);
        }
        n += r as usize;
    }
    // Check for trailing bytes beyond the caller's bound.
    let mut extra = [0u8; 1];
    let r = read(fd, &mut extra);
    close(fd);
    if r < 0 || r > 0 {
        None
    } else {
        Some(n)
    }
}

/// Modification time in nanoseconds, or None if statx fails.
pub fn mtime_nanos(path: &str) -> Option<i64> {
    let p = path.as_bytes();
    let ns = unsafe { noshot_mtime_ns(p.as_ptr(), p.len()) };
    if ns < 0 {
        None
    } else {
        Some(ns)
    }
}

pub fn now_monotonic_nanos() -> i64 {
    unsafe { noshot_clock_monotonic_ns() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_runtime_syscalls_work() {
        let mut buf = [0u8; 64];
        let n = read_fixed("/proc/self/maps", &mut buf).expect("open/read failed");
        assert!(n > 0);
        assert!(now_monotonic_nanos() > 0);
        assert!(mtime_nanos("/proc/self/maps").is_some());
        assert!(exists("/proc/self/maps"));
    }
}
