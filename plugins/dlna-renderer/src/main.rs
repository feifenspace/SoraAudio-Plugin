mod ipc;
mod soap;
mod ssdp;
mod stream_server;

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn connect_control_channel() -> io::Result<(Box<dyn Read>, Box<dyn Write + Send>)> {
    let endpoint = std::env::var("SORA_IPC_ENDPOINT").unwrap_or_else(|_| "stdio".into());
    #[cfg(unix)]
    if let Some(path) = endpoint.strip_prefix("unix://") {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        let writer = stream.try_clone()?;
        return Ok((Box::new(stream), Box::new(writer)));
    }
    if endpoint == "stdio" {
        return Ok((Box::new(io::stdin()), Box::new(io::stdout())));
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("unsupported IPC endpoint: {endpoint}"),
    ))
}

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn enumerate_devices_payload(devices: &[ssdp::Device]) -> Value {
    let mapped = devices
        .iter()
        .map(|device| {
            let capabilities = if !device.sink_mime_types.is_empty() {
                device.sink_mime_types.clone()
            } else if device.connection_manager.is_empty() {
                Vec::new()
            } else {
                soap::get_protocol_info(
                    &device.connection_manager,
                    &device.connection_manager_service_type,
                )
                .map(|sinks| soap::extract_sink_mime_types(&sinks))
                .unwrap_or_default()
            };
            let capabilities = if capabilities.is_empty() {
                vec!["audio/wav".to_owned()]
            } else {
                capabilities
            };
            json!({
                "device_id": device.udn,
                "display_name": if device.friendly_name.is_empty() {
                    &device.model
                } else {
                    &device.friendly_name
                },
                "manufacturer": device.manufacturer,
                "model": device.model,
                "online": true,
                "capabilities": capabilities,
            })
        })
        .collect::<Vec<_>>();
    json!({ "devices": mapped })
}

fn refresh_devices(
    devices: &mut HashMap<String, ssdp::Device>,
    missed_scans: &mut HashMap<String, u8>,
    found: Vec<ssdp::Device>,
    active: Option<&str>,
    probe: impl Fn(&ssdp::Device) -> bool,
) -> Vec<ssdp::Device> {
    let mut discovered = std::collections::HashSet::new();
    for device in found {
        discovered.insert(device.udn.clone());
        missed_scans.insert(device.udn.clone(), 0);
        devices.insert(device.udn.clone(), device);
    }
    let known = devices.keys().cloned().collect::<Vec<_>>();
    for id in known {
        if discovered.contains(&id) {
            continue;
        }
        let Some(device) = devices.get(&id) else {
            continue;
        };
        if probe(device) {
            missed_scans.insert(id, 0);
            continue;
        }
        if active == Some(id.as_str()) && missed_scans.get(&id).copied().unwrap_or(0) == 0 {
            missed_scans.insert(id, 1);
        } else {
            devices.remove(&id);
            missed_scans.remove(&id);
        }
    }
    devices.values().cloned().collect()
}

fn write_loop(mut writer: Box<dyn Write + Send>, receiver: mpsc::Receiver<Value>) {
    while let Ok(message) = receiver.recv() {
        if ipc::write_message(&mut writer, &message).is_err() {
            break;
        }
    }
}

#[derive(Default)]
struct PollState {
    active_url: Option<String>,
    queued_next_url: Option<String>,
    queued_next_sample_rate_hz: Option<u32>,
    sample_rate_hz: u32,
    stable_next_uri: Option<String>,
    stable_next_uri_polls: u8,
    last_position_uri: Option<String>,
    last_position_ms: Option<u64>,
    last_position_duration_ms: Option<u64>,
    failed_epoch: Option<u64>,
}

fn gapless_uri_matches(track_uri: Option<&str>, queued_next_url: Option<&str>) -> bool {
    matches!((track_uri, queued_next_url), (Some(uri), Some(queued)) if uri == queued)
}

#[derive(Default)]
struct ReporterEpochState {
    epoch: std::sync::atomic::AtomicU64,
    generation: std::sync::atomic::AtomicU64,
}

impl ReporterEpochState {
    fn new(epoch: u64) -> Self {
        Self {
            epoch: std::sync::atomic::AtomicU64::new(epoch),
            generation: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn update(&self, epoch: u64) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.epoch.store(epoch, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct ReporterObservation {
    seen_playing: bool,
    consecutive_stopped: u8,
}

impl ReporterObservation {
    fn observe(
        &mut self,
        transport_state: Option<&str>,
        active_uri_matches: bool,
        failed: bool,
    ) -> bool {
        if transport_state == Some("PLAYING") && active_uri_matches && !failed {
            self.seen_playing = true;
            self.consecutive_stopped = 0;
            return false;
        }
        if matches!(transport_state, Some("PAUSED_PLAYBACK" | "TRANSITIONING")) {
            self.consecutive_stopped = 0;
            return false;
        }
        if !active_uri_matches || failed {
            self.consecutive_stopped = 0;
            return false;
        }
        if self.seen_playing
            && matches!(transport_state, Some("STOPPED" | "NO_MEDIA_PRESENT"))
        {
            self.consecutive_stopped = self.consecutive_stopped.saturating_add(1);
            return self.consecutive_stopped >= 2;
        }
        if matches!(transport_state, Some("STOPPED" | "NO_MEDIA_PRESENT")) {
            self.consecutive_stopped = 0;
        }
        false
    }
}

fn observe_gapless_transition(
    state: &mut PollState,
    transport_state: Option<&str>,
    position: &soap::PositionInfo,
) -> Option<(String, u32)> {
    let track_uri = position.track_uri.as_deref();
    let is_playing_next = transport_state == Some("PLAYING")
        && gapless_uri_matches(track_uri, state.queued_next_url.as_deref());
    let previous_near_end = state.last_position_uri.as_deref() == state.active_url.as_deref()
        && state.last_position_ms.zip(state.last_position_duration_ms).is_some_and(
            |(previous_ms, duration_ms)| previous_ms >= duration_ms.saturating_sub(5_000),
        );
    let position_reset = position.rel_time_ms.is_some_and(|current_ms| {
        current_ms <= 5_000
            || (previous_near_end
                && state
                    .last_position_ms
                    .is_some_and(|previous_ms| current_ms.saturating_add(5_000) < previous_ms))
    });

    let transitioned = if is_playing_next {
        if state.stable_next_uri.as_deref() == track_uri {
            state.stable_next_uri_polls = state.stable_next_uri_polls.saturating_add(1);
        } else {
            state.stable_next_uri = track_uri.map(str::to_owned);
            state.stable_next_uri_polls = 1;
        }
        if state.stable_next_uri_polls >= 2 && position_reset {
            let uri = track_uri.expect("matching queued URI must be present").to_owned();
            state.active_url = Some(uri.clone());
            state.queued_next_url = None;
            state.sample_rate_hz = state
                .queued_next_sample_rate_hz
                .take()
                .unwrap_or(state.sample_rate_hz);
            Some((uri, state.sample_rate_hz))
        } else {
            None
        }
    } else {
        state.stable_next_uri = None;
        state.stable_next_uri_polls = 0;
        None
    };

    state.last_position_uri = position.track_uri.clone();
    state.last_position_ms = position.rel_time_ms;
    state.last_position_duration_ms = position.track_duration_ms;
    transitioned
}

fn start_reporter(
    sender: mpsc::Sender<Value>,
    device_id: String,
    playback_epoch: u64,
    url: String,
    _sample_rate_hz: u32,
    service_type: String,
    poll_state: Arc<Mutex<PollState>>,
    slot: &mut Option<Arc<AtomicBool>>,
) -> Arc<ReporterEpochState> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let reporter_epoch = Arc::new(ReporterEpochState::new(playback_epoch));
    let thread_epoch = Arc::clone(&reporter_epoch);
    std::thread::spawn(move || {
        let mut observation = ReporterObservation::default();
        let mut observed_generation = thread_epoch.generation.load(Ordering::SeqCst);
        while !flag.load(Ordering::Acquire) {
            let generation_before = thread_epoch.generation.load(Ordering::SeqCst);
            if generation_before != observed_generation {
                observed_generation = generation_before;
                observation = ReporterObservation::default();
                if let Ok(mut state) = poll_state.lock() {
                    state.stable_next_uri = None;
                    state.stable_next_uri_polls = 0;
                    state.last_position_uri = None;
                    state.last_position_ms = None;
                    state.last_position_duration_ms = None;
                }
            }
            let transport_state = soap::get_transport_state_with_service(&url, &service_type)
                .ok()
                .flatten();
            let position = soap::get_position_info_with_service(&url, &service_type)
                .ok()
                .unwrap_or_default();
            let generation_after = thread_epoch.generation.load(Ordering::SeqCst);
            if generation_after != generation_before {
                observed_generation = generation_after;
                observation = ReporterObservation::default();
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }
            let current_epoch = thread_epoch.epoch.load(Ordering::SeqCst);
            let (transitioned, active_uri_matches, failed_epoch) = {
                let mut state = poll_state.lock().unwrap();
                let failed_epoch = state.failed_epoch;
                let transitioned = if failed_epoch == Some(current_epoch) {
                    None
                } else {
                    observe_gapless_transition(&mut state, transport_state.as_deref(), &position)
                };
                let active_uri_matches = position.track_uri.as_deref() == state.active_url.as_deref();
                (transitioned, active_uri_matches, failed_epoch)
            };
            if let Some((uri, _)) = transitioned.as_ref() {
                if thread_epoch.generation.load(Ordering::SeqCst) == generation_before {
                    let _ = sender.send(json!({"jsonrpc":"2.0","method":"output.gapless_transitioned","params":{"device_id":device_id,"playback_epoch":current_epoch,"source_url":uri}}));
                }
            }
            let ended = observation.observe(
                transport_state.as_deref(),
                active_uri_matches,
                failed_epoch == Some(current_epoch),
            );
            if transport_state.as_deref() == Some("PLAYING") && active_uri_matches {
                if transitioned.is_none()
                    && let Some(position_ms) = position.rel_time_ms
                {
                    let sample_rate_hz = poll_state.lock().unwrap().sample_rate_hz;
                    let frames = position_ms.saturating_mul(u64::from(sample_rate_hz)) / 1000;
                    if sender
                        .send(ipc::clock_feedback_notification(
                            frames,
                            ipc::now_monotonic_ns(),
                            0.0,
                        ))
                        .is_err()
                    {
                        break;
                    }
                }
            } else if ended && !flag.load(Ordering::Acquire) {
                if thread_epoch.generation.load(Ordering::SeqCst) == generation_before {
                    let _ = sender.send(ipc::track_ended_notification(&device_id, current_epoch));
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    });
    *slot = Some(stop);
    reporter_epoch
}

fn transport_result<F>(
    devices: &HashMap<String, ssdp::Device>,
    active_device_id: Option<&str>,
    params: &Value,
    action: F,
) -> Value
where
    F: FnOnce(&ssdp::Device) -> io::Result<String>,
{
    let result = params
        .get("device_id")
        .and_then(Value::as_str)
        .or(active_device_id)
        .and_then(|id| devices.get(id))
        .filter(|device| !device.avtransport.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no active AVTransport device"))
        .and_then(action);
    match result {
        Ok(_) => json!({"accepted": true}),
        Err(error) => json!({"accepted": false, "error": error.to_string()}),
    }
}

fn main() {
    if std::env::args().any(|arg| arg == "--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if std::env::args().any(|arg| arg == "--self-check") {
        println!("dlna-renderer ok");
        return;
    }
    if let Err(err) = run() {
        eprintln!("soraaudio-dlna-renderer exited: {err}");
    }
}

fn run() -> io::Result<()> {
    let (mut channel, writer) = connect_control_channel()?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || write_loop(writer, receiver));
    let token = std::env::var("SORA_SESSION_TOKEN").unwrap_or_default();
    sender
        .send(ipc::hello_message(&token))
        .map_err(|_| io::Error::other("IPC writer stopped"))?;

    let mut active_stream: Option<stream_server::StreamServer> = None;
    let mut active_device_id: Option<String> = None;
    let mut active_pipe_stop: Option<Arc<AtomicBool>> = None;
    let mut active_reporter_stop: Option<Arc<AtomicBool>> = None;
    let mut active_reporter_epoch: Option<Arc<ReporterEpochState>> = None;
    let mut devices: HashMap<String, ssdp::Device> = HashMap::new();
    let mut missed_scans: HashMap<String, u8> = HashMap::new();
    let poll_state = Arc::new(Mutex::new(PollState::default()));

    loop {
        let Some(message) = ipc::read_message(&mut channel)? else {
            break;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let id = message.get("id").cloned();

        if method == "host.ping" {
            if let Some(id) = id {
                sender
                    .send(json_rpc_result(id, json!({ "method": "plugin.pong" })))
                    .map_err(|_| io::Error::other("IPC writer stopped"))?;
            }
            continue;
        }
        if method.is_empty() || method == "$/cancelRequest" || method == "host.ready" {
            continue;
        }

        let Some(id) = id else { continue };
        let params = message.get("params").unwrap_or(&Value::Null);

        let result = match method {
            "output.enumerate_devices" => {
                let found = ssdp::discover(Duration::from_secs(2));
                let retained = refresh_devices(
                    &mut devices,
                    &mut missed_scans,
                    found,
                    active_device_id.as_deref(),
                    |device| {
                        !device.location.is_empty()
                            && soap::probe_url(&device.location, Duration::from_secs(1))
                    },
                );
                enumerate_devices_payload(&retained)
            }
            "output.prepare_stream" => {
                {
                    let mut state = poll_state.lock().unwrap();
                    state.queued_next_url = None;
                    state.queued_next_sample_rate_hz = None;
                    state.stable_next_uri = None;
                    state.stable_next_uri_polls = 0;
                    state.last_position_uri = None;
                    state.last_position_ms = None;
                    state.last_position_duration_ms = None;
                    state.failed_epoch = None;
                }
                if let Some(previous_device_id) = active_device_id.as_deref() {
                    if let Some(previous_device) = devices.get(previous_device_id) {
                        let _ = soap::stop_with_service(
                            &previous_device.avtransport,
                            &previous_device.avtransport_service_type,
                        );
                    }
                }
                let requested_device_id = params
                    .get("device_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let device = requested_device_id
                    .as_deref()
                    .and_then(|id| devices.get(id))
                    .filter(|device| !device.avtransport.is_empty())
                    .cloned();
                if let Some(stop) = active_pipe_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                if let Some(stop) = active_reporter_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                active_reporter_epoch = None;
                if let Some(previous) = active_stream.take() {
                    previous.stop();
                }

                if let Some(source_url) = params
                    .get("source_url")
                    .and_then(Value::as_str)
                    .filter(|url| !url.is_empty())
                {
                    let title = params.get("title").and_then(Value::as_str).unwrap_or("");
                    let artist = params.get("artist").and_then(Value::as_str).unwrap_or("");
                    let album = params.get("album").and_then(Value::as_str).unwrap_or("");
                    let duration_ms = params.get("duration_ms").and_then(Value::as_u64);
                    let playback_epoch = params
                        .get("playback_epoch")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let requested_mime_type = params
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .unwrap_or("audio/flac");
                    let sample_rate_hz = params
                        .get("sample_rate_hz")
                        .and_then(Value::as_u64)
                        .filter(|rate| *rate > 0)
                        .unwrap_or(44_100) as u32;
                    let file_size_bytes = params.get("file_size_bytes").and_then(Value::as_u64);
                    if let Some(device) = device {
                        let supported = if device.sink_mime_types.is_empty()
                            && !device.connection_manager.is_empty()
                        {
                            soap::get_protocol_info(
                                &device.connection_manager,
                                &device.connection_manager_service_type,
                            )
                            .map(|sinks| soap::extract_sink_mime_types(&sinks))
                            .unwrap_or_default()
                        } else {
                            device.sink_mime_types.clone()
                        };
                        let mime_type = soap::negotiate_mime_type(requested_mime_type, &supported);
                        let operation = soap::set_av_transport_uri_full(
                            &device.avtransport,
                            &device.avtransport_service_type,
                            source_url,
                            title,
                            artist,
                            album,
                            &mime_type,
                            file_size_bytes,
                            duration_ms,
                        )
                        .and_then(|_| {
                            std::thread::sleep(Duration::from_millis(200));
                            soap::play_with_service(
                                &device.avtransport,
                                &device.avtransport_service_type,
                            )
                        });
                        match operation {
                            Ok(_) => {
                                {
                                    let mut state = poll_state.lock().unwrap();
                                    state.active_url = Some(source_url.to_owned());
                                    state.sample_rate_hz = sample_rate_hz;
                                }
                                active_reporter_epoch = Some(start_reporter(
                                    sender.clone(),
                                    device.udn.clone(),
                                    playback_epoch,
                                    device.avtransport.clone(),
                                    sample_rate_hz,
                                    device.avtransport_service_type.clone(),
                                    Arc::clone(&poll_state),
                                    &mut active_reporter_stop,
                                ));
                                active_device_id = requested_device_id;
                                json!({ "accepted": true, "stream_url": source_url, "mode": "direct_url" })
                            }
                            Err(error) => json!({ "accepted": false, "error": error.to_string() }),
                        }
                    } else {
                        json!({ "accepted": false, "error": "no active AVTransport device" })
                    }
                } else {
                    let spec = stream_server::AudioSpec {
                        sample_rate_hz: params
                            .get("sample_rate_hz")
                            .and_then(Value::as_u64)
                            .unwrap_or(44_100) as u32,
                        channels: params.get("channels").and_then(Value::as_u64).unwrap_or(2)
                            as u16,
                        bits_per_sample: params
                            .get("bits_per_sample")
                            .and_then(Value::as_u64)
                            .unwrap_or(16) as u16,
                        floating_point: params
                            .get("floating_point")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    };
                    let title = params
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let artist = params
                        .get("artist")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let album = params
                        .get("album")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let duration_ms = params.get("duration_ms").and_then(Value::as_u64);
                    let file_size_bytes = params.get("file_size_bytes").and_then(Value::as_u64);
                    let playback_epoch = params
                        .get("playback_epoch")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let disconnect_state = Arc::clone(&poll_state);
                    let disconnect_sender = sender.clone();
                    let disconnect_device_id = device.as_ref().map(|device| device.udn.clone());
                    let server = stream_server::StreamServer::start_with_disconnect(
                        spec,
                        move |disconnected_epoch| {
                            let is_new_disconnect = if let Ok(mut state) = disconnect_state.lock() {
                                if state.failed_epoch == Some(disconnected_epoch) {
                                    false
                                } else {
                                    state.failed_epoch = Some(disconnected_epoch);
                                    true
                                }
                            } else {
                                false
                            };
                            if is_new_disconnect {
                                let _ = disconnect_sender.send(ipc::output_error_notification(
                                    disconnect_device_id.as_deref(),
                                    disconnected_epoch,
                                    "DLNA HTTP stream client disconnected before natural stream completion",
                                ));
                            }
                        },
                    )?;
                    server.set_epoch(playback_epoch);
                    let stop_flag = Arc::new(AtomicBool::new(false));
                    if let Some(pipe_path) = params
                        .get("pipe_endpoint")
                        .and_then(Value::as_str)
                        .and_then(|value| value.strip_prefix("unix://"))
                    {
                        #[cfg(unix)]
                        {
                            let mut pipe = std::os::unix::net::UnixStream::connect(pipe_path)?;
                            let session = server.clone();
                            let flag = Arc::clone(&stop_flag);
                            std::thread::spawn(move || {
                                while !flag.load(Ordering::Relaxed) {
                                    match ipc::read_frame(&mut pipe) {
                                        Ok(Some((header, payload))) => {
                                            session.set_epoch(header.playback_epoch);
                                            if header.flags & ipc::PIPE_FLAG_DRAIN != 0 {
                                                session.finish_epoch(header.playback_epoch);
                                            } else if !session.push(header.playback_epoch, &payload)
                                            {
                                                break;
                                            }
                                        }
                                        Ok(None) | Err(_) => break,
                                    }
                                }
                            });
                        }
                    }
                    let url = server.url().to_owned();
                    if let Some(device) = device.as_ref() {
                        if let Err(error) = soap::set_av_transport_uri_full(
                            &device.avtransport,
                            &device.avtransport_service_type,
                            &url,
                            &title,
                            &artist,
                            &album,
                            "audio/wav",
                            file_size_bytes,
                            duration_ms,
                        )
                        .and_then(|_| {
                            soap::play_with_service(
                                &device.avtransport,
                                &device.avtransport_service_type,
                            )
                        }) {
                            server.stop();
                            json!({"accepted": false, "error": error.to_string()})
                        } else {
                            {
                                let mut state = poll_state.lock().unwrap();
                                state.active_url = Some(url.clone());
                                state.sample_rate_hz = spec.sample_rate_hz;
                            }
                            active_reporter_epoch = Some(start_reporter(
                                sender.clone(),
                                device.udn.clone(),
                                playback_epoch,
                                device.avtransport.clone(),
                                spec.sample_rate_hz,
                                device.avtransport_service_type.clone(),
                                Arc::clone(&poll_state),
                                &mut active_reporter_stop,
                            ));
                            active_stream = Some(server);
                            active_pipe_stop = Some(stop_flag);
                            active_device_id = params
                                .get("device_id")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            json!({ "accepted": true, "stream_url": url })
                        }
                    } else {
                        active_stream = Some(server);
                        active_pipe_stop = Some(stop_flag);
                        active_device_id = params
                            .get("device_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        json!({ "accepted": true, "stream_url": url })
                    }
                }
            }
            "output.set_volume" => {
                // SoraAudio FixedFullScale invariant: never apply software attenuation.
                json!({ "volume": 1.0, "fixed_full_scale": true })
            }
            "output.set_next_uri" => {
                let requested = params
                    .get("device_id")
                    .and_then(Value::as_str)
                    .or(active_device_id.as_deref());
                let device = requested.and_then(|id| devices.get(id));
                let source_url = params
                    .get("source_url")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(device) = device.filter(|device| !device.avtransport.is_empty()) {
                    let metadata = if source_url.is_empty() {
                        String::new()
                    } else {
                        let mime = params
                            .get("mime_type")
                            .and_then(Value::as_str)
                            .filter(|m| !m.is_empty())
                            .unwrap_or("audio/flac");
                        let supported = if device.sink_mime_types.is_empty()
                            && !device.connection_manager.is_empty()
                        {
                            soap::get_protocol_info(
                                &device.connection_manager,
                                &device.connection_manager_service_type,
                            )
                            .map(|sinks| soap::extract_sink_mime_types(&sinks))
                            .unwrap_or_default()
                        } else {
                            device.sink_mime_types.clone()
                        };
                        let mime = soap::negotiate_mime_type(mime, &supported);
                        soap::didl_lite_full(
                            params.get("title").and_then(Value::as_str).unwrap_or(""),
                            params.get("artist").and_then(Value::as_str).unwrap_or(""),
                            params.get("album").and_then(Value::as_str).unwrap_or(""),
                            source_url,
                            &mime,
                            params.get("file_size_bytes").and_then(Value::as_u64),
                            params.get("duration_ms").and_then(Value::as_u64),
                        )
                    };
                    match soap::set_next_av_transport_uri(
                        &device.avtransport,
                        &device.avtransport_service_type,
                        source_url,
                        &metadata,
                    ) {
                        Ok(_) => {
                            let mut state = poll_state.lock().unwrap();
                            state.queued_next_url =
                                (!source_url.is_empty()).then(|| source_url.to_owned());
                            state.stable_next_uri = None;
                            state.stable_next_uri_polls = 0;
                            state.queued_next_sample_rate_hz = params
                                .get("sample_rate_hz")
                                .and_then(Value::as_u64)
                                .map(|v| v as u32);
                            json!({"ok":true,"supported":true})
                        }
                        Err(error) => {
                            let mut state = poll_state.lock().unwrap();
                            state.queued_next_url = None;
                            state.stable_next_uri = None;
                            state.stable_next_uri_polls = 0;
                            state.queued_next_sample_rate_hz = None;
                            json!({"ok":true,"supported":false,"reason":error.to_string()})
                        }
                    }
                } else {
                    json!({"ok":true,"supported":false,"reason":"no active AVTransport device"})
                }
            }
            "output.flush" => {
                if let Some(epoch) = params.get("epoch").and_then(Value::as_u64) {
                    if let Some(server) = active_stream.as_ref() {
                        server.finish_epoch(epoch);
                    }
                }
                json!({ "flushed": true })
            }
            "output.pause" => {
                transport_result(&devices, active_device_id.as_deref(), params, |device| {
                    soap::pause_with_service(&device.avtransport, &device.avtransport_service_type)
                })
            }
            "output.resume" | "output.play" => {
                transport_result(&devices, active_device_id.as_deref(), params, |device| {
                    soap::play_with_service(&device.avtransport, &device.avtransport_service_type)
                })
            }
            "output.seek" => {
                let target = params
                    .get("position_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let result = transport_result(&devices, active_device_id.as_deref(), params, |device| {
                    soap::seek_with_service(
                        &device.avtransport,
                        &device.avtransport_service_type,
                        target,
                    )
                });
                if result.get("accepted").and_then(Value::as_bool) == Some(true)
                    && let Some(epoch) = params.get("playback_epoch").and_then(Value::as_u64)
                    && let Some(reporter_epoch) = active_reporter_epoch.as_ref()
                {
                    reporter_epoch.update(epoch);
                }
                result
            }
            "output.stop" => {
                {
                    let mut state = poll_state.lock().unwrap();
                    state.queued_next_url = None;
                    state.queued_next_sample_rate_hz = None;
                }
                let device_id = params
                    .get("device_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| active_device_id.take());
                if let Some(device_id) = device_id {
                    if let Some(device) = devices.get(&device_id) {
                        let _ = soap::stop_with_service(
                            &device.avtransport,
                            &device.avtransport_service_type,
                        );
                    }
                }
                if let Some(stop) = active_reporter_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                active_reporter_epoch = None;
                if let Some(stop) = active_pipe_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                if let Some(server) = active_stream.take() {
                    server.stop();
                }
                active_device_id = None;
                json!({ "stopped": true })
            }
            _ => json!({ "accepted": true }),
        };

        sender
            .send(json_rpc_result(id, result))
            .map_err(|_| io::Error::other("IPC writer stopped"))?;
    }

    if let Some(stop) = active_pipe_stop.take() {
        stop.store(true, Ordering::SeqCst);
    }
    if let Some(server) = active_stream.take() {
        server.stop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_devices_matches_sora_core_schema() {
        let devices = vec![ssdp::Device {
            udn: "uuid:renderer-1".into(),
            friendly_name: "Salon DAC".into(),
            manufacturer: "Acme".into(),
            model: "DMR-1".into(),
            ..Default::default()
        }];
        let payload = enumerate_devices_payload(&devices);
        assert_eq!(payload["devices"][0]["device_id"], "uuid:renderer-1");
        assert_eq!(payload["devices"][0]["display_name"], "Salon DAC");
    }

    #[test]
    fn refresh_evicts_inactive_device_when_probe_fails() {
        let device = |udn: &str| ssdp::Device {
            udn: udn.into(),
            avtransport: "http://renderer/av".into(),
            ..Default::default()
        };
        let mut devices = HashMap::new();
        let mut missed = HashMap::new();
        refresh_devices(
            &mut devices,
            &mut missed,
            vec![device("stale")],
            None,
            |_| true,
        );
        let retained = refresh_devices(&mut devices, &mut missed, Vec::new(), None, |_| false);
        assert!(retained.is_empty());
        assert!(!devices.contains_key("stale"));
    }

    #[test]
    fn refresh_resets_misses_when_probe_succeeds() {
        let device = ssdp::Device {
            udn: "online".into(),
            ..Default::default()
        };
        let mut devices = HashMap::from([("online".into(), device)]);
        let mut missed = HashMap::from([("online".into(), 2)]);
        let retained = refresh_devices(&mut devices, &mut missed, Vec::new(), None, |_| true);
        assert_eq!(retained.len(), 1);
        assert_eq!(missed.get("online"), Some(&0));
    }

    #[test]
    fn refresh_gives_active_device_one_failed_probe_grace_cycle() {
        let device = ssdp::Device {
            udn: "active".into(),
            ..Default::default()
        };
        let mut devices = HashMap::from([("active".into(), device)]);
        let mut missed = HashMap::from([("active".into(), 0)]);
        assert_eq!(
            refresh_devices(
                &mut devices,
                &mut missed,
                Vec::new(),
                Some("active"),
                |_| false
            )
            .len(),
            1
        );
        assert_eq!(missed.get("active"), Some(&1));
        assert!(
            refresh_devices(
                &mut devices,
                &mut missed,
                Vec::new(),
                Some("active"),
                |_| false
            )
            .is_empty()
        );
        assert!(!devices.contains_key("active"));
    }

    #[test]
    fn detects_gapless_track_uri_match() {
        assert!(gapless_uri_matches(
            Some("http://x/next"),
            Some("http://x/next")
        ));
        assert!(!gapless_uri_matches(
            Some("http://x/current"),
            Some("http://x/next")
        ));
        assert!(!gapless_uri_matches(None, Some("http://x/next")));
    }

    #[test]
    fn seek_epoch_reset_requires_playing_again_before_track_end() {
        let epoch = ReporterEpochState::new(12);
        let mut observation = ReporterObservation::default();
        assert!(!observation.observe(Some("PLAYING"), true, false));
        assert!(!observation.observe(Some("STOPPED"), true, false));

        epoch.update(13);
        assert_eq!(epoch.epoch.load(Ordering::Acquire), 13);
        observation = ReporterObservation::default();
        assert!(!observation.observe(Some("STOPPED"), true, false));
        assert!(!observation.observe(Some("NO_MEDIA_PRESENT"), true, false));
        assert!(!observation.observe(Some("PLAYING"), true, false));
        assert!(!observation.observe(Some("STOPPED"), true, false));
        assert!(observation.observe(Some("STOPPED"), true, false));
    }

    #[test]
    fn gapless_handoff_requires_playing_stable_uri_and_position_reset() {
        let mut state = PollState {
            active_url: Some("http://x/current".into()),
            queued_next_url: Some("http://x/next".into()),
            queued_next_sample_rate_hz: Some(48_000),
            sample_rate_hz: 44_100,
            ..PollState::default()
        };
        let current_end = soap::PositionInfo {
            rel_time_ms: Some(58_000),
            track_duration_ms: Some(60_000),
            track_uri: Some("http://x/current".into()),
        };
        assert!(observe_gapless_transition(&mut state, Some("PLAYING"), &current_end).is_none());

        let next_prebuffer = soap::PositionInfo {
            rel_time_ms: Some(58_500),
            track_duration_ms: Some(180_000),
            track_uri: Some("http://x/next".into()),
        };
        assert!(observe_gapless_transition(&mut state, Some("STOPPED"), &next_prebuffer).is_none());
        assert!(observe_gapless_transition(&mut state, Some("PLAYING"), &next_prebuffer).is_none());
        assert!(state.queued_next_url.is_some());

        assert!(observe_gapless_transition(&mut state, Some("PLAYING"), &next_prebuffer).is_none());
        let reset_position = soap::PositionInfo {
            rel_time_ms: Some(1_200),
            ..next_prebuffer
        };
        let handoff = observe_gapless_transition(&mut state, Some("PLAYING"), &reset_position);
        assert_eq!(handoff, Some(("http://x/next".into(), 48_000)));
        assert_eq!(state.active_url.as_deref(), Some("http://x/next"));
        assert!(state.queued_next_url.is_none());
    }
}
