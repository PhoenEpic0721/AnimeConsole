# AnimeConsole · 番剧控制台 AC02

Windows x64 上的追番与媒体整理工具，使用 Rust、Tauri 2 和 WebView2。可以在放送日历里找新番，按字幕和规格筛选订阅，再从书架核对每一集的来源、版本和上架状态。

> **开发说明**　整个项目均由 AI Agent 完成。

**0.2.0 · 源码版**　[离线试用](#离线试用) · [构建与测试](#构建与测试) · [许可](LICENSE)

![发现新番页面，按星期浏览放送日历和番剧封面](docs/discovery.png)

*界面截图取自离线测试，番名、编号和封面均为模拟数据。*

## 离线试用

安装支持 Rust 2024 的稳定版工具链后，在仓库根目录运行以下命令。首次构建需要下载依赖，之后可使用 Cargo 缓存。预览程序只分析文本，不连接下载器或媒体库，也不会执行整理建议。

```powershell
cargo run --release --locked -p anime-preview -- --demo
```

例如，某部番的第二季从累计第 49 集开始。可以用 PowerShell 7 把文件名和起始集号一起传给预览程序。

```powershell
'{"parse":{"name":"Clouds [54].mkv","context":{"season":2,"cumulativeStart":49}}}' |
    cargo run --quiet --release --locked -p anime-preview -- --jsonl |
    ConvertFrom-Json | Select-Object -ExpandProperty data | Select-Object -ExpandProperty resolved
```

结果中的 `season` 为 2、`number` 为 6，即 S02E06。其他合成样例见 [examples](examples)，可用 `--plans-demo` 查看多部番的整理建议，用 `--subscription-demo` 查看订阅筛选结果。核心与预览工具沿用 `0.2.0-dev.14` 版本号，桌面端与服务端为 `0.2.0`。

## 功能与运行条件

| 模块 | 能做什么 |
| --- | --- |
| [发现新番](console/ui/discover.js) | 按季度、星期浏览和搜索，查看番剧详情。封面请求合并去重，加载失败时使用关联的备用图或番名。 |
| [书架与分集](console/ui/library.js) | 查询已登记的番剧、集数、来源与版本，检查整理和索引状态。 |
| [解析与订阅](crates/domain/src) | 识别季号、累计集号、修订版和视频规格，预演选版与订阅规则。 |
| [后台服务](field/src/production) | 适配 qBittorrent 与 Jellyfin，处理同卷硬链接、元数据、同步记录和异常复核。 |
| [桌面端](console/src/main.rs) | 提供单实例窗口、托盘、缩放和操作确认。 |

**部署限制**　当前提供开发源码和离线示例，尚无面向新机器的通用安装器。正式桌面和后台服务依赖[本机绑定校验](field/src/production/profile.rs)，涉及指定的旧库、恢复目录、安装路径、配置和程序摘要。缺少有效绑定时，生产读写会被拒绝。自行编译不会创建绑定、迁移数据库或注册计划任务。

仓库不包含生产配置、凭据、真实订阅、媒体、数据库、部署脚本或运行回执。请使用虚构数据复现问题，避免在反馈中附上私有 RSS 链接、令牌或日志原件。

## 构建与测试

完整构建使用 Windows x64、NTFS、稳定版 Rust GNU 工具链（`x86_64-pc-windows-gnu`）、MinGW-w64 GCC 和 GNU binutils（含 `windres`）。存储测试需要 Windows 自带的 SQLite 3.37 或更高版本，桌面运行需要 WebView2。若使用 rustup，可以在当前 PowerShell 会话设置工具链。

```powershell
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
$env:RUSTFLAGS = '-C link-self-contained=yes'
New-Item -ItemType Directory -Force .local | Out-Null

cargo test --release --locked --workspace
cargo test --release --locked --manifest-path field/Cargo.toml --features production
cargo build --release --locked --manifest-path field/Cargo.toml --features production --bin anime-service
cargo build --release --locked --manifest-path console/Cargo.toml --bin anime-console
```

根目录、`field` 和 `console` 各自使用独立的 Cargo 工作区及锁文件。未设置 `CARGO_TARGET_DIR` 时，两个程序分别生成在 `field/target/release/` 和 `console/target/release/`。桌面构建会从 [desktop](desktop) 复制图标及背景，运行时需保留随程序生成的 `WebView2Loader.dll`。

### 前端回归

使用 Node.js 24。发现页逻辑测试只需要 Node.js 内置模块。交互测试建议在桌面构建后运行，需要 Playwright 和已安装的 Chrome，也可以设置 `$env:AC02_BROWSER = 'msedge'` 使用 Edge。测试通过模拟接口提供数据，并拦截网页的外部 HTTP 请求。

```powershell
node --test checks/discovery_offline.mjs
npm install --no-save --package-lock=false playwright@1.62.1
node --test checks/console_offline.mjs
```

## 许可

本项目采用 [MIT + NO CLAUDE License 1.0](LICENSE)（`LicenseRef-MITNC-1.0`）。该许可排除 Anthropic 及第 2 条规定的相关主体。由于存在主体限制，本项目属于源码可见软件，不符合 OSI 的开源定义。使用、修改或再分发时请阅读完整许可，保留版权声明及相关条款。

[许可原文来源](https://github.com/the-shop/mitnc/blob/v1.1/versions/MITNC-1.0/LICENSE) · 第三方依赖遵循各自的许可证。外部服务及其返回的图片、媒体和元数据由相应权利人保留权利。
