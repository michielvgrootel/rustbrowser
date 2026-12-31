//! RFC 6455 transport for `ws://`. TLS is not guessed at: `wss://` fails explicitly.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use frits_js::{SocketData, SocketEvent};
use frits_net::Url;
use rustc_hash::FxHashMap;

const MAX_FRAME: usize = 16 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_millis(100);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1_000);

enum SocketCommand {
    Send(SocketData),
    Close(u16, String),
}

struct SocketThread {
    to: Sender<SocketCommand>,
    from: Receiver<SocketEvent>,
}

impl SocketThread {
    fn start(url: Url, protocols: Vec<String>, cookie: String, origin: String) -> SocketThread {
        let (to_tx, to_rx) = channel();
        let (from_tx, from_rx) = channel();
        let _worker = std::thread::Builder::new()
            .name("frits-websocket".to_string())
            .spawn(move || run(url, protocols, cookie, origin, to_rx, from_tx))
            .expect("a thread to run a WebSocket transport");
        SocketThread {
            to: to_tx,
            from: from_rx,
        }
    }

    fn failed(error: String) -> SocketThread {
        let (to_tx, _to_rx) = channel();
        let (from_tx, from_rx) = channel();
        let _ = from_tx.send(SocketEvent::Error(error));
        let _ = from_tx.send(SocketEvent::Close {
            code: 1006,
            reason: "connection failed".into(),
        });
        drop(from_tx);
        SocketThread {
            to: to_tx,
            from: from_rx,
        }
    }

    fn send(&self, data: SocketData) -> bool {
        self.to.send(SocketCommand::Send(data)).is_ok()
    }

    fn close(&self, code: u16, reason: String) -> bool {
        self.to.send(SocketCommand::Close(code, reason)).is_ok()
    }
}

impl Drop for SocketThread {
    fn drop(&mut self) {
        let _ = self.to.send(SocketCommand::Close(1000, String::new()));
    }
}

struct SocketSlot {
    thread: SocketThread,
    active: bool,
}

/// Open sockets count as pending work because their transport can produce events at any time.
#[derive(Default)]
pub struct WebSocketState {
    slots: FxHashMap<u32, SocketSlot>,
}

impl WebSocketState {
    pub fn start(
        &mut self,
        id: u32,
        url: Url,
        protocols: Vec<String>,
        cookie: String,
        origin: String,
    ) {
        self.terminate(id);
        self.slots.insert(
            id,
            SocketSlot {
                thread: SocketThread::start(url, protocols, cookie, origin),
                active: true,
            },
        );
    }

    pub fn start_failed(&mut self, id: u32, error: String) {
        self.slots.insert(
            id,
            SocketSlot {
                thread: SocketThread::failed(error),
                active: true,
            },
        );
    }

    pub fn send(&mut self, id: u32, data: SocketData) {
        if let Some(slot) = self.slots.get(&id) {
            let _ = slot.thread.send(data);
        }
    }

    pub fn close(&mut self, id: u32, code: u16, reason: String) {
        if let Some(slot) = self.slots.get(&id) {
            let _ = slot.thread.close(code, reason);
        }
    }

    pub fn terminate(&mut self, id: u32) {
        self.slots.remove(&id);
    }
    pub fn clear(&mut self) {
        self.slots.clear();
    }
    pub fn busy(&self) -> bool {
        self.slots.values().any(|slot| slot.active)
    }

    pub fn drain(&mut self) -> Vec<(u32, SocketEvent)> {
        let mut out = Vec::new();
        let mut closed = Vec::new();
        for (id, slot) in &mut self.slots {
            loop {
                match slot.thread.from.try_recv() {
                    Ok(event) => {
                        let close = matches!(&event, SocketEvent::Close { .. });
                        out.push((*id, event));
                        if close {
                            closed.push(*id);
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        slot.active = false;
                        out.push((
                            *id,
                            SocketEvent::Error("the WebSocket transport stopped".into()),
                        ));
                        out.push((
                            *id,
                            SocketEvent::Close {
                                code: 1006,
                                reason: "transport stopped".into(),
                            },
                        ));
                        closed.push(*id);
                        break;
                    }
                }
            }
        }
        for id in closed {
            self.slots.remove(&id);
        }
        out
    }
}

fn run(
    url: Url,
    protocols: Vec<String>,
    cookie: String,
    origin: String,
    commands: Receiver<SocketCommand>,
    events: Sender<SocketEvent>,
) {
    match connect(&url, &protocols, &cookie, &origin) {
        Ok((mut reader, mut writer, protocol)) => {
            if events.send(SocketEvent::Open { protocol }).is_err() {
                return;
            }
            event_loop(&mut reader, &mut writer, &commands, &events);
        }
        Err(error) => {
            let _ = events.send(SocketEvent::Error(error));
            let _ = events.send(SocketEvent::Close {
                code: 1006,
                reason: "connection failed".into(),
            });
        }
    }
}

fn connect(
    url: &Url,
    protocols: &[String],
    cookie: &str,
    origin: &str,
) -> Result<(FrameReader, TcpStream, String), String> {
    if url.scheme != "ws" {
        return Err(if url.scheme == "wss" {
            "wss:// WebSocket transport is not supported by this engine".to_string()
        } else {
            format!("unsupported WebSocket scheme: {}", url.scheme)
        });
    }
    if url.host_str().is_empty() {
        return Err("WebSocket URL has no host".to_string());
    }
    let address = (url.host_str(), url.effective_port())
        .to_socket_addrs()
        .map_err(|error| format!("WebSocket DNS error: {error}"))?
        .next()
        .ok_or_else(|| "WebSocket DNS returned no address".to_string())?;
    let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
        .map_err(|error| format!("WebSocket connection failed: {error}"))?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|error| error.to_string())?;
    let mut writer = stream.try_clone().map_err(|error| error.to_string())?;
    let key = websocket_key();
    let host = if url.host_str().contains(':') {
        format!("[{}]", url.host_str())
    } else {
        url.host_str().to_string()
    };
    let host = if url.port.is_some() {
        format!("{host}:{}", url.effective_port())
    } else {
        host
    };
    let target = format!(
        "{}{}",
        url.path,
        url.query
            .as_ref()
            .map(|q| format!("?{q}"))
            .unwrap_or_default()
    );
    let mut request = format!(
        "GET {target} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
    );
    if !protocols.is_empty() {
        request.push_str(&format!(
            "Sec-WebSocket-Protocol: {}\r\n",
            protocols.join(", ")
        ));
    }
    if !cookie.is_empty() {
        request.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    if !origin.is_empty() {
        request.push_str(&format!("Origin: {origin}\r\n"));
    }
    request.push_str("\r\n");
    writer
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader
        .read_line(&mut status)
        .map_err(|error| error.to_string())?;
    if !status.starts_with("HTTP/1.1 101") && !status.starts_with("HTTP/1.0 101") {
        return Err(format!("WebSocket handshake failed: {}", status.trim()));
    }
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let expected = base64_encode(&sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    if headers.get("sec-websocket-accept").map(String::as_str) != Some(expected.as_str()) {
        return Err("WebSocket handshake returned an invalid accept key".to_string());
    }
    let protocol = headers
        .get("sec-websocket-protocol")
        .cloned()
        .unwrap_or_default();
    if !protocol.is_empty() && !protocols.iter().any(|requested| requested == &protocol) {
        return Err("WebSocket server selected an unrequested subprotocol".to_string());
    }
    Ok((FrameReader::new(reader), writer, protocol))
}

struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

struct FrameReader {
    reader: BufReader<TcpStream>,
    pending: Vec<u8>,
}

impl FrameReader {
    fn new(reader: BufReader<TcpStream>) -> Self {
        Self {
            reader,
            pending: Vec::new(),
        }
    }

    fn read_frame(&mut self) -> std::io::Result<Frame> {
        loop {
            if let Some((frame, used)) = parse_frame(&self.pending)? {
                self.pending.drain(..used);
                return Ok(frame);
            }
            let mut buffer = [0; 8192];
            let read = self.reader.read(&mut buffer)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "WebSocket peer closed the socket",
                ));
            }
            self.pending.extend_from_slice(&buffer[..read]);
        }
    }
}

fn parse_frame(buffer: &[u8]) -> std::io::Result<Option<(Frame, usize)>> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    let fin = buffer[0] & 0x80 != 0;
    let opcode = buffer[0] & 0x0f;
    let masked = buffer[1] & 0x80 != 0;
    let mut length = usize::from(buffer[1] & 0x7f);
    let mut at = 2;
    if length == 126 {
        if buffer.len() < at + 2 {
            return Ok(None);
        }
        length = usize::from(u16::from_be_bytes([buffer[at], buffer[at + 1]]));
        at += 2;
    } else if length == 127 {
        if buffer.len() < at + 8 {
            return Ok(None);
        }
        let raw = u64::from_be_bytes(buffer[at..at + 8].try_into().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid frame length")
        })?);
        length = usize::try_from(raw).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "frame is too large")
        })?;
        at += 8;
    }
    if length > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame is too large",
        ));
    }
    let mask = if masked {
        if buffer.len() < at + 4 {
            return Ok(None);
        }
        let mask = [buffer[at], buffer[at + 1], buffer[at + 2], buffer[at + 3]];
        at += 4;
        Some(mask)
    } else {
        None
    };
    let total = at.checked_add(length).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "frame length overflow")
    })?;
    if buffer.len() < total {
        return Ok(None);
    }
    let mut payload = buffer[at..total].to_vec();
    if let Some(mask) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    Ok(Some((
        Frame {
            fin,
            opcode,
            payload,
        },
        total,
    )))
}

fn deliver(events: &Sender<SocketEvent>, opcode: u8, payload: Vec<u8>) {
    let event = if opcode == 0x1 {
        String::from_utf8(payload)
            .map(|text| SocketEvent::Message {
                data: SocketData::Text(text),
            })
            .map_err(|error| error.to_string())
    } else {
        Ok(SocketEvent::Message {
            data: SocketData::Binary(payload),
        })
    };
    match event {
        Ok(event) => {
            let _ = events.send(event);
        }
        Err(error) => {
            let _ = events.send(SocketEvent::Error(error));
        }
    }
}

fn event_loop(
    reader: &mut FrameReader,
    writer: &mut TcpStream,
    commands: &Receiver<SocketCommand>,
    events: &Sender<SocketEvent>,
) {
    let mut fragments: Option<(u8, Vec<u8>)> = None;
    let mut close_deadline: Option<Instant> = None;
    loop {
        while let Ok(command) = commands.try_recv() {
            match command {
                SocketCommand::Send(data) => {
                    let (opcode, payload) = match data {
                        SocketData::Text(text) => (0x1, text.into_bytes()),
                        SocketData::Binary(bytes) => (0x2, bytes),
                    };
                    if let Err(error) = write_frame(writer, opcode, &payload) {
                        let _ = events.send(SocketEvent::Error(error));
                        let _ = events.send(SocketEvent::Close {
                            code: 1006,
                            reason: "send failed".into(),
                        });
                        return;
                    }
                    let _ = events.send(SocketEvent::Sent(payload.len()));
                }
                SocketCommand::Close(code, reason) => {
                    let mut payload = code.to_be_bytes().to_vec();
                    payload.extend_from_slice(reason.as_bytes());
                    if let Err(error) = write_frame(writer, 0x8, &payload) {
                        let _ = events.send(SocketEvent::Error(error));
                        return;
                    }
                    close_deadline = Some(Instant::now() + Duration::from_millis(1_000));
                }
            }
        }
        if close_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            let _ = events.send(SocketEvent::Close {
                code: 1000,
                reason: String::new(),
            });
            return;
        }
        match reader.read_frame() {
            Ok(frame) => {
                if frame.opcode >= 0x8 {
                    match frame.opcode {
                        0x8 => {
                            let (code, reason) = if frame.payload.len() >= 2 {
                                (
                                    u16::from_be_bytes([frame.payload[0], frame.payload[1]]),
                                    String::from_utf8_lossy(&frame.payload[2..]).into_owned(),
                                )
                            } else {
                                (1005, String::new())
                            };
                            let _ = events.send(SocketEvent::Close { code, reason });
                            return;
                        }
                        0x9 => {
                            if let Err(error) = write_frame(writer, 0xA, &frame.payload) {
                                let _ = events.send(SocketEvent::Error(error));
                                return;
                            }
                        }
                        0xA => {}
                        _ => {
                            let _ = events
                                .send(SocketEvent::Error("invalid WebSocket control frame".into()));
                        }
                    }
                    continue;
                }
                match frame.opcode {
                    0x0 => {
                        let Some((_, data)) = fragments.as_mut() else {
                            let _ = events.send(SocketEvent::Error(
                                "unexpected WebSocket continuation frame".into(),
                            ));
                            continue;
                        };
                        data.extend_from_slice(&frame.payload);
                        if frame.fin {
                            if let Some((kind, data)) = fragments.take() {
                                deliver(events, kind, data);
                            }
                        }
                    }
                    0x1 | 0x2 => {
                        if fragments.is_some() {
                            let _ = events
                                .send(SocketEvent::Error("interleaved WebSocket fragments".into()));
                        } else if frame.fin {
                            deliver(events, frame.opcode, frame.payload);
                        } else {
                            fragments = Some((frame.opcode, frame.payload));
                        }
                    }
                    _ => {
                        let _ =
                            events.send(SocketEvent::Error("invalid WebSocket data frame".into()));
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => {
                let _ = events.send(SocketEvent::Error(error.to_string()));
                let _ = events.send(SocketEvent::Close {
                    code: 1006,
                    reason: "transport failed".into(),
                });
                return;
            }
        }
    }
}

fn write_frame(writer: &mut TcpStream, opcode: u8, payload: &[u8]) -> Result<(), String> {
    let mask = random_bytes::<4>();
    let mut header = vec![0x80 | opcode];
    match payload.len() {
        length @ 0..=125 => header.push(0x80 | length as u8),
        length @ 126..=65535 => {
            header.push(0x80 | 126);
            header.extend_from_slice(&(length as u16).to_be_bytes());
        }
        length => {
            header.push(0x80 | 127);
            header.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    header.extend_from_slice(&mask);
    writer
        .write_all(&header)
        .map_err(|error| error.to_string())?;
    let mut masked = payload.to_vec();
    for (index, byte) in masked.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
    writer
        .write_all(&masked)
        .map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut state = std::collections::hash_map::RandomState::new().build_hasher();
    state.write_u64(0x6a09e667f3bcc909);
    let mut out = [0; N];
    let mut at = 0;
    while at < N {
        let word = state.finish().to_le_bytes();
        for byte in word {
            if at < N {
                out[at] = byte;
                at += 1;
            }
        }
        state.write_u64(at as u64);
    }
    out
}

fn websocket_key() -> String {
    base64_encode(&random_bytes::<16>())
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[((value >> 18) & 63) as usize]);
        out.push(TABLE[((value >> 12) & 63) as usize]);
        out.push(if chunk.len() > 1 {
            TABLE[((value >> 6) & 63) as usize]
        } else {
            b'='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(value & 63) as usize]
        } else {
            b'='
        });
    }
    out.into_iter().map(char::from).collect()
}

pub(crate) fn sha1(input: &[u8]) -> [u8; 20] {
    let mut message = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    let mut state = [
        0x6745_2301u32,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    for chunk in message.chunks(64) {
        let mut words = [0u32; 80];
        for (index, word) in words.iter_mut().take(16).enumerate() {
            let at = index * 4;
            *word = u32::from_be_bytes([chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3]]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (index, word) in words.iter().enumerate() {
            let (function, constant) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temporary = a
                .rotate_left(5)
                .wrapping_add(function)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temporary;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }
    let mut out = [0; 20];
    for (index, word) in state.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_hash_and_base64_match_rfc_vector() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(&sha1(b"abc")), "qZk+NkcGgWq6PiVxeFDCbJzQ2J0=");
    }

    #[test]
    fn frame_parser_waits_for_a_complete_masked_frame() {
        let payload = [1, 2, 3, 4];
        let mask = [9, 8, 7, 6];
        let mut frame = vec![0x82, 0x80 | 4];
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        assert!(parse_frame(&frame[..5]).expect("partial frame").is_none());
        let (parsed, used) = parse_frame(&frame)
            .expect("complete frame")
            .expect("one frame");
        assert_eq!(used, frame.len());
        assert!(parsed.fin);
        assert_eq!(parsed.opcode, 2);
        assert_eq!(parsed.payload, payload);
    }
}
