//! ItcNetTVSDK (TVAPI/V1.0) device simulator: HTTP/JSON session & config APIs,
//! HTTP Digest login, multipart/mixed real-time alarm & channel-status event push,
//! and embedded RTSP live streams.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_media::{BUILTIN_ID, MediaLibrary, StreamProfile};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, async_trait,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, interval, timeout};

use crate::rtsp::{RtspServer, spawn_rtsp};
use crate::{Worker, bind_tcp_v4, config, runtime};

const MAX_HTTP_HEADER: usize = 16 * 1024;
const MAX_HTTP_BODY: usize = 256 * 1024;
const MAX_CLIENTS: usize = 64;
const MAX_CHANNELS: u16 = 64;
const MAX_RECENT_EVENTS: usize = 30;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const ALARM_HEARTBEAT: Duration = Duration::from_secs(15);
const SESSION_TTL: Duration = Duration::from_secs(120);
const BOUNDARY: &str = "boundary";
const DIGEST_REALM: &str = "ItcNetTV";

pub(crate) struct ItcNetTvDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
}

fn default_device_type() -> String {
    "ipc".into()
}

fn default_username() -> String {
    "admin".into()
}

fn default_password() -> String {
    "admin123".into()
}

fn default_channels() -> u16 {
    1
}

fn default_model() -> String {
    "VideoSim-ITC-IPC".into()
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    port: u16,
    #[serde(default)]
    rtsp_port: u16,
    #[serde(default = "default_device_type")]
    device_type: String,
    #[serde(default = "default_username")]
    username: String,
    #[serde(default = "default_password")]
    password: String,
    #[serde(default = "default_channels")]
    channels: u16,
    #[serde(default = "default_model")]
    model: String,
    #[serde(default)]
    serial_number: Option<String>,
    #[serde(default)]
    media_file: Option<String>,
    #[serde(default)]
    fps: Option<u32>,
    #[serde(default)]
    bitrate_kbps: Option<u32>,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg = config::<Self>(value)?;
        if !matches!(
            cfg.device_type.trim().to_ascii_lowercase().as_str(),
            "ipc" | "nvr" | "lb"
        ) {
            return Err(DriverError::Invalid("设备类型仅支持 ipc、nvr 或 lb".into()));
        }
        if !(1..=MAX_CHANNELS).contains(&cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道数量须在 1–{MAX_CHANNELS} 之间"
            )));
        }
        if cfg.username.len() > 64 || cfg.password.len() > 128 {
            return Err(DriverError::Invalid("用户名或密码长度超限".into()));
        }
        if cfg.model.trim().is_empty() || cfg.model.len() > 64 {
            return Err(DriverError::Invalid("设备型号长度须在 1–64 之间".into()));
        }
        if let Some(sn) = &cfg.serial_number
            && sn.len() > 64
        {
            return Err(DriverError::Invalid("序列号长度不能超过 64".into()));
        }
        if let Some(fps) = cfg.fps
            && !(1..=60).contains(&fps)
        {
            return Err(DriverError::Invalid("帧率 (fps) 须在 1–60 之间".into()));
        }
        if let Some(bitrate) = cfg.bitrate_kbps
            && bitrate > 16384
        {
            return Err(DriverError::Invalid(
                "目标码率 (bitrate_kbps) 不能超过 16384".into(),
            ));
        }
        Ok(cfg)
    }

    fn device_type_code(&self) -> i32 {
        match self.device_type.trim().to_ascii_lowercase().as_str() {
            "nvr" => 2,
            "lb" => 3,
            _ => 1,
        }
    }
}

#[derive(Clone, Copy)]
struct EventDef {
    key: &'static str,
    command: u32,
    event_name: &'static str,
    label: &'static str,
}

const KNOWN_EVENTS: &[EventDef] = &[
    // Basic alarms (0x1000 - 0x10FF)
    EventDef {
        key: "motion_detect",
        command: 0x1001,
        event_name: "MotionDetect",
        label: "移动侦测",
    },
    EventDef {
        key: "occlusion",
        command: 0x1002,
        event_name: "Occlusion",
        label: "视频遮挡",
    },
    EventDef {
        key: "anomaly",
        command: 0x1003,
        event_name: "Anomaly",
        label: "通用异常报警",
    },
    EventDef {
        key: "audio",
        command: 0x1004,
        event_name: "AudioAlarm",
        label: "声音报警",
    },
    EventDef {
        key: "alarm_input",
        command: 0x1005,
        event_name: "AlarmInput",
        label: "IO报警输入",
    },
    EventDef {
        key: "pir",
        command: 0x1008,
        event_name: "PirAlarm",
        label: "PIR红外报警",
    },
    // Rule alarms (0x2000 - 0x20FF)
    EventDef {
        key: "line_crossing",
        command: 0x2001,
        event_name: "LineCrossing",
        label: "越界侦测",
    },
    EventDef {
        key: "intrusion",
        command: 0x2002,
        event_name: "Intrusion",
        label: "区域入侵",
    },
    EventDef {
        key: "enter_region",
        command: 0x2003,
        event_name: "EnterRegion",
        label: "进入区域",
    },
    EventDef {
        key: "leave_region",
        command: 0x2004,
        event_name: "LeaveRegion",
        label: "离开区域",
    },
    EventDef {
        key: "object_removal",
        command: 0x2005,
        event_name: "ObjectRemoval",
        label: "物品拿取",
    },
    EventDef {
        key: "unattended_object",
        command: 0x2006,
        event_name: "UnattendedObject",
        label: "物品遗留",
    },
    EventDef {
        key: "key_area_stay",
        command: 0x2007,
        event_name: "KeyAreaAbnormalStay",
        label: "重点区域异常滞留",
    },
    EventDef {
        key: "kitchen_unrelated",
        command: 0x200A,
        event_name: "KitchenUnrelatedPerson",
        label: "后厨无关人员进入",
    },
    // AI object alarms (0x3000 - 0x3FFF)
    EventDef {
        key: "face_detect",
        command: 0x3001,
        event_name: "FaceDetect",
        label: "人脸侦测",
    },
    EventDef {
        key: "crowd_gathering",
        command: 0x3003,
        event_name: "CrowdGathering",
        label: "人员聚集",
    },
    EventDef {
        key: "loitering",
        command: 0x3004,
        event_name: "Loitering",
        label: "徘徊侦测",
    },
    EventDef {
        key: "person_fall",
        command: 0x3005,
        event_name: "PersonFall",
        label: "人员倒地",
    },
    EventDef {
        key: "sleep_on_duty",
        command: 0x3020,
        event_name: "SleepOnDuty",
        label: "睡岗",
    },
    EventDef {
        key: "leave_post",
        command: 0x3021,
        event_name: "LeavePost",
        label: "离岗",
    },
    EventDef {
        key: "smoking",
        command: 0x3022,
        event_name: "Smoking",
        label: "抽烟",
    },
    EventDef {
        key: "phone_usage",
        command: 0x3023,
        event_name: "PhoneUsage",
        label: "玩手机",
    },
    EventDef {
        key: "helmet_missing",
        command: 0x3024,
        event_name: "HelmetMissing",
        label: "未戴安全帽",
    },
    EventDef {
        key: "no_reflective_vest",
        command: 0x3025,
        event_name: "NoReflectiveVest",
        label: "未穿反光衣",
    },
    EventDef {
        key: "smoke_fire",
        command: 0x3026,
        event_name: "SmokeFire",
        label: "烟火检测",
    },
    EventDef {
        key: "ebike_elevator",
        command: 0x3028,
        event_name: "ElectricVehicleInElevator",
        label: "电瓶车进电梯",
    },
    EventDef {
        key: "open_flame",
        command: 0x3039,
        event_name: "OpenFlame",
        label: "明火识别",
    },
    EventDef {
        key: "fight_detection",
        command: 0x3040,
        event_name: "FightDetection",
        label: "打架斗殴",
    },
    EventDef {
        key: "kitchen_clothing",
        command: 0x3043,
        event_name: "KitchenClothing",
        label: "后厨穿戴规范",
    },
    // Traffic / plate (0x4000 - 0x40FF)
    EventDef {
        key: "plate_recognition",
        command: 0x4001,
        event_name: "PlateRecognition",
        label: "车牌识别",
    },
    EventDef {
        key: "illegal_parking",
        command: 0x4002,
        event_name: "IllegalParking",
        label: "违章停车",
    },
    // Device exceptions (0x5000 - 0x50FF)
    EventDef {
        key: "disk_full",
        command: 0x5001,
        event_name: "DiskFull",
        label: "硬盘满",
    },
    EventDef {
        key: "disk_error",
        command: 0x5002,
        event_name: "DiskError",
        label: "硬盘坏",
    },
    EventDef {
        key: "net_broken",
        command: 0x5003,
        event_name: "NetBroken",
        label: "网络断开",
    },
    EventDef {
        key: "video_loss",
        command: 0x5005,
        event_name: "VideoLoss",
        label: "视频丢失",
    },
    // Statistics (0x6000 - 0x60FF)
    EventDef {
        key: "people_flow",
        command: 0x6001,
        event_name: "PeopleFlowStatistics",
        label: "人流统计",
    },
    EventDef {
        key: "people_density",
        command: 0x6002,
        event_name: "PeopleDensityStatistics",
        label: "人员密度统计",
    },
    // Capture (0x6100 - 0x61FF)
    EventDef {
        key: "capture_people",
        command: 0x6101,
        event_name: "CapturePeople",
        label: "行人抓拍",
    },
    EventDef {
        key: "capture_face",
        command: 0x6102,
        event_name: "CaptureFace",
        label: "人脸抓拍",
    },
    EventDef {
        key: "capture_vehicle",
        command: 0x6103,
        event_name: "CaptureVehicle",
        label: "机动车抓拍",
    },
    // Channel status notify (0x7001)
    EventDef {
        key: "channel_status",
        command: 0x7001,
        event_name: "ChannelStatus",
        label: "通道上下线",
    },
];

fn resolve_event(raw: &str) -> Result<(u32, String, String), DriverError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DriverError::Invalid("事件类型不能为空".into()));
    }
    if let Some(def) = KNOWN_EVENTS
        .iter()
        .find(|d| d.key.eq_ignore_ascii_case(trimmed) || d.event_name.eq_ignore_ascii_case(trimmed))
    {
        return Ok((def.command, def.event_name.into(), def.label.into()));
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
        return Ok((def.command, def.event_name.into(), def.label.into()));
    }
    let hex_name = format!("Custom_0x{cmd:04X}");
    Ok((cmd, hex_name.clone(), hex_name))
}

#[derive(Clone, Serialize)]
struct EventRecord {
    seq: u64,
    command: u32,
    command_hex: String,
    event: String,
    label: String,
    channel: u32,
    delivered_listeners: usize,
    timestamp_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

struct Session {
    last_seen: Instant,
    ip: String,
    remote_addr: String,
    connected_at_ms: u64,
    last_seen_ms: u64,
}

struct ItcContext {
    name: String,
    cfg: Config,
    serial_number: String,
    mac_address: String,
    http_port: u16,
    rtsp_port: u16,
    platform: Arc<RwLock<PlatformSettings>>,
    profile: StreamProfile,
    sessions: Mutex<HashMap<String, Session>>,
    nonces: Mutex<HashMap<String, Instant>>,
    channel_online: Mutex<BTreeMap<u32, bool>>,
    event_tx: broadcast::Sender<String>,
    logout_tx: broadcast::Sender<String>,
    alarm_listeners: AtomicUsize,
    next_alarm_id: AtomicU64,
    alarm_peers: Mutex<BTreeMap<u64, ConnectedPeer>>,
    event_seq: AtomicU64,
    recent_events: Mutex<VecDeque<EventRecord>>,
}

impl ItcContext {
    fn issue_nonce(&self) -> String {
        let nonce = format!(
            "{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        let now = Instant::now();
        let mut nonces = self.nonces.lock().unwrap();
        nonces.retain(|_, ts| now.saturating_duration_since(*ts) < Duration::from_secs(300));
        nonces.insert(nonce.clone(), now);
        nonce
    }

    fn verify_digest(&self, header: &str, method: &str) -> bool {
        let Some(rest) = header.trim().strip_prefix("Digest ") else {
            return false;
        };
        let params = parse_digest_params(rest);
        let Some(username) = params.get("username") else {
            return false;
        };
        let Some(realm) = params.get("realm") else {
            return false;
        };
        let Some(nonce) = params.get("nonce") else {
            return false;
        };
        let Some(uri) = params.get("uri") else {
            return false;
        };
        let Some(response) = params.get("response") else {
            return false;
        };
        if username != &self.cfg.username || realm != DIGEST_REALM {
            return false;
        }
        {
            let nonces = self.nonces.lock().unwrap();
            if !nonces.contains_key(nonce) {
                return false;
            }
        }
        let ha1 = md5_hex(&format!(
            "{}:{}:{}",
            self.cfg.username, realm, self.cfg.password
        ));
        let ha2 = md5_hex(&format!("{method}:{uri}"));
        let expected = if let Some(qop) = params.get("qop") {
            let Some(nc) = params.get("nc") else {
                return false;
            };
            let Some(cnonce) = params.get("cnonce") else {
                return false;
            };
            md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}"))
        } else {
            md5_hex(&format!("{ha1}:{nonce}:{ha2}"))
        };
        expected.eq_ignore_ascii_case(response)
    }

    fn create_session(&self, peer_addr: SocketAddr) -> String {
        let id = format!("itc-{:016x}", rand::random::<u64>());
        let now = Instant::now();
        let now_ms = now_unix_ms();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        sessions.insert(
            id.clone(),
            Session {
                last_seen: now,
                ip: peer_addr.ip().to_string(),
                remote_addr: peer_addr.to_string(),
                connected_at_ms: now_ms,
                last_seen_ms: now_ms,
            },
        );
        id
    }

    fn touch_session(&self, session_id: &str, peer_addr: SocketAddr) -> bool {
        let now = Instant::now();
        let now_ms = now_unix_ms();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        if let Some(session) = sessions.get_mut(session_id) {
            session.last_seen = now;
            session.last_seen_ms = now_ms;
            session.remote_addr = peer_addr.to_string();
            true
        } else {
            false
        }
    }

    fn remove_session(&self, session_id: &str) {
        self.sessions.lock().unwrap().remove(session_id);
        let _ = self.logout_tx.send(session_id.to_owned());
    }

    fn active_session_count(&self) -> usize {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        sessions.len()
    }

    fn register_alarm_peer(&self, peer_addr: SocketAddr, session_id: &str) -> u64 {
        let id = self.next_alarm_id.fetch_add(1, Ordering::Relaxed) + 1;
        let now_ms = now_unix_ms();
        self.alarm_peers.lock().unwrap().insert(
            id,
            ConnectedPeer {
                ip: peer_addr.ip().to_string(),
                remote_addr: peer_addr.to_string(),
                protocol: "SDK 告警订阅".into(),
                role: "实时事件监听".into(),
                active: true,
                connected_at_ms: now_ms,
                last_seen_ms: now_ms,
                detail: Some(session_id.to_owned()),
            },
        );
        id
    }

    fn sdk_connections(&self) -> Vec<ConnectedPeer> {
        let now = Instant::now();
        let mut out: Vec<ConnectedPeer> =
            self.alarm_peers.lock().unwrap().values().cloned().collect();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        for (sid, s) in sessions.iter() {
            out.push(ConnectedPeer {
                ip: s.ip.clone(),
                remote_addr: s.remote_addr.clone(),
                protocol: "ItcNetTV SDK".into(),
                role: "已登录会话".into(),
                active: true,
                connected_at_ms: s.connected_at_ms,
                last_seen_ms: s.last_seen_ms,
                detail: Some(sid.clone()),
            });
        }
        out
    }

    fn display_host(&self) -> String {
        self.platform.read().unwrap().display_host().to_owned()
    }

    fn channel_stream_url(&self, channel: u16) -> String {
        let host = self.display_host();
        if self.cfg.channels <= 1 {
            format!("rtsp://{host}:{}/live", self.rtsp_port)
        } else {
            format!("rtsp://{host}:{}/live/ch{channel}", self.rtsp_port)
        }
    }

    fn build_channel_info(&self, channel: u32, online_override: Option<bool>) -> Value {
        let online = online_override.unwrap_or_else(|| {
            *self
                .channel_online
                .lock()
                .unwrap()
                .get(&channel)
                .unwrap_or(&true)
        });
        let ch_u16 = u16::try_from(channel).unwrap_or(1);
        let url = self.channel_stream_url(ch_u16);
        json!({
            "Channel": channel,
            "Enable": 1,
            "Online": if online { 1 } else { 0 },
            "StreamType": 0,
            "HasRecord": 1,
            "RecordStatus": 1,
            "DevState": if online { 1 } else { 0 },
            "AppProto": 1,
            "TransProto": 1,
            "MfrsType": 1,
            "CtrlPort": self.http_port,
            "ChannelName": format!("{}-CH{:02}", self.name, channel),
            "DevName": self.name,
            "DevType": self.cfg.device_type.to_uppercase(),
            "SerialNum": self.serial_number,
            "FirmwareVersion": "VideoSim-1.0.0",
            "DeviceIP": self.display_host(),
            "Mac": self.mac_address,
            "SubnetMask": "255.255.255.0",
            "MfrsName": "ITC",
            "AppProtoName": "ItcNetTV",
            "PreviewMainUrl": url,
            "PreviewSubUrl": url,
        })
    }

    fn alarmer_json(&self) -> Value {
        json!({
            "SerialNumber": self.serial_number,
            "DeviceName": self.name.chars().take(31).collect::<String>(),
            "MacAddress": self.mac_address,
            "DeviceIP": self.display_host(),
        })
    }

    fn emit_event(&self, req: &TriggerEventInput) -> Result<EventRecord, DriverError> {
        let (cmd, event_name, label) = resolve_event(&req.event_type)?;
        let channel = req.channel.unwrap_or(1);
        if channel == 0 || channel > u32::from(self.cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道号须在 1–{} 之间",
                self.cfg.channels
            )));
        }
        let ts = now_unix_ms();
        let seq = self.event_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let confidence = req.confidence.unwrap_or(0.95).clamp(0.0, 1.0);
        let mut detail_summary: Option<String> = None;

        let payload = if cmd == 0x7001 {
            let online = req.online.unwrap_or(true);
            self.channel_online.lock().unwrap().insert(channel, online);
            detail_summary = Some(if online {
                "上线".into()
            } else {
                "离线".into()
            });
            json!({
                "Command": cmd,
                "Event": event_name,
                "ChannelInfo": self.build_channel_info(channel, Some(online)),
            })
        } else {
            let alarm_info = match cmd {
                0x1000..=0x10FF => {
                    let mut ch_flags =
                        vec![0u8; usize::from(self.cfg.channels).max(channel as usize)];
                    if let Some(slot) = ch_flags.get_mut((channel - 1) as usize) {
                        *slot = 1;
                    }
                    json!({
                        "AlarmType": cmd,
                        "AlarmInputNumber": channel,
                        "AlarmOutputNumber": [1],
                        "AlarmRelateChannel": ch_flags,
                        "Channel": [channel],
                        "TimestampMs": ts,
                    })
                }
                0x2000..=0x20FF => {
                    let rule_name = req
                        .rule_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("SimRule-1");
                    detail_summary = Some(rule_name.to_owned());
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "RuleID": 1,
                        "RuleType": cmd,
                        "RuleName": rule_name,
                        "TargetID": seq as u32,
                        "ObjectType": 1,
                        "Confidence": confidence,
                        "Left": 120,
                        "Top": 100,
                        "Right": 420,
                        "Bottom": 480,
                        "TimestampMs": ts,
                    })
                }
                0x3000..=0x3FFF => {
                    let obj_id = format!("sim-obj-{seq}");
                    detail_summary = Some(format!("置信度 {:.0}%", confidence * 100.0));
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "ObjectType": 1,
                        "Confidence": confidence,
                        "Left": 140,
                        "Top": 110,
                        "Right": 440,
                        "Bottom": 520,
                        "ObjectID": obj_id,
                        "TimestampMs": ts,
                    })
                }
                0x4000..=0x40FF => {
                    let plate = req
                        .plate_number
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("粤A88888");
                    detail_summary = Some(plate.to_owned());
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "PlateNumber": plate,
                        "PlateColor": 1,
                        "VehicleType": 1,
                        "Confidence": confidence,
                        "Speed": 36,
                        "LaneNo": 1,
                    })
                }
                0x5000..=0x50FF => {
                    let status = req.status.unwrap_or(1).min(1);
                    detail_summary = Some(if status == 1 {
                        "触发".into()
                    } else {
                        "恢复".into()
                    });
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "DiskNo": 1,
                        "Status": status,
                    })
                }
                0x6000..=0x60FF => {
                    let enter = req.enter_count.unwrap_or(12);
                    let leave = req.leave_count.unwrap_or(8);
                    let current = req.current_people.unwrap_or(enter.saturating_sub(leave));
                    detail_summary = Some(format!("当前 {current} 人"));
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "StatisticsType": if cmd == 0x6002 { 2 } else { 1 },
                        "RuleID": 1,
                        "TimestampMs": ts,
                        "ReportSeq": seq as u32,
                        "EnterCount": enter,
                        "LeaveCount": leave,
                        "TotalCount": enter + leave,
                        "CurrentPeopleCount": current,
                        "AverageStayTimeSec": 35,
                        "TargetCount": 0,
                        "Targets": [],
                    })
                }
                0x6100..=0x61FF => {
                    let capture_type = (cmd - 0x6100).max(1);
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "CaptureType": capture_type,
                        "TimestampMs": ts,
                        "PanoramaWidth": 1920,
                        "PanoramaHeight": 1080,
                        "CropCount": 0,
                        "Crops": [],
                    })
                }
                _ => json!({
                    "AlarmType": cmd,
                    "Channel": channel,
                    "TimestampMs": ts,
                }),
            };
            json!({
                "Command": cmd,
                "Event": event_name,
                "Alarmer": self.alarmer_json(),
                "AlarmInfo": alarm_info,
            })
        };

        let wire_json = serde_json::to_string(&payload).map_err(runtime)?;
        let delivered = self.event_tx.send(wire_json).unwrap_or(0);
        let record = EventRecord {
            seq,
            command: cmd,
            command_hex: format!("0x{cmd:04X}"),
            event: event_name,
            label,
            channel,
            delivered_listeners: delivered,
            timestamp_ms: ts,
            detail: detail_summary,
        };
        let mut recent = self.recent_events.lock().unwrap();
        recent.push_front(record.clone());
        while recent.len() > MAX_RECENT_EVENTS {
            recent.pop_back();
        }
        Ok(record)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerEventInput {
    event_type: String,
    #[serde(default)]
    channel: Option<u32>,
    #[serde(default)]
    rule_name: Option<String>,
    #[serde(default)]
    plate_number: Option<String>,
    #[serde(default)]
    online: Option<bool>,
    #[serde(default)]
    status: Option<u32>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    enter_count: Option<u32>,
    #[serde(default)]
    leave_count: Option<u32>,
    #[serde(default)]
    current_people: Option<u32>,
}

struct ItcInstance {
    worker: Worker,
    rtsp: RtspServer,
    ctx: Arc<ItcContext>,
}

#[async_trait]
impl ProtocolDriver for ItcNetTvDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "itc_nettv".into(),
            name: "ItcNetTVSDK".into(),
            description:
                "ITC 自研 NetTVSDK (TVAPI/V1.0) 设备模拟，支持 Digest 登录、心跳保活、RTSP 码流与手动实时告警事件推送。"
                    .into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "rtsp_port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "device_type": { "type": "string", "enum": ["ipc", "nvr", "lb"], "default": "ipc" },
                    "username": { "type": "string", "default": "admin", "maxLength": 64 },
                    "password": { "type": "string", "default": "admin123", "maxLength": 128 },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "model": { "type": "string", "default": "VideoSim-ITC-IPC", "maxLength": 64 },
                    "serial_number": { "type": "string", "maxLength": 64 },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 }
                }
            }),
            actions: vec![
                ActionDescriptor {
                    id: "trigger_event".into(),
                    description:
                        "向所有已订阅 AlarmListen 的 ItcNetTVSDK 客户端推送一条模拟告警或状态事件（支持预设名或 0x1001–0x70FF 十六进制命令码）。"
                            .into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["event_type"],
                        "properties": {
                            "event_type": { "type": "string", "default": "motion_detect" },
                            "channel": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                            "rule_name": { "type": "string", "maxLength": 64 },
                            "plate_number": { "type": "string", "maxLength": 32 },
                            "online": { "type": "boolean" },
                            "status": { "type": "integer", "minimum": 0, "maximum": 1 },
                            "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                            "enter_count": { "type": "integer", "minimum": 0 },
                            "leave_count": { "type": "integer", "minimum": 0 },
                            "current_people": { "type": "integer", "minimum": 0 }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "toggle_channel_status".into(),
                    description: "推送通道上线/离线状态变更事件 (0x7001)。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["online"],
                        "properties": {
                            "channel": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                            "online": { "type": "boolean", "default": false }
                        }
                    }),
                },
            ],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        Config::parse(value).map(|_| ())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let cfg = Config::parse(&spec.config)?;
        let clip = self
            .media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let profile = StreamProfile::new(clip, cfg.fps, cfg.bitrate_kbps);
        let listener =
            bind_tcp_v4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.port)).map_err(runtime)?;
        let http_port = listener.local_addr().map_err(runtime)?.port();
        let rtsp = spawn_rtsp(
            Ipv4Addr::UNSPECIFIED,
            cfg.rtsp_port,
            cfg.channels,
            profile.clone(),
            Arc::clone(&self.platform),
        )
        .await?;

        let short_id: String = spec
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        let serial_number = cfg
            .serial_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("VS-ITC-{}", short_id.to_uppercase()));
        let mac_hash = Md5::digest(spec.id.as_bytes());
        let mac_address = format!(
            "02:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            mac_hash[0], mac_hash[1], mac_hash[2], mac_hash[3], mac_hash[4]
        );
        let mut channel_online = BTreeMap::new();
        for ch in 1..=u32::from(cfg.channels) {
            channel_online.insert(ch, true);
        }

        let (event_tx, _) = broadcast::channel(128);
        let (logout_tx, _) = broadcast::channel(32);
        let ctx = Arc::new(ItcContext {
            name: spec.name,
            cfg,
            serial_number,
            mac_address,
            http_port,
            rtsp_port: rtsp.port,
            platform: Arc::clone(&self.platform),
            profile,
            sessions: Mutex::new(HashMap::new()),
            nonces: Mutex::new(HashMap::new()),
            channel_online: Mutex::new(channel_online),
            event_tx,
            logout_tx,
            alarm_listeners: AtomicUsize::new(0),
            next_alarm_id: AtomicU64::new(0),
            alarm_peers: Mutex::new(BTreeMap::new()),
            event_seq: AtomicU64::new(0),
            recent_events: Mutex::new(VecDeque::new()),
        });
        let serve_ctx = Arc::clone(&ctx);
        let worker = Worker::spawn(move |stop| serve_http(listener, serve_ctx, stop));
        Ok(Box::new(ItcInstance { worker, rtsp, ctx }))
    }
}

#[async_trait]
impl DeviceInstance for ItcInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await || self.rtsp.finished().await;
        let stream_urls: Vec<String> = (1..=self.ctx.cfg.channels)
            .map(|ch| self.ctx.channel_stream_url(ch))
            .collect();
        let recent_events: Vec<EventRecord> = self
            .ctx
            .recent_events
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        let mut connections = if stopped {
            Vec::new()
        } else {
            let mut list = self.ctx.sdk_connections();
            list.extend(self.rtsp.connections());
            list
        };
        connections.sort_by_key(|a| std::cmp::Reverse(a.last_seen_ms));
        let streams = if stopped {
            Vec::new()
        } else {
            self.rtsp.streams()
        };
        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "sdk_url": format!("http://{}:{}", self.ctx.display_host(), self.ctx.http_port),
                "port": self.ctx.http_port,
                "sdk_port": self.ctx.http_port,
                "rtsp_port": self.ctx.rtsp_port,
                "rtsp_url": self.rtsp.url(),
                "stream_urls": stream_urls,
                "device_type": self.ctx.cfg.device_type.to_uppercase(),
                "model": self.ctx.cfg.model,
                "serial_number": self.ctx.serial_number,
                "mac_address": self.ctx.mac_address,
                "username": self.ctx.cfg.username,
                "channels": self.ctx.cfg.channels,
                "active_sessions": if stopped { 0 } else { self.ctx.active_session_count() },
                "alarm_listeners": if stopped { 0 } else { self.ctx.alarm_listeners.load(Ordering::Relaxed) },
                "events_sent": self.ctx.event_seq.load(Ordering::Relaxed),
                "recent_events": recent_events,
                "codec": "H264",
                "media_file": self.ctx.profile.clip.id,
                "fps": self.ctx.profile.fps,
                "bitrate_kbps": self.ctx.profile.effective_bitrate_kbps(),
                "streaming": !stopped && !streams.is_empty(),
                "active_streams": streams.len(),
                "streams": streams,
                "connection_count": connections.len(),
                "connections": connections,
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        match action {
            "trigger_event" => {
                let input = config::<TriggerEventInput>(&params)?;
                let record = self.ctx.emit_event(&input)?;
                Ok(json!(record))
            }
            "toggle_channel_status" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ToggleInput {
                    #[serde(default)]
                    channel: Option<u32>,
                    online: bool,
                }
                let input = config::<ToggleInput>(&params)?;
                let record = self.ctx.emit_event(&TriggerEventInput {
                    event_type: "channel_status".into(),
                    channel: input.channel,
                    rule_name: None,
                    plate_number: None,
                    online: Some(input.online),
                    status: None,
                    confidence: None,
                    enter_count: None,
                    leave_count: None,
                    current_people: None,
                })?;
                Ok(json!(record))
            }
            _ => Err(DriverError::Unsupported(action.into())),
        }
    }

    async fn stop(&self) -> Result<(), DriverError> {
        let r1 = self.worker.stop().await;
        let r2 = self.rtsp.stop().await;
        r1.and(r2)
    }

    fn resolved_config_patch(&self) -> Option<Value> {
        Some(json!({
            "port": self.ctx.http_port,
            "rtsp_port": self.ctx.rtsp_port
        }))
    }
}

async fn serve_http(
    listener: TcpListener,
    ctx: Arc<ItcContext>,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let mut clients = JoinSet::new();
    let (shutdown_tx, _) = broadcast::channel::<()>(1);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept() => {
                let (stream, peer_addr) = accepted.map_err(runtime)?;
                if clients.len() < MAX_CLIENTS {
                    let c = Arc::clone(&ctx);
                    let rx = shutdown_tx.subscribe();
                    clients.spawn(async move {
                        let _ = handle_connection(stream, peer_addr, c, rx).await;
                    });
                }
            }
        }
    }
    let _ = shutdown_tx.send(());
    clients.shutdown().await;
    Ok(())
}

struct ParsedRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    _body: Vec<u8>,
}

async fn read_request(reader: &mut BufReader<&mut TcpStream>) -> io::Result<Option<ParsedRequest>> {
    let mut header_bytes = Vec::new();
    let res = timeout(IO_TIMEOUT, async {
        loop {
            let offset = header_bytes.len();
            if header_bytes.len() > MAX_HTTP_HEADER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "header too large",
                ));
            }
            let n = reader.read_until(b'\n', &mut header_bytes).await?;
            if n == 0 {
                if header_bytes.is_empty() {
                    return Ok(false);
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            if header_bytes[offset..] == *b"\r\n" || header_bytes[offset..] == *b"\n" {
                return Ok(true);
            }
        }
    })
    .await;

    match res {
        Ok(Ok(true)) => {}
        _ => return Ok(None),
    }

    let header_str = String::from_utf8_lossy(&header_bytes);
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let target = parts.next().unwrap_or("/");
    let (path, query_str) = target.split_once('?').unwrap_or((target, ""));
    let mut query = HashMap::new();
    for pair in query_str.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(k.to_owned(), v.to_owned());
    }

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY {
        return Ok(None);
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0
        && timeout(IO_TIMEOUT, reader.read_exact(&mut body))
            .await
            .is_err()
    {
        return Ok(None);
    }

    Ok(Some(ParsedRequest {
        method,
        path: path.to_owned(),
        query,
        headers,
        _body: body,
    }))
}

async fn handle_connection(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    ctx: Arc<ItcContext>,
    mut shutdown: broadcast::Receiver<()>,
) -> io::Result<()> {
    let _ = stream.set_nodelay(true);

    loop {
        let req = {
            let mut reader = BufReader::new(&mut stream);
            match read_request(&mut reader).await? {
                Some(r) => r,
                None => return Ok(()),
            }
        };

        let close_after = req
            .headers
            .get("connection")
            .is_some_and(|v| v.eq_ignore_ascii_case("close"));

        if req.path == "/TVAPI/V1.0/Event/AlarmListen" {
            let Some(session_id) = req
                .query
                .get("session_id")
                .filter(|sid| ctx.touch_session(sid, peer_addr))
                .cloned()
            else {
                write_json(
                    &mut stream,
                    401,
                    "Unauthorized",
                    &json!({"Code": 401, "Message": "Session expired"}),
                    &[],
                    true,
                )
                .await?;
                return Ok(());
            };
            return serve_alarm_stream(&mut stream, peer_addr, ctx, session_id, &mut shutdown)
                .await;
        }

        let (status_code, status_text, extra_headers, payload) =
            dispatch_rpc(&ctx, peer_addr, &req);
        write_json(
            &mut stream,
            status_code,
            status_text,
            &payload,
            &extra_headers,
            close_after,
        )
        .await?;
        if close_after {
            return Ok(());
        }
    }
}

fn dispatch_rpc(
    ctx: &ItcContext,
    peer_addr: SocketAddr,
    req: &ParsedRequest,
) -> (u16, &'static str, Vec<(String, String)>, Value) {
    if req.path == "/TVAPI/V1.0/Basic/Login" {
        if !ctx.cfg.password.is_empty() {
            let authed = req
                .headers
                .get("authorization")
                .is_some_and(|h| ctx.verify_digest(h, &req.method));
            if !authed {
                let nonce = ctx.issue_nonce();
                let challenge = format!(
                    "Digest realm=\"{DIGEST_REALM}\", nonce=\"{nonce}\", qop=\"auth\", algorithm=MD5"
                );
                return (
                    401,
                    "Unauthorized",
                    vec![("WWW-Authenticate".into(), challenge)],
                    json!({"Code": 401, "Message": "Unauthorized"}),
                );
            }
        }
        let session_id = ctx.create_session(peer_addr);
        return (
            200,
            "OK",
            vec![],
            json!({
                "Code": 0,
                "Message": "OK",
                "Data": { "SessionId": session_id }
            }),
        );
    }

    let Some(session_id) = req.query.get("session_id") else {
        return (
            401,
            "Unauthorized",
            vec![],
            json!({"Code": 401, "Message": "Missing session_id"}),
        );
    };

    if req.path == "/TVAPI/V1.0/Basic/Logout" {
        ctx.remove_session(session_id);
        return (
            200,
            "OK",
            vec![],
            json!({"Code": 0, "Message": "OK", "Data": {}}),
        );
    }

    if !ctx.touch_session(session_id, peer_addr) {
        return (
            401,
            "Unauthorized",
            vec![],
            json!({"Code": 401, "Message": "Invalid or expired session"}),
        );
    }

    match req.path.as_str() {
        "/TVAPI/V1.0/Basic/KeepLive" => (
            200,
            "OK",
            vec![],
            json!({"Code": 0, "Message": "OK", "Data": {}}),
        ),
        "/TVAPI/V1.0/Device/GetInfo" => (
            200,
            "OK",
            vec![],
            json!({
                "Code": 0,
                "Message": "OK",
                "Data": {
                    "DevType": ctx.cfg.device_type_code(),
                    "DevModel": ctx.cfg.model,
                }
            }),
        ),
        "/TVAPI/V1.0/Device/GetDevConfig" => {
            let command: i32 = req
                .query
                .get("command")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let channel: i32 = req
                .query
                .get("channel")
                .and_then(|v| v.parse().ok())
                .unwrap_or(-1);
            let data = match command {
                100 => json!({
                    "DevType": ctx.cfg.device_type_code(),
                    "DevModel": ctx.cfg.model,
                    "SerialNum": ctx.serial_number,
                    "FirmwareVersion": "VideoSim-1.0.0",
                    "WebVersion": "1.0.0",
                    "Manufacturer": "ITC",
                    "DeviceName": ctx.name,
                    "ChannelNum": ctx.cfg.channels,
                    "AlarmInPortNum": 1,
                    "AlarmOutPortNum": 1,
                    "HardDiskCount": 1,
                    "HardDiskStatus": 1,
                    "IPv4Address": ctx.display_host(),
                    "MacAddress": ctx.mac_address,
                }),
                122 => {
                    let ch = u16::try_from(channel.max(1)).unwrap_or(1);
                    let url = ctx.channel_stream_url(ch);
                    json!({
                        "Channel": ch,
                        "PreviewMainUrl": url,
                        "PreviewSubUrl": url,
                    })
                }
                300 | 301 => {
                    let channels: Vec<Value> =
                        if channel >= 1 && channel <= i32::from(ctx.cfg.channels) {
                            vec![ctx.build_channel_info(channel as u32, None)]
                        } else {
                            (1..=u32::from(ctx.cfg.channels))
                                .map(|ch| ctx.build_channel_info(ch, None))
                                .collect()
                        };
                    json!({
                        "ChannelCount": channels.len(),
                        "Channels": channels,
                        "HasMore": 0,
                        "Page": 1,
                    })
                }
                _ => json!({}),
            };
            (
                200,
                "OK",
                vec![],
                json!({"Code": 0, "Message": "OK", "Data": data}),
            )
        }
        "/TVAPI/V1.0/Replay/GetUrl" => {
            let ch: u16 = req
                .query
                .get("channel")
                .or_else(|| req.query.get("ChnId"))
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            let url = ctx.channel_stream_url(ch.max(1));
            (
                200,
                "OK",
                vec![],
                json!({"Code": 0, "Message": "OK", "Data": {"Url": url, "PreviewMainUrl": url}}),
            )
        }
        "/TVAPI/V1.0/Device/SetDevConfig"
        | "/TVAPI/V1.0/Device/Capability"
        | "/TVAPI/V1.0/DeviceControl"
        | "/TVAPI/V1.0/Replay/Control"
        | "/TVAPI/V1.0/Replay/GetRecordList"
        | "/TVAPI/V1.0/Record/QueryFiles" => (
            200,
            "OK",
            vec![],
            json!({"Code": 0, "Message": "OK", "Data": {}}),
        ),
        _ => (
            404,
            "Not Found",
            vec![],
            json!({"Code": 404, "Message": "Not Found"}),
        ),
    }
}

struct ListenerGuard {
    ctx: Arc<ItcContext>,
    peer_id: u64,
}

impl Drop for ListenerGuard {
    fn drop(&mut self) {
        self.ctx.alarm_listeners.fetch_sub(1, Ordering::Relaxed);
        self.ctx.alarm_peers.lock().unwrap().remove(&self.peer_id);
    }
}

async fn serve_alarm_stream(
    stream: &mut TcpStream,
    peer_addr: SocketAddr,
    ctx: Arc<ItcContext>,
    session_id: String,
    shutdown: &mut broadcast::Receiver<()>,
) -> io::Result<()> {
    ctx.alarm_listeners.fetch_add(1, Ordering::Relaxed);
    let peer_id = ctx.register_alarm_peer(peer_addr, &session_id);
    let _guard = ListenerGuard {
        ctx: Arc::clone(&ctx),
        peer_id,
    };
    let mut rx = ctx.event_tx.subscribe();
    let mut logout_rx = ctx.logout_tx.subscribe();
    let (mut reader, mut writer) = stream.split();

    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: multipart/mixed; boundary={BOUNDARY}\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n"
    );
    writer.write_all(header.as_bytes()).await?;
    write_chunk(&mut writer, format!("--{BOUNDARY}\r\n").as_bytes()).await?;
    write_multipart_json(&mut writer, r#"{"type":"heartbeat"}"#).await?;
    writer.flush().await?;

    let mut hb = interval(ALARM_HEARTBEAT);
    hb.tick().await; // consume immediate first tick
    let mut peer_buf = [0u8; 64];

    loop {
        tokio::select! {
            _ = shutdown.recv() => {
                let _ = writer.write_all(b"0\r\n\r\n").await;
                let _ = writer.flush().await;
                return Ok(());
            }
            logged_out = logout_rx.recv() => {
                if let Ok(sid) = logged_out && sid == session_id {
                    let _ = writer.write_all(b"0\r\n\r\n").await;
                    let _ = writer.flush().await;
                    return Ok(());
                }
            }
            read_res = reader.read(&mut peer_buf) => {
                match read_res {
                    Ok(0) | Err(_) => return Ok(()),
                    Ok(_) => {}
                }
            }
            _ = hb.tick() => {
                write_multipart_json(&mut writer, r#"{"type":"heartbeat"}"#).await?;
                writer.flush().await?;
            }
            msg = rx.recv() => {
                match msg {
                    Ok(json_body) => {
                        write_multipart_json(&mut writer, &json_body).await?;
                        writer.flush().await?;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        }
    }
}

async fn write_chunk<W: AsyncWriteExt + Unpin>(stream: &mut W, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let header = format!("{:X}\r\n", data.len());
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(data).await?;
    stream.write_all(b"\r\n").await?;
    Ok(())
}

async fn write_multipart_json<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    json_body: &str,
) -> io::Result<()> {
    let part = format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{}\r\n--{BOUNDARY}\r\n",
        json_body.len(),
        json_body
    );
    write_chunk(stream, part.as_bytes()).await
}

async fn write_json(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    payload: &Value,
    extra_headers: &[(String, String)],
    close: bool,
) -> io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {}\r\n",
        body.len(),
        if close { "close" } else { "keep-alive" }
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

fn parse_digest_params(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some((k, after_eq)) = rest.split_once('=') else {
            break;
        };
        let key = k.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let after_eq = after_eq.trim_start();
        let (val, next) = if let Some(stripped) = after_eq.strip_prefix('"') {
            if let Some(end) = stripped.find('"') {
                (
                    &stripped[..end],
                    stripped[end + 1..].trim_start_matches([',', ' ']),
                )
            } else {
                (stripped, "")
            }
        } else if let Some(comma) = after_eq.find(',') {
            (after_eq[..comma].trim(), after_eq[comma + 1..].trim_start())
        } else {
            (after_eq.trim(), "")
        };
        map.insert(key, val.to_owned());
        rest = next;
    }
    map
}

fn md5_hex(input: &str) -> String {
    format!("{:x}", Md5::digest(input.as_bytes()))
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_sdk::DeviceSpec;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn itc_nettv_digest_login_and_realtime_alarm_push() {
        let driver = ItcNetTvDriver {
            media: Arc::new(MediaLibrary::in_memory()),
            platform: Arc::new(RwLock::new(PlatformSettings::default())),
        };
        let inst = driver
            .start(DeviceSpec {
                id: "itc-test-1".into(),
                name: "SimITC".into(),
                driver: "itc_nettv".into(),
                config: json!({
                    "port": 0,
                    "rtsp_port": 0,
                    "device_type": "nvr",
                    "username": "admin",
                    "password": "secret",
                    "channels": 4,
                    "model": "ITC-NVR-SIM"
                }),
            })
            .await
            .unwrap();

        let snap = inst.snapshot().await;
        let port = snap.details["sdk_port"].as_u64().unwrap() as u16;
        assert_eq!(snap.status, "running");
        assert_eq!(snap.details["device_type"], "NVR");

        // 1. Unauthenticated login yields 401 Digest challenge
        let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sock.write_all(
            b"POST /TVAPI/V1.0/Basic/Login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        let mut reader = BufReader::new(&mut sock);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).await.unwrap();
        assert!(status_line.contains("401"));
        let mut auth_hdr = String::new();
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("www-authenticate") {
                    auth_hdr = v.trim().to_owned();
                } else if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut discard = vec![0u8; content_len];
        reader.read_exact(&mut discard).await.unwrap();

        // 2. Digest-authenticated login succeeds and returns SessionId
        let params = parse_digest_params(auth_hdr.strip_prefix("Digest ").unwrap());
        let nonce = &params["nonce"];
        let uri = "/TVAPI/V1.0/Basic/Login";
        let ha1 = md5_hex("admin:ItcNetTV:secret");
        let ha2 = md5_hex(&format!("POST:{uri}"));
        let cnonce = "abc123";
        let nc = "00000001";
        let resp_hash = md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
        let auth_val = format!(
            "Digest username=\"admin\", realm=\"ItcNetTV\", nonce=\"{nonce}\", uri=\"{uri}\", algorithm=MD5, qop=auth, nc={nc}, cnonce=\"{cnonce}\", response=\"{resp_hash}\""
        );
        let req2 = format!(
            "POST {uri} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_val}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let mut sock2 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sock2.write_all(req2.as_bytes()).await.unwrap();
        let mut raw = String::new();
        sock2.read_to_string(&mut raw).await.unwrap();
        let body_json: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body_json["Code"], 0);
        let session_id = body_json["Data"]["SessionId"].as_str().unwrap().to_owned();

        // 3. Connect AlarmListen and verify manually triggered event is delivered immediately
        let mut alarm_sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let listen_req = format!(
            "GET /TVAPI/V1.0/Event/AlarmListen?session_id={session_id} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        alarm_sock.write_all(listen_req.as_bytes()).await.unwrap();
        let mut buf = [0u8; 4096];
        let n = timeout(Duration::from_secs(2), alarm_sock.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let initial = String::from_utf8_lossy(&buf[..n]);
        assert!(initial.contains("multipart/mixed; boundary=boundary"));

        // Wait briefly for heartbeat chunk if separate, then trigger smoke_fire event
        let res = inst
            .action(
                "trigger_event",
                json!({ "event_type": "smoke_fire", "channel": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(res["command_hex"], "0x3026");
        assert_eq!(res["delivered_listeners"], 1);

        let mut received = String::new();
        for _ in 0..4 {
            let n = timeout(Duration::from_secs(2), alarm_sock.read(&mut buf))
                .await
                .unwrap()
                .unwrap();
            received.push_str(&String::from_utf8_lossy(&buf[..n]));
            if received.contains("SmokeFire") {
                break;
            }
        }
        assert!(received.contains("\"Command\":12326") || received.contains("SmokeFire"));
        assert!(received.contains("\"Channel\":2"));

        inst.stop().await.unwrap();
    }
}
