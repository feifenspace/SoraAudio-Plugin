# SoraAudio DLNA Renderer

Standalone external IPC UPnP/DLNA MediaRenderer plugin. It uses SSDP for LAN discovery, SOAP for renderer control, and a local HTTP WAV endpoint for stream delivery. It has no SoraAudio internal crate dependencies.

## Build and check

```sh
cargo test
cargo build --release
```

The host launches `soraaudio-dlna-renderer`, supplies `SORA_IPC_ENDPOINT` and `SORA_SESSION_TOKEN`, and connects Channel B at the `pipe_endpoint` included in `output.prepare_stream`. `--version` and `--self-check` are available for packaging checks.

The renderer observes `FixedFullScale`; `output.set_volume` acknowledges full scale without attenuation.
