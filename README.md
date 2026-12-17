# VideoSim

VideoSim 是一个可通过 Web 控制台或 MCP 操作的桌面端视频设备仿真服务。后端使用 Rust、Axum 和 SeaORM/SQLite，React 前端在构建时内嵌到可执行文件。发行包无需 Node.js、独立数据库或 FFmpeg。

## 启动

解压发行包，Windows 双击 `start.cmd`，macOS 打开 `start.command`，Linux 执行 `./start.sh`。随后访问 <http://127.0.0.1:8080>。服务仅绑定 IPv4 回环地址；默认数据库为运行目录下的 `data/videosim.db`。使用 `--port` 或 `--db` 自定义端口和数据库文件。重启保留配置，设备需手动启动。

源码构建需要 Rust 1.94+、Node.js 24 和 npm。源码目录的 `scripts/start.cmd` 或 `scripts/start.sh` 可自动构建，也可以手动运行：

```sh
npm --prefix web ci
npm --prefix web run build
cargo run --locked -p videosim
```

## 当前协议范围

| 驱动 | 当前功能 |
| --- | --- |
| 自研 SDK 示例 | 无网络的设备生命周期、状态和 `ping` 动作；用来验证 SPI 和 MCP 接入。 |
| GB/T 28181 设备端 | 2022 版本标识、IPv4/UDP 注册和 Digest、保活、目录/设备信息查询、实时 PS/RTP 推流。单设备单通道。 |
| RTSP | 本机 H.264 测试流，RTSP 1.0 TCP 交织传输。设备启动后从详情复制播放地址。 |

GB/T 28181-2022 全量、一致性认证、ONVIF、级联、媒体导入、历史回放、对讲、抓拍、虚拟升级、SIPS/国密以及其他未列出的能力尚未交付。版本标识只说明注册报文格式。未在实际厂商平台上验收的功能不能视为互通承诺。

启动国标设备前，操作者需在服务进程环境中设置 `VIDEOSIM_GB_UPSTREAM`（已授权平台的 IPv4:端口）和 `VIDEOSIM_GB_PLATFORM_ID`（20 位 SIP 编码）；可选 `VIDEOSIM_GB_DOMAIN`（默认平台编号前 10 位）和 `VIDEOSIM_GB_PASSWORD`。创建设备时填写 `device_id`（20 位设备编号）。MCP 调用不能修改上级地址，媒体只发送到该平台的 IP。请使用已获授权的测试环境。

本地基准使用 `videosim benchmark`（Windows 使用 `videosim.exe benchmark`）。该命令依次执行 200 次本地 SDK 动作并输出 p50/p95/p99，不打开网络连接，结果仅代表本机设备管理路径。

## MCP

在服务和 Agent 客户端使用同一个 `VIDEOSIM_MCP_TOKEN`，建议从密码管理器生成随机值，最少 24 个字符。未配置令牌时不挂载 MCP 端点。HTTP 客户端连接 `http://127.0.0.1:8080/mcp` 并发送 `Authorization: Bearer <token>`。支持 stdio 的客户端执行 `videosim mcp --endpoint http://127.0.0.1:8080/mcp`，并给子进程配置同一个环境变量。Stdio 只转发到已运行的实例，Web、REST 和两种 MCP 接入共享设备状态与数据库。

远端客户端请使用受控隧道，或只代理 `/mcp` 并部署 HTTPS。反向代理转发时需要保留以实际回环地址及端口为值的上游 Host；MCP HTTP 不接受浏览器 Origin，管理 API 不应暴露公网。默认只向有令牌的调用方开放列驱动、创建、启停、查询和已声明动作。操作日志写入服务的标准错误，不包含令牌或动作参数。

自研 SDK 接口见 [接入指南](docs/CUSTOM_SDK_GUIDE.md)。发版由 `v*` 标签触发，目标为 Windows x64、Linux x64/ARM64、macOS x64/ARM64。每个平台生成独立压缩包并提供 SHA-256 校验。
