# 宇视 Uniview 设备模拟器

在 Web 控制台新建设备时选择「宇视 Uniview」，或用 MCP 的 `create_device` 指定 `driver: "uniview"`。启动后，从设备详情或 `get_device_state` 获取 `api_url` 和 RTSP 地址。LAPI 控制端口与 RTSP 端口可分别指定，设为 `0` 会自动分配。默认仅监听 `127.0.0.1`。需要跨机器联调时，将 `bind_ip` 改为测试网卡的 IPv4，并确认平台设置中的发布地址可由客户端访问。

LAPI 和 RTSP 都使用 Digest。默认测试账号 `admin`、密码 `videosim-uniview`，通过服务进程的 `VIDEOSIM_UNIVIEW_USERNAME`、`VIDEOSIM_UNIVIEW_PASSWORD` 覆盖。跨机器联调前请更改默认密码。不要暴露到公网。

## 预览与回放

以 `/LAPI/V1.0` 为 HTTP 路径前缀。通道详情的 `ID` 从 1 开始，媒体 HTTP 路径里的通道索引从 0 开始。RTSP URL 中的 `c1` 对应首通道。流索引 0 为主流，1/2 为模拟副流。

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/System/DeviceInfo` | 设备信息、验证 Digest 登录 |
| GET | `/Channels/System/ChannelDetailInfos` | 通道、在线状态 |
| GET | `/Channels/0/Media/Video/Streams/0/LiveStreamURL` | 返回首通道主流地址 `Response.Data.URL` |
| GET | `/Channels/0/Media/Video/Streams/0/Records?Begin=…&End=…` | 查询录像，支持 `Limit`（最多 20）、`Offset`、`Types`（兼容 `RecordType`）、`RelationOfTypes` |
| GET | `/Channels/0/Media/Video/Streams/0/Records/DailyDistribution?Year=2026&Month=12` | 查询该月各日录像状态 |
| GET | `/Channels/0/Media/Video/Streams/RecordURL?Begin=…&End=…` | 返回 RTSP 回放地址 `Response.Data.URL` |

`Begin` / `End` 是 UTC Unix 秒，回放 URL 请求不填时间会使用最近一分钟。录像为最近 `record_days` 个 UTC 自然日的模拟计划录像（类型 `128`），不保存历史码流；回放使用当前通道样本或选定的媒体素材，到达返回 URL 中的结束时间即停。`record_days: 0` 关闭录像查询和回放地址获取。关闭通道的在线状态只影响直播。

## 订阅与上报

订阅端 `POST /LAPI/V1.0/System/Event/Subscription`，传 `AddressType: 0`、`IPAddress`、`Port` 和 `Duration`（30–3600 秒）。可选 `Type` 是订阅类型的位掩码，省略或传 0 接收全部类型。响应包含 `ID` 和 `Reference`；用 `PUT /LAPI/V1.0/System/Event/Subscription/{ID}` 传 `Duration` 和原 `Reference` 续订，`DELETE` 同一路径取消。有效订阅随模拟器停止而清空。

回调以 HTTP POST 发送到 `/LAPI/V1.0/System/Event/Notification/<后缀>`。默认后缀 `Alarm`，支持任意 `AlarmType` 和附加 JSON。对于 `PeopleCount/LineRuleData` 等专用通知，指定 `notification` 并自行传入消息字段；模拟器填充 `Reference`，不会生成专用事件的图片和目标数据。回调需返回 HTTP 200，且响应 JSON 内 `Response.ResponseCode` 和 `Response.StatusCode` 均为 0。

回调 IP 默认须与订阅请求的来源 IP 相同。若经 NAT 或代理联调，可在服务进程设置 `VIDEOSIM_UNIVIEW_CALLBACK_TARGETS`，值为逗号分隔的明确 IPv4:端口。同机使用 lite-api 连 `127.0.0.1` 时，若该客户端自动填写网卡 IP 和默认端口 `18787`，请把该 `IPv4:18787` 加入允许列表。MCP 不接收回调地址，也不跟随重定向。

在设备详情的「控制指令」选择宇视事件上报，或调用 MCP 工具 `simulate_uniview_event`，例如：

```json
{
  "id": "设备 ID",
  "event_type": "CustomFenceAlarm",
  "channel": 1,
  "category_bit": 1,
  "payload": {"AlarmInfo": {"RelatedID": "zone-5"}, "State": "start"}
}
```

`channel` 从 1 开始；`category_bit` 默认 `1`（监控业务告警）。返回包含匹配数量、成功数量和各订阅回执；没有匹配订阅时，`attempted` 和 `delivered` 都为 0。
