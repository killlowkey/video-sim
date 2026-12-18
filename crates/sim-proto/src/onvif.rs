//! ONVIF Profile S camera simulator: SOAP Device/Media/PTZ services + embedded RTSP live streams.

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};
use sim_media::{BUILTIN_ID, MediaLibrary, NetFaultProfile, StreamProfile};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::channel_media::{
    ChannelMediaOverride, ChannelMediaRouter, SET_FAULT_PROFILE, SWITCH_MEDIA, apply_fault_action,
    apply_switch_media_action, audio_mode_schema, fault_action_descriptor, parse_audio_mode,
    resolve_fault_profile, switch_media_action_descriptor, validate_channel_overrides,
};
use crate::rtsp::{
    RtspOptions, RtspServer, TOGGLE_CHANNEL_STATUS, channel_status_action, spawn_rtsp,
};
use crate::{Worker, bind_tcp_v4, config, now_unix_ms, runtime};

const MAX_HTTP_HEADER: usize = 16 * 1024;
const MAX_HTTP_BODY: usize = 256 * 1024;
const MAX_CLIENTS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CHANNELS: u16 = 16;

pub(crate) struct OnvifDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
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

fn default_manufacturer() -> String {
    "VideoSim".into()
}

fn default_model() -> String {
    "IPC-ONVIF-S".into()
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    port: u16,
    #[serde(default)]
    rtsp_port: u16,
    #[serde(default = "default_username")]
    username: String,
    #[serde(default = "default_password")]
    password: String,
    #[serde(default = "default_channels")]
    channels: u16,
    #[serde(default = "default_manufacturer")]
    manufacturer: String,
    #[serde(default = "default_model")]
    model: String,
    #[serde(default = "default_true")]
    ptz_enabled: bool,
    #[serde(default)]
    media_file: Option<String>,
    #[serde(default)]
    fps: Option<u32>,
    #[serde(default)]
    bitrate_kbps: Option<u32>,
    #[serde(default)]
    audio_mode: Option<String>,
    #[serde(default)]
    sub_media_file: Option<String>,
    #[serde(default)]
    sub_fps: Option<u32>,
    #[serde(default)]
    sub_bitrate_kbps: Option<u32>,
    #[serde(default)]
    channel_media: Vec<ChannelMediaOverride>,
    #[serde(default)]
    fault: Option<NetFaultProfile>,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg = config::<Self>(value)?;
        if !(1..=MAX_CHANNELS).contains(&cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "ONVIF 通道数量须在 1–{MAX_CHANNELS} 之间"
            )));
        }
        if cfg.username.len() > 64 || cfg.password.len() > 128 {
            return Err(DriverError::Invalid("用户名或密码长度超限".into()));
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
        if let Some(fps) = cfg.sub_fps
            && !(1..=60).contains(&fps)
        {
            return Err(DriverError::Invalid("子码流帧率须在 1–60 之间".into()));
        }
        if let Some(bitrate) = cfg.sub_bitrate_kbps
            && bitrate > 16384
        {
            return Err(DriverError::Invalid("子码流码率不能超过 16384".into()));
        }
        parse_audio_mode(cfg.audio_mode.as_deref())?;
        validate_channel_overrides(&cfg.channel_media, cfg.channels)?;
        if let Some(ref f) = cfg.fault {
            f.validate().map_err(DriverError::Invalid)?;
        }
        Ok(cfg)
    }
}

#[derive(Clone)]
struct PtzState {
    pan: f64,
    tilt: f64,
    zoom: f64,
    presets: BTreeMap<String, (f64, f64, f64)>,
}

impl Default for PtzState {
    fn default() -> Self {
        let mut presets = BTreeMap::new();
        presets.insert("Preset_1".into(), (0.0, 0.0, 0.0));
        presets.insert("Preset_2".into(), (0.5, 0.2, 0.5));
        Self {
            pan: 0.0,
            tilt: 0.0,
            zoom: 0.0,
            presets,
        }
    }
}

const SOAP_PEER_TTL_MS: u64 = 10 * 60 * 1000;
const SOAP_PEER_ACTIVE_MS: u64 = 60 * 1000;

struct SoapPeer {
    remote_addr: String,
    first_seen_ms: u64,
    last_seen_ms: u64,
    requests: u64,
    last_action: String,
}

struct OnvifContext {
    device_id: String,
    name: String,
    cfg: Config,
    http_port: u16,
    rtsp_port: u16,
    platform: Arc<RwLock<PlatformSettings>>,
    router: ChannelMediaRouter,
    ptz: Mutex<PtzState>,
    soap_peers: Mutex<BTreeMap<String, SoapPeer>>,
}

impl OnvifContext {
    fn display_host(&self) -> String {
        self.platform.read().unwrap().display_host().to_owned()
    }

    fn record_soap_peer(&self, peer_addr: SocketAddr, action: &str) {
        let now = now_unix_ms();
        let ip = peer_addr.ip().to_string();
        let mut map = self.soap_peers.lock().unwrap();
        map.retain(|_, p| now.saturating_sub(p.last_seen_ms) <= SOAP_PEER_TTL_MS);
        let entry = map.entry(ip).or_insert_with(|| SoapPeer {
            remote_addr: peer_addr.to_string(),
            first_seen_ms: now,
            last_seen_ms: now,
            requests: 0,
            last_action: String::new(),
        });
        entry.remote_addr = peer_addr.to_string();
        entry.last_seen_ms = now;
        entry.requests = entry.requests.saturating_add(1);
        entry.last_action = action.to_owned();
    }

    fn soap_connections(&self) -> Vec<ConnectedPeer> {
        let now = now_unix_ms();
        let mut map = self.soap_peers.lock().unwrap();
        map.retain(|_, p| now.saturating_sub(p.last_seen_ms) <= SOAP_PEER_TTL_MS);
        map.iter()
            .map(|(ip, peer)| {
                let active = now.saturating_sub(peer.last_seen_ms) <= SOAP_PEER_ACTIVE_MS;
                ConnectedPeer {
                    ip: ip.clone(),
                    remote_addr: peer.remote_addr.clone(),
                    protocol: "ONVIF SOAP".into(),
                    role: if active {
                        "控制接入"
                    } else {
                        "近期访问"
                    }
                    .into(),
                    active,
                    connected_at_ms: peer.first_seen_ms,
                    last_seen_ms: peer.last_seen_ms,
                    detail: Some(format!("{} · {} 次请求", peer.last_action, peer.requests)),
                }
            })
            .collect()
    }
}

struct OnvifInstance {
    worker: Worker,
    rtsp: RtspServer,
    ctx: Arc<OnvifContext>,
}

#[async_trait]
impl ProtocolDriver for OnvifDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "onvif".into(),
            name: "ONVIF".into(),
            description:
                "ONVIF Profile S 模拟摄像机，内置 SOAP Device/Media/PTZ 服务与 RTSP 推流。".into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "rtsp_port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "username": { "type": "string", "default": "admin", "maxLength": 64 },
                    "password": { "type": "string", "default": "admin123", "maxLength": 128 },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "manufacturer": { "type": "string", "default": "VideoSim", "maxLength": 64 },
                    "model": { "type": "string", "default": "IPC-ONVIF-S", "maxLength": 64 },
                    "ptz_enabled": { "type": "boolean", "default": true },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "audio_mode": audio_mode_schema(),
                    "sub_media_file": { "type": "string" },
                    "sub_fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "sub_bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 }
                }
            }),
            actions: vec![
                ActionDescriptor {
                    id: "ptz_move".into(),
                    description: "移动模拟云台到指定位置（范围 -1.0 到 1.0）。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "pan": { "type": "number", "minimum": -1.0, "maximum": 1.0, "default": 0 },
                            "tilt": { "type": "number", "minimum": -1.0, "maximum": 1.0, "default": 0 },
                            "zoom": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 0 }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "ptz_reset".into(),
                    description: "将云台归位到原点 (0, 0, 0)。".into(),
                    input_schema: json!({ "type": "object", "additionalProperties": false }),
                },
                ActionDescriptor {
                    id: "goto_preset".into(),
                    description: "转到指定预置位（例如 Preset_1）。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["preset"],
                        "properties": {
                            "preset": { "type": "string", "default": "Preset_1" }
                        }
                    }),
                },
                channel_status_action(MAX_CHANNELS),
                fault_action_descriptor(),
                switch_media_action_descriptor(MAX_CHANNELS),
            ],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        Config::parse(value).map(|_| ())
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
        let audio_mode = parse_audio_mode(cfg.audio_mode.as_deref())?;
        let clip = self
            .media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let main_profile = StreamProfile::with_audio(clip, cfg.fps, cfg.bitrate_kbps, audio_mode);
        let sub_profile = if cfg.sub_media_file.is_some()
            || cfg.sub_fps.is_some()
            || cfg.sub_bitrate_kbps.is_some()
        {
            let sub_clip = match cfg.sub_media_file.as_deref() {
                Some(f) => self.media.resolve(Some(f)).map_err(DriverError::Invalid)?,
                None => Arc::clone(&main_profile.clip),
            };
            Some(StreamProfile::with_audio(
                sub_clip,
                cfg.sub_fps.or(Some(main_profile.fps.min(15))),
                cfg.sub_bitrate_kbps,
                audio_mode,
            ))
        } else {
            None
        };
        let router = ChannelMediaRouter::new(
            Arc::clone(&self.media),
            cfg.channels,
            main_profile,
            sub_profile,
            &cfg.channel_media,
        )?;
        let listener =
            bind_tcp_v4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.port)).map_err(runtime)?;
        let http_port = listener.local_addr().map_err(runtime)?.port();
        let options = RtspOptions {
            fault: resolve_fault_profile(cfg.fault.clone())?,
            initial_channel_online: channel_online.map(ToOwned::to_owned),
            ..RtspOptions::default()
        };
        let rtsp = spawn_rtsp(
            Ipv4Addr::UNSPECIFIED,
            cfg.rtsp_port,
            cfg.channels,
            router.clone(),
            Arc::clone(&self.platform),
            Arc::clone(&self.traffic),
            options,
        )
        .await?;
        let ctx = Arc::new(OnvifContext {
            device_id: spec.id,
            name: spec.name,
            cfg,
            http_port,
            rtsp_port: rtsp.port,
            platform: Arc::clone(&self.platform),
            router,
            ptz: Mutex::new(PtzState::default()),
            soap_peers: Mutex::new(BTreeMap::new()),
        });
        let serve_ctx = Arc::clone(&ctx);
        let worker = Worker::spawn(move |stop| serve_soap(listener, serve_ctx, stop));
        Ok(Box::new(OnvifInstance { worker, rtsp, ctx }))
    }
}

#[async_trait]
impl DeviceInstance for OnvifInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await || self.rtsp.finished().await;
        let ptz = self.ctx.ptz.lock().unwrap().clone();
        let host = self.ctx.display_host();
        let rtsp_url = self.rtsp.url();
        let stream_urls: Vec<String> = if self.ctx.cfg.channels <= 1 {
            vec![rtsp_url.clone()]
        } else {
            (1..=self.ctx.cfg.channels)
                .map(|ch| format!("rtsp://{host}:{}/live/ch{ch}", self.ctx.rtsp_port))
                .collect()
        };
        let mut connections = if stopped {
            Vec::new()
        } else {
            let mut list = self.rtsp.connections();
            list.extend(self.ctx.soap_connections());
            list
        };
        connections.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then(b.last_seen_ms.cmp(&a.last_seen_ms))
        });
        let streams = if stopped {
            Vec::new()
        } else {
            self.rtsp.streams()
        };
        let main = self.ctx.router.default_main();
        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "xaddr": format!("http://{host}:{}/onvif/device_service", self.ctx.http_port),
                "port": self.ctx.http_port,
                "rtsp_port": self.ctx.rtsp_port,
                "rtsp_url": rtsp_url,
                "stream_urls": stream_urls,
                "sub_stream_urls": self.rtsp.sub_stream_urls(),
                "channel_online": self.rtsp.channel_status().snapshot(),
                "username": self.ctx.cfg.username,
                "channels": self.ctx.cfg.channels,
                "manufacturer": self.ctx.cfg.manufacturer,
                "model": self.ctx.cfg.model,
                "ptz": format!("P {:.2} / T {:.2} / Z {:.2}", ptz.pan, ptz.tilt, ptz.zoom),
                "codec": main.codec_label(),
                "has_audio": main.effective_audio().is_some(),
                "media_file": main.clip.id,
                "fps": main.fps,
                "bitrate_kbps": main.effective_bitrate_kbps(),
                "fault_active": self.rtsp.fault.is_active(),
                "fault": self.rtsp.fault.get(),
                "streaming": !stopped && !streams.is_empty(),
                "active_streams": streams.len(),
                "streams": streams,
                "connection_count": connections.len(),
                "connections": connections
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        match action {
            "ptz_move" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct MoveInput {
                    #[serde(default)]
                    pan: Option<f64>,
                    #[serde(default)]
                    tilt: Option<f64>,
                    #[serde(default)]
                    zoom: Option<f64>,
                }
                let input = config::<MoveInput>(&params)?;
                let mut ptz = self.ctx.ptz.lock().unwrap();
                if let Some(p) = input.pan {
                    ptz.pan = p.clamp(-1.0, 1.0);
                }
                if let Some(t) = input.tilt {
                    ptz.tilt = t.clamp(-1.0, 1.0);
                }
                if let Some(z) = input.zoom {
                    ptz.zoom = z.clamp(0.0, 1.0);
                }
                Ok(json!({ "pan": ptz.pan, "tilt": ptz.tilt, "zoom": ptz.zoom }))
            }
            "ptz_reset" => {
                let mut ptz = self.ctx.ptz.lock().unwrap();
                ptz.pan = 0.0;
                ptz.tilt = 0.0;
                ptz.zoom = 0.0;
                Ok(json!({ "pan": 0.0, "tilt": 0.0, "zoom": 0.0 }))
            }
            "goto_preset" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct PresetInput {
                    preset: String,
                }
                let input = config::<PresetInput>(&params)?;
                let mut ptz = self.ctx.ptz.lock().unwrap();
                let &(pan, tilt, zoom) = ptz.presets.get(&input.preset).ok_or_else(|| {
                    DriverError::Invalid(format!("预置位 {} 不存在", input.preset))
                })?;
                ptz.pan = pan;
                ptz.tilt = tilt;
                ptz.zoom = zoom;
                Ok(json!({ "preset": input.preset, "pan": pan, "tilt": tilt, "zoom": zoom }))
            }
            TOGGLE_CHANNEL_STATUS => self.rtsp.toggle_channel_status(&params),
            SET_FAULT_PROFILE => apply_fault_action(&self.rtsp.fault, &params),
            SWITCH_MEDIA => apply_switch_media_action(&self.rtsp.router, &params),
            _ => Err(DriverError::Unsupported(action.into())),
        }
    }

    async fn stop(&self) -> Result<(), DriverError> {
        let r1 = self.worker.stop().await;
        let r2 = self.rtsp.stop().await;
        r1.and(r2)
    }

    async fn stop_stream(&self, call_id: &str) -> Result<bool, DriverError> {
        Ok(self.rtsp.stop_stream(call_id))
    }

    fn resolved_config_patch(&self) -> Option<Value> {
        Some(json!({
            "port": self.ctx.http_port,
            "rtsp_port": self.ctx.rtsp_port
        }))
    }
}

async fn serve_soap(
    listener: TcpListener,
    ctx: Arc<OnvifContext>,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept() => {
                let (stream, peer_addr) = accepted.map_err(runtime)?;
                if clients.len() < MAX_CLIENTS {
                    let c = Arc::clone(&ctx);
                    clients.spawn(async move { let _ = handle_http(stream, peer_addr, c).await; });
                }
            }
        }
    }
    clients.shutdown().await;
    Ok(())
}

async fn handle_http(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    ctx: Arc<OnvifContext>,
) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(&mut stream);
    let mut header_bytes = Vec::new();
    let read_res = timeout(IO_TIMEOUT, async {
        loop {
            let offset = header_bytes.len();
            if header_bytes.len() > MAX_HTTP_HEADER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "header too large",
                ));
            }
            if reader.read_until(b'\n', &mut header_bytes).await? == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            if header_bytes[offset..] == *b"\r\n" || header_bytes[offset..] == *b"\n" {
                break;
            }
        }
        Ok::<_, io::Error>(())
    })
    .await;
    if read_res.is_err() || read_res.unwrap().is_err() {
        return Ok(());
    }

    let header_str = String::from_utf8_lossy(&header_bytes);
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let method = request_line.split_whitespace().next().unwrap_or("GET");
    let mut host = format!("{}:{}", ctx.display_host(), ctx.http_port);
    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("host") && !v.trim().is_empty() {
                host = v.trim().to_owned();
            } else if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if content_len > MAX_HTTP_BODY {
        return write_http(&mut stream, "413 Payload Too Large", "text/plain", "").await;
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0
        && timeout(IO_TIMEOUT, reader.read_exact(&mut body))
            .await
            .is_err()
    {
        return Ok(());
    }

    if method.eq_ignore_ascii_case("GET") {
        ctx.record_soap_peer(peer_addr, "GET");
        let info = format!(
            "ONVIF Profile S Device ({} {})\nXAddr: http://{host}/onvif/device_service\n",
            ctx.cfg.manufacturer, ctx.cfg.model
        );
        return write_http(&mut stream, "200 OK", "text/plain; charset=utf-8", &info).await;
    }

    let body_text = String::from_utf8_lossy(&body);
    let (status, soap, action) = dispatch_soap(&ctx, &host, &body_text);
    if let Some(ref act) = action {
        ctx.record_soap_peer(peer_addr, act);
    }
    write_http(
        &mut stream,
        status,
        "application/soap+xml; charset=utf-8",
        &soap,
    )
    .await
}

async fn write_http(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    timeout(IO_TIMEOUT, stream.write_all(response.as_bytes())).await??;
    Ok(())
}

fn host_ip_only(host: &str) -> &str {
    host.split(':').next().unwrap_or("127.0.0.1")
}

fn dispatch_soap(
    ctx: &OnvifContext,
    host: &str,
    xml: &str,
) -> (&'static str, String, Option<String>) {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return ("400 Bad Request", soap_fault("Sender", "Invalid XML"), None);
    };

    let body_node = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "Body");
    let Some(action_node) = body_node.and_then(|b| b.children().find(|n| n.is_element())) else {
        return (
            "400 Bad Request",
            soap_fault("Sender", "Missing SOAP Body"),
            None,
        );
    };
    let action = action_node.tag_name().name();
    let action_owned = action.to_owned();

    if action != "GetSystemDateAndTime" && !verify_wsse(ctx, &doc) {
        return (
            "401 Unauthorized",
            soap_fault("Sender", "NotAuthorized: invalid UsernameToken"),
            Some(action_owned),
        );
    }

    let host_ip = host_ip_only(host);
    let base_http = format!("http://{host}/onvif");
    let body = match action {
        "GetSystemDateAndTime" => build_system_datetime(),
        "GetCapabilities" => build_capabilities(&base_http, ctx.cfg.ptz_enabled),
        "GetServices" => build_services(&base_http, ctx.cfg.ptz_enabled),
        "GetDeviceInformation" => format!(
            "<tds:GetDeviceInformationResponse><tds:Manufacturer>{}</tds:Manufacturer><tds:Model>{}</tds:Model><tds:FirmwareVersion>1.0.0</tds:FirmwareVersion><tds:SerialNumber>{}</tds:SerialNumber><tds:HardwareId>VS-HW-01</tds:HardwareId></tds:GetDeviceInformationResponse>",
            xml_escape(&ctx.cfg.manufacturer),
            xml_escape(&ctx.cfg.model),
            xml_escape(&ctx.device_id)
        ),
        "GetHostname" => format!(
            "<tds:GetHostnameResponse><tds:HostnameInformation><tt:FromDHCP>false</tt:FromDHCP><tt:Name>{}</tt:Name></tds:HostnameInformation></tds:GetHostnameResponse>",
            xml_escape(&ctx.name)
        ),
        "GetScopes" => format!(
            "<tds:GetScopesResponse><tds:Scopes><tt:ScopeDef>Fixed</tt:ScopeDef><tt:ScopeItem>onvif://www.onvif.org/type/Network_Video_Transmitter</tt:ScopeItem></tds:Scopes><tds:Scopes><tt:ScopeDef>Fixed</tt:ScopeDef><tt:ScopeItem>onvif://www.onvif.org/Profile/Streaming</tt:ScopeItem></tds:Scopes><tds:Scopes><tt:ScopeDef>Fixed</tt:ScopeDef><tt:ScopeItem>onvif://www.onvif.org/name/{}</tt:ScopeItem></tds:Scopes></tds:GetScopesResponse>",
            xml_escape(&ctx.name)
        ),
        "GetNetworkInterfaces" => format!(
            "<tds:GetNetworkInterfacesResponse><tds:NetworkInterfaces token=\"eth0\"><tt:Enabled>true</tt:Enabled><tt:IPv4><tt:Enabled>true</tt:Enabled><tt:Config><tt:Manual><tt:Address>{host_ip}</tt:Address><tt:PrefixLength>24</tt:PrefixLength></tt:Manual><tt:DHCP>false</tt:DHCP></tt:Config></tt:IPv4></tds:NetworkInterfaces></tds:GetNetworkInterfacesResponse>"
        ),
        "GetVideoSources" => build_video_sources(ctx.cfg.channels, ctx.router.default_main().fps),
        "GetProfiles" => build_profiles(ctx),
        "GetVideoEncoderConfigurations" => build_encoder_configs(ctx),
        "GetStreamUri" => {
            let token = find_text(action_node, "ProfileToken").unwrap_or("Profile_1");
            let is_sub = token.ends_with("_Sub");
            let base_token = token.strip_suffix("_Sub").unwrap_or(token);
            let ch_idx = base_token
                .strip_prefix("Profile_")
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|&n| n >= 1 && n <= ctx.cfg.channels)
                .unwrap_or(1);
            let uri = if ctx.cfg.channels == 1 {
                if is_sub {
                    format!("rtsp://{host_ip}:{}/live/sub", ctx.rtsp_port)
                } else {
                    format!("rtsp://{host_ip}:{}/live", ctx.rtsp_port)
                }
            } else if is_sub {
                format!("rtsp://{host_ip}:{}/live/ch{ch_idx}/sub", ctx.rtsp_port)
            } else {
                format!("rtsp://{host_ip}:{}/live/ch{ch_idx}", ctx.rtsp_port)
            };
            format!(
                "<trt:GetStreamUriResponse><trt:MediaUri><tt:Uri>{uri}</tt:Uri><tt:InvalidAfterConnect>false</tt:InvalidAfterConnect><tt:InvalidAfterReboot>false</tt:InvalidAfterReboot><tt:Timeout>PT60S</tt:Timeout></trt:MediaUri></trt:GetStreamUriResponse>"
            )
        }
        "GetSnapshotUri" => format!(
            "<trt:GetSnapshotUriResponse><trt:MediaUri><tt:Uri>http://{host}/snapshot</tt:Uri><tt:InvalidAfterConnect>false</tt:InvalidAfterConnect><tt:InvalidAfterReboot>false</tt:InvalidAfterReboot><tt:Timeout>PT60S</tt:Timeout></trt:MediaUri></trt:GetSnapshotUriResponse>"
        ),
        "ContinuousMove" | "AbsoluteMove" | "RelativeMove" => {
            apply_soap_ptz(ctx, action, action_node);
            format!("<tptz:{action}Response/>")
        }
        "Stop" => "<tptz:StopResponse/>".into(),
        "GetStatus" => {
            let ptz = ctx.ptz.lock().unwrap().clone();
            format!(
                "<tptz:GetStatusResponse><tptz:PTZStatus><tt:Position><tt:PanTilt x=\"{:.3}\" y=\"{:.3}\"/><tt:Zoom x=\"{:.3}\"/></tt:Position><tt:MoveStatus><tt:PanTilt>IDLE</tt:PanTilt><tt:Zoom>IDLE</tt:Zoom></tt:MoveStatus></tptz:PTZStatus></tptz:GetStatusResponse>",
                ptz.pan, ptz.tilt, ptz.zoom
            )
        }
        "GetPresets" => {
            let ptz = ctx.ptz.lock().unwrap().clone();
            let mut items = String::new();
            for (token, (p, t, z)) in &ptz.presets {
                items.push_str(&format!(
                    "<tptz:Preset token=\"{token}\"><tt:Name>{token}</tt:Name><tt:PTZPosition><tt:PanTilt x=\"{p:.3}\" y=\"{t:.3}\"/><tt:Zoom x=\"{z:.3}\"/></tt:PTZPosition></tptz:Preset>"
                ));
            }
            format!("<tptz:GetPresetsResponse>{items}</tptz:GetPresetsResponse>")
        }
        "SetPreset" => {
            let mut ptz = ctx.ptz.lock().unwrap();
            let token = find_text(action_node, "PresetToken")
                .or_else(|| find_text(action_node, "PresetName"))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Preset_{}", ptz.presets.len() + 1));
            let pos = (ptz.pan, ptz.tilt, ptz.zoom);
            ptz.presets.insert(token.clone(), pos);
            format!(
                "<tptz:SetPresetResponse><tptz:PresetToken>{}</tptz:PresetToken></tptz:SetPresetResponse>",
                xml_escape(&token)
            )
        }
        "GotoPreset" => {
            if let Some(token) = find_text(action_node, "PresetToken") {
                let mut ptz = ctx.ptz.lock().unwrap();
                if let Some(&(p, t, z)) = ptz.presets.get(token) {
                    ptz.pan = p;
                    ptz.tilt = t;
                    ptz.zoom = z;
                }
            }
            "<tptz:GotoPresetResponse/>".into()
        }
        _ => {
            return (
                "500 Internal Server Error",
                soap_fault("Receiver", &format!("Action {action} not supported")),
                Some(action_owned),
            );
        }
    };

    ("200 OK", soap_envelope(&body), Some(action_owned))
}

fn apply_soap_ptz(ctx: &OnvifContext, action: &str, node: roxmltree::Node<'_, '_>) {
    let mut ptz = ctx.ptz.lock().unwrap();
    if let Some(pt) = node
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "PanTilt")
    {
        let x = pt
            .attribute("x")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        let y = pt
            .attribute("y")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        if action == "AbsoluteMove" {
            ptz.pan = x.clamp(-1.0, 1.0);
            ptz.tilt = y.clamp(-1.0, 1.0);
        } else {
            ptz.pan = (ptz.pan + x * 0.25).clamp(-1.0, 1.0);
            ptz.tilt = (ptz.tilt + y * 0.25).clamp(-1.0, 1.0);
        }
    }
    if let Some(z) = node
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "Zoom")
        .and_then(|n| n.attribute("x"))
        .and_then(|v| v.parse::<f64>().ok())
    {
        if action == "AbsoluteMove" {
            ptz.zoom = z.clamp(0.0, 1.0);
        } else {
            ptz.zoom = (ptz.zoom + z * 0.25).clamp(0.0, 1.0);
        }
    }
}

fn verify_wsse(ctx: &OnvifContext, doc: &roxmltree::Document<'_>) -> bool {
    if ctx.cfg.username.is_empty() && ctx.cfg.password.is_empty() {
        return true;
    }
    let Some(token) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "UsernameToken")
    else {
        // Allow clients that probe capabilities before sending WSSE, unless explicit auth fails.
        return true;
    };
    let user = find_text(token, "Username").unwrap_or_default();
    if user != ctx.cfg.username {
        return false;
    }
    let Some(pass_node) = token
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "Password")
    else {
        return false;
    };
    let pass_text = pass_node.text().unwrap_or_default().trim();
    let pass_type = pass_node.attribute("Type").unwrap_or_default();
    if pass_type.ends_with("PasswordDigest") {
        let nonce_b64 = find_text(token, "Nonce").unwrap_or_default();
        let created = find_text(token, "Created").unwrap_or_default();
        let Some(nonce_bytes) = decode_b64(nonce_b64) else {
            return false;
        };
        let mut preimage =
            Vec::with_capacity(nonce_bytes.len() + created.len() + ctx.cfg.password.len());
        preimage.extend_from_slice(&nonce_bytes);
        preimage.extend_from_slice(created.as_bytes());
        preimage.extend_from_slice(ctx.cfg.password.as_bytes());
        let expected = encode_b64(&sha1(&preimage));
        pass_text == expected
    } else {
        pass_text == ctx.cfg.password
    }
}

fn find_text<'a>(node: roxmltree::Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    node.descendants()
        .find(|n| n.is_element() && n.tag_name().name() == tag)
        .and_then(|n| n.text())
        .map(str::trim)
}

fn soap_envelope(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" \
xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\" \
xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\" \
xmlns:tt=\"http://www.onvif.org/ver10/schema\">\
<s:Body>{body}</s:Body></s:Envelope>"
    )
}

fn soap_fault(code: &str, reason: &str) -> String {
    soap_envelope(&format!(
        "<s:Fault><s:Code><s:Value>s:{code}</s:Value></s:Code><s:Reason><s:Text xml:lang=\"en\">{}</s:Text></s:Reason></s:Fault>",
        xml_escape(reason)
    ))
}

fn build_system_datetime() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (year, month, day, hour, minute, second) = unix_to_utc(secs);
    format!(
        "<tds:GetSystemDateAndTimeResponse><tds:SystemDateAndTime>\
<tt:DateTimeType>NTP</tt:DateTimeType><tt:DaylightSavings>false</tt:DaylightSavings>\
<tt:TimeZone><tt:TZ>UTC0</tt:TZ></tt:TimeZone>\
<tt:UTCDateTime><tt:Time><tt:Hour>{hour}</tt:Hour><tt:Minute>{minute}</tt:Minute><tt:Second>{second}</tt:Second></tt:Time>\
<tt:Date><tt:Year>{year}</tt:Year><tt:Month>{month}</tt:Month><tt:Day>{day}</tt:Day></tt:Date></tt:UTCDateTime>\
</tds:SystemDateAndTime></tds:GetSystemDateAndTimeResponse>"
    )
}

fn build_capabilities(base_http: &str, ptz: bool) -> String {
    let ptz_xml = if ptz {
        format!("<tt:PTZ><tt:XAddr>{base_http}/ptz_service</tt:XAddr></tt:PTZ>")
    } else {
        String::new()
    };
    format!(
        "<tds:GetCapabilitiesResponse><tds:Capabilities>\
<tt:Device><tt:XAddr>{base_http}/device_service</tt:XAddr></tt:Device>\
<tt:Media><tt:XAddr>{base_http}/media_service</tt:XAddr><tt:StreamingCapabilities><tt:RTPMulticast>false</tt:RTPMulticast><tt:RTP_TCP>true</tt:RTP_TCP><tt:RTP_RTSP_TCP>true</tt:RTP_RTSP_TCP></tt:StreamingCapabilities></tt:Media>\
{ptz_xml}\
</tds:Capabilities></tds:GetCapabilitiesResponse>"
    )
}

fn build_services(base_http: &str, ptz: bool) -> String {
    let ptz_xml = if ptz {
        format!(
            "<tds:Service><tds:Namespace>http://www.onvif.org/ver20/ptz/wsdl</tds:Namespace><tds:XAddr>{base_http}/ptz_service</tds:XAddr><tds:Version><tt:Major>2</tt:Major><tt:Minor>0</tt:Minor></tds:Version></tds:Service>"
        )
    } else {
        String::new()
    };
    format!(
        "<tds:GetServicesResponse>\
<tds:Service><tds:Namespace>http://www.onvif.org/ver10/device/wsdl</tds:Namespace><tds:XAddr>{base_http}/device_service</tds:XAddr><tds:Version><tt:Major>2</tt:Major><tt:Minor>0</tt:Minor></tds:Version></tds:Service>\
<tds:Service><tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace><tds:XAddr>{base_http}/media_service</tds:XAddr><tds:Version><tt:Major>2</tt:Major><tt:Minor>0</tt:Minor></tds:Version></tds:Service>\
{ptz_xml}\
</tds:GetServicesResponse>"
    )
}

fn build_video_sources(channels: u16, fps: u32) -> String {
    let mut items = String::new();
    for ch in 1..=channels {
        items.push_str(&format!(
            "<trt:VideoSources token=\"VideoSource_{ch}\"><tt:Framerate>{fps}</tt:Framerate><tt:Resolution><tt:Width>1280</tt:Width><tt:Height>720</tt:Height></tt:Resolution></trt:VideoSources>"
        ));
    }
    format!("<trt:GetVideoSourcesResponse>{items}</trt:GetVideoSourcesResponse>")
}

fn build_encoder_configs(ctx: &OnvifContext) -> String {
    let mut items = String::new();
    for ch in 1..=ctx.cfg.channels {
        let prof = ctx.router.profile_for(ch, false);
        let enc = prof.clip.video_codec.as_str();
        items.push_str(&format!(
            "<trt:Configurations token=\"VideoEncoder_{ch}\"><tt:Name>{enc}_CH{ch}</tt:Name><tt:UseCount>1</tt:UseCount><tt:Encoding>{enc}</tt:Encoding><tt:Resolution><tt:Width>1280</tt:Width><tt:Height>720</tt:Height></tt:Resolution><tt:Quality>5</tt:Quality><tt:RateControl><tt:FrameRateLimit>{}</tt:FrameRateLimit><tt:EncodingInterval>1</tt:EncodingInterval><tt:BitrateLimit>{}</tt:BitrateLimit></tt:RateControl></trt:Configurations>",
            prof.fps,
            prof.effective_bitrate_kbps()
        ));
    }
    format!(
        "<trt:GetVideoEncoderConfigurationsResponse>{items}</trt:GetVideoEncoderConfigurationsResponse>"
    )
}

fn build_profiles(ctx: &OnvifContext) -> String {
    let mut profiles = String::new();
    for ch in 1..=ctx.cfg.channels {
        let main = ctx.router.profile_for(ch, false);
        let enc = main.clip.video_codec.as_str();
        let ptz_xml = if ctx.cfg.ptz_enabled {
            format!(
                "<tt:PTZConfiguration token=\"PTZConfig_{ch}\"><tt:Name>PTZ_{ch}</tt:Name><tt:UseCount>1</tt:UseCount><tt:NodeToken>PTZNode_{ch}</tt:NodeToken></tt:PTZConfiguration>"
            )
        } else {
            String::new()
        };
        let audio_xml = main
            .effective_audio()
            .map(|a| {
                let a_enc = match a.codec {
                    sim_media::AudioCodec::Aac => "AAC",
                    sim_media::AudioCodec::Pcma | sim_media::AudioCodec::Pcmu => "G711",
                };
                format!(
                    "<tt:AudioEncoderConfiguration token=\"AudioEncoder_{ch}\"><tt:Name>Audio_CH{ch}</tt:Name><tt:UseCount>1</tt:UseCount><tt:Encoding>{a_enc}</tt:Encoding><tt:Bitrate>64</tt:Bitrate><tt:SampleRate>{}</tt:SampleRate></tt:AudioEncoderConfiguration>",
                    a.sample_rate / 1000
                )
            })
            .unwrap_or_default();
        profiles.push_str(&format!(
            "<trt:Profiles token=\"Profile_{ch}\" fixed=\"true\">\
<tt:Name>Channel_{ch}</tt:Name>\
<tt:VideoSourceConfiguration token=\"VideoSourceConfig_{ch}\"><tt:Name>Source_{ch}</tt:Name><tt:UseCount>1</tt:UseCount><tt:SourceToken>VideoSource_{ch}</tt:SourceToken><tt:Bounds x=\"0\" y=\"0\" width=\"1280\" height=\"720\"/></tt:VideoSourceConfiguration>\
<tt:VideoEncoderConfiguration token=\"VideoEncoder_{ch}\"><tt:Name>{enc}_CH{ch}</tt:Name><tt:UseCount>1</tt:UseCount><tt:Encoding>{enc}</tt:Encoding><tt:Resolution><tt:Width>1280</tt:Width><tt:Height>720</tt:Height></tt:Resolution><tt:Quality>5</tt:Quality><tt:RateControl><tt:FrameRateLimit>{}</tt:FrameRateLimit><tt:EncodingInterval>1</tt:EncodingInterval><tt:BitrateLimit>{}</tt:BitrateLimit></tt:RateControl></tt:VideoEncoderConfiguration>\
{audio_xml}{ptz_xml}\
</trt:Profiles>",
            main.fps,
            main.effective_bitrate_kbps()
        ));
        if ctx.router.has_sub_stream() {
            let sub = ctx.router.profile_for(ch, true);
            let sub_enc = sub.clip.video_codec.as_str();
            profiles.push_str(&format!(
                "<trt:Profiles token=\"Profile_{ch}_Sub\" fixed=\"true\">\
<tt:Name>Channel_{ch}_Sub</tt:Name>\
<tt:VideoSourceConfiguration token=\"VideoSourceConfig_{ch}\"><tt:Name>Source_{ch}</tt:Name><tt:UseCount>1</tt:UseCount><tt:SourceToken>VideoSource_{ch}</tt:SourceToken><tt:Bounds x=\"0\" y=\"0\" width=\"640\" height=\"360\"/></tt:VideoSourceConfiguration>\
<tt:VideoEncoderConfiguration token=\"VideoEncoder_{ch}_Sub\"><tt:Name>{sub_enc}_CH{ch}_Sub</tt:Name><tt:UseCount>1</tt:UseCount><tt:Encoding>{sub_enc}</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>360</tt:Height></tt:Resolution><tt:Quality>3</tt:Quality><tt:RateControl><tt:FrameRateLimit>{}</tt:FrameRateLimit><tt:EncodingInterval>1</tt:EncodingInterval><tt:BitrateLimit>{}</tt:BitrateLimit></tt:RateControl></tt:VideoEncoderConfiguration>\
{audio_xml}\
</trt:Profiles>",
                sub.fps,
                sub.effective_bitrate_kbps()
            ));
        }
    }
    format!("<trt:GetProfilesResponse>{profiles}</trt:GetProfilesResponse>")
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if !c.is_control() => out.push(c),
            _ => {}
        }
    }
    out
}

fn unix_to_utc(secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let second = (secs % 60) as u32;
    let minute = ((secs / 60) % 60) as u32;
    let hour = ((secs / 3600) % 24) as u32;
    // Howard Hinnant civil-from-days algorithm
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u32, d as u32, hour, minute, second)
}

/// Minimal RFC 3174 SHA-1 for ONVIF WS-Security PasswordDigest verification.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn encode_b64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn decode_b64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        let c = if pad2 { 0 } else { val(chunk[2])? };
        let d = if pad3 { 0 } else { val(chunk[3])? };
        let triple = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((triple >> 16) & 0xff) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !pad3 {
            out.push((triple & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn post_soap(addr: &str, body: &str) -> String {
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /onvif/device_service HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        sock.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn onvif_device_serves_soap_profiles_stream_uri_and_ptz() {
        let driver = OnvifDriver {
            media: Arc::new(MediaLibrary::in_memory()),
            platform: Arc::new(RwLock::new(PlatformSettings::default())),
            traffic: Arc::new(TrafficMeter::default()),
        };
        let instance = driver
            .start(DeviceSpec {
                id: "cam-onvif-1".into(),
                name: "ONVIF球机".into(),
                driver: "onvif".into(),
                config: json!({
                    "port": 0,
                    "rtsp_port": 0,
                    "username": "admin",
                    "password": "secret",
                    "channels": 2,
                    "fps": 15,
                    "bitrate_kbps": 1024
                }),
            })
            .await
            .unwrap();
        let snap = instance.snapshot().await;
        assert_eq!(snap.status, "running");
        let xaddr = snap.details["xaddr"].as_str().unwrap().to_owned();
        let addr = xaddr
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/onvif/device_service")
            .unwrap();

        let dt = post_soap(
            addr,
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><GetSystemDateAndTime/></s:Body></s:Envelope>",
        )
        .await;
        assert!(dt.contains("200 OK"));
        assert!(dt.contains("GetSystemDateAndTimeResponse"));

        instance
            .action(
                TOGGLE_CHANNEL_STATUS,
                json!({"channel": 2, "online": false}),
            )
            .await
            .unwrap();
        let profiles = post_soap(
            addr,
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><GetProfiles/></s:Body></s:Envelope>",
        )
        .await;
        assert!(profiles.contains("Profile_1"));
        assert!(profiles.contains("Profile_2"));
        assert!(profiles.contains("<tt:BitrateLimit>1024</tt:BitrateLimit>"));

        let uri = post_soap(
            addr,
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><GetStreamUri><ProfileToken>Profile_2</ProfileToken></GetStreamUri></s:Body></s:Envelope>",
        )
        .await;
        assert!(uri.contains("/live/ch2"));

        let moved = instance
            .action("ptz_move", json!({"pan": 0.4, "tilt": -0.2, "zoom": 0.5}))
            .await
            .unwrap();
        assert_eq!(moved["pan"], 0.4);

        let status = post_soap(
            addr,
            "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><GetStatus/></s:Body></s:Envelope>",
        )
        .await;
        assert!(status.contains("x=\"0.400\""));

        instance.stop().await.unwrap();
        assert_eq!(instance.snapshot().await.status, "stopped");
    }
}
