# CSS 主题插件二次开发指南

Liquid Glass 是纯静态主题模板，不包含 JS、HTML 或可执行文件。`org.soraaudio.theme.liquid-glass` 是 SoraAudio 出厂内置默认主题，显示为内置插件，不允许禁用、卸载或覆盖。Core 也通过 `/theme-plugins/registry.json` 和 `/theme-plugins/{theme_id}/{filename}` 托管第三方启用主题。上传检查包路径、链接和文件扩展名；HTTP 路由再次校验主题启用状态、文件名与规范路径。CSS 仍应只用于视觉样式：不要用 `url()` 加载远端资源、包含敏感信息或尝试覆盖 Core 的功能状态。

## 为什么禁用 JS、HTML 与 SVG

JavaScript 能读取页面状态、调用 API 或发起网络请求；HTML/SVG 可含脚本、外部引用、交互与浏览器解析面。主题无需这些能力即可改颜色、透明度、边框和布局。限制在 CSS 可减少插件权限与运行面，Core 不会执行主题包中的脚本、挂载 HTML 或把主题当作代码插件运行。CSS 也可能通过外部 URL 请求资源，所以主题审核和作者应避免远程 `url()`，仅引用包内已允许样式。

## 目录和 manifest

```text
plugins/my-theme/
├── manifest.toml
├── manifest.json
├── theme.css
└── theme-overrides.css
```

`manifest.toml` 是插件管理使用的 Plugin API manifest：

```toml
schema_version = 1
[plugin]
id = "org.example.theme.my-theme"
name = "My Theme"
version = "1.0.0"
api_version = "^1.0"
description = "A CSS appearance theme."
authors = ["Your Name"]
license = "MIT"
source_url = "https://example.org/my-theme"
privacy_summary = "CSS-only; no script or network access."
[runtime]
kind = "static_asset"
[provides]
roles = ["http_asset"]
default_priority = 0
[permissions]
capabilities = []
```

此 runtime 不写 `entrypoint`。`manifest.json` 是 Web 主题元数据：`schema_version: 1`、`id` 必须与 TOML Plugin ID 完全一致，`api_version: "1"`，并提供名称、版本、作者/许可证/来源/描述和可选 `preview_color`。`stylesheets.before_components` 与 `stylesheets.after_components` 是 CSS 文件名数组，只能列出包内 CSS 文件名，不能含目录或 `..`。二次开发必须把两个 manifest 中的内置 ID 都改为新的唯一 ID（例如 `com.yourname.theme.my-style`），不能继续使用 `org.soraaudio.theme.liquid-glass`。

## 样式注入时机

`before_components` 在组件样式之前载入，适合 Design Tokens、全局背景和基础表面。`after_components` 在组件规则之后载入，适合修正组件细节与状态。loader 会先加载两个阶段，再移除旧主题链接；下载失败时保留当前主题。禁用/卸载主题后会清除主题 `<link>`，应用回到 Core 默认的 `tokens.css` 与 `index.css`。多个插件可被安装，但同一时间由用户选择一个主题。

## Core CSS Design Tokens

以 `web/src/styles/tokens.css` 当前实现为参考。主题尽量覆盖变量，不要重复复制整份 Core 样式表。

| 类别 | 常用 tokens |
| --- | --- |
| 背景/表面 | `--bg-app`, `--bg-sidebar`, `--bg-surface`, `--bg-card`, `--bg-elevated`, `--bg-player-mini`, `--bg-player-full`, `--bg-bottom-nav`, `--bg-panel`, `--bg-inset`, `--bg-hover` |
| 玻璃/边框/阴影 | `--border-subtle`, `--border-strong`, `--shadow-panel`；毛玻璃表面可用半透明背景、`backdrop-filter` 与这些边框/阴影变量组合实现 |
| 主色 | `--accent`, `--accent-light`, `--accent-dark`, `--accent-rgb`, `--accent-hover`, `--accent-ink`, `--accent-soft`, `--gold-glow` |
| 文字 | `--text-primary`, `--text-heading`, `--text-secondary`, `--text-muted` |
| 圆角 | `--cover-radius-sm`, `--cover-radius`, `--cover-radius-lg` |
| 字体与节奏 | `--font-family-ui`, `--font-family-mono`, `--font-size-caption`, `--font-size-std`, `--font-size-sub`, `--font-size-meta`, `--ease-spring`, `--dur-spring` |

Core 用 `[data-theme="dark"]`、`[data-theme="midnight"]`、`[data-theme="black"]`（OLED）和 `[data-theme="light"]` 选择器表达 palette。主题应为每个选择器设置足够的背景、文字、边框和强调色对比；也可用 `:root` 提供缺省。保持文本至少 11px，确保焦点、禁用、错误、播放状态仍清晰。不要假设用户只用暗色，也不要把 theme plugin 和 Core 的原生 palette 选择混为一谈。

## 从模板创建主题

复制本目录，必须先把 TOML 与 JSON manifest 的 `id` 换成新的唯一 Plugin ID（例如 `com.yourname.theme.my-style`），再修改展示信息、版本与来源 URL；编辑前置 token CSS 和后置组件覆盖。不能上传或覆盖内置 ID `org.soraaudio.theme.liquid-glass`。主题资源文件名限小写字母/数字开头，后续使用小写字母、数字、点、下划线或连字符并以 `.css` 结尾。不要加入符号链接、字体、图片、JS、HTML、SVG、压缩包或额外二进制。用本仓库打包器验证 manifest 与文件清单：

```sh
./scripts/package-plugin.sh theme-liquid-glass
./scripts/package-plugin.sh my-theme
```

静态包生成 `dist/<plugin_id>-<version>-noarch.tar.gz` 与 `.sha256`。在 SoraAudio 的 **Settings → Plugins → Install / Upgrade** 上传，启用后到 Appearance 选择主题；第三方主题可再次上传同 ID 新版本升级，也可禁用或卸载。用户禁用或卸载正在使用的第三方主题时，界面会自动切回内置 Liquid Glass 默认主题。可用 Minisign 发布签名，安装时由用户提供公钥和签名。
