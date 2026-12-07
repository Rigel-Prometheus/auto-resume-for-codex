//! Minimal WebSocket client framing for `codex app-server proxy`.
//!
//! The proxy passes raw bytes to Codex's app-server control socket, which speaks
//! WebSocket: an HTTP Upgrade, then one JSON-RPC message per text frame (the
//! documented "Unix socket" transport). A plain `codex app-server` child speaks
//! newline-delimited JSON instead and needs none of this.

use std::io::{self, Read};

/// The HTTP Upgrade request that opens the connection.
pub(crate) fn upgrade_request() -> Vec<u8> {
    let key = crate::attach::base64(&random_bytes::<16>());
    format!(
        "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
    .into_bytes()
}

/// Read the server's Upgrade response; Ok only for `101 Switching Protocols`.
pub(crate) fn read_upgrade_response(r: &mut impl Read) -> io::Result<()> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "upgrade response too long"));
        }
        r.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let status = String::from_utf8_lossy(head.split(|&b| b == b'\r').next().unwrap_or_default());
    if status.split_whitespace().nth(1) == Some("101") {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("websocket upgrade refused: {status}"),
        ))
    }
}

pub(crate) const TEXT: u8 = 0x1;
const CONTINUATION: u8 = 0x0;
const CLOSE: u8 = 0x8;
const PING: u8 = 0x9;
pub(crate) const PONG: u8 = 0xA;

/// One client frame (clients must mask, RFC 6455 §5.3).
pub(crate) fn encode(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = random_bytes::<4>();
    let n = payload.len();
    let mut out = Vec::with_capacity(n + 14);
    out.push(0x80 | opcode);
    if n < 126 {
        out.push(0x80 | n as u8);
    } else if n <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// What the reader should do with the next complete message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Incoming {
    Text(Vec<u8>),
    /// Answer with a pong carrying this payload.
    Ping(Vec<u8>),
    Close,
}

/// Payloads above this are refused rather than allocated.
const MAX_MESSAGE: u64 = 64 * 1024 * 1024;

/// Reads whole messages off a connection. Keeps a partly received text message
/// across calls, because control frames (a ping) may arrive between its fragments.
#[derive(Default)]
pub(crate) struct MessageReader {
    partial: Option<Vec<u8>>,
}

impl MessageReader {
    /// Read frames until one complete message (fragments joined, pongs skipped).
    pub(crate) fn next(&mut self, r: &mut impl Read) -> io::Result<Incoming> {
        loop {
            let mut h = [0u8; 2];
            r.read_exact(&mut h)?;
            let fin = h[0] & 0x80 != 0;
            let opcode = h[0] & 0x0F;
            let mut len = (h[1] & 0x7F) as u64;
            if len == 126 {
                let mut b = [0u8; 2];
                r.read_exact(&mut b)?;
                len = u16::from_be_bytes(b) as u64;
            } else if len == 127 {
                let mut b = [0u8; 8];
                r.read_exact(&mut b)?;
                len = u64::from_be_bytes(b);
            }
            let held = self.partial.as_ref().map_or(0, |t| t.len() as u64);
            if len.saturating_add(held) > MAX_MESSAGE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "websocket message too large"));
            }
            let mask = if h[1] & 0x80 != 0 {
                let mut m = [0u8; 4];
                r.read_exact(&mut m)?;
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len as usize];
            r.read_exact(&mut payload)?;
            if let Some(m) = mask {
                payload.iter_mut().enumerate().for_each(|(i, b)| *b ^= m[i % 4]);
            }
            match opcode {
                CLOSE => return Ok(Incoming::Close),
                PING => return Ok(Incoming::Ping(payload)),
                TEXT => self.partial = Some(payload),
                CONTINUATION => match self.partial.as_mut() {
                    Some(t) => t.extend_from_slice(&payload),
                    None => continue,
                },
                _ => continue, // pong, binary: nothing for a JSON-RPC client
            }
            if fin {
                if let Some(t) = self.partial.take() {
                    return Ok(Incoming::Text(t));
                }
            }
        }
    }
}

/// One complete message from a fresh reader (tests).
#[cfg(test)]
pub(crate) fn read_message(r: &mut impl Read) -> io::Result<Incoming> {
    MessageReader::default().next(r)
}

/// Unpredictable enough for a WebSocket key and masks (not used for secrecy).
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    for chunk in out.chunks_mut(16) {
        let id = uuid::Uuid::new_v4();
        chunk.copy_from_slice(&id.as_bytes()[..chunk.len()]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unmask(frame: &[u8]) -> (u8, Vec<u8>) {
        let mut r = frame;
        match read_message(&mut r).unwrap() {
            Incoming::Text(t) => (TEXT, t),
            Incoming::Ping(p) => (PING, p),
            Incoming::Close => (CLOSE, vec![]),
        }
    }

    #[test]
    fn client_frames_are_masked_and_round_trip_at_every_length_form() {
        for n in [0usize, 5, 125, 126, 300, 65_535, 65_536, 70_000] {
            let payload: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
            let frame = encode(TEXT, &payload);
            assert_eq!(frame[0], 0x80 | TEXT);
            assert!(frame[1] & 0x80 != 0, "client frames must be masked");
            assert_eq!(unmask(&frame), (TEXT, payload), "length {n}");
        }
    }

    #[test]
    fn server_frames_unmasked_fragmented_and_control_frames() {
        // Unmasked server text frame.
        let mut one: &[u8] = b"\x81\x05hello";
        assert_eq!(read_message(&mut one).unwrap(), Incoming::Text(b"hello".to_vec()));
        // "hel" + "lo" in two fragments, with a pong between them that is skipped.
        let mut frag: &[u8] = b"\x01\x03hel\x8a\x00\x80\x02lo";
        assert_eq!(read_message(&mut frag).unwrap(), Incoming::Text(b"hello".to_vec()));
        let mut ping: &[u8] = b"\x89\x02hi";
        assert_eq!(read_message(&mut ping).unwrap(), Incoming::Ping(b"hi".to_vec()));
        let mut close: &[u8] = b"\x88\x00";
        assert_eq!(read_message(&mut close).unwrap(), Incoming::Close);
        let mut cut: &[u8] = b"\x81\x05hel";
        assert!(read_message(&mut cut).is_err());
        // A ping between fragments is answered without losing the message.
        let mut mid: &[u8] = b"\x01\x03hel\x89\x01p\x80\x02lo";
        let mut reader = MessageReader::default();
        assert_eq!(reader.next(&mut mid).unwrap(), Incoming::Ping(b"p".to_vec()));
        assert_eq!(reader.next(&mut mid).unwrap(), Incoming::Text(b"hello".to_vec()));
    }

    #[test]
    fn upgrade_accepts_101_only() {
        let req = String::from_utf8(upgrade_request()).unwrap();
        assert!(req.starts_with("GET / HTTP/1.1\r\n") && req.ends_with("\r\n\r\n"));
        assert!(req.contains("Upgrade: websocket\r\n") && req.contains("Sec-WebSocket-Key: "));
        let mut ok: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\r\n\x81\x00";
        read_upgrade_response(&mut ok).unwrap();
        assert_eq!(ok, b"\x81\x00", "frame bytes after the head stay unread");
        let mut no: &[u8] = b"HTTP/1.1 400 Bad Request\r\n\r\n";
        assert!(read_upgrade_response(&mut no).is_err());
        let mut eof: &[u8] = b"";
        assert!(read_upgrade_response(&mut eof).is_err());
    }
}
