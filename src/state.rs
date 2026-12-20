//! Boot-time diagnostics shared by the system_server hooks.
//!
//! logcat is not reachable from every context, so decisions and probe hits are
//! also appended here (bounded, first lines only).

use core::fmt;
use core::sync::atomic::{AtomicUsize, Ordering};

pub const PATH: &str = "/data/system/noshot_state";
const LIMIT: usize = 8 * 1024;

static WRITTEN: AtomicUsize = AtomicUsize::new(0);

pub fn note(args: fmt::Arguments) {
    if WRITTEN.load(Ordering::Relaxed) >= LIMIT {
        return;
    }
    let mut buf = [0u8; 256];
    let mut n = crate::log::format_into(&mut buf, args);
    if n < buf.len() {
        buf[n] = b'\n';
        n += 1;
    }
    if crate::fs::append_file(PATH, &buf[..n]) {
        WRITTEN.fetch_add(n, Ordering::Relaxed);
    }
}
