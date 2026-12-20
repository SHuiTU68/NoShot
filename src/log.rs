//! logcat output written straight to logd's `/dev/socket/logdw` socket.
//!
//! Formatting happens in Rust into a stack buffer; the socket wire format is
//! emitted by the C runtime, so no liblog symbol is imported.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

pub const PRIO_DEBUG: i32 = 3;
pub const PRIO_INFO: i32 = 4;
pub const PRIO_WARN: i32 = 5;
pub const PRIO_ERROR: i32 = 6;

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub struct SliceWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> SliceWriter<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }
}

impl<'a> Write for SliceWriter<'a> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let room = self.buf.len().saturating_sub(self.len);
        let n = bytes.len().min(room);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

/// Formats `args` into `buf`, returning the number of bytes written.
pub fn format_into(buf: &mut [u8], args: fmt::Arguments) -> usize {
    let mut w = SliceWriter::new(buf);
    let _ = w.write_fmt(args);
    w.len()
}

fn emit(prio: i32, args: fmt::Arguments) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let mut buf = [0u8; 768];
    let n = format_into(&mut buf, args);
    unsafe { crate::fs::noshot_log_send(prio, buf.as_ptr(), n) };
}

pub fn debug(args: fmt::Arguments) {
    emit(PRIO_DEBUG, args);
}

pub fn info(args: fmt::Arguments) {
    emit(PRIO_INFO, args);
}

pub fn warn(args: fmt::Arguments) {
    emit(PRIO_WARN, args);
}

pub fn err(args: fmt::Arguments) {
    emit(PRIO_ERROR, args);
}
