use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock, atomic::AtomicU64};
use std::time::Duration;

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sim_sdk::{DriverError, PlatformSettings};
use tokio::{net::TcpListener, sync::oneshot};

use super::events::{Events, Renew, Subscribe};
use crate::calendar::{days_from_civil, days_in_month};
use crate::rtsp::{RtspAuth, RtspChannelStatus, md5_hex, parse_digest_params};
use crate::{now_unix_ms, runtime};

const LAPI: &str = "/LAPI/V1.0/";
const REALM: &str = "Uniview";
const SECS_PER_DAY: u64 = 86400;
const RECORD_TYPE: u32 = 128;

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
    pub(super) auth: RtspAuth,
    pub(super) nonce_key: uuid::Uuid,
    pub(super) event_state: Events,
    pub(super) events_sent: AtomicU64,
}

pub(super) struct LapiError(pub(super) StatusCode, pub(super) &'static str);

impl LapiError {
    pub(super) fn bad(message: &'static str) -> Self {
        Self(StatusCode::BAD_REQUEST, message)
    }
    pub(super) fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, "Not found")
    }
}

pub(super) fn now_secs() -> u64 {
    now_unix_ms() / 1000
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
    let bucket = now_secs() / 300;
    if !state.authorized(request.headers(), request.method(), &target, bucket) {
        let mut response = envelope(
            &target,
            Err(LapiError(StatusCode::UNAUTHORIZED, "Unauthorized")),
        );
        let challenge = format!(
            "Digest realm=\"{REALM}\", nonce=\"{}\", algorithm=MD5, qop=\"auth\"",
            state.nonce(bucket)
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_str(&challenge).expect("static digest header with hex nonce"),
        );
        return response;
    }
    let host = state.host(Some(request.headers()));
    envelope(&target, state.dispatch(peer, &host, request).await)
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

impl Lapi {
    fn nonce(&self, bucket: u64) -> String {
        md5_hex(&format!("{}:{bucket}", self.nonce_key))
    }

    fn authorized(&self, headers: &HeaderMap, method: &Method, target: &str, bucket: u64) -> bool {
        let Some(raw) = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Digest "))
        else {
            return false;
        };
        let params = parse_digest_params(raw);
        let field = |key| params.get(key).map(String::as_str).unwrap_or_default();
        let nonce = field("nonce");
        let nc = field("nc");
        let cnonce = field("cnonce");
        if field("username") != self.auth.username
            || field("realm") != REALM
            || field("uri") != target
            || (nonce != self.nonce(bucket) && nonce != self.nonce(bucket.saturating_sub(1)))
            || field("qop") != "auth"
            || nc.len() != 8
            || u32::from_str_radix(nc, 16).unwrap_or(0) == 0
            || cnonce.is_empty()
            || !matches!(field("algorithm"), "" | "MD5")
        {
            return false;
        }
        let ha1 = md5_hex(&format!(
            "{}:{REALM}:{}",
            self.auth.username, self.auth.password
        ));
        let ha2 = md5_hex(&format!("{method}:{target}"));
        let expected = md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
        let actual = field("response");
        actual.len() == expected.len()
            && actual
                .bytes()
                .zip(expected.bytes())
                .fold(0u8, |diff, (a, b)| diff | (a.to_ascii_lowercase() ^ b))
                == 0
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

    async fn dispatch(
        &self,
        peer: SocketAddr,
        host: &str,
        request: Request,
    ) -> Result<Value, LapiError> {
        let uri = request.uri();
        let path = uri
            .path()
            .strip_prefix(LAPI)
            .ok_or_else(LapiError::not_found)?;
        let parts: Vec<_> = path.split('/').collect();
        match (request.method(), parts.as_slice()) {
            (&Method::GET, ["System", "DeviceInfo"]) => Ok(json!({
                "ID": 0, "DeviceType": 1, "DeviceCode": 0, "DeviceName": self.name,
                "DeviceModel": "VideoSim-NVR", "SerialNumber": self.serial, "Manufacturer": "UNIVIEW",
                "FirmwareVersion": env!("CARGO_PKG_VERSION"), "HardwareID": "", "UbootVersion": "",
                "BuildDate": {"Year": 2026, "Month": 1, "Day": 1, "Hour": "00", "Minute": "00"}
            })),
            (&Method::GET, ["Channels", "System", "ChannelDetailInfos"]) => {
                let channels: Vec<_> = self.online.snapshot().into_iter().enumerate().map(|(index, online)| {
                    let id = index + 1;
                    json!({"ID": id, "Name": format!("CH{id}"), "Status": u8::from(online), "StreamNums": 3,
                        "IsPoEPort": 0, "AllowDistribution": 1, "RemoteIndex": 0, "Manufacturer": "UNIVIEW", "DeviceModel": "VideoSim-IPC"})
                }).collect();
                Ok(json!({"Nums": channels.len(), "DetailInfos": channels}))
            }
            (
                &Method::GET,
                [
                    "Channels",
                    channel,
                    "Media",
                    "Video",
                    "Streams",
                    stream,
                    "LiveStreamURL",
                ],
            ) => {
                let (channel, stream) = (self.channel(channel)?, stream_index(stream)?);
                if !self.online.is_online(channel) {
                    return Err(LapiError(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Channel offline",
                    ));
                }
                Ok(json!({"URL": self.live_url(host, channel, stream)}))
            }
            (
                &Method::GET,
                [
                    "Channels",
                    channel,
                    "Media",
                    "Video",
                    "Streams",
                    stream,
                    "Records",
                ],
            ) => self.records(
                uri,
                self.channel(channel)?,
                stream_index(stream)?,
                now_secs(),
            ),
            (
                &Method::GET,
                [
                    "Channels",
                    channel,
                    "Media",
                    "Video",
                    "Streams",
                    stream,
                    "Records",
                    "DailyDistribution",
                ],
            ) => {
                self.channel(channel)?;
                stream_index(stream)?;
                self.daily(uri, now_secs())
            }
            (
                &Method::GET,
                [
                    "Channels",
                    channel,
                    "Media",
                    "Video",
                    "Streams",
                    "RecordURL",
                ],
            ) => self.record_url(uri, self.channel(channel)?, host, now_secs()),
            (&Method::POST, ["System", "Event", "Subscription"]) => self.event_state.subscribe(
                peer.ip(),
                host,
                self.port,
                decode::<Subscribe>(request.into_body()).await?,
            ),
            (&Method::PUT, ["System", "Event", "Subscription", id]) => {
                let id = id.parse().map_err(|_| LapiError::not_found())?;
                self.event_state
                    .renew(peer.ip(), id, decode::<Renew>(request.into_body()).await?)
            }
            (&Method::DELETE, ["System", "Event", "Subscription", id]) => self
                .event_state
                .cancel(peer.ip(), id.parse().map_err(|_| LapiError::not_found())?),
            _ => Err(LapiError::not_found()),
        }
    }

    fn channel(&self, raw: &str) -> Result<u16, LapiError> {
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

    fn records(&self, uri: &Uri, channel: u16, stream: u8, now: u64) -> Result<Value, LapiError> {
        let q: RecordQuery = query(uri)?;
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
                records.push(json!({"FileName": format!("c{channel}_s{stream}_{start}.mp4"),
                    "RecordType": RECORD_TYPE, "Begin": start.max(lower), "End": (start + SECS_PER_DAY).min(upper)}));
            }
        }
        Ok(json!({"Nums": records.len(), "RecordInfos": records}))
    }

    fn daily(&self, uri: &Uri, now: u64) -> Result<Value, LapiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Month {
            year: i32,
            month: u32,
        }
        let q: Month = query(uri)?;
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
        uri: &Uri,
        channel: u16,
        host: &str,
        now: u64,
    ) -> Result<Value, LapiError> {
        let q: RecordQuery = query(uri)?;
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
        Ok(
            json!({"URL": format!("rtsp://{host}:{}/c{channel}/b{begin}/e{end}/replay/s0/", self.rtsp_port)}),
        )
    }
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

fn query<T: DeserializeOwned>(uri: &Uri) -> Result<T, LapiError> {
    Query::<T>::try_from_uri(uri)
        .map(|q| q.0)
        .map_err(|_| LapiError::bad("Invalid query parameters"))
}

async fn decode<T: DeserializeOwned>(body: Body) -> Result<T, LapiError> {
    let bytes = tokio::time::timeout(Duration::from_secs(2), to_bytes(body, 16 * 1024))
        .await
        .map_err(|_| LapiError(StatusCode::REQUEST_TIMEOUT, "Request timeout"))?
        .map_err(|_| LapiError::bad("Invalid or oversized request body"))?;
    serde_json::from_slice(&bytes).map_err(|_| LapiError::bad("Invalid JSON body"))
}
