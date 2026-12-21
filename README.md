# VideoSim

VideoSim 是一个可通过 Web 控制台或 MCP 操作的桌面端视频设备仿真服务。后端使用 Rust、Axum 和 SeaORM/SQLite，React 前端在构建时内嵌到可执行文件。发行包无需 Node.js、独立数据库或 FFmpeg。

## 启动

解压发行包，Windows 双击 `start.cmd`，macOS 打开 `start.command`，Linux 执行 `./start.sh`。随后访问 <http://127.0.0.1:8088>。启动脚本默认监听 `0.0.0.0`，请只在可信网络中使用；仅在本机使用时，设置 `VIDEOSIM_HOST=127.0.0.1`。默认数据库为运行目录下的 `data/videosim.db`。可设置 `VIDEOSIM_PORT` 或 `VIDEOSIM_DB` 自定义端口和数据库文件。重启保留配置，设备需手动启动。

从 v0.1.7 起，Linux x64 和 ARM64 请下载文件名以 `linux-musl.tar.gz` 结尾的对应架构发行包。Linux 发行包采用静态链接，无需安装或升级 glibc。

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
| GB/T 28181 设备端 | 2022 版本标识、IPv4 UDP/TCP 注册和 Digest、保活、多通道目录/设备信息查询、实时 PS/RTP 推流、通道报警。 |
| RTSP | 本机 H.264 测试流，RTSP 1.0 TCP 交织传输。设备启动后从详情复制播放地址。 |
| ONVIF | 设备发现、媒体配置、PTZ 模拟和 RTSP 推流。 |
| ItcNetTVSDK | 告警订阅与自定义事件推送、录像时间段查询、RTSP 回放和录像帧流。 |
| 宇视 Uniview | [LiteAPI V5.11：HTTP Digest/RSA 账号管理、预览、录像查询、RTSP 回放和全部 6.4 事件订阅上报](docs/UNIVIEW.md)。 |

在设备详情的「通道列表」中，可复制各通道的编号或播放地址，并单独切换在线/离线。通道在线/离线状态会自动持久化，设备或应用重启后保持不变。通道离线后停止该路实时推流，不影响其他通道和历史录像回放。国标目录查询会返回通道的最新状态；ItcNetTVSDK 还会向已订阅客户端推送通道状态事件。

国标 2022 全量、国标历史回放、对讲、虚拟升级、SIPS/国密等功能不在上述范围内。国标版本标识只说明注册报文格式。未在实际厂商平台上验收的功能不能视为互通承诺。

启动国标设备前，操作者需在服务进程环境中设置 `VIDEOSIM_GB_UPSTREAM`（已授权平台的 IPv4:端口）和 `VIDEOSIM_GB_PLATFORM_ID`（20 位 SIP 编码）；可选 `VIDEOSIM_GB_DOMAIN`（默认平台编号前 10 位）和 `VIDEOSIM_GB_PASSWORD`。创建设备时填写 `device_id`（20 位设备编号）。MCP 调用不能修改上级地址，媒体只发送到该平台的 IP。请使用已获授权的测试环境。

在国标设备详情的「事件模拟」中，选择在线通道、报警类型和级别即可发送。支持移动侦测、绊线、入侵等 12 种视频报警，以及磁盘、风扇两种故障报警。设备注册成功后，报警通过 SIP `MESSAGE` 主动上报到已配置的上级，无需订阅。「最近上报」区分 SIP 状态码和平台业务确认，最多保留 16 条，设备重启后清空。

本地基准使用 `videosim benchmark`（Windows 使用 `videosim.exe benchmark`）。该命令依次执行 200 次本地 SDK 动作并输出 p50/p95/p99，不打开网络连接，结果仅代表本机设备管理路径。

## MCP

在网页设置中开启 MCP；开启令牌认证时，服务和客户端使用同一个令牌，也可通过 `VIDEOSIM_MCP_TOKEN` 配置（最少 24 个字符）。使用启动脚本时，HTTP 客户端连接 `http://127.0.0.1:8088/mcp` 并发送 `Authorization: Bearer <token>`。支持 stdio 的客户端执行 `videosim mcp --endpoint http://127.0.0.1:8088/mcp`，并给子进程配置同一个环境变量。Web、REST 和两种 MCP 接入共享设备状态与数据库。

先用 `get_overview` 查看设备状态分布、活跃流数和码率，再用 `search_devices` 找设备，例如 `{"driver":"rtsp","status":"running","q":"门口","page":1,"page_size":20}`。`q` 只匹配名称、ID 和驱动，不搜索配置。结果只含摘要，需要详情时用 `get_device`。原有 `list_devices` 仍返回全部设备和配置。

创建前用 `get_driver_schema` 查询单个驱动，例如 `{"driver":"rtsp"}`。将 `create_device` 的参数传给 `validate_device` 可预检名称、驱动配置和 MCP 限制，不写数据库、不占用端口，也不保证启动时端口和片源可用。`list_media` 列出内置和已上传的片源，使用返回的 `id` 作为 `media_file`。概览和媒体列表也可以通过 `videosim://overview`、`videosim://media` 资源读取。

用 `list_channels` 查运行中的设备通道。例如 `{"driver":"rtsp","online":true,"streaming":false}` 查在线且没有活跃流的通道。传 `id` 可限定设备。每行返回设备 ID、名称、驱动、从 1 开始的 `channel`、国标通道编码 `channel_id`（其他协议为空）、在线标记和活跃流数（含回放）。已停止或没有通道状态的设备不出现在结果中。

同一台设备的多个通道可用 `batch_set_channel_online` 一次切换，例如 `{"id":"<设备 ID>","channels":[1,3],"online":false}`。下线可能中断推流，状态会持久化。空列表、重复或越界会整批拒绝。执行后请检查 `succeeded` 中的通道号和 `failed` 中的通道号及错误原因，已成功的操作不会回滚。

运行中可用 `set_channel_online` 设置通道上下线（`{"id":"<设备 ID>","channel":2,"online":false}`，状态持久化）。`switch_media` 临时切源，例如 `{"id":"<设备 ID>","params":{"channel":1,"media_file":"builtin","fps":15}}`，省略 `channel` 会作用于所有通道。`set_fault_profile` 用 `{"id":"<设备 ID>","params":{"delay_ms":100}}` 模拟延迟，以 `{"id":"<设备 ID>","params":{"enabled":false}}` 关闭故障注入。

用 `list_streams` 查询活跃流，可按 `id`、`driver` 和数字通道号 `channel` 筛选，例如 `{"id":"<设备 ID>","channel":2}`。`list_streams`、`list_channels` 和 `search_devices` 都返回 `items`、`total`、`page`、`page_size`、`total_pages`，从第 1 页开始，默认每页 20 条，最多 200 条。将同一行的 `device_id` 和 `call_id` 传给 `stop_stream`：`{"id":"<device_id>","call_id":"<call_id>"}`。设备保持运行，RTMP 对应通道会离线，可用 `set_channel_online` 恢复。

MCP 支持新增、编辑、删除和批量管理设备。用 `list_sdk_events` 查看 `lib-msvc-new-1216` 的 95 种事件，用 `get_sdk_event_schema` 查询单个事件的字段和图片参数，再用 `simulate_event` 推送事件；宇视设备对应 `list_uniview_events`、`get_uniview_event_schema` 与 `simulate_uniview_event`。`fields` 可覆盖事件字段，`custom_alarmer` 可覆盖报警设备信息。支持图片的事件默认附带按事件场景匹配的内置公有领域实拍照片（全景、目标、人脸、车牌等，素材来源清单见 `crates/sim-proto/assets/events/ATTRIBUTION.md`），也可传 `include_image: false` 关闭附图；上传本地照片时，由客户端读取 JPEG 并把 Base64 内容传给对应的 `*_image_base64` / `image_base64` 参数（ITC 单图最大 4 MiB，宇视单图最大 3 MiB），Web 设备详情的事件模拟面板可直接选图并编辑同一套事件字段。

国标报警使用 `simulate_gb_alarm`，例如 `{"id":"<模拟器设备 ID>","alarm":{"event_type":"motion_detection","channel":1,"priority":2,"description":"门口移动侦测"}}`。工具返回已发送的流水号 `sn`；调用 `get_device_state` 查看 `details.gb_alarms` 里的 `sip_status` 和 `platform_result`。部分平台只回 SIP 状态码。

远端客户端请使用受控隧道，或只代理 `/mcp` 并部署 HTTPS。反向代理转发时需要保留允许的上游 Host；MCP HTTP 不接受不受信任的浏览器 Origin，管理 API 不应暴露公网。操作日志写入服务的标准错误，不包含令牌或动作参数。

自研 SDK 接口见 [接入指南](docs/CUSTOM_SDK_GUIDE.md)。发版由 `v*` 标签触发，目标为 Windows x64、Linux x64/ARM64、macOS x64/ARM64。每个平台生成独立压缩包并提供 SHA-256 校验。
