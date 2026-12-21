//! Uniview LiteAPI V5.11 (6.4 事件) catalog, field schemas and payload builders.

use serde_json::{Map, Value, json};
use sim_sdk::DriverError;

use crate::calendar::civil_from_days;

pub(crate) const CATALOG_VERSION: &str = "LiteAPI V5.11";
pub(crate) const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;

pub(crate) struct EventDef {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) category: &'static str,
    pub(crate) path: &'static str,
    pub(crate) bit: u8,
    pub(crate) alarm_type: &'static str,
    pub(crate) v11: bool,
}

pub(crate) const EVENTS: &[EventDef] = &[
    EventDef {
        key: "alarm",
        label: "告警事件",
        category: "alarm",
        path: "Alarm",
        bit: 1,
        alarm_type: "MotionAlarmOn",
        v11: false,
    },
    EventDef {
        key: "hat_detection",
        label: "安全帽/厨师帽检测",
        category: "behavior",
        path: "HatDetection",
        bit: 1,
        alarm_type: "SafetyHelmetAlarm",
        v11: false,
    },
    EventDef {
        key: "work_clothes",
        label: "未穿工作服检测",
        category: "behavior",
        path: "WorkClothesDetection",
        bit: 1,
        alarm_type: "WorkClothesAlarm",
        v11: false,
    },
    EventDef {
        key: "sleeping",
        label: "睡岗检测",
        category: "behavior",
        path: "SleepingDetection",
        bit: 1,
        alarm_type: "SleepingDetectionAlarm",
        v11: false,
    },
    EventDef {
        key: "off_duty",
        label: "离岗检测",
        category: "behavior",
        path: "OffDutyDetection",
        bit: 1,
        alarm_type: "OffDutyDetectionAlarm",
        v11: false,
    },
    EventDef {
        key: "climbing",
        label: "攀高检测",
        category: "behavior",
        path: "ClimbingDetection",
        bit: 1,
        alarm_type: "ClimbingDetectionAlarm",
        v11: false,
    },
    EventDef {
        key: "fight",
        label: "打架检测",
        category: "behavior",
        path: "FightDetection",
        bit: 1,
        alarm_type: "FightDetectionAlarm",
        v11: false,
    },
    EventDef {
        key: "fallover",
        label: "跌倒检测",
        category: "behavior",
        path: "FalloverDetection",
        bit: 1,
        alarm_type: "FallOverDetection",
        v11: false,
    },
    EventDef {
        key: "loitering",
        label: "区域徘徊",
        category: "behavior",
        path: "Loitering",
        bit: 1,
        alarm_type: "Loitering",
        v11: false,
    },
    EventDef {
        key: "fast_moving",
        label: "快速移动",
        category: "behavior",
        path: "FastMovingDetection",
        bit: 1,
        alarm_type: "FastMoving",
        v11: false,
    },
    EventDef {
        key: "telephoning",
        label: "打电话检测",
        category: "behavior",
        path: "TelephoningDetection",
        bit: 1,
        alarm_type: "TelephoningAlarm",
        v11: false,
    },
    EventDef {
        key: "smoking",
        label: "吸烟检测",
        category: "behavior",
        path: "SmokingDetection",
        bit: 1,
        alarm_type: "SmokingAlarm",
        v11: false,
    },
    EventDef {
        key: "reflective_clothes",
        label: "反光服检测",
        category: "behavior",
        path: "",
        bit: 1,
        alarm_type: "ReflectiveClothesDetectionAlarm",
        v11: true,
    },
    EventDef {
        key: "falling_objects",
        label: "高空抛物",
        category: "behavior",
        path: "FallingObjectsDetection",
        bit: 1,
        alarm_type: "FallingObjectsDetectionAlarm",
        v11: false,
    },
    EventDef {
        key: "cross_line",
        label: "越界检测",
        category: "scene",
        path: "CrossLineDetection",
        bit: 1,
        alarm_type: "LineDetectorCrossed",
        v11: false,
    },
    EventDef {
        key: "intrusion",
        label: "区域入侵",
        category: "scene",
        path: "IntrusionDetection",
        bit: 1,
        alarm_type: "FieldDetectorObjectsInside",
        v11: false,
    },
    EventDef {
        key: "people_gathering",
        label: "人员聚集",
        category: "scene",
        path: "PeopleGathering",
        bit: 1,
        alarm_type: "PeopleGathering",
        v11: false,
    },
    EventDef {
        key: "object_left_behind",
        label: "物品遗留",
        category: "scene",
        path: "ObjectLeftBehind",
        bit: 1,
        alarm_type: "ObjectLeftBehind",
        v11: false,
    },
    EventDef {
        key: "people_count_area",
        label: "区域人数统计",
        category: "statistics",
        path: "PeopleCount/AreaRuleData",
        bit: 14,
        alarm_type: "",
        v11: false,
    },
    EventDef {
        key: "people_count_line",
        label: "绊线人数统计",
        category: "statistics",
        path: "PeopleCount/LineRuleData",
        bit: 14,
        alarm_type: "",
        v11: false,
    },
    EventDef {
        key: "structure",
        label: "结构化数据",
        category: "structure",
        path: "Structure",
        bit: 5,
        alarm_type: "FieldDetectorObjectsInside",
        v11: false,
    },
    EventDef {
        key: "person_info",
        label: "人脸检测/比对",
        category: "structure",
        path: "PersonInfo",
        bit: 4,
        alarm_type: "",
        v11: false,
    },
    EventDef {
        key: "conflagration",
        label: "火点/烟火检测",
        category: "fire",
        path: "Conflagration",
        bit: 12,
        alarm_type: "ConflagrationAlarm",
        v11: false,
    },
    EventDef {
        key: "temperature",
        label: "温度检测",
        category: "fire",
        path: "TemperatureDetection",
        bit: 12,
        alarm_type: "TemperatureDetectionAlarm",
        v11: false,
    },
    EventDef {
        key: "heatmap",
        label: "热度图",
        category: "heatmap",
        path: "HeatMap",
        bit: 16,
        alarm_type: "",
        v11: false,
    },
];

/// NVR alarm / log type strings (LiteAPI 7.3.1).
pub(crate) const ALARM_TYPES: &[&str] = &[
    "MotionAlarmOn",
    "MotionAlarmOff",
    "VideoLossAlarmOn",
    "VideoLossAlarmOff",
    "MaskImageAlarmOn",
    "MaskImageAlarmOff",
    "InputAlarmOn",
    "InputAlarmOff",
    "AbnormalAudioOn",
    "AbnormalAudioOff",
    "LineDetectorCrossed",
    "ObjectIsRecognized",
    "FieldDetectorObjectsInside",
    "HumanShapeDetect",
    "POSAlarm",
    "ImageTooBlurryOn",
    "ImageTooBlurryOff",
    "GlobalSceneChange",
    "AutoTrackingOn",
    "AutoTrackingOff",
    "ConflagrationAlarm",
    "BodyTemperatureAlarm",
    "NoMaskAlarm",
    "DiskOffline",
    "DiskAbnormal",
    "StorageFailure",
    "StorageFailureCleared",
    "ScheduledRecordingFailure",
    "ScheduledRecordingFailureCleared",
    "IllegalLogin",
    "IPConflict",
    "NetworkDisconnected",
    "RunningOutOfRecordingSpace",
    "RunningOutOfImageSpace",
    "RecordingSpaceUsedUp",
    "ImageSpaceUsedUp",
    "AntiDisassemblyAlarm",
    "AntiDisassemblyAlarmCleared",
    "RAIDDisabled",
    "RAIDDegraded",
    "RecordingSnapshotAbnormal",
    "NetworkDisconnectedCleared",
    "IPConflictCleared",
    "IPOnline",
    "IPCOffline",
    "RAIDRecovered",
    "InitializeRAID",
    "RebuildRAID",
    "PoEPortStatus",
    "NetworkPortStatus",
    "DiskOnline",
    "EnterArea",
    "LeaveArea",
    "Loitering",
    "ObjectRemoved",
    "ObjectLeftBehind",
    "PeopleGathering",
    "FastMoving",
    "FumesAlarm",
    "FlameAndFumesAlarm",
    "AreaPeopleCountingAlarm",
    "SafetyHelmetAlarm",
    "ChefHatAlarm",
    "TelephoningAlarm",
    "SmokingAlarm",
    "WorkClothesAlarm",
    "FaceMatchAlarm",
    "FaceNotMatchAlarm",
    "SmartMotionDetectOn",
    "FallOverAlarm",
    "OffDutyDetectionAlarm",
    "ReflectiveClothesDetectionAlarm",
    "ClimbingDetectionAlarm",
    "SleepingDetectionAlarm",
    "FightDetectionAlarm",
    "VehicleRecognitionMatchListAlarm",
    "VehicleRecognitionMismatchlistAlarm",
    "VehicleDetect",
];

pub(crate) fn resolve(raw: &str) -> Option<&'static EventDef> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    EVENTS.iter().find(|def| {
        def.key.eq_ignore_ascii_case(trimmed)
            || def.path.eq_ignore_ascii_case(trimmed)
            || (!def.alarm_type.is_empty() && def.alarm_type.eq_ignore_ascii_case(trimmed))
    })
}

fn field(name: &str, label: &str, ty: &str, default: Value, description: &str) -> Value {
    json!({
        "name": name,
        "label": label,
        "type": ty,
        "default": default,
        "description": description,
    })
}

fn supports_image(def: &EventDef) -> bool {
    !matches!(
        def.key,
        "alarm" | "heatmap" | "people_count_area" | "people_count_line"
    )
}

pub(crate) fn schema_for(def: &EventDef) -> Value {
    let mut fields = Vec::new();
    match def.key {
        "alarm" => {
            fields.push(field(
                "alarm_type",
                "告警类型 (AlarmType)",
                "string",
                json!(def.alarm_type),
                "LiteAPI 7.3.1 告警类型字符串，如 MotionAlarmOn / VideoLossAlarmOn / DiskOffline",
            ));
            fields.push(field(
                "alarm_src_type",
                "告警源类型 (AlarmSrcType)",
                "string",
                json!("VideoChannel"),
                "告警源类型，如 VideoChannel / InputSwitch",
            ));
            fields.push(field(
                "related_id",
                "关联 ID (RelatedID)",
                "string",
                json!(""),
                "15 位关联 ID，留空自动生成",
            ));
        }
        "conflagration" => {
            fields.push(field(
                "alarm_type",
                "告警类型",
                "string",
                json!(def.alarm_type),
                "AlarmType",
            ));
            fields.push(field(
                "source_name",
                "通道名称",
                "string",
                json!(""),
                "留空使用 CHxx",
            ));
            fields.push(field(
                "longitude",
                "云台经度",
                "number",
                json!(170.36),
                "PTPosition.Longitude",
            ));
            fields.push(field(
                "latitude",
                "云台纬度",
                "number",
                json!(20.66),
                "PTPosition.Latitude",
            ));
            fields.push(field(
                "fire_x",
                "火点 X 坐标",
                "integer",
                json!(5000),
                "万分比 0–9999",
            ));
            fields.push(field(
                "fire_y",
                "火点 Y 坐标",
                "integer",
                json!(5000),
                "万分比 0–9999",
            ));
        }
        "temperature" => {
            fields.push(field(
                "alarm_type",
                "告警类型",
                "string",
                json!(def.alarm_type),
                "AlarmType",
            ));
            fields.push(field(
                "rule_type",
                "规则类型",
                "integer",
                json!(1),
                "1 全屏 2 单规则 3 对比规则",
            ));
            fields.push(field(
                "alarm_condition",
                "触发条件",
                "integer",
                json!(2),
                "1 低于 2 高于 3 匹配",
            ));
            fields.push(field(
                "value_type",
                "值类型",
                "integer",
                json!(1),
                "1 最高温 2 最低温 3 平均温 4 温差 5 变化率",
            ));
            fields.push(field(
                "alarm_value",
                "告警值",
                "number",
                json!(58.5),
                "摄氏度或摄氏度/分钟",
            ));
            fields.push(field(
                "threshold",
                "告警阈值",
                "number",
                json!(55.0),
                "摄氏度或摄氏度/分钟",
            ));
        }
        "heatmap" => {
            fields.push(field(
                "width",
                "图像宽",
                "integer",
                json!(352),
                "热度图网格宽度",
            ));
            fields.push(field(
                "height",
                "图像高",
                "integer",
                json!(288),
                "热度图网格高度",
            ));
            fields.push(field(
                "heat_value",
                "热度值 (0–255)",
                "integer",
                json!(128),
                "填充到热度图网格的字节值",
            ));
        }
        "people_count_area" => {
            fields.push(field(
                "area_id",
                "区域 ID",
                "integer",
                json!(1),
                "AreaRuleDataList[].AreaID",
            ));
            fields.push(field(
                "object_num",
                "区域当前人数",
                "integer",
                json!(20),
                "AreaRuleDataList[].ObjectNum",
            ));
        }
        "people_count_line" => {
            fields.push(field(
                "line_id",
                "绊线 ID",
                "integer",
                json!(1),
                "LineRuleDataList[].LineID",
            ));
            fields.push(field(
                "object_in",
                "进入人数",
                "integer",
                json!(3),
                "配置时间内进入人数",
            ));
            fields.push(field(
                "object_out",
                "离开人数",
                "integer",
                json!(2),
                "配置时间内离开人数",
            ));
            fields.push(field(
                "total_in",
                "进入总人数",
                "integer",
                json!(120),
                "TotalIn",
            ));
            fields.push(field(
                "total_out",
                "离开总人数",
                "integer",
                json!(115),
                "TotalOut",
            ));
        }
        "structure" => {
            fields.push(field(
                "alarm_type",
                "告警类型",
                "string",
                json!(def.alarm_type),
                "AlarmType",
            ));
            fields.push(field(
                "source_name",
                "告警源名称",
                "string",
                json!(""),
                "留空使用 CHxx",
            ));
            fields.push(field(
                "plate_no",
                "车牌号",
                "string",
                json!("浙A00000"),
                "VehicleInfoList[].PlateAttributeInfo.PlateNo",
            ));
            fields.push(field(
                "related_id",
                "关联 ID",
                "string",
                json!(""),
                "15 位关联 ID，留空自动生成",
            ));
        }
        "person_info" => {
            fields.push(field(
                "related_id",
                "关联 ID",
                "string",
                json!(""),
                "15 位关联 ID，留空自动生成",
            ));
            fields.push(field(
                "channel_name",
                "抓拍通道名称",
                "string",
                json!(""),
                "留空使用 CHxx",
            ));
            fields.push(field("similarity", "相似度", "integer", json!(92), "0–100"));
            fields.push(field(
                "person_id",
                "人员 ID",
                "integer",
                json!(1),
                "人员库 ID",
            ));
            fields.push(field(
                "temperature",
                "体温 (°C)",
                "number",
                json!(36.5),
                "FaceAttr.Temperature",
            ));
        }
        "smoking" => {
            fields.push(field(
                "alarm_type",
                "告警类型",
                "string",
                json!(def.alarm_type),
                "AlarmType",
            ));
            fields.push(field(
                "source_name",
                "告警源名称",
                "string",
                json!(""),
                "留空使用 CHxx",
            ));
            fields.push(field(
                "related_id",
                "关联 ID",
                "string",
                json!(""),
                "15 位关联 ID，留空自动生成",
            ));
        }
        _ => {
            fields.push(field(
                "alarm_type",
                "告警类型",
                "string",
                json!(def.alarm_type),
                "AlarmType",
            ));
            fields.push(field(
                "source_name",
                "告警源名称",
                "string",
                json!(""),
                "留空使用 CHxx",
            ));
            fields.push(field(
                "related_id",
                "关联 ID",
                "string",
                json!(""),
                "15 位关联 ID，留空自动生成",
            ));
            if def.key == "fast_moving" {
                fields.push(field(
                    "target_type",
                    "检测目标类型",
                    "string",
                    json!("3"),
                    "3 行人 4 鼠",
                ));
            }
            if matches!(
                def.key,
                "hat_detection"
                    | "work_clothes"
                    | "sleeping"
                    | "off_duty"
                    | "climbing"
                    | "fight"
                    | "fallover"
                    | "loitering"
                    | "fast_moving"
                    | "telephoning"
                    | "falling_objects"
            ) {
                fields.push(field(
                    "target_position",
                    "目标位置",
                    "string",
                    json!("138,315;282,684"),
                    "万分比矩形 左上;右下",
                ));
            }
        }
    }
    json!({
        "event_type": def.key,
        "label": def.label,
        "category": def.category,
        "path": def.path,
        "notification": notification_path(def),
        "category_bit": def.bit,
        "default_alarm_type": def.alarm_type,
        "fields": fields,
        "supports_image": supports_image(def),
    })
}

pub(crate) fn notification_path(def: &EventDef) -> String {
    if def.v11 {
        "/LAPI/V1.1/System/Event/Notification".into()
    } else {
        format!("/LAPI/V1.0/System/Event/Notification/{}", def.path)
    }
}

pub(crate) fn scenarios() -> Value {
    json!([
        { "id": "security", "label": "周界安防巡检" },
        { "id": "safety", "label": "安全生产合规" },
        { "id": "behavior", "label": "人员行为分析" },
        { "id": "crowd", "label": "客流与热度统计" },
        { "id": "fire", "label": "消防与测温" },
        { "id": "structure", "label": "人脸与结构化" },
        { "id": "all", "label": "全事件轮询" },
    ])
}

pub(crate) fn scenario_events(id: &str) -> Vec<&'static str> {
    match id {
        "security" => vec![
            "cross_line",
            "intrusion",
            "loitering",
            "fast_moving",
            "alarm",
        ],
        "safety" => vec![
            "hat_detection",
            "work_clothes",
            "reflective_clothes",
            "smoking",
            "telephoning",
        ],
        "behavior" => vec![
            "sleeping",
            "off_duty",
            "climbing",
            "fight",
            "fallover",
            "falling_objects",
        ],
        "crowd" => vec![
            "people_gathering",
            "people_count_area",
            "people_count_line",
            "heatmap",
        ],
        "fire" => vec!["conflagration", "temperature"],
        "structure" => vec!["person_info", "structure", "object_left_behind"],
        "all" => EVENTS.iter().map(|def| def.key).collect(),
        _ => vec![
            "cross_line",
            "intrusion",
            "loitering",
            "fast_moving",
            "alarm",
        ],
    }
}

pub(crate) fn catalog() -> Value {
    let categories = json!([
        { "id": "all", "label": "全部" },
        { "id": "alarm", "label": "告警事件" },
        { "id": "behavior", "label": "人员行为" },
        { "id": "scene", "label": "周界 / 场景" },
        { "id": "statistics", "label": "人数统计" },
        { "id": "structure", "label": "结构化 / 人脸" },
        { "id": "fire", "label": "火点 / 温度" },
        { "id": "heatmap", "label": "热度图" },
    ]);
    let events: Vec<Value> = EVENTS
        .iter()
        .map(|def| {
            json!({
                "key": def.key,
                "label": def.label,
                "category": def.category,
                "path": def.path,
                "notification": notification_path(def),
                "category_bit": def.bit,
                "default_alarm_type": def.alarm_type,
                "supports_image": supports_image(def),
            })
        })
        .collect();
    let mut schemas = Map::new();
    for def in EVENTS {
        schemas.insert(def.key.into(), schema_for(def));
    }
    json!({
        "catalog_version": CATALOG_VERSION,
        "total_events": events.len(),
        "categories": categories,
        "scenarios": scenarios(),
        "events": events,
        "schemas": schemas,
        "alarm_types": ALARM_TYPES,
    })
}

pub(crate) fn event_schema(raw: &str) -> Result<Value, DriverError> {
    let def =
        resolve(raw).ok_or_else(|| DriverError::Invalid(format!("未知的宇视事件类型: {raw}")))?;
    Ok(schema_for(def))
}

pub(crate) struct BuildCtx<'a> {
    pub(crate) channel: u16,
    pub(crate) device_id: &'a str,
    pub(crate) now: u64,
    pub(crate) seq: u64,
    pub(crate) related_id: String,
    pub(crate) image: Option<(&'a str, usize)>,
}

impl BuildCtx<'_> {
    fn source_name(&self) -> String {
        format!("CH{:02}", self.channel)
    }
    fn device_id(&self) -> String {
        if self.device_id.len() > 32 {
            self.device_id[..32].to_owned()
        } else {
            self.device_id.to_owned()
        }
    }
    fn ymdhms(&self) -> String {
        let secs = self.now % 86400;
        let (y, m, d) = civil_from_days((self.now / 86400) as i64);
        format!(
            "{y:04}{m:02}{d:02}{:02}{:02}{:02}",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        )
    }
    fn iso_ms(&self) -> String {
        let secs = self.now % 86400;
        let (y, m, d) = civil_from_days((self.now / 86400) as i64);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        )
    }
}

fn image_entry(ctx: &BuildCtx, index: u32, image_type: u32) -> Value {
    match ctx.image {
        Some((b64, len)) => json!({
            "Index": index,
            "Type": image_type,
            "Format": 0,
            "Width": 320,
            "Height": 180,
            "CaptureTime": ctx.now,
            "CaptureTimeStr": ctx.iso_ms(),
            "Size": len,
            "Data": b64,
        }),
        None => json!({
            "Index": index,
            "Type": image_type,
            "Format": 0,
            "Width": 320,
            "Height": 180,
            "CaptureTime": ctx.now,
            "Size": 0,
            "Data": "",
        }),
    }
}

fn alarm_picture(ctx: &BuildCtx) -> Value {
    if ctx.image.is_none() {
        return json!({"ImageNum": 0, "ImageList": []});
    }
    json!({"ImageNum": 1, "ImageList": [image_entry(ctx, 0, 1)]})
}

fn targets_info(position: &str) -> Value {
    json!({
        "TargetsInfoNum": 1,
        "TargetsInfoList": [{"Index": 1, "ImageID": 0, "Position": position}],
    })
}

fn ov_str(overrides: &Map<String, Value>, key: &str) -> Option<String> {
    overrides
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}
fn ov_i64(overrides: &Map<String, Value>, key: &str, default: i64) -> i64 {
    overrides
        .get(key)
        .and_then(Value::as_i64)
        .unwrap_or(default)
}
fn ov_f64(overrides: &Map<String, Value>, key: &str, default: f64) -> f64 {
    overrides
        .get(key)
        .and_then(Value::as_f64)
        .unwrap_or(default)
}

const SPECIAL_FIELDS: &[&str] = &[
    "alarm_type",
    "source_name",
    "related_id",
    "device_id",
    "target_position",
    "target_type",
    "alarm_src_type",
    "longitude",
    "latitude",
    "fire_x",
    "fire_y",
    "rule_type",
    "alarm_condition",
    "value_type",
    "alarm_value",
    "threshold",
    "width",
    "height",
    "heat_value",
    "area_id",
    "object_num",
    "line_id",
    "object_in",
    "object_out",
    "total_in",
    "total_out",
    "plate_no",
    "channel_name",
    "similarity",
    "person_id",
    "temperature",
];

pub(crate) struct Built {
    pub(crate) key: &'static str,
    pub(crate) label: &'static str,
    pub(crate) bit: u8,
    pub(crate) seq: u64,
    pub(crate) alarm_type: String,
    pub(crate) payload: Map<String, Value>,
    pub(crate) v11: bool,
}

pub(crate) fn notification_path_by_key(key: &str) -> String {
    EVENTS
        .iter()
        .find(|def| def.key == key)
        .map(notification_path)
        .unwrap_or_else(|| "/LAPI/V1.0/System/Event/Notification/Alarm".into())
}

fn alarm_type_of(def: &EventDef, overrides: &Map<String, Value>) -> String {
    ov_str(overrides, "alarm_type")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| def.alarm_type.to_owned())
}

fn alarm_fields_base(
    def: &EventDef,
    ctx: &BuildCtx,
    overrides: &Map<String, Value>,
) -> Map<String, Value> {
    let source_name = ov_str(overrides, "source_name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| ctx.source_name());
    let related_id = ov_str(overrides, "related_id")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| ctx.related_id.clone());
    let mut m = Map::new();
    m.insert("AlarmType".into(), json!(alarm_type_of(def, overrides)));
    m.insert("TimeStamp".into(), json!(ctx.now));
    m.insert("Seq".into(), json!(ctx.seq));
    m.insert("SourceID".into(), json!(ctx.channel));
    m.insert("SourceName".into(), json!(source_name));
    m.insert("RelatedID".into(), json!(related_id));
    m.insert("DeviceID".into(), json!(ctx.device_id()));
    m
}

fn simple_alarm(
    def: &EventDef,
    ctx: &BuildCtx,
    overrides: &Map<String, Value>,
) -> Map<String, Value> {
    let mut payload = alarm_fields_base(def, ctx, overrides);
    let position = ov_str(overrides, "target_position").unwrap_or_else(|| "138,315;282,684".into());
    if matches!(
        def.key,
        "loitering"
            | "fast_moving"
            | "telephoning"
            | "hat_detection"
            | "sleeping"
            | "off_duty"
            | "climbing"
            | "fight"
            | "fallover"
            | "work_clothes"
            | "falling_objects"
    ) {
        payload.insert("AlarmPicture".into(), alarm_picture(ctx));
        payload.insert("TargetsInfo".into(), targets_info(&position));
    } else if matches!(def.key, "cross_line" | "intrusion") {
        payload.remove("Seq");
        payload.remove("SourceID");
        payload.remove("SourceName");
        payload.remove("DeviceID");
        if ctx.image.is_some() {
            payload.insert("AlarmPicture".into(), alarm_picture(ctx));
        }
    } else if matches!(def.key, "people_gathering" | "object_left_behind") {
        payload.remove("Seq");
        payload.remove("SourceID");
        payload.remove("SourceName");
        payload.insert("DeviceCode".into(), json!(ctx.device_id()));
        if ctx.image.is_some() {
            let mut pic = alarm_picture(ctx);
            if let Some(list) = pic.get_mut("ImageList").and_then(Value::as_array_mut) {
                for item in list {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("DataType".into(), json!(0));
                    }
                }
            }
            payload.insert("AlarmPicture".into(), pic);
        }
    } else {
        payload.insert("AlarmPicture".into(), alarm_picture(ctx));
    }
    if def.key == "loitering" {
        payload.insert("DeviceCode".into(), json!(ctx.device_id()));
    }
    if def.key == "fast_moving" {
        payload.insert(
            "TargetType".into(),
            json!(ov_str(overrides, "target_type").unwrap_or_else(|| "3".into())),
        );
    }
    payload
}

pub(crate) fn build(
    def: &'static EventDef,
    ctx: &BuildCtx,
    overrides: &Map<String, Value>,
) -> Built {
    let mut payload = Map::new();
    let alarm_type = alarm_type_of(def, overrides);
    match def.key {
        "alarm" => {
            let src_type =
                ov_str(overrides, "alarm_src_type").unwrap_or_else(|| "VideoChannel".into());
            payload.insert(
                "AlarmInfo".into(),
                json!({
                    "AlarmType": alarm_type,
                    "TimeStamp": ctx.now,
                    "AlarmSrcID": ctx.channel,
                    "AlarmSrcType": src_type,
                    "RelatedID": ov_str(overrides, "related_id").filter(|s| !s.is_empty()).unwrap_or_else(|| ctx.related_id.clone()),
                    "DeviceID": ctx.device_id(),
                }),
            );
            payload.insert(
                "RelatedObjects".into(),
                json!({"ObjectNum": 0, "ObjectList": []}),
            );
        }
        "conflagration" => {
            let mut base = alarm_fields_base(def, ctx, overrides);
            base.insert("AlarmType".into(), json!(alarm_type));
            let fx = ov_i64(overrides, "fire_x", 5000).clamp(0, 9999);
            let fy = ov_i64(overrides, "fire_y", 5000).clamp(0, 9999);
            let mut pic = alarm_picture(ctx);
            if let Some(list) = pic.get_mut("ImageList").and_then(Value::as_array_mut) {
                for item in list {
                    if let Some(obj) = item.as_object_mut() {
                        obj.remove("CaptureTimeStr");
                    }
                }
            }
            base.insert(
                "Conflagration".into(),
                json!({
                    "PTPosition": {
                        "Longitude": ov_f64(overrides, "longitude", 170.36),
                        "Latitude": ov_f64(overrides, "latitude", 20.66),
                    },
                    "Num": 1,
                    "ConflagrationChannelInfoList": [{
                        "ChannelID": ctx.channel,
                        "LensView": 60.0,
                        "Num": 1,
                        "FirePointsInfoList": [{
                            "ID": 1,
                            "Num": 4,
                            "PointList": [
                                {"X": fx, "Y": fy},
                                {"X": (fx + 585).min(9999), "Y": fy},
                                {"X": (fx + 585).min(9999), "Y": (fy + 729).min(9999)},
                                {"X": fx, "Y": (fy + 729).min(9999)},
                            ],
                        }],
                        "AlarmPicture": pic,
                    }],
                }),
            );
            payload = base;
        }
        "temperature" => {
            let mut base = alarm_fields_base(def, ctx, overrides);
            base.remove("Seq");
            base.remove("SourceID");
            base.remove("SourceName");
            let mut pic = alarm_picture(ctx);
            if let Some(list) = pic.get_mut("ImageList").and_then(Value::as_array_mut) {
                for item in list {
                    if let Some(obj) = item.as_object_mut() {
                        obj.remove("CaptureTimeStr");
                    }
                }
            }
            base.insert(
                "TemperatureAlarmInfo".into(),
                json!({
                    "RuleType": ov_i64(overrides, "rule_type", 1),
                    "RuleId": 1,
                    "AlarmCondition": ov_i64(overrides, "alarm_condition", 2),
                    "ValueType": ov_i64(overrides, "value_type", 1),
                    "AlarmValue": ov_f64(overrides, "alarm_value", 58.5),
                    "Threshold": ov_f64(overrides, "threshold", 55.0),
                    "ChannelNum": 1,
                    "TemperatureChannelInfoList": [{
                        "ChannelID": ctx.channel,
                        "AlarmPicture": pic,
                    }],
                }),
            );
            payload = base;
        }
        "heatmap" => {
            let width = ov_i64(overrides, "width", 352).clamp(1, 1920) as usize;
            let height = ov_i64(overrides, "height", 288).clamp(1, 1080) as usize;
            let value = ov_i64(overrides, "heat_value", 128).clamp(0, 255) as u8;
            let raw = vec![value; width * height];
            payload.insert("ChannelID".into(), json!(ctx.channel.saturating_sub(1)));
            payload.insert("Width".into(), json!(width));
            payload.insert("Height".into(), json!(height));
            payload.insert("HeatDataLen".into(), json!(raw.len()));
            payload.insert("HeatData".into(), json!(base64_encode(&raw)));
        }
        "people_count_area" => {
            payload.insert("TimeStamp".into(), json!(ctx.now));
            payload.insert("Seq".into(), json!(ctx.seq));
            payload.insert("DeviceID".into(), json!(ctx.device_id()));
            payload.insert("ChannelID".into(), json!(ctx.channel.saturating_sub(1)));
            payload.insert("AreaNum".into(), json!(1));
            payload.insert(
                "AreaRuleDataList".into(),
                json!([{
                    "AreaID": ov_i64(overrides, "area_id", 1),
                    "ObjectNum": ov_i64(overrides, "object_num", 20),
                }]),
            );
        }
        "people_count_line" => {
            payload.insert("TimeStamp".into(), json!(ctx.now));
            payload.insert("Seq".into(), json!(ctx.seq));
            payload.insert("DeviceID".into(), json!(ctx.device_id()));
            payload.insert("ChannelID".into(), json!(ctx.channel.saturating_sub(1)));
            payload.insert("SourceType".into(), json!("VideoChannel"));
            payload.insert("LineNum".into(), json!(1));
            let now = ctx.ymdhms();
            payload.insert(
                "LineRuleDataList".into(),
                json!([{
                    "LineID": ov_i64(overrides, "line_id", 1),
                    "BeginPassTime": now,
                    "EndPassTime": now,
                    "ObjectIn": ov_i64(overrides, "object_in", 3),
                    "ObjectOut": ov_i64(overrides, "object_out", 2),
                    "TotalBeginTime": now,
                    "TotalIn": ov_i64(overrides, "total_in", 120),
                    "TotalOut": ov_i64(overrides, "total_out", 115),
                }]),
            );
        }
        "structure" => {
            let source_name = ov_str(overrides, "source_name")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.source_name());
            let plate_no = ov_str(overrides, "plate_no").unwrap_or_else(|| "浙A00000".into());
            let mut pic = alarm_picture(ctx);
            if let Some(list) = pic.get_mut("ImageList").and_then(Value::as_array_mut) {
                for item in list {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("ChannelID".into(), json!(ctx.channel));
                        obj.remove("CaptureTimeStr");
                    }
                }
            }
            let mut image_list = pic
                .get("ImageList")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (i, item) in image_list.iter_mut().enumerate() {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("Index".into(), json!(i + 1));
                }
            }
            let attach_index: u32 = if image_list.is_empty() { 0 } else { 1 };
            payload.insert("AlarmType".into(), json!(alarm_type));
            payload.insert("TimeStamp".into(), json!(ctx.now));
            payload.insert("Seq".into(), json!(ctx.seq));
            payload.insert("SrcID".into(), json!(ctx.channel));
            payload.insert("SrcName".into(), json!(source_name));
            payload.insert("DeviceID".into(), json!(ctx.device_id()));
            payload.insert(
                "RelatedID".into(),
                json!(
                    ov_str(overrides, "related_id")
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| ctx.related_id.clone())
                ),
            );
            payload.insert("NotificationType".into(), json!(0));
            payload.insert(
                "StructureInfo".into(),
                json!({
                    "ObjInfo": {
                        "FaceNum": 1,
                        "FaceInfoList": [{
                            "FaceID": 1,
                            "Position": "138,315;282,684",
                            "SmallPicAttachIndex": attach_index,
                            "LargePicAttachIndex": attach_index,
                            "AttributeInfo": {
                                "Gender": 1,
                                "AgeRange": 3,
                                "GlassFlag": 1,
                                "MaskFlag": 1,
                                "Temperature": 36.5,
                            },
                        }],
                        "PersonNum": 1,
                        "PersonInfoList": [{
                            "PersonID": 1,
                            "FaceIDForPersonID": "1",
                            "Position": "138,315;282,684",
                            "SmallPicAttachIndex": attach_index,
                            "LargePicAttachIndex": attach_index,
                            "AttributeInfo": {
                                "Gender": 1,
                                "AgeRange": 3,
                                "MaskFlag": 1,
                                "SleevesLength": 2,
                                "CoatColor": 4,
                                "TrousersLength": 2,
                                "TrousersColor": 0,
                                "ShoesTubeLength": 2,
                                "HairLength": 2,
                                "BagFlag": 2,
                                "MovingDirection": 4,
                            },
                        }],
                        "NonMotorVehicleNum": 0,
                        "NonMotorVehicleInfoList": [],
                        "VehicleNum": 1,
                        "VehicleInfoList": [{
                            "ID": 1,
                            "Position": "2500,3000;6200,7200",
                            "SmallPicAttachIndex": attach_index,
                            "LargePicAttachIndex": attach_index,
                            "VehicleAttributeInfo": {
                                "Type": 1,
                                "Color": 1,
                                "VehicleBrand": "VideoSim",
                                "VehicleBrandType": "sedan",
                                "ImageDirection": 0,
                            },
                            "PlateAttributeInfo": {
                                "PlatePicAttachIndex": attach_index,
                                "PlateNo": plate_no,
                                "Position": "3200,5800;5200,6400",
                                "Color": 1,
                                "Type": "02",
                                "PlateStatus": 0,
                                "PlateConfidence": 95,
                                "CharConfidence": "90,90,90,90,90,90,90",
                                "PlateCoincide": 0,
                            },
                        }],
                    },
                    "ImageNum": image_list.len(),
                    "ImageInfoList": image_list,
                }),
            );
            payload.insert("FinishFaceNum".into(), json!(0));
            payload.insert("FinishFaceList".into(), json!([]));
        }
        "person_info" => {
            let channel_name = ov_str(overrides, "channel_name")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.source_name());
            let small = match ctx.image {
                Some((b64, len)) => {
                    json!({"Size": len, "Data": b64, "Type": 0, "LastChange": ctx.now})
                }
                None => json!({"Size": 0, "Data": "", "Type": 0, "LastChange": ctx.now}),
            };
            payload.insert("DeviceID".into(), json!(ctx.device_id()));
            payload.insert(
                "PersonEventInfo".into(),
                json!({
                    "ID": ctx.seq,
                    "Timestamp": ctx.now,
                    "NotificationType": 0,
                    "FaceInfoNum": 1,
                    "FaceInfoList": [{
                        "RecordID": ctx.seq,
                        "Type": 1,
                        "RelatedID": ov_str(overrides, "related_id").filter(|s| !s.is_empty()).unwrap_or_else(|| ctx.related_id.clone()),
                        "PassingTime": ctx.now,
                        "ChannelName": channel_name,
                        "ChannelID": ctx.channel,
                        "CompareInfo": {
                            "Similarity": ov_i64(overrides, "similarity", 92).clamp(0, 100),
                            "PersonInfo": {"PersonID": ov_i64(overrides, "person_id", 1).max(1)},
                            "FaceAttr": {
                                "NoseStyle": 1,
                                "Temperature": ov_f64(overrides, "temperature", 36.5),
                            },
                            "SnapshotImage": {
                                "BigImage": small.clone(),
                                "SmallImage": small,
                            },
                            "Area": {"left": 138, "top": 315, "right": 282, "bottom": 684},
                        },
                    }],
                }),
            );
        }
        "smoking" => {
            let mut base = alarm_fields_base(def, ctx, overrides);
            base.insert("AlarmType".into(), json!(alarm_type));
            base.insert("DeviceID".into(), json!(ctx.device_id()));
            base.insert(
                "SourceName".into(),
                json!(
                    ov_str(overrides, "source_name")
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| ctx.source_name())
                ),
            );
            let mut pic = alarm_picture(ctx);
            if let Some(list) = pic.get_mut("ImageList").and_then(Value::as_array_mut) {
                for item in list {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("DataType".into(), json!(0));
                        obj.remove("CaptureTimeStr");
                    }
                }
            }
            base.insert(
                "SmokingDetection".into(),
                json!({
                    "ChannelNum": 1,
                    "SmokingDetectionChannelInfoList": [{
                        "ChannelID": ctx.channel,
                        "Num": 1,
                        "FirePointsInfoList": [{
                            "ID": 1,
                            "Num": 4,
                            "PointList": [
                                {"X": 4220, "Y": 5261},
                                {"X": 4805, "Y": 5261},
                                {"X": 4805, "Y": 5990},
                                {"X": 4220, "Y": 5990},
                            ],
                        }],
                        "AlarmPicture": pic,
                    }],
                }),
            );
            payload = base;
        }
        "reflective_clothes" => {
            let source_name = ov_str(overrides, "source_name")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.source_name());
            let related_id = ov_str(overrides, "related_id")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| ctx.related_id.clone());
            let image_list: Vec<Value> = match ctx.image {
                Some((b64, len)) => vec![json!({
                    "Index": 0,
                    "Type": 1,
                    "ChannelID": ctx.channel,
                    "Format": 0,
                    "Width": 320,
                    "Height": 180,
                    "CaptureTime": ctx.now,
                    "CaptureTimeStr": ctx.iso_ms(),
                    "DataType": 0,
                    "Size": len,
                    "Data": b64,
                })],
                None => vec![],
            };
            payload.insert(
                "EventInfo".into(),
                json!({
                    "Reference": "",
                    "Type": alarm_type,
                    "TimeStamp": ctx.now,
                    "Seq": ctx.seq,
                    "SrcID": ctx.channel,
                    "SourceType": "VideoChannel",
                    "SrcName": source_name,
                    "RelatedID": related_id,
                }),
            );
            payload.insert("ImageNum".into(), json!(image_list.len()));
            payload.insert("ImageList".into(), json!(image_list));
        }
        _ => {
            payload = simple_alarm(def, ctx, overrides);
        }
    }

    // Apply generic deep overrides for any remaining custom keys.
    for (k, v) in overrides {
        if SPECIAL_FIELDS.contains(&k.as_str()) || v.is_null() {
            continue;
        }
        match (payload.get_mut(k), v) {
            (Some(Value::Object(existing)), Value::Object(patch)) => {
                for (pk, pv) in patch {
                    if !pv.is_null() {
                        existing.insert(pk.clone(), pv.clone());
                    }
                }
            }
            _ => {
                payload.insert(k.clone(), v.clone());
            }
        }
    }

    Built {
        key: def.key,
        label: def.label,
        bit: def.bit,
        seq: ctx.seq,
        alarm_type,
        payload,
        v11: def.v11,
    }
}

fn base64_encode(input: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(input)
}
