//! Content-Length framed JSON-RPC 2.0 and Channel B binary pipe helpers.

use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PIPE_MAGIC: u32 = 0x534F_5241;
pub const PIPE_HEADER_BYTES: usize = 28;
pub const MAX_PIPE_PAYLOAD_BYTES: u32 = 16 * 1024 * 1024;
pub const MAX_IPC_HEADER_BYTES: usize = 8 * 1024;
pub const MAX_IPC_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[cfg(test)]
pub const PIPE_FLAG_START: u16 = 1;
#[allow(dead_code)]
pub const PIPE_FLAG_END: u16 = 2;
#[allow(dead_code)]
pub const PIPE_FLAG_DISCONTINUITY: u16 = 4;
pub const PIPE_FLAG_DRAIN: u16 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipeFrameHeader {
    pub magic: u32,
    pub playback_epoch: u64,
    pub start_output_frame: u64,
    pub flags: u16,
    pub reserved: u16,
    pub payload_bytes: u32,
}

impl PipeFrameHeader {
    #[cfg(test)]
    pub fn encode(self) -> [u8; PIPE_HEADER_BYTES] {
        let mut bytes = [0u8; PIPE_HEADER_BYTES];
        bytes[0..4].copy_from_slice(&self.magic.to_le_bytes());
        bytes[4..12].copy_from_slice(&self.playback_epoch.to_le_bytes());
        bytes[12..20].copy_from_slice(&self.start_output_frame.to_le_bytes());
        bytes[20..22].copy_from_slice(&self.flags.to_le_bytes());
        bytes[22..24].copy_from_slice(&self.reserved.to_le_bytes());
        bytes[24..28].copy_from_slice(&self.payload_bytes.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: [u8; PIPE_HEADER_BYTES]) -> io::Result<Self> {
        let header = Self {
            magic: u32::from_le_bytes(bytes[0..4].try_into().expect("fixed slice")),
            playback_epoch: u64::from_le_bytes(bytes[4..12].try_into().expect("fixed slice")),
            start_output_frame: u64::from_le_bytes(bytes[12..20].try_into().expect("fixed slice")),
            flags: u16::from_le_bytes(bytes[20..22].try_into().expect("fixed slice")),
            reserved: u16::from_le_bytes(bytes[22..24].try_into().expect("fixed slice")),
            payload_bytes: u32::from_le_bytes(bytes[24..28].try_into().expect("fixed slice")),
        };
        if header.magic != PIPE_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid Channel B magic: {:#x}", header.magic),
            ));
        }
        if header.reserved != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Channel B reserved bits must be zero, got {}",
                    header.reserved
                ),
            ));
        }
        if header.payload_bytes > MAX_PIPE_PAYLOAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Channel B payload exceeds limit: {}", header.payload_bytes),
            ));
        }
        Ok(header)
    }
}

pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Option<(PipeFrameHeader, Vec<u8>)>> {
    let mut header_bytes = [0u8; PIPE_HEADER_BYTES];
    let mut offset = 0usize;
    while offset < PIPE_HEADER_BYTES {
        match reader.read(&mut header_bytes[offset..])? {
            0 if offset == 0 => return Ok(None),
            0 => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            read => offset += read,
        }
    }
    let header = PipeFrameHeader::decode(header_bytes)?;
    let mut payload = vec![0u8; header.payload_bytes as usize];
    reader.read_exact(&mut payload)?;
    Ok(Some((header, payload)))
}

pub fn write_message<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let body =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

pub fn read_message<R: Read>(reader: &mut R) -> io::Result<Option<Value>> {
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    while !header.ends_with(b"\r\n\r\n") {
        if reader.read(&mut byte)? == 0 {
            return if header.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::from(io::ErrorKind::UnexpectedEof))
            };
        }
        header.push(byte[0]);
        if header.len() > MAX_IPC_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC header exceeded maximum size",
            ));
        }
    }
    let header_str = std::str::from_utf8(&header)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF8 IPC header"))?;
    let content_length: usize = header_str
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse().ok())
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    if content_length > MAX_IPC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame exceeded maximum size",
        ));
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    let value = serde_json::from_slice(&body)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(value))
}

pub fn hello_message(token: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "plugin.hello",
        "params": {
            "id": "org.soraaudio.dlna-renderer",
            "version": env!("CARGO_PKG_VERSION"),
            "api_version": "1.0.0",
            "token": token,
        }
    })
}

pub fn clock_feedback_notification(
    rendered_output_frames: u64,
    host_monotonic_ns: u64,
    protocol_latency_ms: f64,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "output.clock_feedback",
        "params": {
            "rendered_output_frames": rendered_output_frames,
            "host_monotonic_ns": host_monotonic_ns,
            "protocol_latency_ms": protocol_latency_ms,
        }
    })
}

pub fn track_ended_notification(device_id: &str, playback_epoch: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "output.track_ended",
        "params": { "device_id": device_id, "playback_epoch": playback_epoch }
    })
}

pub fn output_error_notification(
    device_id: Option<&str>,
    playback_epoch: u64,
    message: &str,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "output.error",
        "params": {
            "device_id": device_id,
            "playback_epoch": playback_epoch,
            "message": message,
        }
    })
}

pub fn now_monotonic_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_rpc_framing_round_trips() {
        let message = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "method": "plugin.pong" }
        });
        let mut buf = Vec::new();
        write_message(&mut buf, &message).unwrap();
        assert_eq!(read_message(&mut buf.as_slice()).unwrap(), Some(message));
        assert_eq!(read_message(&mut (&[][..])).unwrap(), None);
    }

    #[test]
    fn clock_feedback_has_expected_json_rpc_shape() {
        assert_eq!(
            clock_feedback_notification(12, 34, 5.0),
            json!({
                "jsonrpc": "2.0",
                "method": "output.clock_feedback",
                "params": {"rendered_output_frames": 12, "host_monotonic_ns": 34, "protocol_latency_ms": 5.0}
            })
        );
    }

    #[test]
    fn track_ended_has_expected_json_rpc_shape() {
        assert_eq!(
            track_ended_notification("uuid:device", 42),
            json!({
                "jsonrpc": "2.0", "method": "output.track_ended",
                "params": { "device_id": "uuid:device", "playback_epoch": 42 }
            })
        );
    }

    #[test]
    fn pipe_frame_header_round_trips_and_rejects_invalid() {
        let header = PipeFrameHeader {
            magic: PIPE_MAGIC,
            playback_epoch: 9,
            start_output_frame: 1024,
            flags: PIPE_FLAG_START,
            reserved: 0,
            payload_bytes: 4,
        };
        let encoded = header.encode();
        assert_eq!(PipeFrameHeader::decode(encoded).unwrap(), header);

        let mut bad_magic = encoded;
        bad_magic[0] = 0;
        assert!(PipeFrameHeader::decode(bad_magic).is_err());

        let mut bad_reserved = encoded;
        bad_reserved[22] = 1;
        assert!(PipeFrameHeader::decode(bad_reserved).is_err());

        let mut oversized = encoded;
        oversized[24..28].copy_from_slice(&(MAX_PIPE_PAYLOAD_BYTES + 1).to_le_bytes());
        assert!(PipeFrameHeader::decode(oversized).is_err());
    }

    #[test]
    fn read_frame_reads_header_and_payload() {
        let header = PipeFrameHeader {
            magic: PIPE_MAGIC,
            playback_epoch: 3,
            start_output_frame: 0,
            flags: PIPE_FLAG_DRAIN,
            reserved: 0,
            payload_bytes: 4,
        };
        let mut bytes = header.encode().to_vec();
        bytes.extend_from_slice(&[1, 2, 3, 4]);
        let (decoded, payload) = read_frame(&mut bytes.as_slice()).unwrap().unwrap();
        assert_eq!(decoded, header);
        assert_eq!(payload, vec![1, 2, 3, 4]);
    }

    #[test]
    fn output_error_has_epoch_and_message() {
        assert_eq!(
            output_error_notification(Some("uuid:device"), 42, "client disconnected"),
            json!({
                "jsonrpc": "2.0",
                "method": "output.error",
                "params": {
                    "device_id": "uuid:device",
                    "playback_epoch": 42,
                    "message": "client disconnected"
                }
            })
        );
    }
}
