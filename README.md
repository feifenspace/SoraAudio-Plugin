# SoraAudio-Plugin

Official open-source community plugin repository for **SoraAudio**.

Plugins in this repository are **standalone, out-of-process (`external_ipc`)** or static packages that communicate with SoraAudio strictly through its documented **Plugin API v1** boundaries — zero dependencies on SoraAudio private internal crates (`sora-core`, `control-server`, `plugin-host`).

## Plugins

| Plugin | ID | Role | Description |
| --- | --- | --- | --- |
| `plugins/dlna-renderer` | `org.soraaudio.dlna-renderer` | `protocol_output_bridge` | Cast SoraAudio playback to LAN UPnP/DLNA MediaRenderer (DMR) speakers and streamers. |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [LICENSE-MIT](./LICENSE-MIT) and [LICENSE-APACHE](./LICENSE-APACHE)), unless a specific plugin directory states otherwise in its `manifest.toml`.

## Architecture & Contract

See the SoraAudio Plugin API v1 specification and DMR boundary notes in the core repository (`docs/architecture/dlna-renderer-plugin-spec.md`).
