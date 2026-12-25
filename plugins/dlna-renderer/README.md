# DLNA Renderer 插件二次开发指南

本插件通过 SoraAudio Plugin API v1 把 LAN 中的 UPnP/DLNA MediaRenderer 注册成输出设备。实现是独立 Rust 进程，源代码按模块拆分为 `ssdp.rs`（发现）、`soap.rs`（设备控制与描述）、`stream_server.rs`（设备拉取音频）、`ipc.rs`（Core 契约）和 `main.rs`（生命周期与协调）。插件不进入 Core 音频线程，也不修改本机输出的实时路径。

## 组件与数据流

1. Host 启动进程并通过环境变量提供 IPC endpoint、session token。插件发送 `plugin.hello`，声明 `org.soraaudio.dlna-renderer`、API 版本及 `protocol_output_bridge` 能力。
2. SSDP 在 LAN 发现 MediaRenderer/AVTransport/ConnectionManager，读取设备描述并调用 `GetProtocolInfo`。设备能力与地址用于生成输出设备列表。
3. Core 把选中的播放内容与格式交给插件。插件选择 renderer 能接受的表示形式，在自身 HTTP server 暴露短时资源 URL，再以 SOAP `SetAVTransportURI` / `Play` 等动作让设备拉取。
4. 原生设备支持且来源格式兼容时，尽量直接提供原始媒体；需要播放器可访问的 WAV 表示或设备协议不接受源封装时，走 Virtual WAV 路径。虚拟 WAV 是传输封装，不应把音频送入 Core 本地 DSP，也不能宣称转换后仍是原始容器 bit-perfect。
5. 定期读取设备位置/播放状态并上报 `output.clock_feedback`，Core 据此更新远端播放时钟估计和队列状态。时钟反馈是设备报告的观测值，不等于独占本机输出时钟。

```text
SSDP -> device description / GetProtocolInfo -> Core output discovery
Core playback command -> plugin IPC -> HTTP resource URL -> renderer HTTP GET
renderer SOAP state/position -> plugin -> output.clock_feedback -> Core timeline
```

## IPC 契约

控制通道是 Content-Length framed JSON-RPC 2.0。实现入口见 `src/ipc.rs`，方法和参数应以 Core 仓库 `docs/architecture/dlna-renderer-plugin-spec.md` 及协议 schema 为准。插件处理 `host.ping`，以及 `output.enumerate_devices`、`output.prepare_stream`、`output.set_next_uri`、`output.set_volume`、`output.flush`、`output.pause`、`output.resume`/`output.play`、`output.seek`、`output.stop`。发现响应由设备 ID、名称、协议能力及可用音频格式组成；prepare 请求携带 `device_id`、`source_url`、曲目元数据、时长、`playback_epoch` 与格式信息。字段以 Core API schema 和代码当前实现为准，扩展时同步协议文档。未知方法返回 JSON-RPC method-not-found，而不是静默成功。

插件向 Core 发 `output.clock_feedback` 通知（`rendered_output_frames`、`host_monotonic_ns`、`protocol_latency_ms`）、`output.track_ended`（`device_id`、`playback_epoch`）和 `output.gapless_transitioned`（设备、epoch 与下一资源 URL）事件。播放响应应保留 Core 传入的稳定 device/track/stream 标识。I/O 超时、设备离线或 SOAP fault 应转成有界错误/状态通知，避免阻塞 IPC 读取循环。

## Bit-Perfect 与 CUE 切片

Bit-Perfect 取决于从源读取到目标 renderer 的实际路径。DLNA 支持源 MIME、编码、采样率和声道布局时，优先把源字节直接提供给设备，避免重采样、增益、软件音量或解码再编码。必须适配 HTTP Content-Type、DLNA `ProtocolInfo` 与资源 URL 元数据。WAV 虚拟资源适用于 renderer 不接受源协议但能正确消费 PCM/WAV 的场景；其可表达的位深、声道与采样率必须与源能力匹配，不能对不支持的格式进行隐式降级后仍标作 bit-perfect。

CUE 的曲目边界由 Core 播放计划提供。不要在 renderer 插件中按整张文件重新计算切片，也不要把片段 URI 缓存在不同曲目之间。每次 URI 更新要使用当前片段的起始偏移/时长并清理旧会话；时钟反馈应以当前 CUE track 的时间原点归一化，换轨后丢弃上一个片段的迟到位置反馈。

## 扩展 renderer 兼容性

新增设备适配尽量扩展通用能力匹配，不要仅以品牌字符串分支。重点检查：

- `ConnectionManager:GetProtocolInfo` 返回的 Sink 列表（协议、网络、MIME、附加参数）；匹配时忽略大小写但保留设备实际 MIME 参数。
- `SetAVTransportURI` 对 `CurrentURIMetaData`、编码 XML、`DLNA.ORG_OP`、`DLNA.ORG_CI` 和 `transferMode.dlna.org` 的要求。
- HTTP `HEAD`/Range、重定向、连接超时、IPv4/IPv6 可达性与设备对 chunked transfer 的兼容。
- `GetPositionInfo` 的单位/缺失值/非单调反馈，以及设备停止、暂停或重启时的生命周期。

例如 HQPlayer 或特定数播若声称接受 `audio/flac`，先用实际 `ProtocolInfo` 和局域网抓包确认它是否接受 SoraAudio 的 URL、Range 与 metadata；把可复用差异加入 MIME/feature capability 表或 SOAP 编码逻辑，并用模拟 SOAP 响应覆盖它。避免硬编码一个设备造成其他实现回归。

## 配置、调试与测试

配置通过 `manifest.toml` 的 `[[settings_schema]]` 暴露，进程从 `plugin.configure` 获取更新。保持配置键稳定；超时、发现间隔等参数需设置边界值，避免用户配置造成无限阻塞。调试时可先运行二进制的 health/check 模式，再在隔离 LAN 中观察 SSDP、HTTP GET 与 SOAP 请求；日志不要输出 token、可复用私有 URL 或不必要的设备隐私信息。

```sh
cargo test --manifest-path plugins/dlna-renderer/Cargo.toml
cargo build --release --manifest-path plugins/dlna-renderer/Cargo.toml
./scripts/package-plugin.sh dlna-renderer
```

新增解析器或设备行为时，优先为 SOAP XML、`ProtocolInfo`、资源请求头和状态转换补充本地模拟单测。手动验证应包含发现、播放、暂停/继续、停止、断网重连、换曲和 CUE 多片段切换。打包产物为平台相关二进制，需在目标架构构建并随 `.sha256` 发布；签名与 UI 安装流程见仓库总 README。
