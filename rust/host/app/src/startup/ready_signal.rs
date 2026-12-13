//! Host ready signal to VitaLauncher (process model step 12; replaces `LauncherCom.sendReadySignal`).

#![allow(dead_code)]

use crate::log;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};

#[cfg(windows)]
const READY_LINE_ENDING: &[u8] = b"\r\n";
#[cfg(not(windows))]
const READY_LINE_ENDING: &[u8] = b"\n";

#[cfg(windows)]
const CONNECTION_REFUSED_TEXT: &str = "Connection refused: connect";
#[cfg(not(windows))]
const CONNECTION_REFUSED_TEXT: &str = "Connection refused (Connection refused)";

/// Resolves `"localhost:<port>"` preferring IPv4 (matching JDK 11 `InetAddress.getByName`
/// with `java.net.preferIPv6Addresses=false`), connects with no timeout, writes `"Done"`
/// followed by the platform line separator, flushes, and closes.
///
/// Any failure logs `Could not send ready signal: <text>` to stderr and startup continues.
pub fn send_ready_signal(port: i32) {
    if let Err(msg) = send_ready_signal_inner(port, "Done") {
        log::err_line(&format!("Could not send ready signal: {msg}"));
    }
}

fn format_io_error(err: &io::Error) -> String {
    if err.kind() == io::ErrorKind::ConnectionRefused {
        CONNECTION_REFUSED_TEXT.to_string()
    } else {
        err.to_string()
    }
}

fn resolve_localhost(port: u16) -> io::Result<SocketAddr> {
    let mut addrs = ("localhost", port).to_socket_addrs()?;
    let mut first: Option<SocketAddr> = None;
    for addr in &mut addrs {
        if addr.is_ipv4() {
            return Ok(addr);
        }
        if first.is_none() {
            first = Some(addr);
        }
    }
    first.ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "localhost: no address"))
}

fn send_ready_signal_inner(port: i32, message: &str) -> Result<(), String> {
    let port_u16 = u16::try_from(port).map_err(|_| format!("port out of range:{port}"))?;
    let addr = resolve_localhost(port_u16).map_err(|e| format_io_error(&e))?;
    let mut stream = TcpStream::connect(addr).map_err(|e| format_io_error(&e))?;
    let mut payload = Vec::with_capacity(message.len() + READY_LINE_ENDING.len());
    payload.extend_from_slice(message.as_bytes());
    payload.extend_from_slice(READY_LINE_ENDING);
    stream.write_all(&payload).map_err(|e| format_io_error(&e))?;
    stream.flush().map_err(|e| format_io_error(&e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn sends_done_with_platform_line_ending() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port() as i32;

        let handle = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut buf = Vec::new();
            conn.read_to_end(&mut buf).expect("read");
            buf
        });

        let res = send_ready_signal_inner(port, "Done");
        assert!(res.is_ok(), "unexpected error: {res:?}");

        let received = handle.join().expect("join");
        let mut expected = b"Done".to_vec();
        expected.extend_from_slice(READY_LINE_ENDING);
        assert_eq!(received, expected);
    }

    #[test]
    fn closed_port_reports_jdk11_refused_text() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port() as i32;
        drop(listener);

        let err = send_ready_signal_inner(port, "Done").expect_err("expected refusal");
        assert_eq!(err, CONNECTION_REFUSED_TEXT);
    }
}
