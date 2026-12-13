//! Pre-JVM fd-level stdout/stderr tee into `~/.runelite/vitalite/logs/vitalite-YYYY-MM-DD[-N].log`.
//! Mirrors `LogFileManager`, `TeeOutputStream`, and `TimestampedOutputStream` using the
//! gated `log-tee-rs` formatting and rotation logic.

#![allow(dead_code)]

use log_tee_rs::port::{
    RotationAction, check_rotation_ymd, format_log_file_name_ymd, format_timestamp_ymdhms,
};
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::time::{Duration, Instant};

const FILE_BUF_CAPACITY: usize = 8192;
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);

enum LogMsg {
    Chunk { is_err: bool, bytes: Vec<u8> },
    Flush(SyncSender<()>),
}

static TEE_TX: OnceLock<Sender<LogMsg>> = OnceLock::new();

/// Returns true if the fd-level tee is installed and owns stdout/stderr.
pub fn is_installed() -> bool {
    TEE_TX.get().is_some()
}

/// Sends bytes directly to the tee writer thread. Returns `false` if the tee is not installed.
pub fn send_direct(is_err: bool, bytes: Vec<u8>) -> bool {
    if let Some(tx) = TEE_TX.get() {
        let _ = tx.send(LogMsg::Chunk { is_err, bytes });
        true
    } else {
        false
    }
}

/// Flushes all pending direct messages and the underlying log file buffer.
pub fn flush() {
    if let Some(tx) = TEE_TX.get() {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if tx.send(LogMsg::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        }
    }
}

/// Installs the fd-level stdout/stderr tee under `vita_dir/logs`.
/// On failure, prints `Failed to initialize log file manager: <msg>` to stderr and returns `false`.
pub fn install(vita_dir: &Path) -> bool {
    if TEE_TX.get().is_some() {
        return true;
    }

    let logs_dir = vita_dir.join("logs");
    if let Err(e) = std::fs::create_dir_all(&logs_dir) {
        eprintln!("Failed to initialize log file manager: {e}");
        return false;
    }

    let now = local_ymdhms();
    let initial_date = (now.0, now.1, now.2);
    let initial_file = match open_append_log(&logs_dir, initial_date, 0) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Failed to initialize log file manager: {e}");
            return false;
        }
    };

    let pipes = match redirect_stdio() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to initialize log file manager: {e}");
            return false;
        }
    };

    let (tx, rx) = mpsc::channel::<LogMsg>();
    let tx_out = tx.clone();
    let tx_err = tx.clone();

    if TEE_TX.set(tx).is_err() {
        return true;
    }

    let RedirectedStdio {
        orig_out,
        orig_err,
        pipe_out_read,
        pipe_err_read,
    } = pipes;

    let _ = std::thread::Builder::new()
        .name("vitalite-log-writer".to_string())
        .spawn(move || {
            let sink = FileLogSink::new(logs_dir, initial_file, initial_date, 0, local_ymdhms);
            writer_loop(rx, orig_out, orig_err, sink);
        });

    let _ = std::thread::Builder::new()
        .name("vitalite-stdout-pipe".to_string())
        .spawn(move || pump_pipe(pipe_out_read, false, tx_out));

    let _ = std::thread::Builder::new()
        .name("vitalite-stderr-pipe".to_string())
        .spawn(move || pump_pipe(pipe_err_read, true, tx_err));

    true
}

fn pump_pipe(mut reader: File, is_err: bool, tx: Sender<LogMsg>) {
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if tx
                    .send(LogMsg::Chunk {
                        is_err,
                        bytes: buf[..n].to_vec(),
                    })
                    .is_err()
                {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn open_append_log(logs_dir: &Path, ymd: (i32, u32, u32), rotation: i32) -> io::Result<File> {
    let name = format_log_file_name_ymd(ymd.0, ymd.1, ymd.2, rotation);
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join(name))
}

struct FileLogSink<F> {
    logs_dir: PathBuf,
    writer: BufWriter<File>,
    current_date: (i32, u32, u32),
    rotation_index: i32,
    at_line_start: bool,
    clock: F,
}

impl<F> FileLogSink<F>
where
    F: FnMut() -> (i32, u32, u32, u32, u32, u32),
{
    fn new(
        logs_dir: PathBuf,
        file: File,
        initial_date: (i32, u32, u32),
        rotation_index: i32,
        clock: F,
    ) -> Self {
        Self {
            logs_dir,
            writer: BufWriter::with_capacity(FILE_BUF_CAPACITY, file),
            current_date: initial_date,
            rotation_index,
            at_line_start: true,
            clock,
        }
    }

    fn write_timestamped(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        for &b in bytes {
            if self.at_line_start {
                let (y, m, d, hh, mm, ss) = (self.clock)();
                let prefix = format_timestamp_ymdhms(y, m, d, hh, mm, ss);
                self.writer.write_all(prefix.as_bytes())?;
                self.at_line_start = false;
            }
            self.writer.write_all(&[b])?;
            if b == b'\n' {
                self.at_line_start = true;
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }

    fn maintain(&mut self) -> io::Result<()> {
        self.writer.flush()?;
        let (y, m, d, _, _, _) = (self.clock)();
        let now_date = (y, m, d);
        let size = self.writer.get_ref().metadata()?.len() as i64;
        match check_rotation_ymd(size, self.current_date, now_date) {
            RotationAction::None => Ok(()),
            RotationAction::DateChanged => {
                self.rotation_index = 0;
                self.rotate(now_date)
            }
            RotationAction::SizeExceeded => {
                self.rotation_index += 1;
                self.rotate(now_date)
            }
        }
    }

    fn rotate(&mut self, new_date: (i32, u32, u32)) -> io::Result<()> {
        self.writer.flush()?;
        let next = open_append_log(&self.logs_dir, new_date, self.rotation_index)?;
        self.current_date = new_date;
        self.writer = BufWriter::with_capacity(FILE_BUF_CAPACITY, next);
        self.at_line_start = true;
        Ok(())
    }
}

fn writer_loop<W1, W2, F>(
    rx: Receiver<LogMsg>,
    mut orig_out: W1,
    mut orig_err: W2,
    mut sink: FileLogSink<F>,
) where
    W1: Write,
    W2: Write,
    F: FnMut() -> (i32, u32, u32, u32, u32, u32),
{
    let mut last_maintenance = Instant::now();

    loop {
        let wait = MAINTENANCE_INTERVAL.saturating_sub(last_maintenance.elapsed());
        match rx.recv_timeout(wait) {
            Ok(LogMsg::Chunk { is_err, bytes }) => {
                let console_ok = if is_err {
                    orig_err.write_all(&bytes).and_then(|_| orig_err.flush()).is_ok()
                } else {
                    orig_out.write_all(&bytes).and_then(|_| orig_out.flush()).is_ok()
                };
                if console_ok {
                    let _ = sink.write_timestamped(&bytes);
                }
            }
            Ok(LogMsg::Flush(reply)) => {
                let _ = orig_out.flush();
                let _ = orig_err.flush();
                let _ = sink.flush();
                let _ = reply.send(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = orig_out.flush();
                let _ = orig_err.flush();
                let _ = sink.flush();
                break;
            }
        }

        if last_maintenance.elapsed() >= MAINTENANCE_INTERVAL {
            if let Err(e) = sink.maintain() {
                let _ = writeln!(orig_err, "Log maintenance error: {e}");
            }
            last_maintenance = Instant::now();
        }
    }
}

struct RedirectedStdio {
    orig_out: File,
    orig_err: File,
    pipe_out_read: File,
    pipe_err_read: File,
}

#[cfg(unix)]
fn redirect_stdio() -> io::Result<RedirectedStdio> {
    use std::os::unix::io::FromRawFd;

    fn make_pipe() -> io::Result<(i32, i32)> {
        let mut fds = [0i32; 2];
        // SAFETY: `fds` is a valid 2-element array for `pipe(2)`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((fds[0], fds[1]))
    }

    // SAFETY: `dup`/`dup2`/`close` are standard POSIX fd operations on valid descriptors.
    unsafe {
        let saved_out = libc::dup(libc::STDOUT_FILENO);
        if saved_out < 0 {
            return Err(io::Error::last_os_error());
        }
        let saved_err = libc::dup(libc::STDERR_FILENO);
        if saved_err < 0 {
            let err = io::Error::last_os_error();
            libc::close(saved_out);
            return Err(err);
        }

        let (out_r, out_w) = match make_pipe() {
            Ok(p) => p,
            Err(e) => {
                libc::close(saved_out);
                libc::close(saved_err);
                return Err(e);
            }
        };
        let (err_r, err_w) = match make_pipe() {
            Ok(p) => p,
            Err(e) => {
                libc::close(out_r);
                libc::close(out_w);
                libc::close(saved_out);
                libc::close(saved_err);
                return Err(e);
            }
        };

        if libc::dup2(out_w, libc::STDOUT_FILENO) < 0 || libc::dup2(err_w, libc::STDERR_FILENO) < 0
        {
            let err = io::Error::last_os_error();
            libc::close(out_r);
            libc::close(out_w);
            libc::close(err_r);
            libc::close(err_w);
            libc::close(saved_out);
            libc::close(saved_err);
            return Err(err);
        }

        libc::close(out_w);
        libc::close(err_w);

        Ok(RedirectedStdio {
            orig_out: File::from_raw_fd(saved_out),
            orig_err: File::from_raw_fd(saved_err),
            pipe_out_read: File::from_raw_fd(out_r),
            pipe_err_read: File::from_raw_fd(err_r),
        })
    }
}

#[cfg(windows)]
fn redirect_stdio() -> io::Result<RedirectedStdio> {
    use std::ffi::c_void;
    use std::os::windows::io::FromRawHandle;

    type Handle = *mut c_void;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        security_descriptor: *mut c_void,
        inherit_handle: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetStdHandle(n_std_handle: u32) -> Handle;
        fn SetStdHandle(n_std_handle: u32, h_handle: Handle) -> i32;
        fn DuplicateHandle(
            src_process: Handle,
            src_handle: Handle,
            dst_process: Handle,
            dst_handle: *mut Handle,
            desired_access: u32,
            inherit_handle: i32,
            options: u32,
        ) -> i32;
        fn CreatePipe(
            read_pipe: *mut Handle,
            write_pipe: *mut Handle,
            pipe_attrs: *const SecurityAttributes,
            size: u32,
        ) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    unsafe extern "C" {
        fn _open_osfhandle(osfhandle: isize, flags: i32) -> i32;
        fn _dup2(fd1: i32, fd2: i32) -> i32;
        fn _close(fd: i32) -> i32;
    }

    fn dup_std(std_id: u32) -> io::Result<Handle> {
        // SAFETY: Win32 handle lookup and duplication within current process.
        unsafe {
            let h = GetStdHandle(std_id);
            if h.is_null() || (h as isize) == INVALID_HANDLE_VALUE {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "standard handle unavailable",
                ));
            }
            let proc = GetCurrentProcess();
            let mut dup: Handle = std::ptr::null_mut();
            if DuplicateHandle(proc, h, proc, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(dup)
        }
    }

    fn make_pipe() -> io::Result<(Handle, Handle)> {
        let sa = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            security_descriptor: std::ptr::null_mut(),
            inherit_handle: 1,
        };
        let mut r: Handle = std::ptr::null_mut();
        let mut w: Handle = std::ptr::null_mut();
        // SAFETY: `r`, `w`, and `sa` are valid pointers for `CreatePipe`.
        if unsafe { CreatePipe(&mut r, &mut w, &sa, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((r, w))
    }

    // SAFETY: We duplicate the original standard handles before replacing std handles and CRT fds.
    unsafe {
        let saved_out = dup_std(STD_OUTPUT_HANDLE)?;
        let saved_err = match dup_std(STD_ERROR_HANDLE) {
            Ok(h) => h,
            Err(e) => {
                CloseHandle(saved_out);
                return Err(e);
            }
        };

        let (out_r, out_w) = match make_pipe() {
            Ok(p) => p,
            Err(e) => {
                CloseHandle(saved_out);
                CloseHandle(saved_err);
                return Err(e);
            }
        };
        let (err_r, err_w) = match make_pipe() {
            Ok(p) => p,
            Err(e) => {
                CloseHandle(out_r);
                CloseHandle(out_w);
                CloseHandle(saved_out);
                CloseHandle(saved_err);
                return Err(e);
            }
        };

        // Redirect Win32 standard handles (used by Java FileDescriptor.out/err).
        if SetStdHandle(STD_OUTPUT_HANDLE, out_w) == 0 || SetStdHandle(STD_ERROR_HANDLE, err_w) == 0
        {
            let err = io::Error::last_os_error();
            CloseHandle(out_r);
            CloseHandle(out_w);
            CloseHandle(err_r);
            CloseHandle(err_w);
            CloseHandle(saved_out);
            CloseHandle(saved_err);
            return Err(err);
        }

        // Also redirect CRT fds 1 and 2 onto duplicated write handles so HotSpot's C stdout/stderr
        // and any native prints flow through the same pipes.
        let proc = GetCurrentProcess();
        for (pipe_w, target_fd) in [(out_w, 1), (err_w, 2)] {
            let mut crt_h: Handle = std::ptr::null_mut();
            if DuplicateHandle(proc, pipe_w, proc, &mut crt_h, 0, 1, DUPLICATE_SAME_ACCESS) != 0 {
                let fd = _open_osfhandle(crt_h as isize, 0);
                if fd >= 0 {
                    let _ = _dup2(fd, target_fd);
                    let _ = _close(fd);
                } else {
                    CloseHandle(crt_h);
                }
            }
        }

        Ok(RedirectedStdio {
            orig_out: File::from_raw_handle(saved_out),
            orig_err: File::from_raw_handle(saved_err),
            pipe_out_read: File::from_raw_handle(out_r),
            pipe_err_read: File::from_raw_handle(err_r),
        })
    }
}

#[cfg(windows)]
fn local_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(st: *mut SystemTime);
    }

    let mut st = SystemTime::default();
    // SAFETY: `st` is a valid aligned `SYSTEMTIME` struct.
    unsafe { GetLocalTime(&mut st) };
    (
        st.year as i32,
        st.month as u32,
        st.day as u32,
        st.hour as u32,
        st.minute as u32,
        st.second as u32,
    )
}

#[cfg(unix)]
fn local_ymdhms() -> (i32, u32, u32, u32, u32, u32) {
    // SAFETY: `time` and `localtime_r` operate on stack-allocated `time_t` and `tm`.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return (1970, 1, 1, 0, 0, 0);
        }
        (
            tm.tm_year + 1900,
            (tm.tm_mon + 1) as u32,
            tm.tm_mday as u32,
            tm.tm_hour as u32,
            tm.tm_min as u32,
            tm.tm_sec.clamp(0, 59) as u32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log_tee_rs::port::MAX_FILE_SIZE_BYTES;
    use std::cell::Cell;
    use std::rc::Rc;

    fn temp_logs_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vitalite-log-tee-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp logs dir");
        dir
    }

    #[test]
    fn line_without_newline_gets_prefix_once_and_cr_does_not_rearm() {
        let dir = temp_logs_dir("prefix");
        let file = open_append_log(&dir, (2026, 12, 12), 0).expect("open");
        let mut sink = FileLogSink::new(dir.clone(), file, (2026, 12, 12), 0, || {
            (2026, 12, 12, 9, 8, 7)
        });

        sink.write_timestamped(b"hello").expect("w1");
        sink.write_timestamped(b" world").expect("w2");
        sink.write_timestamped(b"\rstill-same").expect("w3");
        sink.write_timestamped(b"\nnext").expect("w4");
        sink.write_timestamped(b"").expect("w5");
        sink.flush().expect("flush");

        let content =
            std::fs::read_to_string(dir.join("vitalite-2026-12-12.log")).expect("read log");
        assert_eq!(
            content,
            "[2026-12-12 09:08:07] hello world\rstill-same\n[2026-12-12 09:08:07] next"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_at_ten_mib_and_resets_index_on_date_change() {
        let dir = temp_logs_dir("rotate");
        let file = open_append_log(&dir, (2026, 12, 12), 0).expect("open");
        let clock_val = Rc::new(Cell::new((2026, 12, 12, 23, 59, 59)));
        let clock_clone = Rc::clone(&clock_val);

        let mut sink = FileLogSink::new(dir.clone(), file, (2026, 12, 12), 0, move || {
            clock_clone.get()
        });

        // Write just under 10 MiB -> no rotation.
        sink.write_timestamped(b"partial").expect("w0");
        sink.flush().expect("flush");
        let p0 = dir.join("vitalite-2026-12-12.log");
        // Extend file directly past 10 MiB threshold (strict >).
        {
            let mut f = OpenOptions::new().append(true).open(&p0).expect("append");
            f.write_all(&vec![b'a'; (MAX_FILE_SIZE_BYTES as usize) + 1])
                .expect("pad");
        }
        sink.maintain().expect("maintain size");
        assert!(dir.join("vitalite-2026-12-12-1.log").is_file());
        // Fresh line-start flag after rotation: first write gets timestamp prefix.
        sink.write_timestamped(b"after-size\n").expect("w1");
        sink.flush().expect("flush");
        let c1 = std::fs::read_to_string(dir.join("vitalite-2026-12-12-1.log")).expect("read c1");
        assert_eq!(c1, "[2026-12-12 23:59:59] after-size\n");

        // Date changes -> resets rotation index to 0.
        clock_val.set((2026, 12, 13, 0, 0, 1));
        sink.maintain().expect("maintain date");
        assert!(dir.join("vitalite-2026-12-13.log").is_file());
        sink.write_timestamped(b"next-day\n").expect("w2");
        sink.flush().expect("flush");
        let c2 = std::fs::read_to_string(dir.join("vitalite-2026-12-13.log")).expect("read c2");
        assert_eq!(c2, "[2026-12-13 00:00:01] next-day\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_loop_preserves_console_bytes_and_suppresses_file_on_console_error() {
        struct FailWriter;
        impl Write for FailWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let dir = temp_logs_dir("tee");
        let file = open_append_log(&dir, (2026, 12, 12), 0).expect("open");
        let sink = FileLogSink::new(dir.clone(), file, (2026, 12, 12), 0, || {
            (2026, 12, 12, 12, 0, 0)
        });

        let (tx, rx) = mpsc::channel();
        let mut out_console = Vec::new();
        tx.send(LogMsg::Chunk {
            is_err: false,
            bytes: b"rust-out\n".to_vec(),
        })
        .expect("send1");
        tx.send(LogMsg::Chunk {
            is_err: true,
            bytes: b"dropped-err\n".to_vec(),
        })
        .expect("send2");
        drop(tx);

        writer_loop(rx, &mut out_console, FailWriter, sink);
        assert_eq!(out_console, b"rust-out\n");
        let content =
            std::fs::read_to_string(dir.join("vitalite-2026-12-12.log")).expect("read log");
        assert_eq!(content, "[2026-12-12 12:00:00] rust-out\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
