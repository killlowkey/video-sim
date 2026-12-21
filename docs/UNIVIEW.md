# 宇视 Uniview 设备模拟器

在 Web 控制台新建设备时选择「宇视 Uniview」，或用 MCP 的 `create_device` 指定 `driver: "uniview"`。启动后，在设备详情「接入地址」复制「宇视 LiteAPI（HTTP）」地址，直接作为 Go 客户端的 `baseUrl`（形如 `http://主机:设备HTTP端口`，不附加 `/LAPI/V1.0`）。通过 MCP 的 `get_device_state` 也可以查询 `api_url`；跨机器访问时请使用模拟器主机的可达地址。

## 连接方式与账号密码

- 设备不绑定特定地址，HTTP 端口（`port`）和 RTSP 端口（`rtsp_port`）均监听全部网卡，设为 `0` 自动分配；端口和 RTSP 地址在设备配置里，不需要也不接受 `bind_ip`。
- 账号密码写在设备配置的 `username` / `password`（默认 `admin` / `admin`），修改配置并重启设备即可生效，不再通过环境变量设置。
- HTTP 接口 `/LAPI/*` 全部使用 Digest 鉴权（realm `Uniview`，`qop=auth`）。`GET /LAPI/V1.1/System/Security/RSA` 无需鉴权，返回当前进程生成的 RSA 公钥；`/LAPI/V1.1/System/Security/User` 支持 GET/POST/PUT/DELETE，添加和修改用户时 `PIN`/`NewPIN`/`OldPIN` 须用该公钥 RSA（PKCS#1 v1.5）加密后 Base64 下发。管理员可以新增、改密、改级别、删除用户，新账号随后即可用 HTTP Digest 登录；非管理员只能修改自己的密码。
- RTSP 预览/回放同样使用 Digest，账号密码与 HTTP 一致。

## 预览与回放

以 `/LAPI/V1.0` 为 HTTP 路径前缀。通道详情的 `ID` 从 1 开始，媒体 HTTP 路径里的通道索引从 0 开始。RTSP URL 中的 `c1` 对应首通道。流索引 0 为主流，1/2 为模拟副流。

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/System/DeviceInfo` | 设备在线探测、验证 Digest 登录 |
| GET | `/System/Time` | 当前时间：`TimeZone` 使用模拟器主机的本地时区偏移，`DeviceTime` 为 UTC Unix 秒 |
| GET | `/Channels/System/ChannelDetailInfos` | 通道在线探测：`Status` 为 1 在线 / 0 离线，`OffReason` 为 1 在线 / 3 模拟网络不通 |
| GET | `/Channels/System/DeviceInfos` | 所有通道的设备信息 |
| GET | `/Channels/0/Media/Video/Streams/0/LiveStreamURL` | 返回首通道主流地址 `Response.Data.URL` |
| GET | `/Channels/0/Media/Video/Streams/0/Records?Begin=…&End=…` | 查询录像，支持 `Limit`（最多 20）、`Offset`、`Types`（兼容 `RecordType`）、`RelationOfTypes` |
| GET | `/Channels/0/Media/Video/Streams/0/Records/DailyDistribution?Year=2026&Month=12` | 查询该月各日录像状态 |
| GET | `/Channels/0/Media/Video/Streams/RecordURL?Begin=…&End=…` | 返回 RTSP 回放地址 `Response.Data.URL` |
| GET | `/LAPI/V1.1/System/Security/RSA` | RSA 公钥（`RSAPublicKeyE` / `RSAPublicKeyN`） |
| GET/POST/PUT/DELETE | `/LAPI/V1.1/System/Security/User` | 查询/新增/修改/删除用户 |

`Begin` / `End` 是 UTC Unix 秒，回放 URL 请求不填时间会使用最近一分钟。录像为最近 `record_days` 个 UTC 自然日的模拟计划录像（类型 `128`），不保存历史码流；回放使用当前通道样本或选定的媒体素材，到达返回 URL 中的结束时间即停。`record_days: 0` 关闭录像查询和回放地址获取。关闭通道的在线状态只影响直播。

## 订阅与上报

订阅端 `POST /LAPI/V1.0/System/Event/Subscription`，传 `AddressType: 0`、`IPAddress`、`Port`、`Duration`（30–3600 秒），可选 `Type` 位掩码（省略或 0 接收全部类型）与 `ImagePushMode`（0 Base64 / 1 本地 URL / 2 云存 URL）。响应包含 `ID` 和 `Reference`；用 `PUT /LAPI/V1.0/System/Event/Subscription/{ID}` 传 `Duration` 和原 `Reference` 续订，`DELETE` 同一路径取消。有效订阅随模拟器停止而清空。

LiteAPI 6.4 的全部 23 类事件均已实现，按文档路径和字段生成通知：`Alarm`、`HatDetection`、`WorkClothesDetection`、`SleepingDetection`、`OffDutyDetection`、`ClimbingDetection`、`FightDetection`、`FalloverDetection`、`Loitering`、`FastMovingDetection`、`TelephoningDetection`、`SmokingDetection`、`FallingObjectsDetection`、`CrossLineDetection`、`IntrusionDetection`、`PeopleGathering`、`ObjectLeftBehind`、`PeopleCount/AreaRuleData`、`PeopleCount/LineRuleData`、`Structure`、`PersonInfo`、`Conflagration`、`TemperatureDetection`、`HeatMap`，以及 V1.1 的 `POST /LAPI/V1.1/System/Event/Notification`（反光服检测，multipart 推送）。

- 订阅 `Type` 按位过滤：告警/行为/周界事件用 bit1，结构化数据 bit5，人脸 bit4，火点/温度 bit12，人数统计 bit14，热度图 bit16；`Type` 省略或为 0 时全部推送。
- 所有事件都会自动填充 `Reference`、`TimeStamp`、`Seq`、`SourceID`/`SrcID`、`SourceName`/`SrcName`、`RelatedID`、`DeviceID`/`DeviceCode` 等公共字段；`alarm_type` 字段可从 `list_uniview_events` 返回的 `alarm_types`（LiteAPI 7.3.1）中选择。
- 通过 `fields` 覆盖任意字段，例如 `{"alarm_type":"ChefHatAlarm","source_name":"Kitchen","target_position":"10,10;20,20"}`；支持图片的事件默认自动附带对应场景的内置实拍 JPEG（`person_info` 区分全景大图与人脸小图，`structure` 附带全景与人脸/人体/车辆/车牌多角色小图并分配实际索引）。传 `image_base64`（JPEG，最大 3 MiB）可替换为自定义单图，传 `include_image: false` 则显式关闭附图（图片数量为 0）。
- 回调以 HTTP POST 发送到文档中的 `/LAPI/V1.0/System/Event/Notification/<后缀>`（V1.1 事件为 multipart）；回调需返回 HTTP 200，且响应 JSON 内 `Response.ResponseCode` 和 `Response.StatusCode` 均为 0。

回调 IP 默认须与订阅请求的来源 IP 相同。若经 NAT 或代理联调，可在服务进程设置 `VIDEOSIM_UNIVIEW_CALLBACK_TARGETS`，值为逗号分隔的明确 IPv4:端口。同机使用 lite-api 连 `127.0.0.1` 时，若该客户端自动填写网卡 IP 和默认端口 `18787`，请把该 `IPv4:18787` 加入允许列表。MCP 不接收回调地址，也不跟随重定向。

在设备详情的「事件模拟」页签选择事件、编辑字段并发送，或调用 MCP 工具 `list_uniview_events` / `get_uniview_event_schema` / `simulate_uniview_event`，例如：

```json
{
  "id": "设备 ID",
  "event_type": "hat_detection",
  "channel": 1,
  "fields": {"alarm_type": "ChefHatAlarm", "source_name": "Kitchen"}
}
```

返回包含匹配数量、成功数量、失败数量、各订阅回执以及最终发送的 `payload`；没有匹配订阅时 `attempted` 和 `delivered` 都为 0。
