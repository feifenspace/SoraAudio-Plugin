//! Bounded HTTP/1.1 WAV/LPCM streaming server for Channel B audio packets.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

const MAX_QUEUED_BYTES: usize = 4 * 1024 * 1024;
const UNKNOWN_WAV_DATA_SIZE: u32 = 0xFFFF_FF00;

#[derive(Debug, Clone, Copy)]
pub struct AudioSpec {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub floating_point: bool,
}

impl Default for AudioSpec {
    fn default() -> Self {
        Self {
            sample_rate_hz: 44_100,
            channels: 2,
            bits_per_sample: 16,
            floating_point: false,
        }
    }
}

pub fn wav_header(data_bytes: u32, spec: AudioSpec) -> [u8; 44] {
    let mut header = [0u8; 44];
    let byte_rate = spec
        .sample_rate_hz
        .saturating_mul(u32::from(spec.channels))
        .saturating_mul(u32::from(spec.bits_per_sample))
        / 8;
    let block_align = spec.channels.saturating_mul(spec.bits_per_sample) / 8;

    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&data_bytes.saturating_add(36).to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&(if spec.floating_point { 3u16 } else { 1u16 }).to_le_bytes());
    header[22..24].copy_from_slice(&spec.channels.to_le_bytes());
    header[24..28].copy_from_slice(&spec.sample_rate_hz.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&spec.bits_per_sample.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    header
}

struct QueueState {
    epoch: u64,
    closed: bool,
    disconnected: bool,
    client_epoch: Option<u64>,
    bytes_queued: usize,
    chunks: VecDeque<Vec<u8>>,
}

struct SharedStream {
    state: Mutex<QueueState>,
    notify: Condvar,
    shutdown: AtomicBool,
    active_epoch: AtomicU64,
    spec: AudioSpec,
    on_disconnect: Arc<dyn Fn(u64) + Send + Sync>,
}

#[derive(Clone)]
pub struct StreamServer {
    shared: Arc<SharedStream>,
    url: String,
}

impl StreamServer {
    #[cfg(test)]
    pub fn start(spec: AudioSpec) -> std::io::Result<Self> {
        Self::start_with_disconnect(spec, |_| {})
    }

    pub fn start_with_disconnect(
        spec: AudioSpec,
        on_disconnect: impl Fn(u64) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("0.0.0.0:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let url = format!("http://{}:{port}/audio.wav", detect_local_ipv4());

        let shared = Arc::new(SharedStream {
            state: Mutex::new(QueueState {
                epoch: 0,
                closed: false,
                disconnected: false,
                client_epoch: None,
                bytes_queued: 0,
                chunks: VecDeque::new(),
            }),
            notify: Condvar::new(),
            shutdown: AtomicBool::new(false),
            active_epoch: AtomicU64::new(0),
            spec,
            on_disconnect: Arc::new(on_disconnect),
        });

        let accept_shared = Arc::clone(&shared);
        thread::spawn(move || {
            while !accept_shared.shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let client_shared = Arc::clone(&accept_shared);
                        thread::spawn(move || serve_client(stream, &client_shared));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self { shared, url })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn set_epoch(&self, epoch: u64) {
        self.shared.active_epoch.store(epoch, Ordering::SeqCst);
        if let Ok(mut state) = self.shared.state.lock() {
            if state.epoch != epoch {
                state.epoch = epoch;
                state.chunks.clear();
                state.bytes_queued = 0;
                state.closed = false;
                state.disconnected = false;
                state.client_epoch = None;
                self.shared.notify.notify_all();
            }
        }
    }

    pub fn push(&self, epoch: u64, payload: &[u8]) -> bool {
        if payload.is_empty() || self.shared.active_epoch.load(Ordering::SeqCst) != epoch {
            return true;
        }
        for chunk in payload.chunks(MAX_QUEUED_BYTES) {
            let Ok(mut state) = self.shared.state.lock() else {
                return false;
            };
            while state.bytes_queued.saturating_add(chunk.len()) > MAX_QUEUED_BYTES {
                if state.epoch != epoch
                    || state.closed
                    || state.disconnected
                    || self.shared.shutdown.load(Ordering::Acquire)
                    || self.shared.active_epoch.load(Ordering::SeqCst) != epoch
                {
                    return false;
                }
                let Ok((next, _)) = self
                    .shared
                    .notify
                    .wait_timeout(state, Duration::from_millis(200))
                else {
                    return false;
                };
                state = next;
            }
            if state.epoch != epoch
                || state.closed
                || state.disconnected
                || self.shared.shutdown.load(Ordering::Acquire)
                || self.shared.active_epoch.load(Ordering::SeqCst) != epoch
            {
                return false;
            }
            state.bytes_queued += chunk.len();
            state.chunks.push_back(chunk.to_vec());
            self.shared.notify.notify_all();
        }
        true
    }

    pub fn finish_epoch(&self, epoch: u64) {
        if let Ok(mut state) = self.shared.state.lock() {
            if state.epoch == epoch {
                state.closed = true;
                self.shared.notify.notify_all();
            }
        }
    }

    #[cfg(test)]
    fn is_disconnected(&self, epoch: u64) -> bool {
        self.shared
            .state
            .lock()
            .map(|state| state.epoch == epoch && state.disconnected)
            .unwrap_or(false)
    }

    pub fn stop(&self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        if let Ok(mut state) = self.shared.state.lock() {
            state.closed = true;
            state.chunks.clear();
            state.bytes_queued = 0;
            self.shared.notify.notify_all();
        }
    }
}

fn detect_local_ipv4() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("192.0.2.1:9")?;
            socket.local_addr()
        })
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_owned())
}

fn write_chunk(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    write!(stream, "{:x}\r\n", data.len())?;
    stream.write_all(data)?;
    stream.write_all(b"\r\n")
}

fn serve_client(mut stream: TcpStream, shared: &SharedStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut request = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while request.len() < 8192 && !request.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) | Err(_) => return,
            Ok(_) => request.push(byte[0]),
        }
    }
    if !request.ends_with(b"\r\n\r\n") {
        let _ = stream.write_all(b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    let request_text = String::from_utf8_lossy(&request);
    let Some((method, path, _)) = request_text.lines().next().and_then(|line| {
        let mut parts = line.split_whitespace();
        Some((parts.next()?, parts.next()?, parts.next()?))
    }) else {
        return;
    };
    let is_head = method == "HEAD";
    if (method != "GET" && !is_head) || path != "/audio.wav" {
        let status = if path != "/audio.wav" {
            "404 Not Found"
        } else {
            "405 Method Not Allowed"
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nAllow: GET, HEAD\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        );
        return;
    }

    let headers = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: audio/wav\r\n",
        "transferMode.dlna.org: Streaming\r\n",
        "contentFeatures.dlna.org: DLNA.ORG_OP=01;DLNA.ORG_CI=0\r\n",
        "Connection: close\r\n",
        "Transfer-Encoding: chunked\r\n\r\n"
    );
    if is_head {
        if stream.write_all(headers.as_bytes()).is_err() {
            return;
        }
        let _ = stream.write_all(b"0\r\n\r\n");
        return;
    }

    let client_epoch = shared.active_epoch.load(Ordering::SeqCst);
    {
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        if state.epoch != client_epoch
            || (state.closed && state.chunks.is_empty())
            || state.client_epoch.is_some()
        {
            let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        state.client_epoch = Some(client_epoch);
    }
    if stream.write_all(headers.as_bytes()).is_err() {
        mark_client_disconnected(shared, client_epoch);
        return;
    }

    let wav = wav_header(UNKNOWN_WAV_DATA_SIZE, shared.spec);
    if write_chunk(&mut stream, &wav).is_err() {
        mark_client_disconnected(shared, client_epoch);
        return;
    }

    let mut disconnected = false;
    loop {
        if shared.shutdown.load(Ordering::Relaxed) {
            break;
        }
        let next_chunk = {
            let mut guard = match shared.state.lock() {
                Ok(guard) => guard,
                Err(_) => break,
            };
            while guard.chunks.is_empty()
                && !guard.closed
                && guard.epoch == client_epoch
                && !shared.shutdown.load(Ordering::Relaxed)
            {
                let (new_guard, _) = shared
                    .notify
                    .wait_timeout(guard, Duration::from_millis(200))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = new_guard;
            }
            if guard.epoch != client_epoch {
                break;
            }
            if let Some(chunk) = guard.chunks.pop_front() {
                guard.bytes_queued = guard.bytes_queued.saturating_sub(chunk.len());
                shared.notify.notify_all();
                Some(chunk)
            } else if guard.closed || shared.shutdown.load(Ordering::Relaxed) {
                break;
            } else {
                None
            }
        };

        if let Some(chunk) = next_chunk {
            if write_chunk(&mut stream, &chunk).is_err() {
                mark_client_disconnected(shared, client_epoch);
                disconnected = true;
                break;
            }
        }
    }

    if !disconnected
        && (stream.write_all(b"0\r\n\r\n").is_err() || stream.flush().is_err())
    {
        mark_client_disconnected(shared, client_epoch);
    }
    release_client(shared, client_epoch);
}

fn mark_client_disconnected(shared: &SharedStream, epoch: u64) {
    let first_disconnect = if let Ok(mut state) = shared.state.lock()
        && state.epoch == epoch
        && state.client_epoch == Some(epoch)
    {
        let first = !state.disconnected;
        state.disconnected = true;
        state.closed = true;
        state.client_epoch = None;
        shared.notify.notify_all();
        first
    } else {
        false
    };
    if first_disconnect {
        (shared.on_disconnect)(epoch);
    }
}

fn release_client(shared: &SharedStream, epoch: u64) {
    if let Ok(mut state) = shared.state.lock()
        && state.epoch == epoch
        && state.client_epoch == Some(epoch)
    {
        state.client_epoch = None;
        shared.notify.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_encodes_expected_pcm_metadata() {
        let header = wav_header(
            100,
            AudioSpec {
                sample_rate_hz: 48_000,
                channels: 2,
                bits_per_sample: 16,
                floating_point: false,
            },
        );
        assert_eq!(&header[0..4], b"RIFF");
        assert_eq!(&header[8..12], b"WAVE");
        assert_eq!(
            u32::from_le_bytes(header[24..28].try_into().unwrap()),
            48_000
        );
        assert_eq!(u16::from_le_bytes(header[22..24].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(header[34..36].try_into().unwrap()), 16);
    }

    #[test]
    fn stream_filters_stale_epochs_and_streams_current_epoch() {
        let server = StreamServer::start(AudioSpec::default()).unwrap();
        server.set_epoch(5);
        server.push(4, b"stale");
        server.push(5, b"ABCD");
        server.finish_epoch(5);

        let port: u16 = server
            .url()
            .rsplit(':')
            .next()
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client
            .write_all(b"GET /audio.wav HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        server.stop();

        let text = String::from_utf8_lossy(&response);
        assert!(text.contains("Content-Type: audio/wav"));
        assert!(text.contains("transferMode.dlna.org: Streaming"));
        assert!(text.contains("RIFF"));
        assert!(text.contains("ABCD"));
        assert!(!text.contains("stale"));
    }

    #[test]
    fn client_disconnect_wakes_a_backpressured_producer_with_error_state() {
        let (disconnect_tx, disconnect_rx) = std::sync::mpsc::channel();
        let server = StreamServer::start_with_disconnect(AudioSpec::default(), move |epoch| {
            let _ = disconnect_tx.send(epoch);
        })
        .unwrap();
        server.set_epoch(7);
        server.shared.state.lock().unwrap().client_epoch = Some(7);
        assert!(server.push(7, &vec![1; MAX_QUEUED_BYTES]));

        let producer = server.clone();
        let (push_tx, push_rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let _ = push_tx.send(producer.push(7, b"blocked until disconnect"));
        });
        thread::sleep(Duration::from_millis(30));
        mark_client_disconnected(&server.shared, 7);

        assert_eq!(disconnect_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 7);
        assert!(!push_rx.recv_timeout(Duration::from_secs(1)).unwrap());
        assert!(server.is_disconnected(7));
        server.stop();
    }
}
