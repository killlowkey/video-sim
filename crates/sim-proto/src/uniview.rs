//! Uniview LiteAPI V5.11 simulator. HTTP control port and embedded RTSP media share
//! channel state; no bind address is configured (the device listens on all interfaces),
//! and credentials are set in device config and managed over HTTP (Digest + RSA).
mod catalog;
mod events;
mod lapi;
#[cfg(test)]
mod tests;

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use serde::Deserialize;
use serde_json::{Value, json};
use sim_media::{MediaLibrary, StreamProfile};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};

use crate::channel_media::{
    ChannelMediaRouter, apply_switch_media_action, switch_media_action_descriptor,
};
use crate::rtsp::{
    RtspAuth, RtspAuthMode, RtspOptions, RtspServer, TOGGLE_CHANNEL_STATUS, channel_status_action,
    spawn_rtsp,
};
use crate::{Worker, bind_tcp_v4, config, runtime};

const MAX_CHANNELS: u16 = 64;
const TRIGGER_EVENT: &str = "trigger_uniview_event";

/// LiteAPI 6.4 event catalog for Web UI, REST API and MCP tools.
pub fn uniview_event_catalog() -> Value {
    catalog::catalog()
}

/// Field schema for one LiteAPI 6.4 event (by key, notification path or AlarmType).
pub fn uniview_event_schema(event_type: &str) -> Result<Value, DriverError> {
    catalog::event_schema(event_type)
}

pub(crate) struct UniviewDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    port: u16,
    rtsp_port: u16,
    channels: u16,
    username: String,
    password: String,
    media_file: Option<String>,
    fps: Option<u32>,
    record_days: u32,
    /// Accepted for backward compatibility with older configs; the device always listens on all interfaces.
    #[serde(default)]
    #[allow(dead_code)]
    bind_ip: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: 0,
            rtsp_port: 0,
            channels: 1,
            username: "admin".into(),
            password: "admin".into(),
            media_file: None,
            fps: None,
            record_days: 7,
            bind_ip: None,
        }
    }
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let mut cfg: Self = config(value)?;
        let username = cfg.username.trim().to_owned();
        if !(1..=64).contains(&username.len())
            || !username
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || cfg.password.is_empty()
            || cfg.password.len() > 128
            || cfg.password.chars().any(char::is_control)
        {
            return Err(DriverError::Invalid(
                "宇视用户名须为 1–64 位字母数字或 _.-，密码须为 1–128 位可见字符".into(),
            ));
        }
        if !(1..=MAX_CHANNELS).contains(&cfg.channels)
            || cfg.record_days > 30
            || cfg.fps.is_some_and(|fps| !(1..=60).contains(&fps))
            || (cfg.port != 0 && cfg.port == cfg.rtsp_port)
        {
            return Err(DriverError::Invalid(
                "宇视端口不能相同（0 为自动），通道数须为 1–64，帧率须为 1–60，录像天数须为 0–30"
                    .into(),
            ));
        }
        cfg.username = username;
        Ok(cfg)
    }
}

#[async_trait]
impl ProtocolDriver for UniviewDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "uniview".into(),
            name: "宇视 Uniview".into(),
            description: "宇视 LAPI (LiteAPI V5.11) NVR/设备仿真：HTTP Digest 鉴权与 RSA 账号管理、预览/录像/回放、全部 6.4 事件订阅与上报。"
                .into(),
            config_schema: json!({
                "type": "object", "additionalProperties": false,
                "properties": {
                    "port": {"type":"integer", "title":"HTTP 端口", "minimum":0, "maximum":65535, "default":0},
                    "rtsp_port": {"type":"integer", "title":"RTSP 端口", "minimum":0, "maximum":65535, "default":0},
                    "channels": {"type":"integer", "minimum":1, "maximum":MAX_CHANNELS, "default":1},
                    "username": {"type":"string", "title":"登录用户名", "default":"admin", "maxLength":64},
                    "password": {"type":"string", "title":"登录密码", "default":"admin", "maxLength":128},
                    "media_file": {"type":"string"},
                    "fps": {"type":"integer", "minimum":1, "maximum":60},
                    "record_days": {"type":"integer", "minimum":0, "maximum":30, "default":7}
                }
            }),
            actions: vec![
                channel_status_action(MAX_CHANNELS),
                switch_media_action_descriptor(MAX_CHANNELS),
                ActionDescriptor {
                    id: TRIGGER_EVENT.into(),
                    description:
                        "向匹配的宇视 LAPI 订阅者上报一次 6.4 事件（告警、安全帽、越界、结构化、人脸、火点、热度图等全部事件类型）。".into(),
                    input_schema: json!({
                        "type":"object", "additionalProperties":false, "required":["event_type"],
                        "properties": {
                            "event_type":{"type":"string", "title":"宇视事件类型", "minLength":1, "maxLength":128,
                                "description":"事件 key、通知路径或 AlarmType，如 alarm / hat_detection / cross_line / people_count_area"},
                            "channel":{"type":"integer", "minimum":1, "maximum":MAX_CHANNELS, "default":1},
                            "fields":{"type":"object", "title":"事件字段（JSON 对象）"},
                            "image_base64":{"type":"string", "title":"抓拍图 Base64（可选）"}
                        }
                    }),
                },
            ],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        let cfg = Config::parse(value)?;
        self.media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        Ok(())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        self.start_with_channel_online(spec, None).await
    }

    async fn start_with_channel_online(
        &self,
        spec: DeviceSpec,
        channel_online: Option<&[bool]>,
    ) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let cfg = Config::parse(&spec.config)?;
        let event_state = events::Events::new()?;
        let clip = self
            .media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let profile = StreamProfile::new(clip, cfg.fps, None);
        let router = ChannelMediaRouter::new(self.media.clone(), cfg.channels, profile, None, &[])?;
        let listener =
            bind_tcp_v4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.port)).map_err(runtime)?;
        let port = listener.local_addr().map_err(runtime)?.port();
        let users = lapi::new_user_store(cfg.username.clone(), cfg.password.clone());
        let rtsp_users = Arc::clone(&users);
        let auth = RtspAuth {
            mode: RtspAuthMode::Digest,
            username: cfg.username.clone(),
            password: String::new(),
            password_lookup: Some(Arc::new(move |username| {
                rtsp_users
                    .lock()
                    .unwrap()
                    .get(username)
                    .map(|account| account.password.clone())
            })),
        };
        let rtsp = spawn_rtsp(
            Ipv4Addr::UNSPECIFIED,
            cfg.rtsp_port,
            cfg.channels,
            router,
            self.platform.clone(),
            self.traffic.clone(),
            RtspOptions {
                auth,
                initial_channel_online: channel_online.map(ToOwned::to_owned),
                uniview_paths: true,
                ..RtspOptions::default()
            },
        )
        .await?;
        let state = Arc::new(lapi::Lapi::new(
            spec.name,
            format!("VS-UNV-{}", spec.id),
            port,
            rtsp.port,
            Ipv4Addr::UNSPECIFIED,
            cfg.record_days,
            cfg.channels,
            rtsp.channel_status(),
            self.platform.clone(),
            event_state,
            users,
        )?);
        let http = state.clone();
        let worker = Worker::spawn(move |stop| lapi::serve(listener, http, stop));
        Ok(Box::new(UniviewInstance {
            worker,
            rtsp,
            state,
            username: cfg.username,
        }))
    }
}

struct UniviewInstance {
    worker: Worker,
    rtsp: RtspServer,
    state: Arc<lapi::Lapi>,
    username: String,
}

#[async_trait]
impl DeviceInstance for UniviewInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await || self.rtsp.finished().await;
        let channels = self.rtsp.channels;
        let host = self.state.host(None);
        let stream_urls: Vec<_> = (1..=channels)
            .map(|ch| self.state.live_url(&host, ch, 0))
            .collect();
        let sub_stream_urls: Vec<_> = (1..=channels)
            .map(|ch| self.state.live_url(&host, ch, 1))
            .collect();
        let streams = if stopped { vec![] } else { self.rtsp.streams() };
        let rtsp_connections = if stopped {
            vec![]
        } else {
            self.rtsp.connections()
        };
        let subscribers = if stopped {
            vec![]
        } else {
            self.state.event_state.active()
        };
        let mut connections: Vec<ConnectedPeer> = rtsp_connections.clone();
        for sub in &subscribers {
            connections.push(ConnectedPeer {
                ip: sub.target.ip().to_string(),
                remote_addr: sub.target.to_string(),
                protocol: "LAPI Event".into(),
                role: "事件订阅".into(),
                active: true,
                connected_at_ms: 0,
                last_seen_ms: 0,
                detail: Some(format!("ID {} · Type {}", sub.id, sub.mask)),
            });
        }
        let profile = self.rtsp.router.default_main();
        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "api_url": format!("http://{host}:{}", self.state.port),
                "port": self.state.port, "rtsp_port": self.rtsp.port,
                "serial_number": self.state.serial,
                "url": stream_urls[0], "stream_urls": stream_urls, "sub_stream_urls": sub_stream_urls,
                "channels": channels, "channel_online": self.rtsp.channel_status().snapshot(),
                "media_file": profile.clip.id, "codec": profile.codec_label(),
                "fps": profile.fps, "record_days": self.state.record_days,
                "username": self.username,
                "event_subscriptions": subscribers.len(),
                "events_sent": self.state.events_sent.load(Ordering::Relaxed),
                "recent_events": if stopped { vec![] } else { self.state.recent_events() },
                "streaming": !streams.is_empty(), "active_streams": streams.len(), "streams": streams,
                "connection_count": connections.len(), "connections": connections
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        match action {
            TOGGLE_CHANNEL_STATUS => self.rtsp.toggle_channel_status(&params),
            "switch_media" => apply_switch_media_action(&self.rtsp.router, &params),
            TRIGGER_EVENT => {
                let built = self.state.trigger_event(&params)?;
                let channel = params.get("channel").and_then(Value::as_u64).unwrap_or(1) as u16;
                self.state.send_built(&built, channel).await
            }
            _ => Err(DriverError::Unsupported(action.into())),
        }
    }

    async fn stop(&self) -> Result<(), DriverError> {
        let (http, rtsp) = tokio::join!(self.worker.stop(), self.rtsp.stop());
        http.and(rtsp)
    }

    async fn stop_stream(&self, call_id: &str) -> Result<bool, DriverError> {
        Ok(self.rtsp.stop_stream(call_id))
    }

    fn resolved_config_patch(&self) -> Option<Value> {
        Some(json!({"port": self.state.port, "rtsp_port": self.rtsp.port}))
    }
}
