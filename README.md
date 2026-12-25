# SoraAudio-Plugin

Community plugins for SoraAudio. Plugins run out of process through the documented Plugin API v1 boundary; they must not depend on SoraAudio private crates such as `sora-core`, `control-server`, or `plugin-host`.

## Repository structure

- `plugins/<plugin-name>/` contains a plugin's source, `Cargo.toml` (for Rust plugins), and `manifest.toml`.
- `scripts/package-plugin.sh` builds a Rust plugin and creates a SoraAudio upload archive.
- `dist/` receives generated archives and checksum files. It is ignored by Git.
- `LICENSE-MIT` and `LICENSE-APACHE` contain the repository's dual license.

Current plugins: `plugins/dlna-renderer` (ID `org.soraaudio.dlna-renderer`), which bridges SoraAudio playback to UPnP/DLNA MediaRenderer devices, and `plugins/online-lyrics` (ID `org.soraaudio.online-lyrics`), a standalone multi-source online lyrics provider.

## Build and package

Install Rust/Cargo, then run from the repository root. The script uses Python 3.11+ `tomllib` when available and includes a simple fallback parser:

```sh
./scripts/package-plugin.sh             # defaults to dlna-renderer
./scripts/package-plugin.sh dlna-renderer
./scripts/package-plugin.sh online-lyrics
```

The script reads `plugin.id`, `plugin.version`, and `runtime.entrypoint` from the plugin's `manifest.toml`, runs `cargo build --release`, and puts the manifest and executable in a clean top-level `<plugin-id>/` folder. The output is `dist/<plugin-id>-<version>-linux-<arch>.tar.gz` with a neighboring `.sha256` file. The script prints the archive size, digest, and upload location. Build on the target Linux architecture, since the archive contains a native executable.

To install, open the SoraAudio Web UI and go to **Settings -> Plugins -> Install / Upgrade**. Upload the generated `.tar.gz` archive and follow the UI prompts to install or upgrade the plugin. Keep the `.sha256` file for integrity checks when distributing the archive separately.

## Author a community plugin

1. Create `plugins/<plugin-name>/` with source code, build configuration, and a `manifest.toml`. The manifest should include `schema_version`, a `plugin` object with a stable reverse-DNS `id`, `name`, semantic `version`, `api_version`, description, authors, and license, plus a `runtime` object with `kind` and `entrypoint`. For a Rust executable, the entrypoint must exactly match the Cargo binary target name. Add the plugin's roles and requested capabilities in `provides` and `permissions`.
2. Implement the Plugin API v1 contract. External IPC plugins are launched as separate processes; the host supplies `SORA_IPC_ENDPOINT` and `SORA_SESSION_TOKEN`. Control messages use JSON-RPC 2.0 framed as `Content-Length: N\r\n\r\n` followed by exactly N UTF-8 JSON bytes. Begin with `plugin.hello` and the session token, then implement only the methods and notifications for the role you declare. Audio stream data uses the API's separate Channel B pipe framing; consult the API specification for its binary frame fields and method schemas.
3. Keep the plugin independent of SoraAudio private implementation crates, request only the permissions it needs, document network and data handling, and include license notices for dependencies and bundled code. Follow the applicable licenses and use clean-room development: rely on public API documentation and independently written code, and do not copy proprietary SoraAudio implementation code or assets.
4. Build and package it with `./scripts/package-plugin.sh <plugin-name>`, then install the resulting archive through the Web UI as above.

The DLNA plugin's IPC framing implementation is in [`plugins/dlna-renderer/src/ipc.rs`](plugins/dlna-renderer/src/ipc.rs). The Plugin API v1 specification and DLNA boundary notes are maintained in the SoraAudio core repository at `docs/architecture/dlna-renderer-plugin-spec.md`.

## License

The repository is dual-licensed under MIT OR Apache-2.0 (see [LICENSE-MIT](./LICENSE-MIT) and [LICENSE-APACHE](./LICENSE-APACHE)), unless a plugin directory states a different license in its manifest.

## Plugin configuration schema (`settings_schema`)

Plugins declare user-facing configuration fields in `manifest.toml` with repeated `[[settings_schema]]` tables. Core renders these fields in the plugin's configuration panel, persists the resulting JSON object through `PUT /api/v1/plugins/{id}/config`, and sends the current object to the plugin over IPC. Omitting `settings_schema` is valid and keeps the legacy JSON editor available.

Each field requires `key`, `label`, and `kind`. Supported kinds are `select`, `boolean`, `number`, and `string`. Optional properties are `description`, `default`, `options`, `min`, `max`, and `step`. A select field should declare `options` as repeated `[[settings_schema.options]]` entries with a string `value` and display `label`. Keep keys stable across releases so existing saved configuration remains usable.

Example:

```toml
[[settings_schema]]
key = "quality"
label = "Preferred quality"
kind = "select"
default = "balanced"
[[settings_schema.options]]
value = "balanced"
label = "Balanced"
[[settings_schema.options]]
value = "best"
label = "Best available"

[[settings_schema]]
key = "enabled"
label = "Enable feature"
kind = "boolean"
default = true
```

The plugin must validate incoming values and apply its documented defaults when keys are absent. It must also accept updated configuration after a Core-triggered runtime reload.
