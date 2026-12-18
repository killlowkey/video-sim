use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sim_sdk::DriverError;
use tokio::task::JoinSet;

use super::lapi::{Lapi, LapiError, now_secs};
use crate::{config, runtime};

const MAX_SUBSCRIPTIONS: usize = 16;
const MAX_EVENT_BYTES: usize = 1024 * 1024;
const MAX_ACK_BYTES: usize = 8192;
const NOTIFICATION_BASE: &str = "/LAPI/V1.0/System/Event/Notification";

#[derive(Clone)]
struct Subscription {
    id: u64,
    target: SocketAddrV4,
    owner: IpAddr,
    reference: String,
    expires: u64,
    mask: u32,
}

impl Subscription {
    fn response(&self, now: u64) -> Value {
        json!({"ID": self.id, "Reference": self.reference, "CurrentTime": now, "TerminationTime": self.expires})
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Subscribe {
    address_type: u8,
    #[serde(rename = "IPAddress")]
    ip_address: Ipv4Addr,
    port: u16,
    duration: u64,
    #[serde(rename = "Type", default)]
    mask: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Renew {
    duration: u64,
    reference: String,
}

pub(super) struct Events {
    http: reqwest::Client,
    allowed: HashSet<SocketAddrV4>,
    subscribers: Mutex<BTreeMap<u64, Subscription>>,
    next_id: AtomicU64,
}

impl Events {
    pub(super) fn new() -> Result<Self, DriverError> {
        let allowed = std::env::var("VIDEOSIM_UNIVIEW_CALLBACK_TARGETS").unwrap_or_default();
        let allowed = allowed
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::parse::<SocketAddrV4>)
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|_| {
                DriverError::Invalid(
                    "VIDEOSIM_UNIVIEW_CALLBACK_TARGETS 须为逗号分隔的 IPv4:端口".into(),
                )
            })?;
        if allowed.iter().any(|target| !valid_target(*target)) {
            return Err(DriverError::Invalid(
                "宇视回调目标须为有效的 IPv4 单播地址和非零端口".into(),
            ));
        }
        Ok(Self {
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(3))
                .build()
                .map_err(runtime)?,
            allowed,
            subscribers: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
        })
    }

    pub(super) fn count(&self) -> usize {
        self.subscribers
            .lock()
            .unwrap()
            .values()
            .filter(|sub| sub.expires > now_secs())
            .count()
    }

    pub(super) fn subscribe(
        &self,
        owner: IpAddr,
        host: &str,
        port: u16,
        input: Subscribe,
    ) -> Result<Value, LapiError> {
        let target = SocketAddrV4::new(input.ip_address, input.port);
        if input.address_type != 0 || !valid_target(target) {
            return Err(LapiError::bad("Invalid IPv4 callback address"));
        }
        // A subscriber cannot use the simulator to reach a third-party host unless the
        // operator has allowlisted that exact socket address outside the simulator API.
        if owner != IpAddr::V4(input.ip_address) && !self.allowed.contains(&target) {
            return Err(LapiError(
                StatusCode::FORBIDDEN,
                "Callback target not allowed",
            ));
        }
        let now = now_secs();
        let expires = expiration(now, input.duration)?;
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|_, sub| sub.expires > now);
        if subs.len() >= MAX_SUBSCRIPTIONS {
            return Err(LapiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "Subscription limit reached",
            ));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sub = Subscription {
            id,
            target,
            owner,
            expires,
            mask: input.mask,
            reference: format!("{host}:{port}/Subscription/Subscribers/{id}"),
        };
        let response = sub.response(now);
        subs.insert(id, sub);
        Ok(response)
    }

    pub(super) fn renew(&self, owner: IpAddr, id: u64, input: Renew) -> Result<Value, LapiError> {
        let now = now_secs();
        let mut subs = self.subscribers.lock().unwrap();
        let sub = subs
            .get_mut(&id)
            .filter(|s| s.expires > now && s.owner == owner)
            .ok_or_else(LapiError::not_found)?;
        if sub.reference != input.reference {
            return Err(LapiError::bad("Invalid subscription reference"));
        }
        sub.expires = expiration(now, input.duration)?;
        Ok(sub.response(now))
    }

    pub(super) fn cancel(&self, owner: IpAddr, id: u64) -> Result<Value, LapiError> {
        let mut subs = self.subscribers.lock().unwrap();
        if !subs
            .get(&id)
            .is_some_and(|s| s.expires > now_secs() && s.owner == owner)
        {
            return Err(LapiError::not_found());
        }
        subs.remove(&id);
        Ok(json!({}))
    }

    async fn deliver(&self, bit: u8, path: &str, payload: Map<String, Value>) -> Vec<Value> {
        let now = now_secs();
        let subscribers: Vec<_> = {
            let mut subs = self.subscribers.lock().unwrap();
            subs.retain(|_, sub| sub.expires > now);
            subs.values()
                .filter(|sub| sub.mask == 0 || sub.mask & (1 << bit) != 0)
                .cloned()
                .collect()
        };
        let mut jobs = JoinSet::new();
        for sub in subscribers {
            let client = self.http.clone();
            let url = format!("http://{}{NOTIFICATION_BASE}/{path}", sub.target);
            let mut payload = payload.clone();
            payload.insert("Reference".into(), json!(sub.reference));
            jobs.spawn(async move {
                let error = match client
                    .post(url)
                    .header("Content-Type", "application/json")
                    .body(Value::Object(payload).to_string())
                    .send()
                    .await
                {
                    Ok(response) => acknowledge(response).await.err(),
                    Err(_) => Some("callback connection failed or timed out"),
                };
                json!({"subscription_id": sub.id, "delivered": error.is_none(), "error": error})
            });
        }
        let mut deliveries = Vec::new();
        while let Some(outcome) = jobs.join_next().await {
            match outcome {
                Ok(value) => deliveries.push(value),
                Err(_) => {
                    deliveries.push(json!({"delivered": false, "error": "callback task failed"}))
                }
            }
        }
        deliveries.sort_by_key(|d| d["subscription_id"].as_u64());
        deliveries
    }
}

fn valid_target(target: SocketAddrV4) -> bool {
    target.port() != 0
        && !target.ip().is_unspecified()
        && !target.ip().is_broadcast()
        && !target.ip().is_multicast()
}

fn expiration(now: u64, duration: u64) -> Result<u64, LapiError> {
    if !(30..=3600).contains(&duration) {
        return Err(LapiError::bad("Duration must be 30–3600 seconds"));
    }
    Ok(now + duration)
}

async fn acknowledge(mut response: reqwest::Response) -> Result<(), &'static str> {
    if response.status() != StatusCode::OK {
        return Err("callback did not return HTTP 200");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "callback response read failed")?
    {
        if body.len() + chunk.len() > MAX_ACK_BYTES {
            return Err("callback response too large");
        }
        body.extend_from_slice(&chunk);
    }
    let ack: Value = serde_json::from_slice(&body).map_err(|_| "invalid LAPI acknowledgment")?;
    if ack["Response"]["ResponseCode"].as_i64() == Some(0)
        && ack["Response"]["StatusCode"].as_i64() == Some(0)
    {
        Ok(())
    } else {
        Err("callback rejected the event")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trigger {
    event_type: String,
    #[serde(default = "first_channel")]
    channel: u16,
    #[serde(default = "alarm_path")]
    notification: String,
    #[serde(default = "business_bit")]
    category_bit: u8,
    payload: Option<Map<String, Value>>,
    payload_json: Option<String>,
}

fn first_channel() -> u16 {
    1
}
fn alarm_path() -> String {
    "Alarm".into()
}
fn business_bit() -> u8 {
    1
}

impl Lapi {
    pub(super) async fn trigger_event(&self, params: Value) -> Result<Value, DriverError> {
        let input: Trigger = config(&params)?;
        let event_type = input.event_type.trim();
        let path = input.notification.as_str();
        if event_type.is_empty()
            || event_type.len() > 128
            || event_type.chars().any(char::is_control)
            || !(1..=self.channels).contains(&input.channel)
            || input.category_bit > 31
            || path.len() > 128
            || !path.split('/').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        {
            return Err(DriverError::Invalid(
                "宇视事件类型、通道号、通知路径后缀或订阅类型位无效".into(),
            ));
        }
        let mut payload = match (input.payload, input.payload_json) {
            (Some(payload), None) => payload,
            (None, Some(raw)) if raw.len() <= MAX_EVENT_BYTES => serde_json::from_str(&raw)
                .map_err(|_| DriverError::Invalid("附加字段须为 JSON 对象".into()))?,
            (None, None) => Map::new(),
            _ => {
                return Err(DriverError::Invalid(
                    "请只提供一种附加字段格式，大小不得超过 1 MiB".into(),
                ));
            }
        };
        payload.remove("Reference");
        if path == "Alarm" {
            let alarm = payload
                .entry("AlarmInfo")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| DriverError::Invalid("AlarmInfo 须为 JSON 对象".into()))?;
            alarm.insert("AlarmType".into(), json!(event_type));
            alarm.insert("AlarmSrcID".into(), json!(input.channel));
            alarm
                .entry("DeviceID")
                .or_insert_with(|| json!(self.serial));
            alarm.entry("RelatedID").or_insert_with(|| json!(""));
            alarm.entry("AlarmSrcType").or_insert_with(|| json!(1));
            alarm
                .entry("TimeStamp")
                .or_insert_with(|| json!(now_secs()));
            payload
                .entry("RelatedObjects")
                .or_insert_with(|| json!({"ObjectNum": 0, "ObjectList": []}));
        }
        if serde_json::to_vec(&payload).map_err(runtime)?.len() > MAX_EVENT_BYTES {
            return Err(DriverError::Invalid("宇视事件内容不得超过 1 MiB".into()));
        }
        let deliveries = self
            .event_state
            .deliver(input.category_bit, path, payload)
            .await;
        let delivered = deliveries.iter().filter(|d| d["delivered"] == true).count();
        self.events_sent
            .fetch_add(delivered as u64, Ordering::Relaxed);
        Ok(
            json!({"event_type": event_type, "channel": input.channel, "notification": path,
            "attempted": deliveries.len(), "delivered": delivered,
            "failed": deliveries.len() - delivered, "deliveries": deliveries}),
        )
    }
}
