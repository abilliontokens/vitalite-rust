//! The Rust port of `base-api/src/main/java/com/tonic/seams/CacheClientSeam.java`
//! (covering `CacheClient.fetchMasterIndex`).
//!
//! `fetch_master_index` is the typed production entry point (a plain blocking JS5 exchange).
//! `fetch` is the seam export: it validates the script envelope like the seam does, plays the
//! script on a loopback `TcpListener`, calls `fetch_master_index` and renders the JSON result.

#![forbid(unsafe_code)]

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Number, Value, json};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{io, thread};

/// What `CacheClient.fetchMasterIndex` gives back: the frame without its 8-byte header (still
/// compressed), or none. `severe` is the text of the failure the original logs at SEVERE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResult {
    pub index: Option<Vec<u8>>,
    pub severe: Option<String>,
}

/// Fetches the JS5 master index: handshake, status byte, request, one frame. The status and the
/// frame share one deadline of `timeout_seconds` counted from the connect. A closed stream, a
/// reset, the deadline or a frame size the original's decoder rejects give no index and no
/// severe message; a failed connect or an unusable port or host is severe.
pub fn fetch_master_index(
    host: &str,
    port: i32,
    revision: i32,
    keys: &[i32],
    timeout_seconds: i32,
) -> FetchResult {
    match exchange(host, port, revision, keys, timeout_seconds) {
        Ok(index) => FetchResult {
            index,
            severe: None,
        },
        Err(message) => FetchResult {
            index: None,
            severe: Some(message),
        },
    }
}

fn exchange(
    host: &str,
    port: i32,
    revision: i32,
    keys: &[i32],
    timeout_seconds: i32,
) -> Result<Option<Vec<u8>>, String> {
    let text = |e: io::Error| e.to_string();
    let port = u16::try_from(port).map_err(|_| format!("port out of range: {port}"))?;
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(text)?.collect();
    let addr = addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or(addrs.first())
        .copied()
        .ok_or_else(|| format!("unresolved address: {host}"))?;
    let socket =
        Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP)).map_err(text)?;
    socket.set_tcp_nodelay(true).map_err(text)?;
    socket.set_keepalive(true).map_err(text)?;
    socket
        .connect_timeout(&addr.into(), Duration::from_secs(5))
        .map_err(text)?;
    let mut stream = TcpStream::from(socket);
    let seconds = u64::from(timeout_seconds.max(0).unsigned_abs());
    let deadline = Instant::now() + Duration::from_secs(seconds);

    let mut hello = vec![0x0F];
    hello.extend_from_slice(&revision.to_be_bytes());
    for key in keys {
        hello.extend_from_slice(&key.to_be_bytes());
    }
    // A failed write is not an error: Netty queues it and the frame may already have arrived.
    let _ = stream.write_all(&hello);
    let mut pending = Vec::new();
    match read_until(&mut stream, &mut pending, 1, deadline) {
        Some(status) if status == [0] => {}
        _ => return Ok(None),
    }
    let _ = stream.write_all(&[1, 255, 0, 255]);
    let Some(head) = read_until(&mut stream, &mut pending, 8, deadline) else {
        return Ok(None);
    };
    let mut size = i32::from_be_bytes([head[4], head[5], head[6], head[7]]);
    if head[3] != 0 {
        size = size.wrapping_add(4);
    }
    let total = size.wrapping_add(8);
    if total < 0 {
        // `Unpooled.buffer(total)` throws inside the decoder: no index, nothing logged.
        return Ok(None);
    }
    if total < 8 {
        // The frame is shorter than its header: `Arrays.copyOfRange(frame, 8, total)` throws.
        return Err(format!("frame of {total} bytes has no header"));
    }
    let body = usize::try_from(total - 8).map_err(|e| e.to_string())?;
    Ok(read_until(&mut stream, &mut pending, body, deadline))
}

/// Takes exactly `len` bytes from `pending`, first reading from the stream everything that is
/// available (as Netty does, so bytes that already arrived are not lost to a later reset), before
/// `deadline`; `None` on end of stream, error or timeout. Bytes beyond `len` stay in `pending`.
fn read_until(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    len: usize,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let mut chunk = vec![0u8; 65536];
    while pending.len() < len {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(pending.drain(..len).collect())
}

/// Port of `fetch` (`base-api/src/main/java/com/tonic/seams/CacheClientSeam.java:26`).
pub fn fetch(
    server_script_json: String,
    revision: i64,
    keys: Vec<i64>,
    timeout_seconds: i64,
) -> Result<String, String> {
    Ok(
        play_seam(&server_script_json, revision, &keys, timeout_seconds)
            .unwrap_or_else(|kind| format!("{{\"invalidInput\":\"{kind}\"}}")),
    )
}

fn play_seam(
    json: &str,
    revision: i64,
    keys: &[i64],
    timeout_seconds: i64,
) -> Result<String, &'static str> {
    let root: Value = serde_json::from_str(json).map_err(|_| "script")?;
    if keys.len() > 32 || !(0..=5).contains(&timeout_seconds) {
        return Err("bounds");
    }
    let Value::Object(root) = root else {
        return Err("script");
    };
    let mut refuse = root.get("refuse") == Some(&Value::Bool(true));
    let port_override = match root.get("portOverride") {
        Some(Value::Number(n)) => Some(number_as_int(n)),
        _ => None,
    };
    let mut steps = Vec::new();
    match root.get("steps") {
        None => {}
        Some(Value::Array(items)) => {
            for item in items {
                let Value::Object(step) = item else {
                    return Err("script");
                };
                refuse |= step.get("refuse") == Some(&Value::Bool(true));
                match step.get("write") {
                    None => {}
                    Some(Value::String(hex)) if decode_hex(hex).is_none() => return Err("hex"),
                    Some(Value::String(_)) => {}
                    Some(_) => return Err("script"),
                }
                match step.get("sleepMs") {
                    None => {}
                    Some(Value::Number(n)) if !(0..=4000).contains(&number_as_int(n)) => {
                        return Err("sleep");
                    }
                    Some(Value::Number(_)) => {}
                    Some(_) => return Err("script"),
                }
                steps.push(step.clone());
            }
        }
        Some(_) => return Err("script"),
    }

    let keys: Vec<i32> = keys.iter().map(|&k| k as i32).collect();
    let started = match port_override {
        Some(port) => Ok((port, None)),
        None => start_server(refuse, steps),
    };
    let (fetched, received) = match started {
        Ok((port, log)) => {
            let fetched = fetch_master_index(
                "127.0.0.1",
                port,
                revision as i32,
                &keys,
                timeout_seconds as i32,
            );
            (fetched, collect(log))
        }
        Err(e) => (
            FetchResult {
                index: None,
                severe: Some(e.to_string()),
            },
            Vec::new(),
        ),
    };
    let hex: String = received.iter().map(|b| format!("{b:02x}")).collect();
    Ok(json!({
        "index": fetched.index.map(|i| STANDARD.encode(i)),
        "severe": fetched.severe.is_some(),
        "received": hex,
    })
    .to_string())
}

/// Binds the loopback listener and plays the script on a thread; with `refuse` the listener is
/// closed again, so the connect is refused. Returns the port and the channel of bytes the
/// server read.
fn start_server(
    refuse: bool,
    steps: Vec<Map<String, Value>>,
) -> io::Result<(i32, Option<mpsc::Receiver<Vec<u8>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = i32::from(listener.local_addr()?.port());
    if refuse {
        return Ok((port, None));
    }
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || play(&listener, &steps, &tx));
    Ok((port, Some(rx)))
}

/// Gathers what the server read, waiting up to 2.5 s for the script to finish (the seam's
/// `serverThread.join(2500)`).
fn collect(log: Option<mpsc::Receiver<Vec<u8>>>) -> Vec<u8> {
    let mut received = Vec::new();
    if let Some(rx) = log {
        let until = Instant::now() + Duration::from_millis(2500);
        while let Ok(chunk) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            received.extend_from_slice(&chunk);
        }
    }
    received
}

/// `CacheClientSeam.runScript`: accept one connection, play the steps, close; a script that read
/// nothing ends as one whose close came before the request.
fn play(listener: &TcpListener, steps: &[Map<String, Value>], tx: &mpsc::Sender<Vec<u8>>) {
    let Ok((mut sock, _)) = listener.accept() else {
        return;
    };
    if sock.set_read_timeout(Some(Duration::from_secs(3))).is_ok() && sock.set_nodelay(true).is_ok()
    {
        let mut read = false;
        let _ = run_steps(&mut sock, steps, tx, &mut read);
        if !read {
            end_without_reading(&mut sock);
        }
    }
}

/// The steps: per step read, write, sleep, close. Anything the original would throw (caught and
/// ignored) ends the script as `None`. `read` tells whether a read step ran.
fn run_steps(
    sock: &mut TcpStream,
    steps: &[Map<String, Value>],
    tx: &mpsc::Sender<Vec<u8>>,
    read: &mut bool,
) -> Option<()> {
    for step in steps {
        if let Some(n) = step.get("read") {
            let want = u64::from(script_int(n)?.max(0).unsigned_abs());
            *read = true;
            let mut buf = Vec::new();
            Read::by_ref(sock).take(want).read_to_end(&mut buf).ok()?;
            let _ = tx.send(buf);
        }
        if let Some(Value::String(hex)) = step.get("write") {
            let data = decode_hex(hex)?;
            if !data.is_empty() {
                sock.write_all(&data).ok()?;
                sock.flush().ok()?;
            }
        }
        if let Some(ms) = step.get("sleepMs") {
            thread::sleep(Duration::from_millis(u64::from(
                script_int(ms)?.max(0).unsigned_abs(),
            )));
        }
        if step.get("close").is_some_and(script_close) {
            break;
        }
    }
    Some(())
}

/// `CacheClientSeam.endWithoutReading`: the FIN goes first and what the client sends is then
/// read and dropped, so the client's connect and request always land on an open socket and it
/// reads an end of stream. A close the moment the connection is accepted can reach the client as
/// a failed connect instead.
fn end_without_reading(sock: &mut TcpStream) {
    let _ = sock.shutdown(Shutdown::Write);
    let mut sink = [0u8; 4096];
    while let Ok(n) = sock.read(&mut sink) {
        if n == 0 {
            break;
        }
    }
}

/// Gson's `getAsInt` on a `LazilyParsedNumber`: `Integer.parseInt`, else `(int) Long.parseLong`,
/// else `BigDecimal.intValue` (truncate, keep the low 32 bits).
fn number_as_int(n: &Number) -> i32 {
    if let Some(i) = n.as_i64() {
        i as i32
    } else if let Some(u) = n.as_u64() {
        u as i32
    } else {
        n.as_f64().map_or(0, |f| f.trunc() as i128 as i32)
    }
}

/// `JsonElement.getAsInt` for a step's `read` or `sleepMs`; `None` where Gson throws.
fn script_int(v: &Value) -> Option<i32> {
    match v {
        Value::Number(n) => Some(number_as_int(n)),
        Value::String(s) => s.parse().ok(),
        Value::Array(a) if a.len() == 1 => script_int(&a[0]),
        _ => None,
    }
}

/// `JsonElement.getAsBoolean` for a step's `close`; where Gson throws the script ends, as with `true`.
fn script_close(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => s.eq_ignore_ascii_case("true"),
        Value::Number(_) => false,
        Value::Array(a) if a.len() == 1 => script_close(&a[0]),
        _ => true,
    }
}

/// `CacheClientSeam.tryHex` for ASCII hex digits (either case); `None` for odd length or a bad digit.
fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return None;
    }
    let digit = |b: u8| char::from(b).to_digit(16);
    s.as_bytes()
        .chunks(2)
        .map(|p| u8::try_from(digit(p[0])? << 4 | digit(p[1])?).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(comp: u8, size: i32, body: &[u8]) -> String {
        let mut f = vec![255, 0, 0, comp];
        f.extend(size.to_be_bytes());
        f.extend(body);
        f.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn run(tail: &str, timeout: i64) -> Value {
        let script =
            format!("{{\"steps\":[{{\"read\":21}},{{\"write\":\"00\"}},{{\"read\":4}},{tail}]}}");
        serde_json::from_str(&fetch(script, 233, vec![0; 4], timeout).unwrap()).unwrap()
    }

    fn served(frame: &str) -> Value {
        run(&format!("{{\"write\":\"{frame}\"}}"), 2)
    }

    #[test]
    fn plain_frame_is_returned_without_its_header() {
        let r = served(&frame(0, 3, b"abc"));
        assert_eq!(r["index"], STANDARD.encode(b"abc"));
        assert_eq!(r["severe"], false);
        assert_eq!(
            r["received"],
            format!("0f000000e9{}01ff00ff", "00".repeat(16))
        );
    }

    #[test]
    fn compressed_frame_carries_four_more_bytes_and_trailing_bytes_are_ignored() {
        let r = served(&(frame(2, 1, b"12345") + "aabbcc"));
        assert_eq!(r["index"], STANDARD.encode(b"12345"));
    }

    #[test]
    fn short_totals_split_into_silent_and_severe() {
        for size in [-9, i32::MIN, 0x7FFF_FFF8] {
            let r = served(&frame(0, size, b""));
            assert_eq!(
                (r["index"].is_null(), r["severe"].clone()),
                (true, false.into())
            );
        }
        for size in [-8, -1] {
            assert_eq!(served(&frame(0, size, b""))["severe"], true);
        }
        assert_eq!(served(&frame(0, 0, b""))["index"], "");
    }

    #[test]
    fn nonzero_status_and_early_close_give_nothing_without_severe() {
        let script = "{\"steps\":[{\"read\":21},{\"write\":\"07\"}]}".to_string();
        let r: Value = serde_json::from_str(&fetch(script, 1, vec![0; 4], 1).unwrap()).unwrap();
        assert_eq!(
            (r["index"].is_null(), r["severe"].clone()),
            (true, false.into())
        );
        assert_eq!(run("{\"close\":true}", 1)["index"], Value::Null);
    }

    #[test]
    fn bad_port_and_refused_connect_are_severe() {
        for script in [
            "{\"portOverride\":70000}",
            "{\"portOverride\":-1.5}",
            "{\"refuse\":true}",
        ] {
            let r: Value =
                serde_json::from_str(&fetch(script.into(), 1, vec![], 1).unwrap()).unwrap();
            assert_eq!(r["severe"], true, "{script}");
        }
    }

    #[test]
    fn envelope_is_validated_in_the_seams_order() {
        let kind = |s: &str, keys: usize, t: i64| fetch(s.into(), 1, vec![0; keys], t).unwrap();
        assert_eq!(kind("[]", 33, 1), "{\"invalidInput\":\"bounds\"}");
        assert_eq!(kind("[]", 0, 1), "{\"invalidInput\":\"script\"}");
        assert_eq!(kind("{", 40, 9), "{\"invalidInput\":\"script\"}");
        assert_eq!(
            kind("{\"steps\":[{\"write\":\"0\"}]}", 0, 6),
            "{\"invalidInput\":\"bounds\"}"
        );
        assert_eq!(
            kind("{\"steps\":[{\"write\":\"zz\"}]}", 0, 1),
            "{\"invalidInput\":\"hex\"}"
        );
        assert_eq!(
            kind("{\"steps\":[{\"sleepMs\":4001}]}", 0, 1),
            "{\"invalidInput\":\"sleep\"}"
        );
        assert_eq!(
            kind("{\"steps\":[{\"sleepMs\":\"1\"}]}", 0, 1),
            "{\"invalidInput\":\"script\"}"
        );
    }
}
