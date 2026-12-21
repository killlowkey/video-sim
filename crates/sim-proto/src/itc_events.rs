//! Complete ItcNetTVSDK (lib-msvc-new-1216) event catalog, payload schemas,
//! base64/local-file image loader, and full-field JSON builder.

use serde_json::{Map, Value, json};
use sim_sdk::DriverError;

use crate::event_images::{self, PixelRect};

pub(crate) const MAX_UPLOAD_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const CLASSROOM_STATS_MAGIC: u32 = 0x3154_5343; // "CST1"

#[derive(Clone, Copy)]
pub(crate) struct EventDef {
    pub(crate) key: &'static str,
    pub(crate) command: u32,
    pub(crate) event_name: &'static str,
    pub(crate) label: &'static str,
    pub(crate) category: &'static str,
    pub(crate) payload_kind: &'static str,
}

pub(crate) const KNOWN_EVENTS: &[EventDef] = &[
    // Basic alarms (0x1001 - 0x1008) -> NET_AlarmBasicInfo_S
    EventDef {
        key: "motion_detect",
        command: 0x1001,
        event_name: "MotionDetect",
        label: "移动侦测",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "occlusion",
        command: 0x1002,
        event_name: "Occlusion",
        label: "视频遮挡",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "anomaly",
        command: 0x1003,
        event_name: "Anomaly",
        label: "通用异常报警",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "audio",
        command: 0x1004,
        event_name: "AudioAlarm",
        label: "声音报警",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "alarm_input",
        command: 0x1005,
        event_name: "AlarmInput",
        label: "IO报警输入",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "alarm_output",
        command: 0x1006,
        event_name: "AlarmOutput",
        label: "IO报警输出",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "flash",
        command: 0x1007,
        event_name: "FlashAlarm",
        label: "闪光灯报警",
        category: "basic",
        payload_kind: "basic",
    },
    EventDef {
        key: "pir",
        command: 0x1008,
        event_name: "PirAlarm",
        label: "PIR红外报警",
        category: "basic",
        payload_kind: "basic",
    },
    // Rule alarms (0x2001 - 0x200C) -> NET_AlarmRuleInfo_S
    EventDef {
        key: "line_crossing",
        command: 0x2001,
        event_name: "LineCrossing",
        label: "越界侦测",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "intrusion",
        command: 0x2002,
        event_name: "Intrusion",
        label: "区域入侵",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "enter_region",
        command: 0x2003,
        event_name: "EnterRegion",
        label: "进入区域",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "leave_region",
        command: 0x2004,
        event_name: "LeaveRegion",
        label: "离开区域",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "object_removal",
        command: 0x2005,
        event_name: "ObjectRemoval",
        label: "物品拿取",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "unattended_object",
        command: 0x2006,
        event_name: "UnattendedObject",
        label: "物品遗留",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "key_area_stay",
        command: 0x2007,
        event_name: "KeyAreaAbnormalStay",
        label: "重点区域异常滞留",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "danger_zone_stay",
        command: 0x2008,
        event_name: "DangerZoneStay",
        label: "危险区域滞留",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "danger_zone_approach",
        command: 0x2009,
        event_name: "DangerZoneApproach",
        label: "危险区域靠近",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "kitchen_unrelated",
        command: 0x200A,
        event_name: "KitchenUnrelatedPerson",
        label: "后厨无关人员进入",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "access_control_abnormal",
        command: 0x200B,
        event_name: "AccessControlAbnormal",
        label: "门禁异常通行",
        category: "rule",
        payload_kind: "rule",
    },
    EventDef {
        key: "rooftop_stay",
        command: 0x200C,
        event_name: "RooftopStay",
        label: "天台滞留",
        category: "rule",
        payload_kind: "rule",
    },
    // AI person & face (0x3001 - 0x3008)
    EventDef {
        key: "face_detect",
        command: 0x3001,
        event_name: "FaceDetect",
        label: "人脸侦测",
        category: "face_traffic",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "face_capture",
        command: 0x3002,
        event_name: "FaceCapture",
        label: "AI人脸抓拍",
        category: "face_traffic",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "crowd_gathering",
        command: 0x3003,
        event_name: "CrowdGathering",
        label: "人员聚集",
        category: "ai_safety",
        payload_kind: "region_trigger",
    },
    EventDef {
        key: "loitering",
        command: 0x3004,
        event_name: "Loitering",
        label: "徘徊侦测",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "person_fall",
        command: 0x3005,
        event_name: "PersonFall",
        label: "人员倒地",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "running",
        command: 0x3006,
        event_name: "Running",
        label: "快速奔跑",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "face_compare",
        command: 0x3007,
        event_name: "FaceCompare",
        label: "人脸比对",
        category: "face_traffic",
        payload_kind: "face_compare",
    },
    EventDef {
        key: "parking_detect",
        command: 0x3008,
        event_name: "ParkingDetect",
        label: "停车侦测",
        category: "face_traffic",
        payload_kind: "ai_object",
    },
    // AI behavior / safety / campus / city (0x3020 - 0x3044)
    EventDef {
        key: "sleep_on_duty",
        command: 0x3020,
        event_name: "SleepOnDuty",
        label: "睡岗",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "leave_post",
        command: 0x3021,
        event_name: "LeavePost",
        label: "离岗",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "smoking",
        command: 0x3022,
        event_name: "Smoking",
        label: "抽烟",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "phone_usage",
        command: 0x3023,
        event_name: "PhoneUsage",
        label: "玩手机",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "helmet_missing",
        command: 0x3024,
        event_name: "HelmetMissing",
        label: "未戴安全帽",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "no_reflective_vest",
        command: 0x3025,
        event_name: "NoReflectiveVest",
        label: "未穿反光衣",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "smoke_fire",
        command: 0x3026,
        event_name: "SmokeFire",
        label: "烟火检测",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "person_trip",
        command: 0x3027,
        event_name: "PersonTrip",
        label: "人员绊倒",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "ebike_elevator",
        command: 0x3028,
        event_name: "ElectricVehicleInElevator",
        label: "电瓶车进电梯",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "garbage_exposure",
        command: 0x3029,
        event_name: "GarbageExposure",
        label: "垃圾暴露",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "garbage_overflow",
        command: 0x302A,
        event_name: "GarbageOverflow",
        label: "垃圾满溢",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "manhole_cover",
        command: 0x302B,
        event_name: "ManholeCoverAbnormal",
        label: "井盖异常",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "fence_climbing",
        command: 0x302C,
        event_name: "FenceClimbing",
        label: "翻越围栏",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "bare_soil",
        command: 0x302D,
        event_name: "BareSoil",
        label: "黄土裸露",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "hole_protection_bar",
        command: 0x302E,
        event_name: "HoleProtectionBar",
        label: "洞口防护栏",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "pedestrian_intrusion",
        command: 0x302F,
        event_name: "PedestrianIntrusion",
        label: "行人入侵",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "high_altitude_seatbelt",
        command: 0x3030,
        event_name: "HighAltitudeSeatbelt",
        label: "高空安全带",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "construction_occupy_road",
        command: 0x3031,
        event_name: "ConstructionOccupyRoad",
        label: "施工占道",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "emergency_lane_occupancy",
        command: 0x3032,
        event_name: "EmergencyLaneOccupancy",
        label: "应急车道占用",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "reverse_direction",
        command: 0x3033,
        event_name: "ReverseDirection",
        label: "逆行识别",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "non_motor_intrusion",
        command: 0x3034,
        event_name: "NonMotorVehicleIntrusion",
        label: "非机动车入侵",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "road_ponding",
        command: 0x3035,
        event_name: "RoadPonding",
        label: "道路积水",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "congestion",
        command: 0x3036,
        event_name: "Congestion",
        label: "拥堵识别",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "illegal_lane_change",
        command: 0x3037,
        event_name: "IllegalLaneChange",
        label: "违法变道",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "scene_change",
        command: 0x3038,
        event_name: "SceneChange",
        label: "场景变更",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "open_flame",
        command: 0x3039,
        event_name: "OpenFlame",
        label: "明火识别",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "climb_detection",
        command: 0x303A,
        event_name: "ClimbDetection",
        label: "攀爬识别",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "open_flame_leave",
        command: 0x303B,
        event_name: "OpenFlameLeave",
        label: "明火离人",
        category: "ai_safety",
        payload_kind: "region_trigger",
    },
    EventDef {
        key: "long_time_stay",
        command: 0x303C,
        event_name: "LongTimeStay",
        label: "长时间滞留",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "channel_occupation",
        command: 0x303D,
        event_name: "ChannelOccupation",
        label: "通道占用",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "queue_crowding",
        command: 0x303E,
        event_name: "QueueCrowding",
        label: "排队拥堵",
        category: "ai_city",
        payload_kind: "region_trigger",
    },
    EventDef {
        key: "social_relationship",
        command: 0x303F,
        event_name: "SocialRelationship",
        label: "社交关系分析",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "fight_detection",
        command: 0x3040,
        event_name: "FightDetection",
        label: "打架斗殴",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "fire_equipment_abnormal",
        command: 0x3041,
        event_name: "FireEquipmentAbnormal",
        label: "消防设施异常",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "mouse_infestation",
        command: 0x3042,
        event_name: "MouseInfestation",
        label: "鼠患识别",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "kitchen_clothing",
        command: 0x3043,
        event_name: "KitchenClothing",
        label: "后厨穿戴规范",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "pet_recognition",
        command: 0x3044,
        event_name: "PetRecognition",
        label: "宠物识别",
        category: "ai_city",
        payload_kind: "ai_object",
    },
    // Smart retail dedicated payloads (0x3045, 0x3046, 0x3048, 0x3049)
    EventDef {
        key: "flow_heat_statistics",
        command: 0x3045,
        event_name: "FlowHeatStatistics",
        label: "客流热力统计",
        category: "ai_retail",
        payload_kind: "flow_heat",
    },
    EventDef {
        key: "bar_counter_hygiene",
        command: 0x3046,
        event_name: "BarCounterHygiene",
        label: "吧台卫生检查",
        category: "ai_retail",
        payload_kind: "bar_counter",
    },
    EventDef {
        key: "region_stay",
        command: 0x3048,
        event_name: "RegionStay",
        label: "区域停留识别",
        category: "ai_retail",
        payload_kind: "region_stay",
    },
    EventDef {
        key: "shelf_placement",
        command: 0x3049,
        event_name: "ShelfPlacement",
        label: "货架摆放识别",
        category: "ai_retail",
        payload_kind: "shelf_placement",
    },
    // Smart warehouse / industrial park (0x304A - 0x304D) -> NET_AlarmAiObjectInfo_S
    EventDef {
        key: "damage_detection",
        command: 0x304A,
        event_name: "DamageDetection",
        label: "货物破损检测",
        category: "ai_warehouse",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "storage_slot_goods",
        command: 0x304B,
        event_name: "StorageSlotGoods",
        label: "库位货物检测",
        category: "ai_warehouse",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "package_zone",
        command: 0x304C,
        event_name: "PackageZone",
        label: "分类包裹分区管理",
        category: "ai_warehouse",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "goods_misplaced",
        command: 0x304D,
        event_name: "GoodsMisplaced",
        label: "货物错放识别",
        category: "ai_warehouse",
        payload_kind: "ai_object",
    },
    // AI audio (0x3050 - 0x3052)
    EventDef {
        key: "audio_anomaly",
        command: 0x3050,
        event_name: "AudioAnomaly",
        label: "音频异常",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "audio_sudden_rise",
        command: 0x3051,
        event_name: "AudioSuddenRise",
        label: "声强陡升",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    EventDef {
        key: "audio_sudden_drop",
        command: 0x3052,
        event_name: "AudioSuddenDrop",
        label: "声强突降",
        category: "ai_safety",
        payload_kind: "ai_object",
    },
    // Traffic / plate (0x4001 - 0x4003) -> NET_AlarmPlateInfo_S
    EventDef {
        key: "plate_recognition",
        command: 0x4001,
        event_name: "PlateRecognition",
        label: "车牌识别",
        category: "face_traffic",
        payload_kind: "plate",
    },
    EventDef {
        key: "illegal_parking",
        command: 0x4002,
        event_name: "IllegalParking",
        label: "违章停车",
        category: "face_traffic",
        payload_kind: "plate",
    },
    EventDef {
        key: "traffic_congestion",
        command: 0x4003,
        event_name: "TrafficCongestion",
        label: "交通拥堵",
        category: "face_traffic",
        payload_kind: "plate",
    },
    // Device exceptions (0x5001 - 0x5005) -> NET_AlarmExceptionInfo_S
    EventDef {
        key: "disk_full",
        command: 0x5001,
        event_name: "DiskFull",
        label: "硬盘满",
        category: "device",
        payload_kind: "exception",
    },
    EventDef {
        key: "disk_error",
        command: 0x5002,
        event_name: "DiskError",
        label: "硬盘坏",
        category: "device",
        payload_kind: "exception",
    },
    EventDef {
        key: "net_broken",
        command: 0x5003,
        event_name: "NetBroken",
        label: "网络断开",
        category: "device",
        payload_kind: "exception",
    },
    EventDef {
        key: "ip_conflict",
        command: 0x5004,
        event_name: "IpConflict",
        label: "IP冲突",
        category: "device",
        payload_kind: "exception",
    },
    EventDef {
        key: "video_loss",
        command: 0x5005,
        event_name: "VideoLoss",
        label: "视频丢失",
        category: "device",
        payload_kind: "exception",
    },
    // Statistics (0x6001 - 0x6002) -> NET_AlarmStatisticsInfo_S
    EventDef {
        key: "people_flow",
        command: 0x6001,
        event_name: "PeopleFlowStatistics",
        label: "人流统计",
        category: "capture_stats",
        payload_kind: "statistics",
    },
    EventDef {
        key: "people_density",
        command: 0x6002,
        event_name: "PeopleDensityStatistics",
        label: "人员密度统计",
        category: "capture_stats",
        payload_kind: "statistics",
    },
    // Capture (0x6101 - 0x6105) -> NET_AlarmCaptureInfo_S
    EventDef {
        key: "capture_people",
        command: 0x6101,
        event_name: "CapturePeople",
        label: "行人抓拍",
        category: "capture_stats",
        payload_kind: "capture_people",
    },
    EventDef {
        key: "capture_face",
        command: 0x6102,
        event_name: "CaptureFace",
        label: "人脸抓拍",
        category: "capture_stats",
        payload_kind: "capture_face",
    },
    EventDef {
        key: "capture_vehicle",
        command: 0x6103,
        event_name: "CaptureVehicle",
        label: "机动车抓拍",
        category: "capture_stats",
        payload_kind: "capture_vehicle",
    },
    EventDef {
        key: "capture_non_motor",
        command: 0x6104,
        event_name: "CaptureNonMotor",
        label: "非机动车抓拍",
        category: "capture_stats",
        payload_kind: "capture_vehicle",
    },
    EventDef {
        key: "capture_social",
        command: 0x6105,
        event_name: "CaptureSocial",
        label: "社交关系抓拍",
        category: "capture_stats",
        payload_kind: "capture_people",
    },
    // Classroom AI analysis stats (0x6200 - 0x6202)
    EventDef {
        key: "classroom_stats_counters",
        command: 0x6200,
        event_name: "ClassroomStatsCounters",
        label: "课堂累计计数",
        category: "classroom",
        payload_kind: "classroom_counters",
    },
    EventDef {
        key: "classroom_stats_segments",
        command: 0x6201,
        event_name: "ClassroomStatsSegments",
        label: "课堂行为段",
        category: "classroom",
        payload_kind: "classroom_segments",
    },
    EventDef {
        key: "classroom_stats_alerts",
        command: 0x6202,
        event_name: "ClassroomStatsAlerts",
        label: "课堂AI预警",
        category: "classroom",
        payload_kind: "classroom_alerts",
    },
    // Channel status notify (0x7001) -> NET_ChannelInfo_S
    EventDef {
        key: "channel_status",
        command: 0x7001,
        event_name: "ChannelStatus",
        label: "通道上下线",
        category: "device",
        payload_kind: "channel_status",
    },
];

pub(crate) fn scenario_events(scenario: &str) -> &'static [&'static str] {
    match scenario.trim().to_ascii_lowercase().as_str() {
        "security" => &[
            "motion_detect",
            "line_crossing",
            "intrusion",
            "enter_region",
            "fence_climbing",
            "unattended_object",
        ],
        "campus" => &[
            "fight_detection",
            "climb_detection",
            "person_fall",
            "rooftop_stay",
            "danger_zone_stay",
            "smoking",
            "kitchen_unrelated",
            "kitchen_clothing",
            "open_flame",
            "crowd_gathering",
        ],
        "traffic" => &[
            "plate_recognition",
            "illegal_parking",
            "traffic_congestion",
            "reverse_direction",
            "emergency_lane_occupancy",
            "capture_vehicle",
        ],
        "retail" => &[
            "flow_heat_statistics",
            "bar_counter_hygiene",
            "region_stay",
            "shelf_placement",
            "people_flow",
        ],
        "warehouse" => &[
            "damage_detection",
            "storage_slot_goods",
            "package_zone",
            "goods_misplaced",
            "helmet_missing",
            "smoke_fire",
        ],
        "classroom" => &[
            "classroom_stats_counters",
            "classroom_stats_segments",
            "classroom_stats_alerts",
        ],
        "ai_all" => &[
            "smoke_fire",
            "open_flame",
            "open_flame_leave",
            "helmet_missing",
            "no_reflective_vest",
            "person_fall",
            "smoking",
            "phone_usage",
            "sleep_on_duty",
            "leave_post",
            "ebike_elevator",
            "face_compare",
            "fight_detection",
            "flow_heat_statistics",
            "region_stay",
            "shelf_placement",
            "damage_detection",
        ],
        "capture" => &[
            "capture_face",
            "capture_people",
            "capture_vehicle",
            "capture_non_motor",
            "face_compare",
            "people_flow",
            "people_density",
        ],
        _ => &[
            "motion_detect",
            "line_crossing",
            "intrusion",
            "smoke_fire",
            "helmet_missing",
            "plate_recognition",
            "face_compare",
            "capture_face",
            "people_flow",
        ],
    }
}

pub(crate) fn payload_kind_for_command(cmd: u32) -> &'static str {
    if let Some(def) = KNOWN_EVENTS.iter().find(|d| d.command == cmd) {
        return def.payload_kind;
    }
    match cmd {
        0x1000..=0x10FF => "basic",
        0x2000..=0x20FF => "rule",
        0x3003 | 0x303B | 0x303E => "region_trigger",
        0x3007 => "face_compare",
        0x3045 => "flow_heat",
        0x3046 => "bar_counter",
        0x3048 => "region_stay",
        0x3049 => "shelf_placement",
        0x3000..=0x3FFF => "ai_object",
        0x4000..=0x40FF => "plate",
        0x5000..=0x50FF => "exception",
        0x6000..=0x60FF => "statistics",
        0x6102 => "capture_face",
        0x6103 | 0x6104 => "capture_vehicle",
        0x6100..=0x61FF => "capture_people",
        0x6200 => "classroom_counters",
        0x6201 => "classroom_segments",
        0x6202 => "classroom_alerts",
        0x7001 => "channel_status",
        _ => "ai_object",
    }
}

pub(crate) fn struct_name_for_kind(kind: &str) -> &'static str {
    match kind {
        "basic" => "NET_AlarmBasicInfo_S",
        "rule" => "NET_AlarmRuleInfo_S",
        "region_trigger" => "NET_AlarmRegionTriggerInfo_S",
        "face_compare" => "NET_AlarmFaceCompareInfo_S",
        "flow_heat" => "NET_AlarmFlowHeatInfo_S",
        "bar_counter" => "NET_AlarmBarCounterInfo_S",
        "region_stay" => "NET_AlarmRegionStayInfo_S",
        "shelf_placement" => "NET_AlarmShelfPlacementInfo_S",
        "ai_object" => "NET_AlarmAiObjectInfo_S",
        "plate" => "NET_AlarmPlateInfo_S",
        "exception" => "NET_AlarmExceptionInfo_S",
        "statistics" => "NET_AlarmStatisticsInfo_S",
        "capture_people" | "capture_face" | "capture_vehicle" => "NET_AlarmCaptureInfo_S",
        "classroom_counters" => "NET_ClassroomStatsCounters_S",
        "classroom_segments" => "NET_ClassroomStatsSegments_S",
        "classroom_alerts" => "NET_ClassroomStatsAlerts_S",
        "channel_status" => "NET_ChannelInfo_S",
        _ => "NET_AlarmAiObjectInfo_S",
    }
}

pub(crate) fn resolve_event(raw: &str) -> Result<(u32, String, String, &'static str), DriverError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DriverError::Invalid("事件类型不能为空".into()));
    }
    if let Some(def) = KNOWN_EVENTS.iter().find(|d| {
        d.key.eq_ignore_ascii_case(trimmed)
            || d.event_name.eq_ignore_ascii_case(trimmed)
            || d.label == trimmed
    }) {
        return Ok((
            def.command,
            def.event_name.into(),
            def.label.into(),
            def.payload_kind,
        ));
    }
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u32>().ok()
    };
    let Some(cmd) = parsed else {
        return Err(DriverError::Invalid(format!(
            "不支持的事件类型 {trimmed}，请使用预设名称或 0x1001–0x70FF 命令码"
        )));
    };
    if !(0x1000..=0x70FF).contains(&cmd) {
        return Err(DriverError::Invalid(
            "自定义事件命令码须在 0x1000–0x70FF 之间".into(),
        ));
    }
    if let Some(def) = KNOWN_EVENTS.iter().find(|d| d.command == cmd) {
        return Ok((
            def.command,
            def.event_name.into(),
            def.label.into(),
            def.payload_kind,
        ));
    }
    let hex_name = format!("Custom_0x{cmd:04X}");
    Ok((
        cmd,
        hex_name.clone(),
        hex_name,
        payload_kind_for_command(cmd),
    ))
}

fn field_spec(name: &str, label: &str, ty: &str, default: Value, description: &str) -> Value {
    json!({
        "name": name,
        "label": label,
        "type": ty,
        "default": default,
        "description": description,
    })
}

fn image_slot(
    key: &str,
    label: &str,
    base64_field: &str,
    len_field: &str,
    param_base64: &str,
    max_bytes: usize,
) -> Value {
    json!({
        "key": key,
        "label": label,
        "base64_field": base64_field,
        "len_field": len_field,
        "param_base64": param_base64,
        "max_bytes": max_bytes,
    })
}

pub(crate) fn payload_schema_for_kind(kind: &str) -> Value {
    let sample_cmd = KNOWN_EVENTS
        .iter()
        .find(|def| def.payload_kind == kind)
        .map(|def| def.command);
    payload_schema_for_event(kind, sample_cmd)
}

fn payload_schema_for_event(kind: &str, command: Option<u32>) -> Value {
    let scene = command.and_then(event_images::for_itc_command);
    let rect = scene
        .map(|s| {
            if matches!(command, Some(0x3001 | 0x3002 | 0x3007 | 0x6102)) {
                s.face_box()
            } else {
                s.target_box
            }
        })
        .unwrap_or(PixelRect {
            left: 140,
            top: 110,
            right: 440,
            bottom: 340,
        });
    let (pano_w, pano_h) = scene
        .map(|s| (s.panorama.width, s.panorama.height))
        .unwrap_or((512, 342));
    let (region_x, region_y) = rect.itc_region_pct(pano_w, pano_h);
    let struct_name = struct_name_for_kind(kind);
    let (fields, image_slots) = match kind {
        "basic" => (
            vec![
                field_spec(
                    "AlarmInputNumber",
                    "报警输入口",
                    "integer",
                    json!(1),
                    "触发的报警输入口编号",
                ),
                field_spec(
                    "AlarmOutputNumber",
                    "报警输出口掩码",
                    "json",
                    json!([1]),
                    "触发的报警输出口数组(0/1)",
                ),
                field_spec(
                    "AlarmRelateChannel",
                    "关联录像通道",
                    "json",
                    json!([1]),
                    "触发关联录像的通道掩码数组(0/1)",
                ),
                field_spec(
                    "Channel",
                    "报警通道掩码",
                    "json",
                    json!([1]),
                    "发生报警的通道掩码数组(0/1)",
                ),
                field_spec(
                    "DiskNumber",
                    "异常硬盘掩码",
                    "json",
                    json!([0]),
                    "发生报警的硬盘掩码数组(0/1)",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![image_slot(
                "panorama",
                "全景抓拍图",
                "PanoramaImgBase64",
                "PanoramaImgLen",
                "panorama_image_base64",
                1024 * 1024,
            )],
        ),
        "rule" => (
            vec![
                field_spec(
                    "RuleID",
                    "规则 ID",
                    "integer",
                    json!(1),
                    "区域/绊线规则编号",
                ),
                field_spec(
                    "RuleType",
                    "规则类型",
                    "integer",
                    json!(0),
                    "0 表示与 AlarmType 命令码一致",
                ),
                field_spec(
                    "RuleName",
                    "规则名称",
                    "string",
                    json!("警戒区1"),
                    "自定义规则名称",
                ),
                field_spec("TargetID", "目标 ID", "integer", json!(1), "目标跟踪编号"),
                field_spec(
                    "ObjectType",
                    "目标类型",
                    "integer",
                    json!(1),
                    "0:未知 1:人 2:车 3:非机动车",
                ),
                field_spec(
                    "Confidence",
                    "置信度",
                    "number",
                    json!(0.95),
                    "检测置信度 0.0–1.0",
                ),
                field_spec(
                    "StayDurationSec",
                    "滞留/徘徊时长 (秒)",
                    "integer",
                    json!(15),
                    "滞留/徘徊类事件持续秒数",
                ),
                field_spec(
                    "Left",
                    "目标框 Left",
                    "integer",
                    json!(rect.left),
                    "识别框左上角 X",
                ),
                field_spec(
                    "Top",
                    "目标框 Top",
                    "integer",
                    json!(rect.top),
                    "识别框左上角 Y",
                ),
                field_spec(
                    "Right",
                    "目标框 Right",
                    "integer",
                    json!(rect.right),
                    "识别框右下角 X",
                ),
                field_spec(
                    "Bottom",
                    "目标框 Bottom",
                    "integer",
                    json!(rect.bottom),
                    "识别框右下角 Y",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "panorama",
                    "全景抓拍图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
                image_slot(
                    "target",
                    "目标特写图",
                    "TargetImgBase64",
                    "TargetImgLen",
                    "target_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "region_trigger" => (
            vec![
                field_spec(
                    "ObjectType",
                    "目标类型",
                    "integer",
                    json!(1),
                    "0:未知 1:人 2:车",
                ),
                field_spec(
                    "Confidence",
                    "置信度",
                    "number",
                    json!(0.93),
                    "检测置信度 0.0–1.0",
                ),
                field_spec(
                    "ObjectID",
                    "目标 ID",
                    "string",
                    json!("sim-obj-1"),
                    "目标标识字符串",
                ),
                field_spec(
                    "Left",
                    "目标框 Left",
                    "integer",
                    json!(rect.left),
                    "识别框 Left",
                ),
                field_spec(
                    "Top",
                    "目标框 Top",
                    "integer",
                    json!(rect.top),
                    "识别框 Top",
                ),
                field_spec(
                    "Right",
                    "目标框 Right",
                    "integer",
                    json!(rect.right),
                    "识别框 Right",
                ),
                field_spec(
                    "Bottom",
                    "目标框 Bottom",
                    "integer",
                    json!(rect.bottom),
                    "识别框 Bottom",
                ),
                field_spec(
                    "Regions",
                    "触发区域明细 (Regions)",
                    "json",
                    json!([{
                        "RuleID": 1,
                        "PeopleCount": 6,
                        "PointCount": 4,
                        "PointX": [100.0, 900.0, 900.0, 100.0],
                        "PointY": [100.0, 100.0, 700.0, 700.0]
                    }]),
                    "最多 4 个触发区域，每项含 RuleID/PeopleCount/PointCount/PointX/PointY",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "panorama",
                    "全景抓拍图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
                image_slot(
                    "target",
                    "报警特写小图",
                    "ImgDataBase64",
                    "ImgLen",
                    "target_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "face_compare" => (
            vec![
                field_spec("EventId", "事件 ID", "integer", json!(1), "人脸比对事件 ID"),
                field_spec(
                    "CompareResult",
                    "比对结果",
                    "integer",
                    json!(1),
                    "0:不匹配 1:匹配",
                ),
                field_spec(
                    "Similarity",
                    "相似度 (0–100)",
                    "integer",
                    json!(92),
                    "人脸比对相似度百分比",
                ),
                field_spec("FaceID", "人脸 ID", "integer", json!(1001), "底库人脸编号"),
                field_spec(
                    "FaceName",
                    "人员姓名",
                    "string",
                    json!("张三"),
                    "底库人员名称",
                ),
                field_spec(
                    "FaceLibName",
                    "目标库名称",
                    "string",
                    json!("重点人员库"),
                    "人脸底库名称",
                ),
                field_spec(
                    "LibFacePath",
                    "底库人脸路径",
                    "string",
                    json!("/faces/lib/1.jpg"),
                    "底库人脸文件路径",
                ),
                field_spec(
                    "CapFacePath",
                    "抓拍人脸路径",
                    "string",
                    json!("/faces/cap/1.jpg"),
                    "抓拍人脸文件路径",
                ),
                field_spec(
                    "CapImagePath",
                    "抓拍原图路径",
                    "string",
                    json!("/faces/full/1.jpg"),
                    "抓拍全景文件路径",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "lib_face",
                    "底库人脸图",
                    "LibFaceImgBase64",
                    "LibFaceImgLen",
                    "lib_face_image_base64",
                    2 * 1024 * 1024,
                ),
                image_slot(
                    "cap_face",
                    "抓拍人脸图",
                    "CapFaceImgBase64",
                    "CapFaceImgLen",
                    "cap_face_image_base64",
                    2 * 1024 * 1024,
                ),
                image_slot(
                    "panorama",
                    "全景原图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "flow_heat" => (
            vec![
                field_spec(
                    "PeopleCount",
                    "人头总数",
                    "integer",
                    json!(5),
                    "当前画面人头总数",
                ),
                field_spec(
                    "Targets",
                    "人头目标明细 (Targets)",
                    "json",
                    json!([
                        { "ObjectType": 1, "Confidence": 0.94, "Left": 160, "Top": 120, "Right": 240, "Bottom": 220, "TrackId": 101 },
                        { "ObjectType": 1, "Confidence": 0.91, "Left": 420, "Top": 150, "Right": 500, "Bottom": 260, "TrackId": 102 }
                    ]),
                    "最多 8 个目标，每项含 ObjectType/Confidence/Left/Top/Right/Bottom/TrackId",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![image_slot(
                "panorama",
                "全景抓拍图",
                "PanoramaImgBase64",
                "PanoramaImgLen",
                "panorama_image_base64",
                1024 * 1024,
            )],
        ),
        "bar_counter" => (
            vec![
                field_spec(
                    "Regions",
                    "不合格区域明细 (Regions)",
                    "json",
                    json!([{
                        "RuleID": 1,
                        "PointCount": 4,
                        "PointX": [120.0, 760.0, 760.0, 120.0],
                        "PointY": [200.0, 200.0, 620.0, 620.0],
                        "Category": "吧台杂物"
                    }]),
                    "最多 4 个不合格区域，含 RuleID/PointCount/PointX/PointY/Category",
                ),
                field_spec(
                    "Targets",
                    "不合格目标明细 (Targets)",
                    "json",
                    json!([{
                        "ObjectType": 1,
                        "Confidence": 0.90,
                        "Left": 220,
                        "Top": 260,
                        "Right": 360,
                        "Bottom": 420,
                        "TrackId": 11
                    }]),
                    "最多 8 个不合格目标，含 ObjectType/Confidence/Left/Top/Right/Bottom/TrackId",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![image_slot(
                "panorama",
                "全景抓拍图",
                "PanoramaImgBase64",
                "PanoramaImgLen",
                "panorama_image_base64",
                1024 * 1024,
            )],
        ),
        "region_stay" => (
            vec![
                field_spec(
                    "StayDurationSec",
                    "停留时长 (秒)",
                    "integer",
                    json!(45),
                    "人员在区域内停留时长（秒）",
                ),
                field_spec(
                    "PeopleCount",
                    "停留人员总数",
                    "integer",
                    json!(2),
                    "停留人员总数",
                ),
                field_spec(
                    "Targets",
                    "停留人员明细 (Targets)",
                    "json",
                    json!([{
                        "ObjectType": 1,
                        "Confidence": 0.93,
                        "Left": 200,
                        "Top": 140,
                        "Right": 380,
                        "Bottom": 520,
                        "TrackId": 21
                    }]),
                    "最多 8 个目标，含 ObjectType/Confidence/Left/Top/Right/Bottom/TrackId",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "panorama",
                    "全景抓拍图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
                image_slot(
                    "target",
                    "目标特写图",
                    "TargetImgBase64",
                    "TargetImgLen",
                    "target_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "shelf_placement" => (
            vec![
                field_spec(
                    "OutOfStock",
                    "缺货区域明细 (OutOfStock)",
                    "json",
                    json!([{
                        "RuleID": 1,
                        "PointCount": 4,
                        "PointX": [80.0, 420.0, 420.0, 80.0],
                        "PointY": [120.0, 120.0, 420.0, 420.0],
                        "Category": "矿泉水"
                    }]),
                    "最多 4 个缺货区域，含 RuleID/PointCount/PointX/PointY/Category",
                ),
                field_spec(
                    "Misplaced",
                    "摆放错误区域明细 (Misplaced)",
                    "json",
                    json!([{
                        "RuleID": 2,
                        "PointCount": 4,
                        "PointX": [460.0, 820.0, 820.0, 460.0],
                        "PointY": [120.0, 120.0, 420.0, 420.0],
                        "Category": "零食区混放"
                    }]),
                    "最多 4 个摆放错误区域，含 RuleID/PointCount/PointX/PointY/Category",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![image_slot(
                "panorama",
                "全景抓拍图",
                "PanoramaImgBase64",
                "PanoramaImgLen",
                "panorama_image_base64",
                1024 * 1024,
            )],
        ),
        "ai_object" => (
            vec![
                field_spec(
                    "ObjectType",
                    "目标类型",
                    "integer",
                    json!(1),
                    "0:未知 1:人 2:车 3:非机动车 4:烟火/物体",
                ),
                field_spec(
                    "Confidence",
                    "置信度",
                    "number",
                    json!(0.95),
                    "检测置信度 0.0–1.0",
                ),
                field_spec(
                    "ObjectID",
                    "目标 ID",
                    "string",
                    json!("sim-obj-1"),
                    "目标标识字符串",
                ),
                field_spec(
                    "StayDurationSec",
                    "滞留/徘徊时长 (秒)",
                    "integer",
                    json!(0),
                    "滞留/徘徊类事件时长秒数",
                ),
                field_spec(
                    "Left",
                    "目标框 Left",
                    "integer",
                    json!(rect.left),
                    "识别框 Left",
                ),
                field_spec(
                    "Top",
                    "目标框 Top",
                    "integer",
                    json!(rect.top),
                    "识别框 Top",
                ),
                field_spec(
                    "Right",
                    "目标框 Right",
                    "integer",
                    json!(rect.right),
                    "识别框 Right",
                ),
                field_spec(
                    "Bottom",
                    "目标框 Bottom",
                    "integer",
                    json!(rect.bottom),
                    "识别框 Bottom",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "panorama",
                    "全景抓拍图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
                image_slot(
                    "target",
                    "报警特写图",
                    "ImgDataBase64",
                    "ImgLen",
                    "target_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "plate" => (
            vec![
                field_spec(
                    "PlateNumber",
                    "车牌号",
                    "string",
                    json!("粤A88888"),
                    "识别到的车牌号码",
                ),
                field_spec(
                    "PlateColor",
                    "车牌颜色",
                    "integer",
                    json!(1),
                    "0:未知 1:蓝 2:黄 3:白 4:黑 5:绿",
                ),
                field_spec(
                    "VehicleType",
                    "车辆类型",
                    "integer",
                    json!(1),
                    "0:未知 1:小型客车 2:货车 3:大型客车",
                ),
                field_spec(
                    "Confidence",
                    "置信度",
                    "number",
                    json!(0.96),
                    "车牌识别置信度 0.0–1.0",
                ),
                field_spec("Speed", "车速 (km/h)", "integer", json!(36), "车辆速度"),
                field_spec("LaneNo", "车道号", "integer", json!(1), "触发车道编号"),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "plate",
                    "车牌特写图",
                    "PlateImgBase64",
                    "PlateImgLen",
                    "plate_image_base64",
                    1024 * 1024,
                ),
                image_slot(
                    "panorama",
                    "全景抓拍图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "exception" => (
            vec![
                field_spec(
                    "DiskNo",
                    "硬盘号",
                    "integer",
                    json!(1),
                    "异常硬盘编号（无则填 0）",
                ),
                field_spec(
                    "Status",
                    "状态 (0恢复 / 1触发)",
                    "integer",
                    json!(1),
                    "0:异常恢复 1:异常触发",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![],
        ),
        "statistics" => (
            vec![
                field_spec(
                    "StatisticsType",
                    "统计子类型",
                    "integer",
                    json!(1),
                    "1:人流统计 2:人员密度统计",
                ),
                field_spec("RuleID", "规则 ID", "integer", json!(1), "统计规则 ID"),
                field_spec(
                    "ReportSeq",
                    "报告序号",
                    "integer",
                    json!(1),
                    "统计报告自增序号",
                ),
                field_spec(
                    "EnterCount",
                    "累计进入人数",
                    "integer",
                    json!(12),
                    "累计进入人数",
                ),
                field_spec(
                    "LeaveCount",
                    "累计离开人数",
                    "integer",
                    json!(8),
                    "累计离开人数",
                ),
                field_spec(
                    "TotalCount",
                    "累计通行总数",
                    "integer",
                    json!(20),
                    "累计通行总人数",
                ),
                field_spec(
                    "CurrentPeopleCount",
                    "当前区域人数",
                    "integer",
                    json!(4),
                    "当前区域人数",
                ),
                field_spec(
                    "AverageStayTimeSec",
                    "平均停留时间 (秒)",
                    "integer",
                    json!(35),
                    "平均停留时长",
                ),
                field_spec(
                    "Targets",
                    "目标快照列表 (Targets)",
                    "json",
                    json!([{
                        "TrackID": 1,
                        "RuleID": 1,
                        "SnapshotType": 1,
                        "Left": rect.left,
                        "Top": rect.top,
                        "Right": rect.right,
                        "Bottom": rect.bottom,
                        "Direction": 1,
                        "Confidence": 0.95
                    }]),
                    "最多 2 条目标快照，含 TrackID/RuleID/SnapshotType/Left/Top/Right/Bottom/Direction",
                ),
                field_spec(
                    "TimestampMs",
                    "时间戳 (ms)",
                    "integer",
                    json!(0),
                    "0 表示自动使用当前毫秒时间戳",
                ),
            ],
            vec![
                image_slot(
                    "panorama",
                    "全景抓拍图",
                    "PanoramaImgBase64",
                    "PanoramaImgLen",
                    "panorama_image_base64",
                    1024 * 1024,
                ),
                image_slot(
                    "target",
                    "目标快照图",
                    "Targets[0].ImgDataBase64",
                    "Targets[0].ImgLen",
                    "target_image_base64",
                    1024 * 1024,
                ),
            ],
        ),
        "capture_face" | "capture_people" | "capture_vehicle" => {
            let default_extra = match kind {
                "capture_face" => json!({
                    "Male": 1,
                    "AgeLabel": 2,
                    "Glasses": 0,
                    "Beard": 0,
                    "Mask": 0,
                    "EmotionLabel": 1,
                    "FaceExpression": 1,
                    "TargetRegion": { "PointCount": 4, "PointX": region_x, "PointY": region_y }
                }),
                "capture_vehicle" => json!({
                    "VehicleType": 1,
                    "VehicleColor": 1,
                    "VehicleBrand": "ITC-Sim",
                    "LicensePlateNumber": "粤A88888",
                    "TargetRegion": { "PointCount": 4, "PointX": region_x, "PointY": region_y }
                }),
                _ => json!({
                    "Male": 1,
                    "AgeLabel": 2,
                    "Bag": 1,
                    "TopColorLabel": 2,
                    "BottomColorLabel": 1,
                    "TargetRegion": { "PointCount": 4, "PointX": region_x, "PointY": region_y }
                }),
            };
            (
                vec![
                    field_spec(
                        "CaptureType",
                        "抓拍类型",
                        "integer",
                        json!(if kind == "capture_face" {
                            2
                        } else if kind == "capture_vehicle" {
                            3
                        } else {
                            1
                        }),
                        "1:行人 2:人脸 3:机动车 4:非机动车 5:社交",
                    ),
                    field_spec(
                        "PanoramaWidth",
                        "全景图宽度",
                        "integer",
                        json!(pano_w),
                        "全景图像素宽度",
                    ),
                    field_spec(
                        "PanoramaHeight",
                        "全景图高度",
                        "integer",
                        json!(pano_h),
                        "全景图像素高度",
                    ),
                    field_spec(
                        "Crops",
                        "裁剪小图列表 (Crops)",
                        "json",
                        json!([{
                            "CropX": rect.left,
                            "CropY": rect.top,
                            "CropWidth": rect.width(),
                            "CropHeight": rect.height(),
                            "TargetType": 1,
                            "Confidence": 0.95,
                            "TrackID": 1
                        }]),
                        "最多 8 张裁剪小图元数据（ImgBase64 由目标小图槽位自动填充）",
                    ),
                    field_spec(
                        "ExtraInfo",
                        "抓拍扩展属性 (ExtraInfo)",
                        "json",
                        default_extra,
                        "人脸/行人/车辆属性与目标区域多边形",
                    ),
                    field_spec(
                        "TimestampMs",
                        "时间戳 (ms)",
                        "integer",
                        json!(0),
                        "0 表示自动使用当前毫秒时间戳",
                    ),
                ],
                vec![
                    image_slot(
                        "panorama",
                        "全景抓拍图",
                        "PanoramaImgBase64",
                        "PanoramaImgLen",
                        "panorama_image_base64",
                        1024 * 1024,
                    ),
                    image_slot(
                        "target",
                        "裁剪特写小图",
                        "Crops[0].ImgBase64",
                        "CropCount",
                        "target_image_base64",
                        1024 * 1024,
                    ),
                ],
            )
        }
        "classroom_counters" => (
            vec![
                field_spec(
                    "DeviceRole",
                    "设备角色",
                    "integer",
                    json!(2),
                    "0:板机 1:教师机 2:学生机",
                ),
                field_spec(
                    "Flags",
                    "状态标志位 (Flags)",
                    "integer",
                    json!(0x9B),
                    "NET_CLASSROOM_STATS_FLAG_* 按位组合",
                ),
                field_spec(
                    "PresentNum",
                    "到课人数",
                    "integer",
                    json!(42),
                    "实际到课人数，-1 未知",
                ),
                field_spec(
                    "NamedNum",
                    "已识别身份人数",
                    "integer",
                    json!(40),
                    "完成身份识别的学生人数",
                ),
                field_spec(
                    "ExpectedNum",
                    "应到人数",
                    "integer",
                    json!(45),
                    "课程应到人数，-1 未知",
                ),
                field_spec("AbsentNum", "缺勤人数", "integer", json!(3), "应到减实到"),
                field_spec(
                    "PersonMax",
                    "屏上人数峰值",
                    "integer",
                    json!(43),
                    "本会话人数峰值",
                ),
                field_spec(
                    "PersonNum",
                    "当前屏上人数",
                    "integer",
                    json!(42),
                    "当前画面总人数",
                ),
                field_spec(
                    "StudentNum",
                    "当前学生数",
                    "integer",
                    json!(41),
                    "当前画面学生人数",
                ),
                field_spec(
                    "TeacherNum",
                    "当前教师数",
                    "integer",
                    json!(1),
                    "当前画面教师人数",
                ),
                field_spec(
                    "StuEvidence",
                    "有骨骼证据学生数",
                    "integer",
                    json!(38),
                    "检测到骨骼的学生数",
                ),
                field_spec(
                    "LeftMid",
                    "中途离课人数",
                    "integer",
                    json!(0),
                    "中途离开课堂人数",
                ),
                field_spec(
                    "StuAttentionPct",
                    "专注度 (%)",
                    "integer",
                    json!(86),
                    "0–100，-1 无证据",
                ),
                field_spec(
                    "DisciplinePct",
                    "违纪占比 (%)",
                    "integer",
                    json!(4),
                    "0–100，-1 无证据",
                ),
                field_spec(
                    "GatherNum",
                    "站立聚集人数",
                    "integer",
                    json!(0),
                    "当前最大站立聚集人数",
                ),
                field_spec(
                    "DeskLeanNum",
                    "连续低头人数",
                    "integer",
                    json!(2),
                    "当前连续低头超阈值人数",
                ),
                field_spec(
                    "PatrolAgeSec",
                    "距上次巡视 (秒)",
                    "integer",
                    json!(30),
                    "-1 未上课",
                ),
                field_spec(
                    "AlertActiveMask",
                    "激活预警位掩码",
                    "integer",
                    json!(0),
                    "12 位预警状态位图",
                ),
                field_spec(
                    "ActionBegin",
                    "学生动作次数 [6]",
                    "json",
                    json!([5, 10, 2, 4, 1, 3]),
                    "低头/抬头/转头/举手/站立/讨论",
                ),
                field_spec(
                    "ExprBegin",
                    "学生表情次数 [7]",
                    "json",
                    json!([0, 0, 0, 12, 28, 1, 1]),
                    "愤怒/厌恶/恐惧/快乐/中性/悲伤/惊喜",
                ),
                field_spec(
                    "TeachBegin",
                    "教学行为次数 [5]",
                    "json",
                    json!([1, 1, 1, 2, 1]),
                    "讲授/指导/板书/互动/巡视",
                ),
                field_spec(
                    "TeachActiveMs",
                    "教学行为时长ms [5]",
                    "json",
                    json!([60000, 10000, 15000, 20000, 12000]),
                    "讲授/指导/板书/互动/巡视 累计毫秒",
                ),
                field_spec(
                    "StudyBegin",
                    "学生行为次数 [5]",
                    "json",
                    json!([30, 5, 1, 4, 2]),
                    "听讲/实践/演示/阅读/讨论",
                ),
                field_spec(
                    "StudyActiveMs",
                    "学生行为时长ms [5]",
                    "json",
                    json!([180000, 30000, 5000, 20000, 10000]),
                    "听讲/实践/演示/阅读/讨论 累计毫秒",
                ),
                field_spec(
                    "AlertBegin",
                    "AI预警次数 [12]",
                    "json",
                    json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                    "12 类课堂 AI 预警累计次数",
                ),
            ],
            vec![],
        ),
        "classroom_segments" => (
            vec![
                field_spec(
                    "DeviceRole",
                    "设备角色",
                    "integer",
                    json!(2),
                    "0:板机 1:教师机 2:学生机",
                ),
                field_spec(
                    "Items",
                    "行为段列表 (Items)",
                    "json",
                    json!([{
                        "Kind": 1,
                        "Phase": 1,
                        "Behavior": 107,
                        "PersonID": 0,
                        "SeatID": -1,
                        "ExprClass": -1,
                        "BeginWallMs": 0,
                        "EndWallMs": 0,
                        "DurationMs": 5000,
                        "EventSeq": 1
                    }]),
                    "最多 24 条行为段：Kind(1教学/2学生), Phase(1BEGIN/2END), Behavior(107–111/206–210)",
                ),
            ],
            vec![],
        ),
        "classroom_alerts" => (
            vec![
                field_spec(
                    "DeviceRole",
                    "设备角色",
                    "integer",
                    json!(2),
                    "0:板机 1:教师机 2:学生机",
                ),
                field_spec(
                    "Items",
                    "AI 预警列表 (Items)",
                    "json",
                    json!([{
                        "Type": 1,
                        "Phase": 1,
                        "Value": 3,
                        "WallMs": 0,
                        "BeginWallMs": 0,
                        "DurationMs": 0,
                        "EventSeq": 0
                    }]),
                    "最多 8 条课堂预警：Type(0–11), Phase(1BEGIN/2UPDATE/3END), Value",
                ),
            ],
            vec![],
        ),
        "channel_status" => (
            vec![
                field_spec(
                    "Online",
                    "通道在线状态",
                    "boolean",
                    json!(true),
                    "true:上线 false:离线",
                ),
                field_spec(
                    "ChannelName",
                    "通道名称",
                    "string",
                    json!(""),
                    "留空使用默认通道名",
                ),
                field_spec(
                    "RecordStatus",
                    "录像状态",
                    "integer",
                    json!(1),
                    "0:无 1:录像中 2:暂停 3:停止",
                ),
            ],
            vec![],
        ),
        _ => (vec![], vec![]),
    };

    json!({
        "payload_kind": kind,
        "struct_name": struct_name,
        "fields": fields,
        "image_slots": image_slots,
    })
}

/// Full event catalog for the lib-msvc-new-1216 SDK headers.
/// exported for Web UI, REST API (`/api/v1/sdk/itc/events`), and MCP tools/resources.
pub fn itc_sdk_event_catalog() -> Value {
    let categories = json!([
        { "id": "all", "label": "全部" },
        { "id": "basic", "label": "常规告警" },
        { "id": "rule", "label": "周界规则" },
        { "id": "ai_safety", "label": "AI 安防 / 校园" },
        { "id": "ai_city", "label": "AI 城管 / 交通" },
        { "id": "ai_retail", "label": "智慧零售" },
        { "id": "ai_warehouse", "label": "智能仓储" },
        { "id": "face_traffic", "label": "人脸 / 车牌" },
        { "id": "capture_stats", "label": "抓拍 / 统计" },
        { "id": "classroom", "label": "课堂 AI 统计" },
        { "id": "device", "label": "异常 / 通道" },
    ]);

    let events: Vec<Value> = KNOWN_EVENTS
        .iter()
        .map(|d| {
            json!({
                "key": d.key,
                "command": d.command,
                "command_hex": format!("0x{:04X}", d.command),
                "event_name": d.event_name,
                "label": d.label,
                "category": d.category,
                "payload_kind": d.payload_kind,
                "struct_name": struct_name_for_kind(d.payload_kind),
            })
        })
        .collect();

    let kinds = [
        "basic",
        "rule",
        "region_trigger",
        "face_compare",
        "flow_heat",
        "bar_counter",
        "region_stay",
        "shelf_placement",
        "ai_object",
        "plate",
        "exception",
        "statistics",
        "capture_people",
        "capture_face",
        "capture_vehicle",
        "classroom_counters",
        "classroom_segments",
        "classroom_alerts",
        "channel_status",
    ];
    let mut schemas = Map::new();
    for kind in kinds {
        schemas.insert(kind.into(), payload_schema_for_kind(kind));
    }

    let scenarios = json!([
        { "id": "security", "label": "周界安防巡检" },
        { "id": "campus", "label": "平安校园 AI" },
        { "id": "traffic", "label": "智慧交通卡口" },
        { "id": "retail", "label": "智慧零售分析" },
        { "id": "warehouse", "label": "智能仓储巡检" },
        { "id": "classroom", "label": "课堂 AI 统计" },
        { "id": "ai_all", "label": "全 AI 行为分析" },
        { "id": "capture", "label": "人脸抓拍与统计" },
    ]);

    json!({
        "sdk_version": "lib-msvc-new-1216",
        "total_events": events.len(),
        "categories": categories,
        "scenarios": scenarios,
        "events": events,
        "schemas": schemas,
        "alarmer_fields": [
            field_spec("SerialNumber", "设备序列号", "string", json!(""), "留空使用设备默认序列号"),
            field_spec("DeviceName", "设备名称", "string", json!(""), "留空使用设备默认名称"),
            field_spec("MacAddress", "MAC 地址", "string", json!(""), "留空使用设备默认 MAC"),
            field_spec("DeviceIP", "设备 IP", "string", json!(""), "留空使用设备默认 IP"),
        ],
    })
}

/// Look up schema and default field template for one specific SDK event (by key, event name, or 0x code).
pub fn itc_sdk_event_schema(event_type: &str) -> Result<Value, DriverError> {
    let (cmd, event_name, label, kind) = resolve_event(event_type)?;
    Ok(json!({
        "event_type": event_type,
        "command": cmd,
        "command_hex": format!("0x{cmd:04X}"),
        "event_name": event_name,
        "label": label,
        "schema": payload_schema_for_event(kind, Some(cmd)),
    }))
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, rem) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
    }
    if rem.len() == 1 {
        let n = (rem[0] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem.len() == 2 {
        let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push('=');
    }
    out
}

pub(crate) fn base64_decode(raw: &str) -> Result<Vec<u8>, DriverError> {
    let trimmed = raw.trim();
    let payload = if let Some(idx) = trimmed.find(";base64,") {
        &trimmed[idx + 8..]
    } else {
        trimmed
    };
    let mut vals = Vec::with_capacity(payload.len());
    let mut pad = 0usize;
    for b in payload.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            vals.push(0u8);
            continue;
        }
        if pad > 0 {
            return Err(DriverError::Invalid("图片 Base64 数据格式无效".into()));
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err(DriverError::Invalid("图片 Base64 含非法字符".into())),
        };
        vals.push(v);
    }
    if vals.is_empty() || !vals.len().is_multiple_of(4) || pad > 2 {
        return Err(DriverError::Invalid("图片 Base64 长度无效".into()));
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((chunk[2] as u32) << 6)
            | (chunk[3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
    }
    for _ in 0..pad {
        out.pop();
    }
    Ok(out)
}

pub(crate) struct ResolvedCustomImage {
    pub(crate) base64: String,
    pub(crate) len: usize,
    pub(crate) dims: Option<(u32, u32)>,
}

pub(crate) fn resolve_custom_image_with_dims(
    b64_opt: Option<&str>,
    max_bytes: usize,
) -> Result<Option<ResolvedCustomImage>, DriverError> {
    if let Some(raw_b64) = b64_opt.map(str::trim).filter(|s| !s.is_empty()) {
        let decoded = base64_decode(raw_b64)?;
        if decoded.is_empty() {
            return Err(DriverError::Invalid("上传图片内容为空".into()));
        }
        if decoded.len() > max_bytes {
            return Err(DriverError::Invalid(format!(
                "图片大小 {} 字节超过限制 ({} 字节)",
                decoded.len(),
                max_bytes
            )));
        }
        let dims = event_images::jpeg_dimensions(&decoded);
        return Ok(Some(ResolvedCustomImage {
            base64: base64_encode(&decoded),
            len: decoded.len(),
            dims,
        }));
    }
    Ok(None)
}

/// Resolve an optional uploaded base64 image or data URI
/// into `(clean_base64, byte_len)`.
pub(crate) fn resolve_custom_image(
    b64_opt: Option<&str>,
    max_bytes: usize,
) -> Result<Option<(String, usize)>, DriverError> {
    Ok(resolve_custom_image_with_dims(b64_opt, max_bytes)?.map(|img| (img.base64, img.len)))
}

/// Deep-merge user-provided field overrides into a generated AlarmInfo JSON object,
/// automatically syncing array counts and base64 image lengths.
pub(crate) fn apply_alarm_overrides(
    alarm_info: &mut Value,
    overrides: &Map<String, Value>,
    now_ms: u64,
) -> Result<(), DriverError> {
    let Some(dst) = alarm_info.as_object_mut() else {
        return Ok(());
    };
    let img_pairs = [
        ("PanoramaImgBase64", "PanoramaImgLen"),
        ("TargetImgBase64", "TargetImgLen"),
        ("ImgDataBase64", "ImgLen"),
        ("LibFaceImgBase64", "LibFaceImgLen"),
        ("CapFaceImgBase64", "CapFaceImgLen"),
        ("PlateImgBase64", "PlateImgLen"),
    ];
    for (k, v) in overrides {
        if v.is_null() {
            continue;
        }
        if img_pairs.iter().any(|(b64_key, _)| *b64_key == k.as_str())
            && v.as_str().is_some_and(|s| s.trim().is_empty())
        {
            continue;
        }
        // Keep TimestampMs=0 as "auto now" convenience from UI forms
        if k == "TimestampMs" && v.as_u64() == Some(0) {
            dst.insert(k.clone(), json!(now_ms));
            continue;
        }
        if k == "RuleType" && v.as_u64() == Some(0) {
            continue;
        }
        if let (Some(Value::Object(existing)), Value::Object(patch)) = (dst.get_mut(k), v) {
            for (pk, pv) in patch {
                if !pv.is_null() {
                    existing.insert(pk.clone(), pv.clone());
                }
            }
        } else {
            dst.insert(k.clone(), v.clone());
        }
    }

    // Auto-sync array counts when caller edited arrays without manually updating Count fields
    let array_count_pairs = [
        ("Regions", "RegionCount"),
        ("Targets", "TargetCount"),
        ("OutOfStock", "OutOfStockCount"),
        ("Misplaced", "MisplacedCount"),
        ("Crops", "CropCount"),
        ("Items", "Count"),
    ];
    for (arr_key, cnt_key) in array_count_pairs {
        if let Some(arr) = dst.get(arr_key).and_then(Value::as_array)
            && !overrides.contains_key(cnt_key)
        {
            dst.insert(cnt_key.into(), json!(arr.len()));
        }
    }

    // Auto-sync PointCount inside polygon region arrays
    for arr_key in ["Regions", "OutOfStock", "Misplaced"] {
        if let Some(arr) = dst.get_mut(arr_key).and_then(Value::as_array_mut) {
            for item in arr {
                if let Some(obj) = item.as_object_mut()
                    && let Some(px) = obj.get("PointX").and_then(Value::as_array)
                {
                    let len = px.len();
                    obj.insert("PointCount".into(), json!(len));
                }
            }
        }
    }

    // Auto-sync ExtraInfo.TargetRegion.PointCount
    if let Some(extra) = dst.get_mut("ExtraInfo").and_then(Value::as_object_mut)
        && let Some(region) = extra.get_mut("TargetRegion").and_then(Value::as_object_mut)
        && let Some(px) = region.get("PointX").and_then(Value::as_array)
    {
        let len = px.len();
        region.insert("PointCount".into(), json!(len));
    }

    // Auto-sync *ImgLen whenever caller passed raw base64 directly in custom_alarm_info
    for (b64_key, len_key) in img_pairs {
        if let Some(raw_b64) = overrides
            .get(b64_key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let decoded = base64_decode(raw_b64)?;
            if decoded.len() > MAX_UPLOAD_IMAGE_BYTES {
                return Err(DriverError::Invalid(format!(
                    "图片大小 {} 字节超过限制 ({} 字节)",
                    decoded.len(),
                    MAX_UPLOAD_IMAGE_BYTES
                )));
            }
            dst.insert(b64_key.into(), json!(base64_encode(&decoded)));
            dst.insert(len_key.into(), json!(decoded.len()));
        }
    }

    // Keep ClassroomStats magic/version sane
    if dst.contains_key("Magic") && dst.get("Magic").and_then(Value::as_u64) == Some(0) {
        dst.insert("Magic".into(), json!(CLASSROOM_STATS_MAGIC));
    }
    Ok(())
}

pub(crate) fn build_classroom_head(
    msg_type: u16,
    payload_len: u32,
    flags: u32,
    channel: u32,
    seq: u64,
    ts: u64,
    device_role: i32,
) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("Magic".into(), json!(CLASSROOM_STATS_MAGIC));
    map.insert("Version".into(), json!(1u16));
    map.insert("MsgType".into(), json!(msg_type));
    map.insert("MsgSeq".into(), json!(seq as u32));
    map.insert("PayloadLen".into(), json!(payload_len));
    map.insert("Flags".into(), json!(flags));
    map.insert("Channel".into(), json!(channel));
    map.insert("SessionId".into(), json!(ts.saturating_sub(60_000)));
    map.insert("SessionWallMs".into(), json!(ts.saturating_sub(60_000)));
    map.insert("WallMs".into(), json!(ts));
    map.insert("MonoMs".into(), json!(seq * 1000));
    map.insert("DeviceRole".into(), json!(device_role));
    map
}
