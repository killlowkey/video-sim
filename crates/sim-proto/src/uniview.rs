//! Uniview LAPI simulator. Device HTTP and RTSP listeners share the channel state.
mod events;
mod lapi;
#[cfg(test)]
mod tests;

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use serde::Deserialize;
use serde_json::{Value, json};
use sim_media::{MediaLibrary, StreamProfile};
use sim_sdk::{
    ActionDescriptor, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError, PlatformSettings,
    ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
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

pub(crate) struct UniviewDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    bind_ip: Ipv4Addr,
    port: u16,
    rtsp_port: u16,
    channels: u16,
    media_file: Option<String>,
    fps: Option<u32>,
    record_days: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind_ip: Ipv4Addr::LOCALHOST,
            port: 0,
            rtsp_port: 0,
            channels: 1,
            media_file: None,
            fps: None,
            record_days: 7,
        }
    }
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg: Self = config(value)?;
        if !(1..=MAX_CHANNELS).contains(&cfg.channels)
            || cfg.record_days > 30
            || cfg.fps.is_some_and(|fps| !(1..=60).contains(&fps))
            || (cfg.port != 0 && cfg.port == cfg.rtsp_port)
            || cfg.bind_ip.is_multicast()
            || cfg.bind_ip.is_broadcast()
        {
            return Err(DriverError::Invalid("宇视端口不能相同（0 为自动），通道数须为 1–64，帧率须为 1–60，录像天数须为 0–30，绑定地址须为本地 IPv4".into()));
        }
        Ok(cfg)
    }
}

#[async_trait]
impl ProtocolDriver for UniviewDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "uniview".into(),
            name: "宇视 Uniview".into(),
            description: "宇视 LAPI NVR 仿真，支持预览、录像查询、RTSP 回放及自定义事件订阅上报。"
                .into(),
            config_schema: json!({
                "type": "object", "additionalProperties": false,
                "properties": {
                    "bind_ip": {"type":"string", "title":"设备绑定 IPv4", "default":"127.0.0.1"},
                    "port": {"type":"integer", "minimum":0, "maximum":65535, "default":0},
                    "rtsp_port": {"type":"integer", "minimum":0, "maximum":65535, "default":0},
                    "channels": {"type":"integer", "minimum":1, "maximum":MAX_CHANNELS, "default":1},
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
                        "向匹配的宇视 LAPI 订阅者上报一次事件；附加字段可填任意 JSON 对象。".into(),
                    input_schema: json!({
                        "type":"object", "additionalProperties":false, "required":["event_type"],
                        "properties": {
                            "event_type":{"type":"string", "title":"宇视事件类型", "minLength":1, "maxLength":128},
                            "channel":{"type":"integer", "minimum":1, "maximum":MAX_CHANNELS, "default":1},
                            "notification":{"type":"string", "title":"通知路径后缀", "default":"Alarm"},
                            "category_bit":{"type":"integer", "title":"订阅类型位", "minimum":0, "maximum":31, "default":1},
                            "payload_json":{"type":"string", "title":"附加字段（JSON 对象）", "default":"{}"}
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
        let auth = credentials()?;
        let event_state = events::Events::new()?;
        let clip = self
            .media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let profile = StreamProfile::new(clip, cfg.fps, None);
        let router = ChannelMediaRouter::new(self.media.clone(), cfg.channels, profile, None, &[])?;
        let listener = bind_tcp_v4(SocketAddrV4::new(cfg.bind_ip, cfg.port)).map_err(runtime)?;
        let port = listener.local_addr().map_err(runtime)?.port();
        let rtsp = spawn_rtsp(
            cfg.bind_ip,
            cfg.rtsp_port,
            cfg.channels,
            router,
            self.platform.clone(),
            self.traffic.clone(),
            RtspOptions {
                auth: auth.clone(),
                initial_channel_online: channel_online.map(ToOwned::to_owned),
                uniview_paths: true,
                ..RtspOptions::default()
            },
        )
        .await?;
        let state = Arc::new(lapi::Lapi {
            name: spec.name,
            serial: format!("VS-UNV-{}", spec.id),
            port,
            rtsp_port: rtsp.port,
            bind_ip: cfg.bind_ip,
            record_days: cfg.record_days,
            channels: cfg.channels,
            online: rtsp.channel_status(),
            platform: self.platform.clone(),
            auth,
            nonce_key: uuid::Uuid::new_v4(),
            event_state,
            events_sent: AtomicU64::new(0),
        });
        let http = state.clone();
        let worker = Worker::spawn(move |stop| lapi::serve(listener, http, stop));
        Ok(Box::new(UniviewInstance {
            worker,
            rtsp,
            state,
        }))
    }
}

fn credentials() -> Result<RtspAuth, DriverError> {
    let username = std::env::var("VIDEOSIM_UNIVIEW_USERNAME").unwrap_or_else(|_| "admin".into());
    let password =
        std::env::var("VIDEOSIM_UNIVIEW_PASSWORD").unwrap_or_else(|_| "videosim-uniview".into());
    if username.is_empty()
        || username.len() > 64
        || !username
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        || password.is_empty()
        || password.len() > 256
        || password.chars().any(char::is_control)
    {
        return Err(DriverError::Invalid("宇视仿真凭据环境变量无效".into()));
    }
    Ok(RtspAuth {
        mode: RtspAuthMode::Digest,
        username,
        password,
    })
}

struct UniviewInstance {
    worker: Worker,
    rtsp: RtspServer,
    state: Arc<lapi::Lapi>,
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
        let connections = if stopped {
            vec![]
        } else {
            self.rtsp.connections()
        };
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
                "event_subscriptions": if stopped { 0 } else { self.state.event_state.count() },
                "events_sent": self.state.events_sent.load(Ordering::Relaxed),
                "streaming": !streams.is_empty(), "active_streams": streams.len(), "streams": streams,
                "connection_count": connections.len(), "connections": connections
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        match action {
            TOGGLE_CHANNEL_STATUS => self.rtsp.toggle_channel_status(&params),
            "switch_media" => apply_switch_media_action(&self.rtsp.router, &params),
            TRIGGER_EVENT => self.state.trigger_event(params).await,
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
