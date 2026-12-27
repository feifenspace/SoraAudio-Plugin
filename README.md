# SoraAudio Plugin 开发指南

本仓库包含可独立构建、安装和维护的社区插件。Core 与插件只通过公开的 Plugin API v1、JSON-RPC IPC 及声明式 manifest 协作；插件不得依赖 `sora-core`、`control-server`、`plugin-host` 等 Core 私有 crate。

## 插件总览

| 插件 | Plugin ID | 类型与能力 | 入口 |
| --- | --- | --- | --- |
| DLNA Renderer | `org.soraaudio.dlna-renderer` | `external_ipc`；UPnP/DLNA MediaRenderer 输出 | [开发说明](plugins/dlna-renderer/README.md) |
| Online Lyrics | `org.soraaudio.online-lyrics` | `external_ipc`；`lyrics:provide` | [开发说明](plugins/online-lyrics/README.md) |
| Liquid Glass Theme | `org.soraaudio.theme.liquid-glass` | `static_asset`；CSS-only `http_asset` | [开发说明](plugins/theme-liquid-glass/README.md) |

## Core 与插件边界、安全模型

Core 持有播放、设置界面、插件安装和 IPC 调度；插件仓库持有各插件实现与发布产物。协议、manifest 与 Core 的呈现逻辑保持通用：Core 不应按某个社区插件 ID 写分支。插件只声明其 `roles`、`permissions.capabilities` 和 `settings_schema`，Core 根据声明进行调度与渲染。

`external_ipc` 插件作为独立进程运行，使用 `SORA_IPC_ENDPOINT` 与 `SORA_SESSION_TOKEN`，JSON-RPC 消息以 `Content-Length: N\r\n\r\n` 加 N 字节 UTF-8 JSON 帧传输。只申请完成工作所需的能力。静态主题使用 `runtime.kind = "static_asset"`，无 `entrypoint`、无子进程；主题包仅允许 `manifest.toml`、`manifest.json` 和 CSS。Core 校验归档路径、拒绝链接和特殊文件、拒绝脚本/HTML/SVG 等内容，并只通过受控路由提供 CSS 与 manifest。主题 CSS 不具有脚本执行能力，也不应依赖跨站网络资源。

闭源商业发行版与此社区仓库的源码边界遵循各自实际许可证。只依赖公开 API 文档，独立编写实现；不要复制未公开 Core 源码、专有资源或第三方作品。记录依赖版本、许可证、来源和必要 NOTICE。

## `manifest.toml` 通用规范

Rust 插件至少包含 `schema_version = 1`、`[plugin]`（稳定反向域名 `id`、`name`、SemVer `version`、`api_version`、描述、作者和许可证）、`[runtime]`、`[provides]` 与 `[permissions]`。外部进程使用 `kind = "external_ipc"`，并提供匹配 Cargo binary target 的 `entrypoint`。静态 CSS 包使用 `kind = "static_asset"`，省略 `entrypoint`，且声明 `roles = ["http_asset"]`。保持 Plugin ID 稳定，升级时递增版本。

权限写在 `permissions.capabilities`，角色写在 `provides.roles`。不要把可选依赖、网络访问或数据用途藏在代码里；在 `privacy_summary`、`data_sources` 和 README 中说明实际行为。Core 支持 `select`、`boolean`、`number`、`string` 设置字段。

### `[[settings_schema]]`

每项设置含稳定 `key`、展示 `label` 和 `kind`，可加 `description`、`default`、`min`、`max`、`step`。`select` 使用重复的 `[[settings_schema.options]]` 表，字段为字符串 `value` 和 `label`。示例：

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

Core 将配置保存到 `PUT /api/v1/plugins/{id}/config`，并在 IPC `plugin.configure` 中传给进程。插件仍须验证输入、为缺少字段提供合理默认值，并支持重载后的配置。

### 多语言文案

插件负责声明自己的多语言显示文案。Core 会按完整 locale（例如 `zh-CN`）、语言代码（例如 `zh`）的顺序查找对应译文，并在没有匹配项时回退到普通 `name`、`description` 或 `label` 字段。旧 manifest 可以省略所有 `*_i18n` 字段。

插件名称和说明使用 `[plugin.name_i18n]` 与 `[plugin.description_i18n]` 表。设置标题、说明和选项标题可以使用内联表：

```toml
[plugin]
name = "Example Plugin"
description = "An example plugin description."

[plugin.name_i18n]
"zh-CN" = "示例插件"
en = "Example Plugin"

[plugin.description_i18n]
"zh-CN" = "用于展示插件多语言声明的示例。"
en = "An example of localized plugin metadata."

[[settings_schema]]
key = "quality"
label = "Preferred quality"
label_i18n = { "zh-CN" = "首选音质", en = "Preferred quality" }
description = "Choose the preferred quality."
description_i18n = { "zh-CN" = "选择首选音质。", en = "Choose the preferred quality." }
kind = "select"
default = "balanced"
[[settings_schema.options]]
value = "balanced"
label = "Balanced"
label_i18n = { "zh-CN" = "均衡", en = "Balanced" }
```

为每种语言提供准确、自然的译文。稳定配置键和选项 `value` 不随界面语言变化，译文只影响显示。

如果某个 select 选项也适用于 Core 的通用播放器菜单或搜索筛选，可在选项表中声明 `surfaces = ["player_menu", "search_filter"]`。Core 只读取这些通用展示位置标记，不依赖插件的设置键或选项值。未声明的设置选项仍只显示在插件配置表单中。

## 构建、打包、签名和安装

```sh
./scripts/package-plugin.sh dlna-renderer
./scripts/package-plugin.sh online-lyrics
./scripts/package-plugin.sh theme-liquid-glass
```

Rust 插件在当前平台执行 release 构建，产物命名为 `dist/<plugin_id>-<version>-linux-<arch>.tar.gz`；静态主题输出 `dist/<plugin_id>-<version>-noarch.tar.gz`。每个包旁边都有 SHA-256 `.sha256` 文件。脚本只打入插件 manifest、可执行程序或已审核静态资源，不应把密钥、缓存或构建目录纳入归档。

发布前可用 Minisign 对最终 `.tar.gz` 签名，并将公钥和签名与包一起发布：

```sh
minisign -S -s minisign.key -m dist/<archive>.tar.gz
minisign -V -p minisign.pub -m dist/<archive>.tar.gz -x dist/<archive>.tar.gz.minisig
```

安装时在 SoraAudio Web UI 打开 **Settings → Plugins → Install / Upgrade**，选择归档；有签名时把公钥与 `.minisig` 内容填入签名区域，无签名包需显式勾选允许选项。安装或升级后可在插件列表启用、禁用、配置或卸载。升级应保持 Plugin ID 不变，并测试旧配置兼容。

## 插件开发入口

- [DLNA Renderer：设备发现、流传输、IPC 与时钟反馈](plugins/dlna-renderer/README.md)
- [Online Lyrics：RPC、歌词模型、解析和新增 provider](plugins/online-lyrics/README.md)
- [Liquid Glass Theme：CSS 沙箱、Design Tokens 与主题打包](plugins/theme-liquid-glass/README.md)

## 许可

仓库默认采用 MIT OR Apache-2.0 双许可，见 [LICENSE-MIT](LICENSE-MIT) 与 [LICENSE-APACHE](LICENSE-APACHE)。依赖及单个插件若附带额外许可要求，以其声明与 NOTICE 为准。
