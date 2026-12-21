//! Uniview LAPI (LiteAPI V5.11) device simulator: HTTP Digest authentication with
//! RSA-encrypted user management, embedded RTSP live/replay, recording query,
//! event subscriptions and all 6.4 event notifications.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use rsa::pkcs1v15::DecryptingKey;
use rsa::traits::{Decryptor, PublicKeyParts};
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sim_sdk::{DriverError, PlatformSettings};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle, time::interval};

use super::catalog::{self, BuildCtx, Built, EventDef, ImageAttachment};
use super::events::{Events, Renew, Subscribe};
use crate::calendar::{days_from_civil, days_in_month};
use crate::event_images;
use crate::itc_events::{base64_decode, base64_encode};
use crate::rtsp::{RtspChannelStatus, md5_hex};
use crate::{now_unix_ms, runtime};

const LAPI: &str = "/LAPI/";
const REALM: &str = "Uniview";
const SECS_PER_DAY: u64 = 86400;
const RECORD_TYPE: u32 = 128;
const MAX_BODY: usize = 4 * 1024 * 1024;
const NONCE_TTL: Duration = Duration::from_secs(3600);
const MAX_NONCES: usize = 4096;

pub(super) type UserStore = Arc<Mutex<BTreeMap<String, UserAccount>>>;

pub(super) fn new_user_store(username: String, password: String) -> UserStore {
    let mut users = BTreeMap::new();
    users.insert(username, UserAccount { level: 0, password });
    Arc::new(Mutex::new(users))
}

pub(super) struct Lapi {
    pub(super) name: String,
    pub(super) serial: String,
    pub(super) port: u16,
    pub(super) rtsp_port: u16,
    pub(super) bind_ip: Ipv4Addr,
    pub(super) record_days: u32,
    pub(super) channels: u16,
    pub(super) online: RtspChannelStatus,
    pub(super) platform: Arc<RwLock<PlatformSettings>>,
    pub(super) users: UserStore,
    pub(super) nonces: Mutex<BTreeMap<String, Instant>>,
    pub(super) rsa: RsaPrivateKey,
    pub(super) event_state: Events,
    pub(super) events_sent: AtomicU64,
    pub(super) event_seq: AtomicU64,
    pub(super) recent_events: Mutex<Vec<RecentEvent>>,
    pub(super) auto_event_status: Mutex<AutoEventStatus>,
    pub(super) auto_event_generation: AtomicU64,
    pub(super) auto_event_worker: Mutex<Option<AutoEventWorker>>,
}

pub(super) struct AutoEventWorker {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl AutoEventWorker {
    fn stop_now(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

impl Drop for AutoEventWorker {
    fn drop(&mut self) {
        self.stop_now();
    }
}

#[derive(Clone, Serialize)]
pub(super) struct AutoEventStatus {
    pub(super) enabled: bool,
    pub(super) scenario: String,
    pub(super) events: Vec<String>,
    pub(super) interval_ms: u64,
    pub(super) channel: u16,
    pub(super) include_image: bool,
    pub(super) max_count: u64,
    pub(super) sent_count: u64,
}

impl Default for AutoEventStatus {
    fn default() -> Self {
        Self {
            enabled: false,
            scenario: "security".into(),
            events: Vec::new(),
            interval_ms: 3000,
            channel: 0,
            include_image: true,
            max_count: 0,
            sent_count: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct UserAccount {
    pub(super) level: u8,
    pub(super) password: String,
}

#[derive(Clone, Serialize)]
pub(super) struct RecentEvent {
    pub(super) seq: u64,
    pub(super) event_type: String,
    pub(super) label: String,
    pub(super) notification: String,
    pub(super) alarm_type: String,
    pub(super) channel: u16,
    pub(super) delivered: usize,
    pub(super) failed: usize,
    pub(super) timestamp_ms: u64,
    pub(super) has_image: bool,
    pub(super) source: String,
    pub(super) payload_preview: Value,
}

pub(super) struct LapiError(pub(super) StatusCode, pub(super) &'static str);

impl LapiError {
    pub(super) fn bad(message: &'static str) -> Self {
        Self(StatusCode::BAD_REQUEST, message)
    }
    pub(super) fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, "Not found")
    }
    pub(super) fn unauthorized() -> Self {
        Self(StatusCode::UNAUTHORIZED, "Unauthorized")
    }
    pub(super) fn forbidden(message: &'static str) -> Self {
        Self(StatusCode::FORBIDDEN, message)
    }
    pub(super) fn conflict(message: &'static str) -> Self {
        Self(StatusCode::CONFLICT, message)
    }
}

pub(super) fn now_secs() -> u64 {
    now_unix_ms() / 1000
}

impl Lapi {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        name: String,
        serial: String,
        port: u16,
        rtsp_port: u16,
        bind_ip: Ipv4Addr,
        record_days: u32,
        channels: u16,
        online: RtspChannelStatus,
        platform: Arc<RwLock<PlatformSettings>>,
        event_state: Events,
        users: UserStore,
    ) -> Result<Self, DriverError> {
        let rsa = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 1024)
            .map_err(|e| DriverError::Runtime(format!("生成 RSA 密钥失败: {e}")))?;
        Ok(Self {
            name,
            serial,
            port,
            rtsp_port,
            bind_ip,
            record_days,
            channels,
            online,
            platform,
            users,
            nonces: Mutex::new(BTreeMap::new()),
            rsa,
            event_state,
            events_sent: AtomicU64::new(0),
            event_seq: AtomicU64::new(1),
            recent_events: Mutex::new(Vec::new()),
            auto_event_status: Mutex::new(AutoEventStatus::default()),
            auto_event_generation: AtomicU64::new(0),
            auto_event_worker: Mutex::new(None),
        })
    }

    pub(super) fn host(&self, headers: Option<&HeaderMap>) -> String {
        if self.bind_ip.is_loopback() {
            return self.bind_ip.to_string();
        }
        if let Some(host) = self.platform.read().unwrap().configured_host() {
            return host.to_owned();
        }
        if let Some(authority) = headers
            .and_then(|h| h.get(header::HOST))
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse::<axum::http::uri::Authority>().ok())
        {
            let host = authority.host();
            if !host.is_empty()
                && host.len() <= 253
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            {
                return host.to_owned();
            }
        }
        if self.bind_ip.is_unspecified() {
            Ipv4Addr::LOCALHOST
        } else {
            self.bind_ip
        }
        .to_string()
    }

    pub(super) fn live_url(&self, host: &str, channel: u16, stream: u8) -> String {
        format!(
            "rtsp://{host}:{}/unicast/c{channel}/s{stream}/live",
            self.rtsp_port
        )
    }

    pub(super) fn rsa_public(&self) -> RsaPublicKey {
        RsaPublicKey::from(&self.rsa)
    }

    pub(super) fn issue_nonce(&self) -> String {
        let nonce = format!("{:032x}", rand::random::<u128>());
        let now = Instant::now();
        let mut nonces = self.nonces.lock().unwrap();
        nonces.retain(|_, ts| now.saturating_duration_since(*ts) < NONCE_TTL);
        while nonces.len() >= MAX_NONCES {
            if let Some(oldest) = nonces
                .iter()
                .min_by_key(|(_, ts)| **ts)
                .map(|(k, _)| k.clone())
            {
                nonces.remove(&oldest);
            } else {
                break;
            }
        }
        nonces.insert(nonce.clone(), now);
        nonce
    }

    fn digest_user(&self, headers: &HeaderMap, method: &Method, target: &str) -> Option<String> {
        let raw = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Digest "))?;
        let params = parse_lapi_digest_params(raw);
        let field = |key: &str| params.get(key).map(String::as_str).unwrap_or_default();
        let username = field("username");
        let nonce = field("nonce");
        let nc = field("nc");
        let cnonce = field("cnonce");
        let algorithm = field("algorithm");
        if field("realm") != REALM
            || field("uri") != target
            || !(algorithm.is_empty() || algorithm.eq_ignore_ascii_case("MD5"))
        {
            return None;
        }
        let qop = field("qop");
        if !qop.is_empty() && qop != "auth" {
            return None;
        }
        if !qop.is_empty() && (nc.len() != 8 || cnonce.is_empty()) {
            return None;
        }
        {
            let now = Instant::now();
            let nonces = self.nonces.lock().unwrap();
            if nonces
                .get(nonce)
                .is_none_or(|ts| now.saturating_duration_since(*ts) >= NONCE_TTL)
            {
                return None;
            }
        }
        let users = self.users.lock().unwrap();
        let account = users.get(username)?;
        let ha1 = md5_hex(&format!("{}:{REALM}:{}", username, account.password));
        let ha2 = md5_hex(&format!("{method}:{target}"));
        let expected = if qop.is_empty() {
            md5_hex(&format!("{ha1}:{nonce}:{ha2}"))
        } else {
            md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}"))
        };
        expected
            .eq_ignore_ascii_case(field("response"))
            .then(|| username.to_owned())
    }

    fn authenticated_user(
        &self,
        headers: &HeaderMap,
        method: &Method,
        target: &str,
    ) -> Option<String> {
        self.digest_user(headers, method, target)
    }

    pub(super) fn decrypt_pin(&self, pin: &str) -> Option<String> {
        let bytes = base64_decode(pin).ok()?;
        if bytes.is_empty() || bytes.len() > self.rsa.size() {
            return None;
        }
        let key = DecryptingKey::new(self.rsa.clone());
        let plain = key.decrypt(&bytes).ok()?;
        String::from_utf8(plain).ok()
    }

    fn user_level(&self, username: &str) -> Option<u8> {
        self.users.lock().unwrap().get(username).map(|u| u.level)
    }

    pub(super) fn channel(&self, raw: &str) -> Result<u16, LapiError> {
        raw.parse::<u16>()
            .ok()
            .filter(|index| *index < self.channels)
            .map(|index| index + 1)
            .ok_or_else(LapiError::not_found)
    }

    fn retention_start(&self, now: u64) -> u64 {
        if self.record_days == 0 {
            now
        } else {
            (now / SECS_PER_DAY).saturating_sub(u64::from(self.record_days) - 1) * SECS_PER_DAY
        }
    }

    async fn dispatch(
        self: &Arc<Self>,
        peer: SocketAddr,
        host: &str,
        method: Method,
        uri: axum::http::Uri,
        user: Option<String>,
        body: Vec<u8>,
    ) -> Result<Value, LapiError> {
        let path = uri.path().to_owned();
        let route: Vec<&str> = match path.strip_prefix(LAPI) {
            Some(rest) => rest.split('/').collect(),
            None => return Err(LapiError::not_found()),
        };
        let query = uri.query().unwrap_or_default().to_owned();
        let kind = match (method.clone(), route.as_slice()) {
            (Method::GET, ["V1.0", "System", "DeviceInfo"]) => "device_info",
            (Method::GET, ["V1.0", "System", "Time"]) => "system_time",
            (Method::GET, ["V1.0", "Channels", "System", "ChannelDetailInfos"]) => "channels",
            (Method::GET, ["V1.0", "Channels", "System", "DeviceInfos"]) => "channel_devices",
            (
                Method::GET,
                [
                    "V1.0",
                    "Channels",
                    _,
                    "Media",
                    "Video",
                    "Streams",
                    _,
                    "LiveStreamURL",
                ],
            ) => "live_url",
            (
                Method::GET,
                [
                    "V1.0",
                    "Channels",
                    _,
                    "Media",
                    "Video",
                    "Streams",
                    _,
                    "Records",
                ],
            ) => "records",
            (
                Method::GET,
                [
                    "V1.0",
                    "Channels",
                    _,
                    "Media",
                    "Video",
                    "Streams",
                    _,
                    "Records",
                    "DailyDistribution",
                ],
            ) => "daily",
            (
                Method::GET,
                [
                    "V1.0",
                    "Channels",
                    _,
                    "Media",
                    "Video",
                    "Streams",
                    "RecordURL",
                ],
            ) => "record_url",
            (Method::POST, ["V1.0", "System", "Event", "Subscription"]) => "subscribe",
            (Method::PUT, ["V1.0", "System", "Event", "Subscription", _]) => "renew",
            (Method::DELETE, ["V1.0", "System", "Event", "Subscription", _]) => "cancel",
            (Method::GET, ["V1.1", "System", "Security", "RSA"]) => "rsa",
            (Method::GET, ["V1.1", "System", "Security", "User"]) => "list_users",
            (Method::POST, ["V1.1", "System", "Security", "User"]) => "add_user",
            (Method::PUT, ["V1.1", "System", "Security", "User"]) => "update_user",
            (Method::DELETE, ["V1.1", "System", "Security", "User"]) => "delete_user",
            _ => return Err(LapiError::not_found()),
        };

        if kind != "rsa" && user.is_none() {
            return Err(LapiError::unauthorized());
        }

        match kind {
            "device_info" => Ok(json!({
                "ID": 0, "DeviceType": 1, "DeviceCode": 0, "DeviceName": self.name,
                "DeviceModel": "VideoSim-NVR", "SerialNumber": self.serial, "Manufacturer": "UNIVIEW",
                "FirmwareVersion": env!("CARGO_PKG_VERSION"), "HardwareID": "", "UbootVersion": "",
                "BuildDate": {"Year": 2026, "Month": 1, "Day": 1, "Hour": "00", "Minute": "00"}
            })),
            "system_time" => {
                let now = chrono::Local::now();
                let timezone = if now.offset().local_minus_utc() == 0 {
                    "GMT-00:00".to_owned()
                } else {
                    now.format("GMT%:z").to_string()
                };
                Ok(json!({
                    "TimeZone": timezone, "DeviceTime": now.timestamp(), "DateFormat": 0, "HourFormat": 1
                }))
            }
            "channels" => {
                let channels: Vec<_> = self
                    .online
                    .snapshot()
                    .into_iter()
                    .enumerate()
                    .map(|(index, online)| {
                        let id = index + 1;
                        json!({"ID": id, "Name": format!("CH{id}"), "Status": u8::from(online), "StreamNums": 3,
                            "IsPoEPort": 0, "AllowDistribution": 1, "RemoteIndex": 0,
                            "OffReason": if online { 1 } else { 3 },
                            "Manufacturer": "UNIVIEW", "DeviceModel": "VideoSim-IPC"})
                    })
                    .collect();
                Ok(json!({"Nums": channels.len(), "DetailInfos": channels}))
            }
            "channel_devices" => {
                let list: Vec<_> = (1..=self.channels)
                    .map(|id| {
                        json!({"ID": id, "DeviceName": format!("CH{id}"), "DeviceType": 0,
                            "DeviceCode": 0, "DeviceModel": "VideoSim-IPC",
                            "FirmwareVersion": env!("CARGO_PKG_VERSION"), "SerialNumber": self.serial,
                            "HardwareID": "", "UbootVersion": ""})
                    })
                    .collect();
                Ok(json!({"Nums": list.len(), "DeviceInfos": list}))
            }
            "live_url" => {
                let channel = self.channel(route[2])?;
                let stream = stream_index(route[6])?;
                if !self.online.is_online(channel) {
                    return Err(LapiError(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Channel offline",
                    ));
                }
                Ok(json!({"URL": self.live_url(host, channel, stream)}))
            }
            "records" => {
                let channel = self.channel(route[2])?;
                let stream = stream_index(route[6])?;
                self.records(&query, channel, stream, now_secs())
            }
            "daily" => {
                self.channel(route[2])?;
                stream_index(route[6])?;
                self.daily(&query, now_secs())
            }
            "record_url" => {
                let channel = self.channel(route[2])?;
                self.record_url(&query, channel, host, now_secs())
            }
            "subscribe" => {
                let input: Subscribe = decode_body(&body)?;
                self.event_state
                    .subscribe(peer.ip(), host, self.port, input)
            }
            "renew" => {
                let id = route[4].parse().map_err(|_| LapiError::not_found())?;
                let input: Renew = decode_body(&body)?;
                self.event_state.renew(peer.ip(), id, input)
            }
            "cancel" => {
                let id = route[4].parse().map_err(|_| LapiError::not_found())?;
                self.event_state.cancel(peer.ip(), id)
            }
            "rsa" => {
                let key = self.rsa_public();
                Ok(json!({
                    "RSAPublicKeyE": format!("{:x}", key.e()),
                    "RSAPublicKeyN": format!("{:X}", key.n()),
                }))
            }
            "list_users" => {
                let users = self.users.lock().unwrap();
                let list: Vec<_> = users
                    .iter()
                    .map(|(name, u)| json!({"Level": u.level, "UserName": name}))
                    .collect();
                Ok(json!({"Num": list.len(), "UserInfoList": list}))
            }
            "add_user" => self.add_user(user.as_deref().unwrap_or(""), &body),
            "update_user" => self.update_user(user.as_deref().unwrap_or(""), &body),
            "delete_user" => self.delete_user(user.as_deref().unwrap_or(""), &body),
            _ => Err(LapiError::not_found()),
        }
    }

    fn add_user(&self, actor: &str, body: &[u8]) -> Result<Value, LapiError> {
        let req: UserMutation = decode_body(body)?;
        if self.user_level(actor) != Some(0) {
            return Err(LapiError::forbidden("Only administrator may manage users"));
        }
        let name = req.user_name.trim().to_owned();
        if !(1..=64).contains(&name.len()) || name.chars().any(char::is_control) {
            return Err(LapiError::bad("Invalid UserName"));
        }
        let password = self
            .decrypt_pin(req.pin.as_deref().unwrap_or_default())
            .ok_or_else(|| LapiError::bad("Invalid RSA encrypted PIN"))?;
        let level = req.level.unwrap_or(2);
        if !(1..=4).contains(&level) {
            return Err(LapiError::bad("Invalid user Level"));
        }
        let mut users = self.users.lock().unwrap();
        if users.contains_key(&name) {
            return Err(LapiError::conflict("User already exists"));
        }
        users.insert(
            name,
            UserAccount {
                level: level as u8,
                password,
            },
        );
        Ok(json!({}))
    }

    fn update_user(&self, actor: &str, body: &[u8]) -> Result<Value, LapiError> {
        let req: UserMutation = decode_body(body)?;
        let actor_level = self.user_level(actor).ok_or_else(LapiError::unauthorized)?;
        let name = req.user_name.trim().to_owned();
        if !(1..=64).contains(&name.len()) || name.chars().any(char::is_control) {
            return Err(LapiError::bad("Invalid UserName"));
        }
        let new_pin = req
            .new_pin
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|pin| {
                self.decrypt_pin(pin)
                    .ok_or_else(|| LapiError::bad("Invalid RSA encrypted NewPIN"))
            })
            .transpose()?;
        let old_pin = req
            .old_pin
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|pin| {
                self.decrypt_pin(pin)
                    .ok_or_else(|| LapiError::bad("Invalid RSA encrypted OldPIN"))
            })
            .transpose()?;
        let mut users = self.users.lock().unwrap();
        let is_admin = actor_level == 0;
        if !is_admin && actor != name {
            return Err(LapiError::forbidden(
                "Non-administrator may only update self",
            ));
        }
        if is_admin && actor == name && new_pin.is_some() && old_pin.is_none() {
            return Err(LapiError::bad("OldPIN is required"));
        }
        let account = users.get_mut(&name).ok_or_else(LapiError::not_found)?;
        if let Some(level) = req.level
            && level != i64::from(account.level)
        {
            if !is_admin {
                return Err(LapiError::forbidden("Only administrator may change Level"));
            }
            if !matches!(level, 1 | 2 | 4) || account.level == 0 || account.level == 3 {
                return Err(LapiError::bad("Level is not configurable"));
            }
            account.level = level as u8;
        }
        if let Some(new_password) = new_pin {
            if !is_admin || actor == name {
                let Some(old) = old_pin.as_deref() else {
                    return Err(LapiError::bad("OldPIN is required"));
                };
                if old != account.password {
                    return Err(LapiError::forbidden("OldPIN mismatch"));
                }
            }
            account.password = new_password;
        }
        Ok(json!({}))
    }

    fn delete_user(&self, actor: &str, body: &[u8]) -> Result<Value, LapiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct DeleteUsers {
            #[serde(default)]
            num: usize,
            #[serde(default)]
            user_name_list: Vec<String>,
        }
        if self.user_level(actor) != Some(0) {
            return Err(LapiError::forbidden("Only administrator may manage users"));
        }
        let req: DeleteUsers = decode_body(body)?;
        let mut users = self.users.lock().unwrap();
        let mut result = Vec::new();
        for name in req.user_name_list.iter().take(req.num.min(64)) {
            if name == actor || !users.contains_key(name) {
                result.push(json!({"ID": name, "ResultCode": 1}));
                continue;
            }
            users.remove(name);
            result.push(json!({"ID": name, "ResultCode": 0}));
        }
        Ok(json!({"Num": result.len(), "Result": result}))
    }

    fn records(&self, query: &str, channel: u16, stream: u8, now: u64) -> Result<Value, LapiError> {
        let q: RecordQuery = parse_query(query)?;
        let (Some(begin), Some(end)) = (q.begin, q.end) else {
            return Err(LapiError::bad("Begin and End are required"));
        };
        if end <= begin || q.limit > 20 {
            return Err(LapiError::bad("Invalid recording range or limit"));
        }
        let mut records = Vec::new();
        let lower = begin.max(self.retention_start(now));
        let upper = end.min(now);
        if q.matches_type()? && lower < upper {
            let first_day = lower / SECS_PER_DAY;
            let last_day = (upper - 1) / SECS_PER_DAY;
            let max = if q.limit == 0 {
                20
            } else {
                usize::from(q.limit)
            };
            for day in (first_day..=last_day).skip(q.offset).take(max) {
                let start = day * SECS_PER_DAY;
                records.push(json!({
                    "FileName": format!("c{channel}_s{stream}_{start}.mp4"),
                    "RecordType": RECORD_TYPE,
                    "Begin": start.max(lower),
                    "End": (start + SECS_PER_DAY).min(upper),
                }));
            }
        }
        Ok(json!({"Nums": records.len(), "RecordInfos": records}))
    }

    fn daily(&self, query: &str, now: u64) -> Result<Value, LapiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Month {
            year: i32,
            month: u32,
        }
        let q: Month = parse_query(query)?;
        if !(1970..=9999).contains(&q.year) || !(1..=12).contains(&q.month) {
            return Err(LapiError::bad("Invalid year or month"));
        }
        let first_day = self.retention_start(now) / SECS_PER_DAY;
        let today = now / SECS_PER_DAY;
        let count = days_in_month(q.year, q.month);
        let dates: Vec<_> = (1..=count)
            .map(|day| {
                let d = days_from_civil(q.year, q.month, day) as u64;
                if self.record_days != 0
                    && (first_day..=today).contains(&d)
                    && d * SECS_PER_DAY < now
                {
                    2
                } else {
                    0
                }
            })
            .collect();
        Ok(json!({"Num": count, "DailyStatus": dates}))
    }

    fn record_url(
        &self,
        query: &str,
        channel: u16,
        host: &str,
        now: u64,
    ) -> Result<Value, LapiError> {
        let q: RecordQuery = parse_query(query)?;
        let (begin, end) = match (q.begin, q.end) {
            (None, None) => (now.saturating_sub(60), now),
            (Some(begin), Some(end)) if begin < end => (begin, end),
            _ => {
                return Err(LapiError::bad(
                    "Begin and End must be provided together in ascending order",
                ));
            }
        };
        let (begin, end) = (begin.max(self.retention_start(now)), end.min(now));
        if !q.matches_type()? || begin >= end {
            return Err(LapiError::not_found());
        }
        Ok(json!({
            "URL": format!("rtsp://{host}:{}/c{channel}/b{begin}/e{end}/replay/s0/", self.rtsp_port)
        }))
    }

    pub(super) fn recent_events(&self) -> Vec<RecentEvent> {
        self.recent_events.lock().unwrap().clone()
    }

    pub(super) fn auto_event_status(&self) -> AutoEventStatus {
        self.auto_event_status.lock().unwrap().clone()
    }

    pub(super) fn clear_event_history(&self) {
        self.recent_events.lock().unwrap().clear();
    }

    pub(super) fn stop_auto_events(&self) -> AutoEventStatus {
        let mut worker_slot = self.auto_event_worker.lock().unwrap();
        self.auto_event_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(mut worker) = worker_slot.take() {
            worker.stop_now();
        }
        let mut st = self.auto_event_status.lock().unwrap();
        st.enabled = false;
        st.clone()
    }

    pub(super) fn start_auto_events(
        self: &Arc<Self>,
        input: StartAutoEventsInput,
    ) -> Result<AutoEventStatus, DriverError> {
        let interval_ms = input.interval_ms.unwrap_or(3000).clamp(500, 300_000);
        let channel = input.channel.unwrap_or(0);
        if channel > self.channels {
            return Err(DriverError::Invalid(format!(
                "通道号须在 0–{} 之间（0 表示全通道轮询）",
                self.channels
            )));
        }
        let scenario = input
            .scenario
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("security")
            .to_owned();
        let events: Vec<String> = if let Some(list) = input.events
            && !list.is_empty()
        {
            for ev in &list {
                catalog::resolve(ev)
                    .ok_or_else(|| DriverError::Invalid(format!("未知的宇视事件类型: {ev}")))?;
            }
            list
        } else {
            catalog::scenario_events(&scenario)
                .into_iter()
                .map(ToOwned::to_owned)
                .collect()
        };
        if events.is_empty() {
            return Err(DriverError::Invalid("事件列表不能为空".into()));
        }
        let max_count = input.max_count.unwrap_or(0);
        let include_image = input.include_image.unwrap_or(true);

        let mut worker_slot = self.auto_event_worker.lock().unwrap();
        let generation = self.auto_event_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(mut old_worker) = worker_slot.take() {
            old_worker.stop_now();
        }

        let status = AutoEventStatus {
            enabled: true,
            scenario,
            events: events.clone(),
            interval_ms,
            channel,
            include_image,
            max_count,
            sent_count: 0,
        };
        *self.auto_event_status.lock().unwrap() = status.clone();

        let state = Arc::clone(self);
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(interval_ms));
            let mut idx: usize = 0;
            let total_channels = state.channels.max(1);
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = ticker.tick() => {
                        if state.auto_event_generation.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        let ev_key = &events[idx % events.len()];
                        let ch = if channel == 0 {
                            ((idx as u16) % total_channels) + 1
                        } else {
                            channel
                        };
                        let params = json!({
                            "event_type": ev_key,
                            "channel": ch,
                            "include_image": include_image,
                        });
                        if let Ok(built) = state.trigger_event(&params) {
                            let _ = state.send_built_with_source(&built, ch, "auto").await;
                        }
                        idx = idx.wrapping_add(1);
                        let done = {
                            let mut st = state.auto_event_status.lock().unwrap();
                            if state.auto_event_generation.load(Ordering::SeqCst) != generation {
                                true
                            } else {
                                st.sent_count = st.sent_count.saturating_add(1);
                                if max_count > 0 && st.sent_count >= max_count {
                                    st.enabled = false;
                                    true
                                } else {
                                    false
                                }
                            }
                        };
                        if done {
                            break;
                        }
                    }
                }
            }
            let mut st = state.auto_event_status.lock().unwrap();
            if state.auto_event_generation.load(Ordering::SeqCst) == generation {
                st.enabled = false;
            }
        });

        *worker_slot = Some(AutoEventWorker {
            stop: Some(stop_tx),
            task,
        });
        Ok(status)
    }

    pub(super) fn trigger_event(&self, params: &Value) -> Result<Built, DriverError> {
        let input: TriggerInput = crate::config(params)?;
        let raw = input.event_type.trim();
        let def: &'static EventDef = catalog::resolve(raw).ok_or_else(|| {
            DriverError::Invalid(format!(
                "未知的宇视事件类型: {raw}（用 list_uniview_events 查看支持的事件）"
            ))
        })?;
        let channel = input.channel.unwrap_or(1);
        if !(1..=self.channels).contains(&channel) {
            return Err(DriverError::Invalid(format!(
                "通道号须在 1–{} 之间",
                self.channels
            )));
        }
        let overrides = match (input.fields, input.payload) {
            (Some(fields), None) => fields,
            (None, Some(payload)) => payload,
            (None, None) => Map::new(),
            _ => {
                return Err(DriverError::Invalid(
                    "请只提供一种字段格式（fields 或 payload）".into(),
                ));
            }
        };
        let supports_image = catalog::supports_image(def);
        let include_image = input.include_image.unwrap_or(true) && supports_image;
        let custom_image = if include_image {
            match input
                .image_base64
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => {
                    let decoded = base64_decode(raw)
                        .map_err(|_| DriverError::Invalid("抓拍图 Base64 数据格式无效".into()))?;
                    if decoded.len() > catalog::MAX_IMAGE_BYTES {
                        return Err(DriverError::Invalid(format!(
                            "抓拍图超过上限 ({} 字节)",
                            catalog::MAX_IMAGE_BYTES
                        )));
                    }
                    let (width, height) =
                        event_images::jpeg_dimensions(&decoded).unwrap_or((320, 180));
                    Some((base64_encode(&decoded), decoded.len(), width, height))
                }
                None => None,
            }
        } else {
            None
        };
        let scene = if supports_image {
            event_images::for_uniview_event(def.key)
        } else {
            None
        };
        let now = now_secs();
        let seq = self.event_seq.fetch_add(1, Ordering::Relaxed);
        let related_id = format!(
            "{:015X}",
            (seq.wrapping_mul(1_000_003) ^ (u64::from(channel) << 40) ^ now)
                & 0x00FF_FFFF_FFFF_FFFF
        );
        let ctx = BuildCtx {
            channel,
            device_id: &self.serial,
            now,
            seq,
            related_id,
            include_image,
            custom_image: custom_image
                .as_ref()
                .map(|(b64, len, width, height)| ImageAttachment {
                    b64: b64.as_str(),
                    len: *len,
                    width: *width,
                    height: *height,
                }),
            scene,
        };
        Ok(catalog::build(def, &ctx, &overrides))
    }

    pub(super) async fn send_built_with_source(
        &self,
        built: &Built,
        channel: u16,
        source: &str,
    ) -> Result<Value, DriverError> {
        let payload = Value::Object(built.payload.clone());
        let path = catalog::notification_path_by_key(built.key);
        let deliveries = self
            .event_state
            .deliver_built(built.bit, &path, built.v11, &payload)
            .await;
        let delivered = deliveries.iter().filter(|d| d["delivered"] == true).count();
        let failed = deliveries.len() - delivered;
        self.events_sent
            .fetch_add(delivered as u64, Ordering::Relaxed);
        let has_image = payload_has_image(&payload);
        let record = RecentEvent {
            seq: built.seq,
            event_type: built.key.to_owned(),
            label: built.label.to_owned(),
            notification: path.clone(),
            alarm_type: built.alarm_type.clone(),
            channel,
            delivered,
            failed,
            timestamp_ms: now_unix_ms(),
            has_image,
            source: source.to_owned(),
            payload_preview: preview_payload(&payload),
        };
        {
            let mut recent = self.recent_events.lock().unwrap();
            recent.insert(0, record);
            recent.truncate(50);
        }
        Ok(json!({
            "event_type": built.key,
            "label": built.label,
            "notification": path,
            "alarm_type": built.alarm_type,
            "channel": channel,
            "attempted": deliveries.len(),
            "delivered": delivered,
            "failed": failed,
            "source": source,
            "deliveries": deliveries,
            "payload": payload,
        }))
    }
}

fn parse_lapi_digest_params(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut chars = raw.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_ascii_whitespace() || *c == ',') {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ',' {
                break;
            }
            key.push(c);
            chars.next();
        }
        let key = key.trim().to_ascii_lowercase();
        if chars.peek() != Some(&'=') {
            continue;
        }
        chars.next();
        while matches!(chars.peek(), Some(c) if c.is_ascii_whitespace()) {
            chars.next();
        }
        let mut val = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            let mut escaped = false;
            for c in chars.by_ref() {
                if escaped {
                    val.push(c);
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                } else {
                    val.push(c);
                }
            }
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                chars.next();
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                val.push(c);
                chars.next();
            }
            val = val.trim().to_owned();
        }
        if !key.is_empty() {
            map.insert(key, val);
        }
    }
    map
}

fn payload_has_image(payload: &Value) -> bool {
    fn find(value: &Value) -> bool {
        match value {
            Value::Object(map) => {
                if map
                    .get("ImageNum")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0)
                    || map
                        .get("ImageList")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                    || (map
                        .get("Size")
                        .and_then(Value::as_u64)
                        .is_some_and(|n| n > 0)
                        && map
                            .get("Data")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty()))
                {
                    return true;
                }
                map.values().any(find)
            }
            Value::Array(list) => list.iter().any(find),
            _ => false,
        }
    }
    find(payload)
}

fn preview_payload(payload: &Value) -> Value {
    fn scrub(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| {
                        if k == "Data" && v.as_str().is_some_and(|s| s.len() > 256) {
                            (
                                k.clone(),
                                json!(format!("<base64 {} chars>", v.as_str().unwrap().len())),
                            )
                        } else {
                            (k.clone(), scrub(v))
                        }
                    })
                    .collect(),
            ),
            Value::Array(list) => Value::Array(list.iter().map(scrub).collect()),
            other => other.clone(),
        }
    }
    scrub(payload)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerInput {
    event_type: String,
    #[serde(default)]
    channel: Option<u16>,
    #[serde(default)]
    fields: Option<Map<String, Value>>,
    #[serde(default)]
    payload: Option<Map<String, Value>>,
    #[serde(default)]
    image_base64: Option<String>,
    #[serde(default)]
    include_image: Option<bool>,
    #[serde(default)]
    #[allow(dead_code)]
    count: Option<u32>,
    #[serde(default)]
    #[allow(dead_code)]
    interval_ms: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct StartAutoEventsInput {
    scenario: Option<String>,
    events: Option<Vec<String>>,
    interval_ms: Option<u64>,
    channel: Option<u16>,
    include_image: Option<bool>,
    max_count: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UserMutation {
    #[serde(default)]
    level: Option<i64>,
    user_name: String,
    #[serde(default, rename = "PIN")]
    pin: Option<String>,
    #[serde(default, rename = "NewPIN")]
    new_pin: Option<String>,
    #[serde(default, rename = "OldPIN")]
    old_pin: Option<String>,
    #[serde(default, rename = "RSAPublicKey")]
    _rsa_public_key: Option<Value>,
}

fn decode_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, LapiError> {
    serde_json::from_slice(body).map_err(|_| LapiError::bad("Invalid JSON body"))
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase")]
#[derive(Default)]
struct RecordQuery {
    begin: Option<u64>,
    end: Option<u64>,
    limit: u8,
    offset: usize,
    #[serde(alias = "RecordType")]
    types: u32,
    relation_of_types: u8,
}

impl RecordQuery {
    fn matches_type(&self) -> Result<bool, LapiError> {
        if self.relation_of_types > 1 {
            return Err(LapiError::bad("Invalid RelationOfTypes"));
        }
        Ok(matches!(self.types, 0 | u32::MAX)
            || if self.relation_of_types == 1 {
                RECORD_TYPE & self.types != 0
            } else {
                RECORD_TYPE & self.types == self.types
            })
    }
}

fn stream_index(raw: &str) -> Result<u8, LapiError> {
    raw.parse::<u8>()
        .ok()
        .filter(|index| *index < 3)
        .ok_or_else(LapiError::not_found)
}

fn parse_query<T: serde::de::DeserializeOwned>(query: &str) -> Result<T, LapiError> {
    let mut map = Map::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode(k);
        let v = percent_decode(v);
        let parsed = if let Ok(n) = v.parse::<u64>() {
            json!(n)
        } else if let Ok(n) = v.parse::<i64>() {
            json!(n)
        } else {
            json!(v)
        };
        map.insert(k, parsed);
    }
    serde_json::from_value(Value::Object(map))
        .map_err(|_| LapiError::bad("Invalid query parameters"))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi * 16 + lo) as u8);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) async fn serve(
    listener: TcpListener,
    state: Arc<Lapi>,
    stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let app = Router::new().fallback(handle).with_state(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = stop.await;
    })
    .await
    .map_err(runtime)
}

async fn handle(
    State(state): State<Arc<Lapi>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let target = request
        .uri()
        .path_and_query()
        .map_or(request.uri().path(), |p| p.as_str())
        .to_owned();
    let method = request.method().clone();
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let host = state.host(Some(&headers));
    let is_rsa = method == Method::GET && uri.path() == "/LAPI/V1.1/System/Security/RSA";
    let body = match axum::body::to_bytes(request.into_body(), MAX_BODY).await {
        Ok(bytes) => bytes.to_vec(),
        Err(_) => {
            return envelope(
                &target,
                Err(LapiError::bad("Invalid or oversized request body")),
            );
        }
    };
    let result = if is_rsa {
        state.dispatch(peer, &host, method, uri, None, body).await
    } else if let Some(user) = state.authenticated_user(&headers, &method, &target) {
        state
            .dispatch(peer, &host, method, uri, Some(user), body)
            .await
    } else {
        Err(LapiError::unauthorized())
    };
    let mut response = envelope(&target, result);
    if response.status() == StatusCode::UNAUTHORIZED {
        let nonce = state.issue_nonce();
        let challenge =
            format!("Digest realm=\"{REALM}\", nonce=\"{nonce}\", algorithm=MD5, qop=\"auth\"");
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_str(&challenge).expect("static digest header with hex nonce"),
        );
    }
    response
}

fn envelope(target: &str, result: Result<Value, LapiError>) -> Response {
    let (status, code, message, data) = match result {
        Ok(data) => (StatusCode::OK, 0, "Succeed", data),
        Err(LapiError(status, message)) => (status, -1, message, json!({})),
    };
    (
        status,
        Json(
            json!({"Response": {"ResponseURL": target, "ResponseCode": code,
        "ResponseString": message, "StatusCode": code, "Data": data}}),
        ),
    )
        .into_response()
}
