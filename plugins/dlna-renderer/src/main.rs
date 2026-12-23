mod ipc;
mod soap;
mod ssdp;
mod stream_server;

use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

trait ReadWrite: Read + Write + Send {}
impl<T: Read + Write + Send> ReadWrite for T {}

struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

fn connect_control_channel() -> io::Result<Box<dyn ReadWrite>> {
    let endpoint = std::env::var("SORA_IPC_ENDPOINT").unwrap_or_else(|_| "stdio".into());
    #[cfg(unix)]
    if let Some(path) = endpoint.strip_prefix("unix://") {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        return Ok(Box::new(stream));
    }
    if endpoint == "stdio" {
        return Ok(Box::new(Stdio));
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
                "capabilities": ["audio/wav"],
            })
        })
        .collect::<Vec<_>>();
    json!({ "devices": mapped })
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
    let mut channel = connect_control_channel()?;
    let token = std::env::var("SORA_SESSION_TOKEN").unwrap_or_default();
    ipc::write_message(&mut channel, &ipc::hello_message(&token))?;

    let mut active_stream: Option<stream_server::StreamServer> = None;
    let mut active_pipe_stop: Option<Arc<AtomicBool>> = None;

    loop {
        let Some(message) = ipc::read_message(&mut channel)? else {
            break;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let id = message.get("id").cloned();

        if method == "host.ping" {
            if let Some(id) = id {
                ipc::write_message(
                    &mut channel,
                    &json_rpc_result(id, json!({ "method": "plugin.pong" })),
                )?;
            }
            continue;
        }
        if method == "$/cancelRequest" || method == "host.ready" {
            continue;
        }

        let Some(id) = id else { continue };
        let params = message.get("params").unwrap_or(&Value::Null);

        let result = match method {
            "output.enumerate_devices" => {
                let devices = ssdp::discover(Duration::from_secs(2));
                enumerate_devices_payload(&devices)
            }
            "output.prepare_stream" => {
                if let Some(stop) = active_pipe_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                if let Some(previous) = active_stream.take() {
                    previous.stop();
                }

                let server = stream_server::StreamServer::start(stream_server::AudioSpec::default())?;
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
                                        } else {
                                            session.push(header.playback_epoch, &payload);
                                        }
                                    }
                                    Ok(None) | Err(_) => break,
                                }
                            }
                        });
                    }
                }
                let url = server.url().to_owned();
                active_stream = Some(server);
                active_pipe_stop = Some(stop_flag);
                json!({ "accepted": true, "stream_url": url })
            }
            "output.set_volume" => {
                // SoraAudio FixedFullScale invariant: never apply software attenuation.
                json!({ "volume": 1.0, "fixed_full_scale": true })
            }
            "output.flush" => {
                if let Some(epoch) = params.get("epoch").and_then(Value::as_u64) {
                    if let Some(server) = active_stream.as_ref() {
                        server.finish_epoch(epoch);
                    }
                }
                json!({ "flushed": true })
            }
            "output.stop" => {
                if let Some(stop) = active_pipe_stop.take() {
                    stop.store(true, Ordering::SeqCst);
                }
                if let Some(server) = active_stream.take() {
                    server.stop();
                }
                json!({ "stopped": true })
            }
            _ => json!({ "accepted": true }),
        };

        ipc::write_message(&mut channel, &json_rpc_result(id, result))?;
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
}
