# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 常用命令

工具链：Rust 1.94+（edition 2024）、Node.js 24 + npm。

```sh
# 前端（必须先构建，Rust 通过 rust-embed 在编译期内嵌 web/dist）
npm --prefix web ci
npm --prefix web run build        # tsc --noEmit && vite build

# 后端
cargo run --locked -p videosim    # 默认 127.0.0.1:8080，db 为 data/videosim.db
cargo build --locked --release --package videosim

# 测试 / 检查（与 CI 一致）
cargo test --locked --workspace
cargo test --locked -p sim-server channel_online_persists   # 单个测试
cargo test --locked -p sim-proto --test rtsp                # 单个集成测试文件
cargo +1.94.0 fmt --all -- --check
cargo +1.94.0 clippy --locked --workspace --all-targets -- -D warnings

# 冒烟测试（复制二进制到空目录，验证内嵌前端、REST、MCP stdio 桥）
node scripts/smoke.mjs target/debug/videosim.exe

# 本地基准（不打开网络）
cargo run --locked -p videosim -- benchmark
```

前端开发：`npm --prefix web run dev`（Vite 5173，把 `/api` 代理到 `http://127.0.0.1:8080`；注意后端 CLI 默认端口是 8080，而 `scripts/start.*` 默认 8088）。

主要环境变量：`VIDEOSIM_HOST`、`VIDEOSIM_PORT`、`VIDEOSIM_DB`、`VIDEOSIM_MCP_TOKEN`（24–256 位可见 ASCII）、`VIDEOSIM_PLATFORM_IP`；国标相关 `VIDEOSIM_GB_UPSTREAM`、`VIDEOSIM_GB_PLATFORM_ID`、`VIDEOSIM_GB_DOMAIN`、`VIDEOSIM_GB_PASSWORD`、`VIDEOSIM_GB_TRANSPORT`、`VIDEOSIM_GB_MEDIA_PORT_MIN/MAX`（见 `crates/sim-proto/src/gb28181.rs` 的 `gb_settings_from_env`）。

## 架构

单个可执行文件 `videosim`（`crates/sim-server`，crate 名 `videosim`）同时提供：内嵌的 React 控制台、REST API（`/api/v1/*`）、MCP 服务（`/mcp`，HTTP 与 `videosim mcp --endpoint ...` stdio 桥）、以及各类协议仿真。数据库是 SQLite（SeaORM），媒体文件存于数据库同级的 `media/` 目录。

Crate 分层（依赖自上而下）：

- `sim-core`：共享数据类型（`DriverDescriptor`、`DeviceSpec`、`RuntimeSnapshot`、请求/响应 DTO、设置结构），纯 serde/schemars。
- `sim-sdk`：驱动 SPI —— `ProtocolDriver`、`DeviceInstance`、`DriverRegistry`、`DriverError`，以及参考实现 `TemplateDriver`（driver id `custom_sdk`）。驱动必须做实际配置校验；`DeviceInstance` 在显式 `stop` 和 drop 时都要释放资源；`start_with_channel_online` 用于恢复按通道持久化的在线状态。接入说明见 `docs/CUSTOM_SDK_GUIDE.md`。
- `sim-db`：SeaORM 实体与迁移（`virtual_devices`、`app_settings`），`Repository` 封装设备 CRUD 和 JSON 键值设置。
- `sim-engine`：`Engine` 是设备生命周期与运行状态的唯一所有者：驱动注册表 + Repository + 内存中运行实例（上限 `MAX_RUNNING=256`，`MAX_DEVICES=2000`）。负责创建/更新/批量/批量模板创建、启动/停止、`action` 转发、按通道在线状态持久化（setting key `channel_online`）和 `restore_running` 重启恢复。
- `sim-media`：内嵌样本流 `assets/sample.h264`、H.264/H.265 与 AAC/G.711 音轨、`MediaLibrary`（磁盘 + 缓存，解析 Annex-B/MP4 上传）、RTP 打包、MPEG-PS 复用、弱网故障注入 `FaultInjector`/`NetFaultProfile`。
- `sim-proto`：内置协议驱动，全部在 `drivers_with_context` 中注册，共享全局设置（`GbSettings`、`PlatformSettings`）、`MediaLibrary` 和 `TrafficMeter`：
  - `rtsp.rs`（RTSP 1.0 TCP 交织）、`rtmp.rs`（RTMP 推流）、`onvif.rs`（发现/媒体/PTZ）、`gb28181.rs`（SIP 注册、目录、PS/RTP 推流，复用 `gb28181-rs`）、`itc_nettv.rs`（ItcNetTVSDK 事件、录像查询、回放）。
  - `channel_media.rs`：各协议共用的通道媒体与动作（含 `set_fault_profile`、媒体切换）。
  - `itc_events.rs`：95 种 ItcNetTVSDK 事件目录、字段 schema、图片加载；Web 与 MCP 都从这里取 schema。
  - `ports.rs`：可配置范围的本机 UDP/TCP 媒体端口池；`lib.rs` 中的 `Worker` 统一负责后台任务取消与 join。
  - 新驱动需实现 `ProtocolDriver` 并在此注册；`sim-server/src/main.rs` 负责把全局设置/媒体库/流量计注入。
- `sim-mcp`：基于 `rmcp`（锁定 `=3.15.0`）的 MCP 工具集，直接操作同一个 `Engine`；HTTP 路由带 Bearer token 与 Origin 校验，`stdio_bridge` 只允许本机回环 `/mcp`。
- `sim-server`：`main.rs` 组装所有组件（CLI 用 clap）、`api.rs` 定义全部 REST 路由与设置读写、`assets.rs` 用 `rust-embed` 从 `../../web/dist` 提供 SPA（`/api`、`/mcp` 之外回退 `index.html`）、`net.rs`、`benchmark.rs`；集成测试在 `src/tests.rs`。

Web（`web/src`）：React 19 + React Router 7 + Vite，无 UI 组件库（`components/ui.tsx` 为自写组件）。`api.ts` 定义后端类型与 fetch 封装；`schema.ts` 把驱动下发的 JSON Schema 映射成中文标签/表单字段，`SchemaForm.tsx` 通用渲染，新增驱动配置项时通常需要在这里补 `FIELD_META`。页面：Dashboard、Devices、DeviceDetail（通道、动作、Itc 事件模拟、故障注入）、Streams、Media、Settings。版本号由 `vite.config.ts` 从根 `Cargo.toml` 的 workspace version 读取（或 `VIDEOSIM_VERSION`）。

发版：`v*` tag 触发 `.github/workflows/release.yml`，先构建前端产物，再交叉编译 5 个目标（Windows x64、Linux musl x64/ARM64、macOS x64/ARM64），跑 `smoke.mjs`，发布压缩包与 `SHA256SUMS`。`scripts/start.*` 为发行包启动器（也可从源码自动构建），`scripts/update.sh` 为带国内镜像的自动更新脚本。

## 注意事项

- 修改前端后必须重新 `npm --prefix web run build`，否则 Rust 编译进二进制的是旧的 `web/dist`。
- `sdk-events.json` 是仓库根目录的未跟踪文件，代码并不读取它；事件目录的权威来源是 `crates/sim-proto/src/itc_events.rs`。
- 国标上级地址和媒体端口范围只允许由操作者通过环境变量/设置配置，MCP 工具不能修改上级地址；凭据、密钥、SDK 路径不得作为设备 JSON 或动作参数。
- CI 强制 `fmt --check` 与 `clippy -D warnings`（全部 target），提交前按上面命令自检。
