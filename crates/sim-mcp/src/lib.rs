use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData, RoleClient, RoleServer, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    service::{Peer, RequestContext},
    tool, tool_handler, tool_router,
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::StreamableHttpClientTransportConfig,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sim_engine::Engine;
use sim_media::MediaLibrary;

mod operations;
use operations::*;
use sim_sdk::{
    BatchDevicesRequest, BulkCreateDevicesRequest, BulkCreateResult, CreateDevice, DeviceSpec,
    DriverError, GbAlarmInput, McpSettings, UpdateDevice, empty_config,
};
use std::{
    sync::{Arc, RwLock},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

const MAX_MCP_BODY_BYTES: usize = 20 * 1024 * 1024;
const RESTRICTED_GB_FIELDS: &[&str] = &[
    "upstream",
    "upstream_host",
    "upstream_port",
    "media_port_min",
    "media_port_max",
    "password",
];

fn has_unsafe_media_path(raw: &str) -> bool {
    raw.contains('/') || raw.contains('\\') || raw.contains("..") || raw.contains(':')
}

fn validate_media_field(obj: &Map<String, Value>, key: &str) -> Result<(), sim_engine::Error> {
    if let Some(raw) = obj.get(key).and_then(Value::as_str)
        && has_unsafe_media_path(raw)
    {
        return Err(DriverError::Invalid(format!(
            "MCP 不允许在 {key} 中使用路径分隔符、.. 或盘符前缀"
        ))
        .into());
    }
    Ok(())
}

fn validate_mcp_device_config(driver: &str, config: &Value) -> Result<(), sim_engine::Error> {
    let Some(obj) = config.as_object() else {
        return Ok(());
    };
    if driver == "gb28181" {
        for &field in RESTRICTED_GB_FIELDS {
            if let Some(val) = obj.get(field)
                && !val.is_null()
            {
                return Err(
                    DriverError::Invalid(format!("MCP 不允许配置国标受限字段: {field}")).into(),
                );
            }
        }
    }
    validate_media_field(obj, "media_file")?;
    validate_media_field(obj, "sub_media_file")?;
    if let Some(channels) = obj.get("channel_media").and_then(Value::as_array) {
        for item in channels {
            if let Some(ch_obj) = item.as_object() {
                validate_media_field(ch_obj, "media_file")?;
                validate_media_field(ch_obj, "sub_media_file")?;
            }
        }
    }
    Ok(())
}

fn redact_passwords(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if k.eq_ignore_ascii_case("password") {
                    if !v.is_null() && v.as_str() != Some("") {
                        *v = Value::String("***".into());
                    }
                } else {
                    redact_passwords(v);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                redact_passwords(item);
            }
        }
        _ => {}
    }
}

#[derive(Clone)]
struct Simulator {
    engine: Arc<Engine>,
    media: Arc<MediaLibrary>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeviceId {
    /// Device ID returned by create_device or list_devices.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateDeviceInput {
    /// Device ID to update.
    id: String,
    /// Optional new display name.
    #[serde(default)]
    name: Option<String>,
    /// Optional new driver configuration JSON object.
    #[serde(default)]
    config: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeviceAction {
    id: String,
    /// Action listed in the device driver's descriptor.
    action: String,
    #[serde(default = "empty_config")]
    params: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SimulateGbAlarmInput {
    /// Simulator device ID returned by create_device or list_devices, not the SIP device ID.
    id: String,
    alarm: GbAlarmInput,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UniviewEventInput {
    /// Running Uniview device ID.
    id: String,
    /// LiteAPI 6.4 event key, notification path or AlarmType (call list_uniview_events to inspect all events), e.g. alarm, hat_detection, cross_line, people_count_area, heatmap.
    event_type: String,
    /// Device channel number (1-based; default 1).
    #[serde(default)]
    channel: Option<u16>,
    /// Event field overrides (see get_uniview_event_schema), e.g. {"alarm_type":"ChefHatAlarm","source_name":"Kitchen"}.
    #[serde(default)]
    fields: Option<Map<String, Value>>,
    /// Optional base64 JPEG snapshot attached to AlarmPicture / ImageList (up to 3 MiB decoded); omit to use the built-in real scene photo.
    #[serde(default)]
    image_base64: Option<String>,
    /// Attach real scene snapshot images when supported (default true; set false to omit images).
    #[serde(default)]
    include_image: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListUniviewEventsInput {
    /// Optional category filter: alarm, behavior, scene, statistics, structure, fire, heatmap.
    #[serde(default)]
    category: Option<String>,
    /// Optional search keyword matching key, label, notification path or AlarmType.
    #[serde(default)]
    query: Option<String>,
    /// Include full field schemas for every event (default false; use get_uniview_event_schema for one event).
    #[serde(default)]
    include_schemas: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetUniviewEventSchemaInput {
    /// Event key, notification path or AlarmType (e.g. "hat_detection", "CrossLineDetection", "PeopleCount/LineRuleData").
    event_type: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListSdkEventsInput {
    /// Optional category filter (e.g. basic, rule, ai_safety, ai_city, ai_retail, ai_warehouse, face_traffic, capture_stats, classroom, device).
    #[serde(default)]
    category: Option<String>,
    /// Optional search keyword matching event key, name, label, or hex code (e.g. "0x3048", "shelf").
    #[serde(default)]
    query: Option<String>,
    /// Include full payload field schemas for every payload_kind (default: false to keep listing compact; use get_sdk_event_schema for one event).
    #[serde(default)]
    include_schemas: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetSdkEventSchemaInput {
    /// Event key, SDK event name, Chinese label, or hex command code (e.g. "region_stay", "ShelfPlacement", "0x6200").
    event_type: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SimulateEventInput {
    /// Running ItcNetTVSDK device ID.
    id: String,
    /// Event key, event name, Chinese label, or hex command code 0x1001–0x70FF (call list_sdk_events to inspect all 95 latest SDK events).
    event_type: String,
    /// Channel number (1-based, default 1).
    #[serde(default)]
    channel: Option<u32>,
    /// Attach JPEG snapshot images (default true). Automatically enabled if any custom image is provided.
    #[serde(default)]
    include_image: Option<bool>,
    /// Number of events to fire (1–50, default 1).
    #[serde(default)]
    count: Option<u32>,
    /// Interval in ms between burst events (0–5000).
    #[serde(default)]
    interval_ms: Option<u64>,
    /// Arbitrary field overrides merged directly into AlarmInfo (or ChannelInfo for 0x7001). Supports every field of the SDK struct; call get_sdk_event_schema to inspect all fields.
    #[serde(default)]
    fields: Option<Value>,
    /// Alias of fields: raw AlarmInfo JSON object overrides.
    #[serde(default)]
    custom_alarm_info: Option<Value>,
    /// Optional Alarmer overrides (SerialNumber, DeviceName, MacAddress, DeviceIP).
    #[serde(default)]
    custom_alarmer: Option<Value>,
    /// Base64 or data:image/jpeg;base64,... string for PanoramaImg (up to 4 MiB decoded per image).
    #[serde(default)]
    panorama_image_base64: Option<String>,
    /// Base64 or data URI for target/crop snapshot.
    #[serde(default)]
    target_image_base64: Option<String>,
    /// Base64 or data URI for FaceCompare LibFaceImg.
    #[serde(default)]
    lib_face_image_base64: Option<String>,
    /// Base64 or data URI for FaceCompare CapFaceImg.
    #[serde(default)]
    cap_face_image_base64: Option<String>,
    /// Base64 or data URI for PlateInfo PlateImg.
    #[serde(default)]
    plate_image_base64: Option<String>,
    /// Convenience shortcut for Confidence (0.0–1.0).
    #[serde(default)]
    confidence: Option<f64>,
    /// Convenience shortcut for RuleName.
    #[serde(default)]
    rule_name: Option<String>,
    /// Convenience shortcut for StayDurationSec.
    #[serde(default)]
    stay_duration_sec: Option<u32>,
    /// Convenience shortcut for PlateNumber.
    #[serde(default)]
    plate_number: Option<String>,
    /// Convenience shortcut for FaceName.
    #[serde(default)]
    face_name: Option<String>,
    /// Convenience shortcut for FaceLibName.
    #[serde(default)]
    face_lib_name: Option<String>,
    /// Convenience shortcut for Similarity (0–100).
    #[serde(default)]
    similarity: Option<u32>,
    /// Convenience shortcut for PeopleCount.
    #[serde(default)]
    people_count: Option<u32>,
    /// Convenience shortcut for channel online status (0x7001).
    #[serde(default)]
    online: Option<bool>,
    /// Convenience shortcut for exception status (0=recover, 1=trigger).
    #[serde(default)]
    status: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StartAutoEventsMcpInput {
    /// Running ItcNetTVSDK device ID.
    id: String,
    /// Scenario preset: security, campus, traffic, retail, warehouse, classroom, ai_all, capture, custom.
    #[serde(default)]
    scenario: Option<String>,
    /// Optional explicit list of event keys or 0x command codes to cycle through.
    #[serde(default)]
    events: Option<Vec<String>>,
    /// Push interval in milliseconds (500–300000, default 3000).
    #[serde(default)]
    interval_ms: Option<u64>,
    /// Channel number (0 = rotate across all channels, or 1..N for fixed channel).
    #[serde(default)]
    channel: Option<u32>,
    /// Include JPEG snapshots (default true).
    #[serde(default)]
    include_image: Option<bool>,
    /// Max number of events to emit (0 = unlimited).
    #[serde(default)]
    max_count: Option<u64>,
}

impl Simulator {
    async fn run_action(&self, input: DeviceAction) -> Result<Value, sim_engine::Error> {
        if input.action == "switch_media"
            && let Some(obj) = input.params.as_object()
        {
            validate_media_field(obj, "media_file")?;
            validate_media_field(obj, "sub_media_file")?;
        }
        self.engine
            .action(&input.id, &input.action, input.params)
            .await
    }

    fn new(engine: Arc<Engine>, media: Arc<MediaLibrary>) -> Self {
        Self {
            engine,
            media,
            tool_router: Self::tool_router(),
        }
    }
}

fn result<T: serde::Serialize>(
    tool: &'static str,
    value: Result<T, sim_engine::Error>,
) -> CallToolResult {
    tracing::info!(tool, success = value.is_ok(), "MCP tool call");
    match value {
        Ok(data) => CallToolResult::structured(json!({"data": data})),
        Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
    }
}

#[tool_router]
impl Simulator {
    #[tool(
        description = "List registered simulator drivers and their configuration and action schemas."
    )]
    fn list_protocol_drivers(&self) -> CallToolResult {
        result("list_protocol_drivers", Ok(self.engine.drivers()))
    }

    #[tool(
        description = "Get config-free device totals by status and driver, active stream count, bitrate and media count."
    )]
    async fn get_overview(&self) -> CallToolResult {
        result("get_overview", self.overview().await)
    }

    #[tool(
        description = "Find devices by name/ID, driver and status. Returns paged summaries without configuration. Use get_device for details."
    )]
    async fn search_devices(&self, Parameters(input): Parameters<SearchDevices>) -> CallToolResult {
        result(
            "search_devices",
            self.engine
                .list_all_with_state()
                .await
                .map(|devices| input.select(devices)),
        )
    }

    #[tool(
        description = "Get configuration and action schemas for one driver by ID, e.g. rtsp, onvif, gb28181, itc_nettv, uniview or rtmp."
    )]
    fn get_driver_schema(&self, Parameters(input): Parameters<DriverInput>) -> CallToolResult {
        let driver = self
            .engine
            .drivers()
            .into_iter()
            .find(|d| d.id == input.driver)
            .ok_or_else(|| {
                DriverError::Invalid("未知设备驱动，请用 list_protocol_drivers 查看可用驱动".into())
                    .into()
            });
        result("get_driver_schema", driver)
    }

    #[tool(
        description = "Check create_device input against MCP restrictions and driver validation without saving or starting a device. Does not reserve ports or check capacity."
    )]
    fn validate_device(&self, Parameters(input): Parameters<CreateDevice>) -> CallToolResult {
        let check = validate_mcp_device_config(&input.driver, &input.config)
            .and_then(|()| {
                self.engine
                    .validate_create_input(&input.name, &input.driver, &input.config)
            })
            .map(|name| json!({"valid":true, "name":name, "driver":input.driver}));
        result("validate_device", check)
    }

    #[tool(
        description = "List built-in and uploaded media IDs, codecs, audio, frame rates and sizes. Use the ID as media_file, never a filesystem path."
    )]
    fn list_media(&self) -> CallToolResult {
        result("list_media", Ok(self.media_catalog()))
    }

    #[tool(
        description = "List channels reporting runtime status, filtered by id, driver, online or streaming. Returns device_id, one-based channel, GB channel_id if present, online and active_streams. Stopped devices are omitted."
    )]
    async fn list_channels(&self, Parameters(input): Parameters<ListChannels>) -> CallToolResult {
        result("list_channels", self.channels(input).await)
    }

    #[tool(
        description = "Set multiple channels of one running device online or offline. Persists across restarts. Going offline can disconnect streams. Validates the entire selection first, then reports succeeded and failed channels without rollback."
    )]
    async fn batch_set_channel_online(
        &self,
        Parameters(input): Parameters<BatchChannelStatus>,
    ) -> CallToolResult {
        result(
            "batch_set_channel_online",
            self.engine
                .set_channels_online(&input.id, &input.channels, input.online)
                .await,
        )
    }

    #[tool(
        description = "List active streams newest first, optionally by device ID, driver and one-based channel. Returns paged stream identifiers and live counters."
    )]
    async fn list_streams(&self, Parameters(input): Parameters<ListStreams>) -> CallToolResult {
        result("list_streams", self.streams(input).await)
    }

    #[tool(
        description = "Stop one stream using device_id as id and call_id from list_streams, leaving the device running. May take its channel offline. stopped=false means no matching stream."
    )]
    async fn stop_stream(&self, Parameters(input): Parameters<StopStream>) -> CallToolResult {
        result(
            "stop_stream",
            self.engine
                .stop_stream(&input.id, &input.call_id)
                .await
                .map(|stopped| json!({"stopped":stopped})),
        )
    }

    #[tool(
        description = "Set one running device channel online or offline. Going offline disconnects its streams. The setting persists across restarts."
    )]
    async fn set_channel_online(
        &self,
        Parameters(input): Parameters<ChannelStatus>,
    ) -> CallToolResult {
        let params = json!({"channel": input.channel, "online":input.online});
        result(
            "set_channel_online",
            self.engine
                .action(&input.id, "toggle_channel_status", params)
                .await,
        )
    }

    #[tool(
        description = "Change a running device's media, fps (1–60), bitrate_kbps (0–16384) or audio_mode (auto/force_pcma/force_aac/disabled). Defaults to all channels, main stream. Runtime only."
    )]
    async fn switch_media(&self, Parameters(input): Parameters<SwitchMedia>) -> CallToolResult {
        let action = DeviceAction {
            id: input.id,
            action: "switch_media".into(),
            params: json!(input.params),
        };
        result("switch_media", self.run_action(action).await)
    }

    #[tool(
        description = "Update a running device's fault simulation: packet_loss_pct 0–50, burst_loss_len 0–20, delay_ms 0–5000, jitter_ms 0–1000, corrupt_pct 0–20, drop_keyframes or freeze_ms 0–60000. Set enabled=false to disable."
    )]
    async fn set_fault_profile(
        &self,
        Parameters(input): Parameters<SetFaultProfile>,
    ) -> CallToolResult {
        result(
            "set_fault_profile",
            self.engine
                .action(&input.id, "set_fault_profile", json!(input.params))
                .await,
        )
    }

    #[tool(
        description = "List all simulator devices with their configurations and live runtime states. Prefer search_devices for large fleets."
    )]
    async fn list_devices(&self) -> CallToolResult {
        let res = self.engine.list_all_with_state().await.map(|mut list| {
            for dev in &mut list {
                redact_passwords(&mut dev.config);
            }
            list
        });
        result("list_devices", res)
    }

    #[tool(description = "Get one simulator device's full configuration and live runtime state.")]
    async fn get_device(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        let res = self.engine.get_with_state(&input.id).await.map(|mut dev| {
            redact_passwords(&mut dev.config);
            dev
        });
        result("get_device", res)
    }

    #[tool(
        description = "Create one stopped simulator device using a registered driver (rtsp, gb28181, onvif, itc_nettv, uniview, rtmp)."
    )]
    async fn create_device(&self, Parameters(input): Parameters<CreateDevice>) -> CallToolResult {
        if let Err(err) = validate_mcp_device_config(&input.driver, &input.config) {
            return result::<DeviceSpec>("create_device", Err(err));
        }
        let res = self.engine.create(input).await.map(|mut dev| {
            redact_passwords(&mut dev.config);
            dev
        });
        result("create_device", res)
    }

    #[tool(
        description = "Bulk-create 1–200 simulator devices from a template with automatic naming, GB28181 device_id, port, and RTMP target_url increments."
    )]
    async fn bulk_create_devices(
        &self,
        Parameters(input): Parameters<BulkCreateDevicesRequest>,
    ) -> CallToolResult {
        if let Err(err) = validate_mcp_device_config(&input.driver, &input.config) {
            return result::<BulkCreateResult>("bulk_create_devices", Err(err));
        }
        let res = self.engine.bulk_create(input).await.map(|mut bulk| {
            for dev in &mut bulk.created {
                redact_passwords(&mut dev.config);
            }
            bulk
        });
        result("bulk_create_devices", res)
    }

    #[tool(
        description = "Update one simulator device's name and/or configuration (restarts automatically if running)."
    )]
    async fn update_device(
        &self,
        Parameters(input): Parameters<UpdateDeviceInput>,
    ) -> CallToolResult {
        if let Some(ref config) = input.config {
            let existing = match self.engine.get_with_state(&input.id).await {
                Ok(dev) => dev,
                Err(err) => return result::<DeviceSpec>("update_device", Err(err)),
            };
            if let Err(err) = validate_mcp_device_config(&existing.driver, config) {
                return result::<DeviceSpec>("update_device", Err(err));
            }
        }
        let res = self
            .engine
            .update(
                &input.id,
                UpdateDevice {
                    name: input.name,
                    config: input.config,
                },
            )
            .await
            .map(|mut dev| {
                redact_passwords(&mut dev.config);
                dev
            });
        result("update_device", res)
    }

    #[tool(
        description = "Delete one simulator device permanently (stops it first if currently running)."
    )]
    async fn delete_device(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result(
            "delete_device",
            self.engine
                .delete(&input.id)
                .await
                .map(|()| json!({"deleted": true, "id": input.id})),
        )
    }

    #[tool(
        description = "Batch start, stop, delete, or apply set_fault_profile to multiple simulator devices by ID list or filter."
    )]
    async fn batch_devices(
        &self,
        Parameters(input): Parameters<BatchDevicesRequest>,
    ) -> CallToolResult {
        result("batch_devices", self.engine.batch(input).await)
    }

    #[tool(
        description = "Start one configured simulator device. Network destinations are configured by the operator."
    )]
    async fn start_device(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result("start_device", self.engine.start(&input.id).await)
    }

    #[tool(description = "Read the runtime state of one simulator device.")]
    async fn get_device_state(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result("get_device_state", self.engine.snapshot(&input.id).await)
    }

    #[tool(description = "Stop one simulator device while keeping its configuration.")]
    async fn stop_device(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result("stop_device", self.engine.stop(&input.id).await)
    }

    #[tool(description = "Invoke a declared action on one running simulator device.")]
    async fn invoke_device_action(
        &self,
        Parameters(input): Parameters<DeviceAction>,
    ) -> CallToolResult {
        result("invoke_device_action", self.run_action(input).await)
    }

    #[tool(
        description = "List all 95 latest ItcNetTVSDK (lib-msvc-new-1216) event types, hex command codes, categories, and struct names. Use get_sdk_event_schema to inspect every field of a specific event."
    )]
    fn list_sdk_events(&self, Parameters(input): Parameters<ListSdkEventsInput>) -> CallToolResult {
        let mut catalog = sim_proto::itc_sdk_event_catalog();
        let cat_filter = input
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_ascii_lowercase);
        let q_filter = input
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        if let Some(obj) = catalog.as_object_mut() {
            if let Some(events) = obj.get_mut("events").and_then(Value::as_array_mut) {
                events.retain(|ev| {
                    if let Some(ref cat) = cat_filter
                        && ev.get("category").and_then(Value::as_str) != Some(cat.as_str())
                    {
                        return false;
                    }
                    if let Some(ref q) = q_filter {
                        let hay = format!(
                            "{} {} {} {} {}",
                            ev.get("key").and_then(Value::as_str).unwrap_or(""),
                            ev.get("event_name").and_then(Value::as_str).unwrap_or(""),
                            ev.get("label").and_then(Value::as_str).unwrap_or(""),
                            ev.get("command_hex").and_then(Value::as_str).unwrap_or(""),
                            ev.get("struct_name").and_then(Value::as_str).unwrap_or(""),
                        )
                        .to_lowercase();
                        return hay.contains(q);
                    }
                    true
                });
                let total = events.len();
                obj.insert("total_events".into(), json!(total));
            }
            if !input.include_schemas {
                obj.remove("schemas");
            }
        }
        result("list_sdk_events", Ok(catalog))
    }

    #[tool(
        description = "Get the full field schema, default values, and image slots for one ItcNetTVSDK event type (by key, event name, label, or 0x command code)."
    )]
    fn get_sdk_event_schema(
        &self,
        Parameters(input): Parameters<GetSdkEventSchemaInput>,
    ) -> CallToolResult {
        result(
            "get_sdk_event_schema",
            sim_proto::itc_sdk_event_schema(&input.event_type).map_err(sim_engine::Error::from),
        )
    }

    #[tool(
        description = "Simulate and push one or more ItcNetTVSDK events from a running itc_nettv device. Supports all 95 latest SDK events, overriding every single field via `fields`, and uploading local JPEGs as base64 from the client (`*_image_base64`)."
    )]
    async fn simulate_event(
        &self,
        Parameters(input): Parameters<SimulateEventInput>,
    ) -> CallToolResult {
        let mut params = Map::new();
        params.insert("event_type".into(), json!(input.event_type));
        macro_rules! put_opt {
            ($name:literal, $val:expr) => {
                if let Some(v) = $val {
                    params.insert($name.into(), json!(v));
                }
            };
        }
        put_opt!("channel", input.channel);
        put_opt!("include_image", input.include_image);
        put_opt!("count", input.count);
        put_opt!("interval_ms", input.interval_ms);
        put_opt!("fields", input.fields);
        put_opt!("custom_alarm_info", input.custom_alarm_info);
        put_opt!("custom_alarmer", input.custom_alarmer);
        put_opt!("panorama_image_base64", input.panorama_image_base64);
        put_opt!("target_image_base64", input.target_image_base64);
        put_opt!("lib_face_image_base64", input.lib_face_image_base64);
        put_opt!("cap_face_image_base64", input.cap_face_image_base64);
        put_opt!("plate_image_base64", input.plate_image_base64);
        put_opt!("confidence", input.confidence);
        put_opt!("rule_name", input.rule_name);
        put_opt!("stay_duration_sec", input.stay_duration_sec);
        put_opt!("plate_number", input.plate_number);
        put_opt!("face_name", input.face_name);
        put_opt!("face_lib_name", input.face_lib_name);
        put_opt!("similarity", input.similarity);
        put_opt!("people_count", input.people_count);
        put_opt!("online", input.online);
        put_opt!("status", input.status);

        result(
            "simulate_event",
            self.engine
                .action(&input.id, "trigger_event", Value::Object(params))
                .await,
        )
    }

    #[tool(
        description = "Send one GB/T 28181 channel alarm from a registered gb28181 simulator to its configured SIP platform. Returns the sent alarm and its SN; use get_device_state to check details.gb_alarms for later acknowledgments."
    )]
    async fn simulate_gb_alarm(
        &self,
        Parameters(input): Parameters<SimulateGbAlarmInput>,
    ) -> CallToolResult {
        result(
            "simulate_gb_alarm",
            self.engine
                .action(&input.id, "trigger_gb_alarm", json!(input.alarm))
                .await,
        )
    }

    #[tool(
        description = "List all Uniview LiteAPI V5.11 (6.4 事件) notification types, their HTTP paths, subscription Type bits and default AlarmTypes. Use get_uniview_event_schema to inspect fields of one event."
    )]
    fn list_uniview_events(
        &self,
        Parameters(input): Parameters<ListUniviewEventsInput>,
    ) -> CallToolResult {
        let mut catalog = sim_proto::uniview_event_catalog();
        let cat_filter = input
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_ascii_lowercase);
        let q_filter = input
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        if let Some(obj) = catalog.as_object_mut() {
            if let Some(events) = obj.get_mut("events").and_then(Value::as_array_mut) {
                events.retain(|ev| {
                    if let Some(ref cat) = cat_filter
                        && ev.get("category").and_then(Value::as_str) != Some(cat.as_str())
                    {
                        return false;
                    }
                    if let Some(ref q) = q_filter {
                        let hay = format!(
                            "{} {} {} {}",
                            ev.get("key").and_then(Value::as_str).unwrap_or(""),
                            ev.get("label").and_then(Value::as_str).unwrap_or(""),
                            ev.get("notification").and_then(Value::as_str).unwrap_or(""),
                            ev.get("default_alarm_type")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        )
                        .to_lowercase();
                        return hay.contains(q);
                    }
                    true
                });
                let total = events.len();
                obj.insert("total_events".into(), json!(total));
            }
            if !input.include_schemas {
                obj.remove("schemas");
            }
        }
        result("list_uniview_events", Ok(catalog))
    }

    #[tool(
        description = "Get the field schema and defaults for one Uniview LiteAPI 6.4 event (by key, notification path or AlarmType)."
    )]
    fn get_uniview_event_schema(
        &self,
        Parameters(input): Parameters<GetUniviewEventSchemaInput>,
    ) -> CallToolResult {
        result(
            "get_uniview_event_schema",
            sim_proto::uniview_event_schema(&input.event_type).map_err(sim_engine::Error::from),
        )
    }

    #[tool(
        description = "Send one Uniview LiteAPI 6.4 event (alarm, hat/work clothes/sleep/off-duty/climb/fight/fall/loiter/fast-moving/telephone/smoking/reflective clothes/falling objects, cross-line, intrusion, people gathering, object left behind, people count area/line, structure, face, conflagration, temperature, heatmap) from a running uniview device to matching active subscriptions; returns per-subscriber delivery and acknowledgment results."
    )]
    async fn simulate_uniview_event(
        &self,
        Parameters(input): Parameters<UniviewEventInput>,
    ) -> CallToolResult {
        let mut params = Map::from_iter([("event_type".into(), json!(input.event_type))]);
        for (key, value) in [
            ("channel", input.channel.map(|value| json!(value))),
            ("fields", input.fields.map(Value::Object)),
            ("image_base64", input.image_base64.map(Value::String)),
            (
                "include_image",
                input.include_image.map(|value| json!(value)),
            ),
        ] {
            if let Some(value) = value {
                params.insert(key.into(), value);
            }
        }
        result(
            "simulate_uniview_event",
            self.engine
                .action(&input.id, "trigger_uniview_event", Value::Object(params))
                .await,
        )
    }

    #[tool(
        description = "Start scheduled automatic event simulation on a running itc_nettv or uniview device."
    )]
    async fn start_auto_events(
        &self,
        Parameters(input): Parameters<StartAutoEventsMcpInput>,
    ) -> CallToolResult {
        let mut params = Map::new();
        if let Some(v) = input.scenario {
            params.insert("scenario".into(), json!(v));
        }
        if let Some(v) = input.events {
            params.insert("events".into(), json!(v));
        }
        if let Some(v) = input.interval_ms {
            params.insert("interval_ms".into(), json!(v));
        }
        if let Some(v) = input.channel {
            params.insert("channel".into(), json!(v));
        }
        if let Some(v) = input.include_image {
            params.insert("include_image".into(), json!(v));
        }
        if let Some(v) = input.max_count {
            params.insert("max_count".into(), json!(v));
        }
        result(
            "start_auto_events",
            self.engine
                .action(&input.id, "start_auto_events", Value::Object(params))
                .await,
        )
    }

    #[tool(
        description = "Stop scheduled automatic event simulation on a running itc_nettv or uniview device."
    )]
    async fn stop_auto_events(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result(
            "stop_auto_events",
            self.engine
                .action(&input.id, "stop_auto_events", json!({}))
                .await,
        )
    }
}

fn server_info() -> ServerConfig {
    ServerConfig::new(
        ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build(),
    )
    .with_server_info(Implementation::new("VideoSim", env!("CARGO_PKG_VERSION")))
    .with_instructions(
        "VideoSim device simulator MCP server. Start with get_overview and search_devices. Inspect get_driver_schema and list_media before validate_device (dry run). Use list_channels to find channel numbers for list_streams, set_channel_online and batch_set_channel_online. Use list_streams to find call IDs for stop_stream. For running devices use switch_media and set_fault_profile. Use list_protocol_drivers to inspect all drivers, create_device / update_device / delete_device / start_device / stop_device / batch_devices to manage devices, list_sdk_events and get_sdk_event_schema to discover all 95 ItcNetTVSDK events and every struct field, and simulate_event (with `fields` and optional `*_image_base64` uploads) to trigger ItcNetTVSDK events. Use list_uniview_events, get_uniview_event_schema and simulate_uniview_event to send any Uniview LiteAPI 6.4 event from a Uniview device to its active subscribers. Use simulate_gb_alarm to send a GB/T 28181 alarm from a registered device to its configured SIP platform.",
    )
}

const OVERVIEW_URI: &str = "videosim://overview";
const MEDIA_URI: &str = "videosim://media";
const DEVICES_URI: &str = "videosim://devices";
const DRIVERS_URI: &str = "videosim://drivers";
const SDK_EVENTS_URI: &str = "videosim://sdk-events";
const UNIVIEW_EVENTS_URI: &str = "videosim://uniview-events";

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Simulator {
    fn get_info(&self) -> ServerConfig {
        server_info()
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new(OVERVIEW_URI, "Overview").with_mime_type("application/json"),
            Resource::new(MEDIA_URI, "Media").with_mime_type("application/json"),
            Resource::new(DEVICES_URI, "Devices").with_mime_type("application/json"),
            Resource::new(DRIVERS_URI, "Drivers").with_mime_type("application/json"),
            Resource::new(SDK_EVENTS_URI, "ItcNetTVSDK Events (lib-msvc-new-1216)")
                .with_mime_type("application/json"),
            Resource::new(UNIVIEW_EVENTS_URI, "Uniview LiteAPI 6.4 Events (V5.11)")
                .with_mime_type("application/json"),
        ]))
    }

    async fn read_resource(
        &self,
        input: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let body = match input.uri.as_str() {
            OVERVIEW_URI => self
                .overview()
                .await
                .map_err(|err| ErrorData::internal_error(err.to_string(), None))?,
            MEDIA_URI => json!(self.media_catalog()),
            DEVICES_URI => {
                let mut list = self
                    .engine
                    .list_all_with_state()
                    .await
                    .map_err(|err| ErrorData::internal_error(err.to_string(), None))?;
                for dev in &mut list {
                    redact_passwords(&mut dev.config);
                }
                json!(list)
            }
            DRIVERS_URI => json!(self.engine.drivers()),
            SDK_EVENTS_URI => sim_proto::itc_sdk_event_catalog(),
            UNIVIEW_EVENTS_URI => sim_proto::uniview_event_catalog(),
            _ => return Err(ErrorData::invalid_params("Unknown resource", None)),
        };
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(body.to_string(), input.uri).with_mime_type("application/json"),
        ])
        .into())
    }
}

pub fn http_routes(
    engine: Arc<Engine>,
    token: &str,
    cancel: CancellationToken,
    host: &str,
) -> Router {
    let settings = Arc::new(RwLock::new(McpSettings {
        enabled: true,
        auth_enabled: true,
        token: token.to_owned(),
    }));
    http_routes_dynamic(engine, settings, cancel, host)
}

pub fn http_routes_dynamic(
    engine: Arc<Engine>,
    settings: Arc<RwLock<McpSettings>>,
    cancel: CancellationToken,
    host: &str,
) -> Router {
    http_routes_with_media(
        engine,
        Arc::new(MediaLibrary::in_memory()),
        settings,
        cancel,
        host,
    )
}

pub fn http_routes_with_media(
    engine: Arc<Engine>,
    media: Arc<MediaLibrary>,
    settings: Arc<RwLock<McpSettings>>,
    cancel: CancellationToken,
    host: &str,
) -> Router {
    let handler = Simulator::new(engine, media);
    let allowed_hosts: Vec<String> = if host == "0.0.0.0" {
        Vec::new()
    } else if host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") {
        vec!["localhost".into(), "127.0.0.1".into()]
    } else {
        vec!["localhost".into(), "127.0.0.1".into(), host.to_owned()]
    };
    let service = StreamableHttpService::<_, LocalSessionManager>::new(
        move || Ok(handler.clone()),
        Default::default(),
        StreamableHttpServerConfig::default()
            .with_allowed_hosts(allowed_hosts)
            .with_cancellation_token(cancel)
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_max_request_body_bytes(MAX_MCP_BODY_BYTES)
            .enforce_origin_validation(),
    );
    Router::new()
        .route_service("/mcp", service)
        .layer(DefaultBodyLimit::max(MAX_MCP_BODY_BYTES))
        .route_layer(middleware::from_fn_with_state(settings, authenticate))
}

async fn authenticate(
    State(settings): State<Arc<RwLock<McpSettings>>>,
    req: Request,
    next: Next,
) -> Response {
    let (enabled, auth_enabled, token) = {
        let guard = settings.read().unwrap();
        (guard.enabled, guard.auth_enabled, guard.token.clone())
    };
    if !enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !auth_enabled {
        return next.run(req).await;
    }
    if token.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let expected = format!("Bearer {token}");
    let header = req.headers().get(header::AUTHORIZATION);
    if header.is_some_and(|h| bool::from(h.as_bytes().ct_eq(expected.as_bytes()))) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response()
    }
}

struct Bridge(Peer<RoleClient>);

fn bridge_error(err: rmcp::service::ServiceError) -> ErrorData {
    if let rmcp::service::ServiceError::McpError(error) = err {
        return error;
    }
    ErrorData::internal_error("VideoSim MCP endpoint is unavailable", None)
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        server_info()
    }

    async fn list_tools(
        &self,
        input: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.0.list_tools(input).await.map_err(bridge_error)
    }

    async fn call_tool(
        &self,
        input: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.0
            .call_tool(input)
            .await
            .map(CallToolResponse::Complete)
            .map_err(bridge_error)
    }

    async fn list_resources(
        &self,
        input: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.0.list_resources(input).await.map_err(bridge_error)
    }

    async fn read_resource(
        &self,
        input: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.0
            .read_resource(input)
            .await
            .map(ReadResourceResponse::Complete)
            .map_err(bridge_error)
    }
}

pub async fn stdio_bridge(endpoint: &str, token: Option<&str>) -> anyhow::Result<()> {
    let url = url::Url::parse(endpoint)?;
    anyhow::ensure!(
        url.scheme() == "http"
            && matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
            && url.path() == "/mcp"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "MCP stdio bridge requires an IPv4 loopback HTTP /mcp URL"
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint.to_owned());
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        config = config.auth_header(tok);
    }
    let upstream = ClientConfig::default()
        .serve(StreamableHttpClientTransport::with_client(http, config))
        .await?;
    let server = Bridge(upstream.peer().clone())
        .serve(rmcp::transport::stdio())
        .await?;
    server.waiting().await?;
    upstream.cancel().await?;
    Ok(())
}
