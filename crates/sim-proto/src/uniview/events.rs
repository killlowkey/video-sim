//! Uniview LAPI event subscriptions (POST/PUT/DELETE /LAPI/V1.0/System/Event/Subscription)
//! and callback delivery with acknowledgment parsing.

use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sim_sdk::DriverError;
use tokio::task::JoinSet;

use super::lapi::{LapiError, now_secs};
use crate::runtime;

const MAX_SUBSCRIPTIONS: usize = 16;
const MAX_ACK_BYTES: usize = 8192;

#[derive(Clone)]
pub(super) struct Subscription {
    pub(super) id: u64,
    pub(super) target: SocketAddrV4,
    pub(super) owner: IpAddr,
    pub(super) expires: u64,
    pub(super) mask: u32,
    pub(super) reference: String,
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
    #[serde(default)]
    image_push_mode: u8,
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

    pub(super) fn active(&self) -> Vec<Subscription> {
        let now = now_secs();
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|_, sub| sub.expires > now);
        subs.values().cloned().collect()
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
        if input.image_push_mode > 2 {
            return Err(LapiError::bad("Invalid ImagePushMode"));
        }
        let _ = input.image_push_mode;
        // A subscriber cannot use the simulator to reach a third-party host unless the
        // operator has allowlisted that exact socket address outside the simulator API.
        if owner != IpAddr::V4(input.ip_address) && !self.allowed.contains(&target) {
            return Err(LapiError::forbidden("Callback target not allowed"));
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
        let response = json!({
            "ID": sub.id,
            "Reference": sub.reference,
            "CurrentTime": now,
            "TerminationTime": sub.expires,
        });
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
        Ok(json!({
            "ID": sub.id,
            "Reference": sub.reference,
            "CurrentTime": now,
            "TerminationTime": sub.expires,
        }))
    }

    pub(super) fn cancel(&self, owner: IpAddr, id: u64) -> Result<Value, LapiError> {
        let now = now_secs();
        let mut subs = self.subscribers.lock().unwrap();
        let matches_owner = subs
            .get(&id)
            .is_some_and(|s| s.expires > now && s.owner == owner);
        if !matches_owner {
            return Err(LapiError::not_found());
        }
        subs.remove(&id);
        Ok(json!({}))
    }

    /// Deliver one already-built notification to matching subscribers.
    pub(super) async fn deliver_built(
        &self,
        bit: u8,
        path: &str,
        v11: bool,
        payload: &Value,
    ) -> Vec<Value> {
        let now = now_secs();
        let subscribers: Vec<Subscription> = {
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
            let path = path.to_owned();
            let mut value = payload.clone();
            if v11 {
                if let Some(info) = value.get_mut("EventInfo").and_then(Value::as_object_mut) {
                    info.insert("Reference".into(), json!(sub.reference));
                }
            } else if let Some(obj) = value.as_object_mut() {
                obj.entry("Reference").or_insert(json!(sub.reference));
            }
            let url = format!("http://{}{path}", sub.target);
            let multipart = v11;
            let id = sub.id;
            jobs.spawn(async move {
                let body = value.to_string().into_bytes();
                let error = if multipart {
                    send_multipart(&client, &url, body).await.err()
                } else {
                    send_json(&client, &url, body).await.err()
                };
                json!({"subscription_id": id, "delivered": error.is_none(), "error": error})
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

async fn send_json(client: &reqwest::Client, url: &str, body: Vec<u8>) -> Result<(), &'static str> {
    let response = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|_| "callback connection failed or timed out")?;
    acknowledge(response).await
}

async fn send_multipart(
    client: &reqwest::Client,
    url: &str,
    body: Vec<u8>,
) -> Result<(), &'static str> {
    let boundary = "videosim-uniview-boundary";
    let mut payload = Vec::new();
    payload.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"_eventType\"\r\nContent-Type: text/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .as_bytes(),
    );
    payload.extend_from_slice(&body);
    payload.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = client
        .post(url)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(payload)
        .send()
        .await
        .map_err(|_| "callback connection failed or timed out")?;
    acknowledge(response).await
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
