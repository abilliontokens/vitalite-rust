//! Host logging facade (`vitalite::log`).
//! Once the fd-level log tee is installed, writes go straight to the tee's writer
//! thread rather than fd 1/2 (avoiding duplicate pipe round-trips and keeping line order).

#![allow(dead_code)]

use crate::log_tee;
use std::io::Write;

/// Writes a line to stdout (and to the timestamped log file when the tee is active).
pub fn out_line(line: &str) {
    let mut buf = Vec::with_capacity(line.len() + 2);
    buf.extend_from_slice(line.as_bytes());
    #[cfg(windows)]
    buf.extend_from_slice(b"\r\n");
    #[cfg(not(windows))]
    buf.push(b'\n');

    if !log_tee::send_direct(false, buf) {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{line}");
    }
}

/// Writes a line to stderr (and to the timestamped log file when the tee is active).
pub fn err_line(line: &str) {
    let mut buf = Vec::with_capacity(line.len() + 2);
    buf.extend_from_slice(line.as_bytes());
    #[cfg(windows)]
    buf.extend_from_slice(b"\r\n");
    #[cfg(not(windows))]
    buf.push(b'\n');

    if !log_tee::send_direct(true, buf) {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "{line}");
    }
}
