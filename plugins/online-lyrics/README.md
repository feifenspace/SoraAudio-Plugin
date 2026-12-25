# Online Lyrics 插件二次开发指南

此插件以独立 Rust 进程提供在线歌词检索，声明 `lyrics:provide` 与 `network:outbound`。源码入口为 `src/main.rs`（RPC、配置、聚合）、`src/ipc.rs`（IPC framing）、`src/providers/`（来源适配器）、`src/parser.rs`（格式解析）、`src/types.rs`（统一模型）、`src/matcher.rs`（候选匹配）和 `src/cache.rs`（本地缓存）。

## 能力与 RPC

Core 通过 JSON-RPC 2.0 调用三个方法：

- `lyrics.search`：对歌曲元数据执行聚合检索并返回最合适的歌词结果。请求/响应结构定义在 `types.rs` 与 IPC handler；包括标题、艺人、专辑、时长等匹配信息，结果可含多语言行与来源信息。
- `lyrics.search_candidates`：按来源/关键词列出人工可选候选，返回 `items`，每项提供来源标识、远端候选 ID、展示元数据及匹配上下文。
- `lyrics.fetch_candidate`：按候选的 `platform` 与 `id` 获取指定歌词，返回 `item`（不存在时为 null）。

实现中参数先反序列化为 `LyricsSearchRequest`、`CandidatesSearchRequest`、`FetchCandidateRequest`，非法参数不能导致进程崩溃。IPC 仍使用 `Content-Length` 帧；保持请求 JSON-RPC `id`，错误要可诊断并且避免把远端响应中的秘密内容写入日志。

## 统一歌词模型与格式

来源格式是传输格式，插件应尽量转成 Core API 的统一歌词结构。行以毫秒时间戳排序，基础内容由 `start_ms`、`end_ms`、`text` 等字段表示。可选 `translation` 与 `romanization` 保存翻译和罗马音；不要把可分离字段提前拼进主文本，除非启用 inline translation 配置。`words` 可保存逐字时间数组，每个 word 含 `start_ms`、`end_ms`、`text`。`background`/背景行表示和声或背景人声，需保留其自身时间和逐字数据；对唱/说话人字段应保留来源角色标识，不能简单并进主唱行。

当前解析器覆盖常见 LRC（行级 `[mm:ss.xx]` 时间，可有 offset/多时间标签）、YRC（逐字起始与时长）、QRC（XML/属性编码及字级计时）、KRC（歌词包解码后的行/字时间与背景行）以及 TTML（XML 时间、嵌套 span、翻译/说话人/背景信息）。不要假设所有来源字段齐全；空翻译、空字数组或无结束时间应映射为 `None`/合理默认，而非伪造时间。解析后检查 UTF-8、时间非负、行顺序和最大内容大小。

## 配置与热重载

Core 按 `manifest.toml` 的 `[[settings_schema]]` 生成配置 UI，经 `PUT /api/v1/plugins/{id}/config` 保存，再通过 IPC 的 `plugin.configure` 交给进程。当前配置包括来源偏好、是否优先逐字歌词、是否启用缓存，以及 inline translation / 请求 timeout 等实现参数。新增字段时同步 schema、配置解析默认值和测试；未知值回落到安全默认值，timeout 设置上下限。插件需要在 configure 通知后更新内存配置，不要求重启。

## 新增歌词源（provider 模块）

以现有 `src/providers/` 为模板：新建 `provider_x.rs`，实现候选搜索与按候选 ID 获取歌词，使用统一 HTTP client/timeout，检查状态码、响应尺寸和 JSON/XML 字段；在 `providers/mod.rs` 注册来源 dispatch。来源唯一键用内部稳定标识，展示名称和隐私说明放在公开元数据/文档，不让 Core 按来源名写死 UI 分支。`search_candidates` 应返回可供用户核对的标题/艺人/时长；`fetch_candidate` 只取被选中的候选。加本地 fixture 测试覆盖空响应、畸形 JSON、编码异常、无歌词及逐字格式解析。新增网络目的地要更新 `data_sources`、`privacy_summary` 与权限说明。

## 跨平台构建与打包

网络 TLS 使用 Rustls 路径，避免引入 OpenSSL 系统依赖。新增 crate 前先检查许可证、传递依赖和目标平台支持；不要把 token 或 TLS 私钥打入发布物。Rust 工具链需支持各目标平台，依赖锁文件 `Cargo.lock` 应随源码提交。

```sh
cargo test --manifest-path plugins/online-lyrics/Cargo.toml
cargo build --release --manifest-path plugins/online-lyrics/Cargo.toml
./scripts/package-plugin.sh online-lyrics
```

打包会构建与当前 Linux 架构对应的 release executable，生成 `.tar.gz` 与 `.sha256`。按目标系统分别构建；在 Settings → Plugins → Install / Upgrade 上传归档，并验证启用后的 search、候选搜索、人工 fetch、配置变更与缓存行为。签名流程和通用 manifest 约定见仓库总 README。
