//! Shared per-channel / main+sub stream media routing, audio mode parsing,
//! and runtime fault/media-switch actions across protocol drivers.

use std::sync::{Arc, RwLock};

use serde::Deserialize;
use serde_json::{Value, json};
use sim_media::{AudioMode, MediaLibrary, NetFaultProfile, SharedFaultProfile, StreamProfile};
use sim_sdk::{ActionDescriptor, DriverError};

use crate::config;

pub(crate) const SET_FAULT_PROFILE: &str = "set_fault_profile";
pub(crate) const SWITCH_MEDIA: &str = "switch_media";

#[derive(Clone, Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChannelMediaOverride {
    pub(crate) channel: u16,
    #[serde(default)]
    pub(crate) media_file: Option<String>,
    #[serde(default)]
    pub(crate) sub_media_file: Option<String>,
    #[serde(default)]
    pub(crate) fps: Option<u32>,
    #[serde(default)]
    pub(crate) bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub(crate) audio_mode: Option<String>,
}

pub(crate) fn parse_audio_mode(raw: Option<&str>) -> Result<AudioMode, DriverError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(AudioMode::Auto);
    };
    match val.to_ascii_lowercase().as_str() {
        "auto" => Ok(AudioMode::Auto),
        "force_pcma" | "pcma" | "g711a" => Ok(AudioMode::ForcePcma),
        "force_aac" | "aac" => Ok(AudioMode::ForceAac),
        "disabled" | "none" | "off" => Ok(AudioMode::Disabled),
        _ => Err(DriverError::Invalid(
            "音频模式仅支持 auto、force_pcma、force_aac 或 disabled".into(),
        )),
    }
}

pub(crate) fn validate_channel_overrides(
    overrides: &[ChannelMediaOverride],
    channels: u16,
) -> Result<(), DriverError> {
    for item in overrides {
        if item.channel == 0 || item.channel > channels {
            return Err(DriverError::Invalid(format!(
                "通道媒体配置中的通道号须在 1–{channels} 之间"
            )));
        }
        if let Some(fps) = item.fps
            && !(1..=60).contains(&fps)
        {
            return Err(DriverError::Invalid("通道帧率须在 1–60 之间".into()));
        }
        if let Some(bitrate) = item.bitrate_kbps
            && bitrate > 16384
        {
            return Err(DriverError::Invalid("通道目标码率不能超过 16384".into()));
        }
        parse_audio_mode(item.audio_mode.as_deref())?;
    }
    Ok(())
}

#[derive(Clone)]
struct ChannelEntry {
    main: StreamProfile,
    sub: StreamProfile,
}

#[derive(Clone)]
pub(crate) struct ChannelMediaRouter {
    media: Arc<MediaLibrary>,
    entries: Arc<RwLock<Vec<ChannelEntry>>>,
    has_sub_config: bool,
}

impl ChannelMediaRouter {
    pub(crate) fn new(
        media: Arc<MediaLibrary>,
        channels: u16,
        default_main: StreamProfile,
        default_sub: Option<StreamProfile>,
        overrides: &[ChannelMediaOverride],
    ) -> Result<Self, DriverError> {
        let count = usize::from(channels.max(1));
        let has_sub_config =
            default_sub.is_some() || overrides.iter().any(|o| o.sub_media_file.is_some());
        let fallback_sub = default_sub.unwrap_or_else(|| {
            StreamProfile::with_audio(
                Arc::clone(&default_main.clip),
                Some(default_main.fps.min(15)),
                Some((default_main.effective_bitrate_kbps() / 2).max(128)),
                default_main.audio_mode,
            )
        });

        let mut list = vec![
            ChannelEntry {
                main: default_main.clone(),
                sub: fallback_sub.clone(),
            };
            count
        ];

        for item in overrides {
            let Some(slot) = item
                .channel
                .checked_sub(1)
                .and_then(|i| list.get_mut(usize::from(i)))
            else {
                return Err(DriverError::Invalid(format!(
                    "通道媒体配置中的通道号须在 1–{count} 之间"
                )));
            };
            let audio_mode = match item.audio_mode.as_deref() {
                Some(raw) => parse_audio_mode(Some(raw))?,
                None => slot.main.audio_mode,
            };
            if item.media_file.is_some()
                || item.fps.is_some()
                || item.bitrate_kbps.is_some()
                || item.audio_mode.is_some()
            {
                let clip = match item.media_file.as_deref() {
                    Some(f) => media.resolve(Some(f)).map_err(DriverError::Invalid)?,
                    None => Arc::clone(&slot.main.clip),
                };
                slot.main = StreamProfile::with_audio(
                    clip,
                    item.fps.or(Some(slot.main.fps)),
                    item.bitrate_kbps.or(slot.main.bitrate_kbps),
                    audio_mode,
                );
            }
            if let Some(ref sub_file) = item.sub_media_file {
                let clip = media
                    .resolve(Some(sub_file))
                    .map_err(DriverError::Invalid)?;
                slot.sub = StreamProfile::with_audio(
                    clip,
                    Some(slot.sub.fps),
                    slot.sub.bitrate_kbps,
                    audio_mode,
                );
            }
        }

        Ok(Self {
            media,
            entries: Arc::new(RwLock::new(list)),
            has_sub_config,
        })
    }

    pub(crate) fn single(media: Arc<MediaLibrary>, profile: StreamProfile) -> Self {
        Self::new(media, 1, profile, None, &[]).expect("single-channel router is valid")
    }

    pub(crate) fn has_sub_stream(&self) -> bool {
        self.has_sub_config
    }

    pub(crate) fn profile_for(&self, channel: u16, sub_stream: bool) -> StreamProfile {
        let guard = self.entries.read().unwrap();
        let idx = usize::from(channel.saturating_sub(1)).min(guard.len().saturating_sub(1));
        let entry = &guard[idx];
        if sub_stream {
            entry.sub.clone()
        } else {
            entry.main.clone()
        }
    }

    pub(crate) fn default_main(&self) -> StreamProfile {
        self.entries.read().unwrap()[0].main.clone()
    }

    pub(crate) fn switch_media(
        &self,
        channel: Option<u16>,
        sub_stream: bool,
        media_file: Option<&str>,
        fps: Option<u32>,
        bitrate_kbps: Option<u32>,
        audio_mode: Option<AudioMode>,
    ) -> Result<StreamProfile, DriverError> {
        if let Some(f) = fps
            && !(1..=60).contains(&f)
        {
            return Err(DriverError::Invalid("帧率 (fps) 须在 1–60 之间".into()));
        }
        if let Some(b) = bitrate_kbps
            && b > 16384
        {
            return Err(DriverError::Invalid(
                "目标码率 (bitrate_kbps) 不能超过 16384".into(),
            ));
        }
        let resolved_clip = match media_file {
            Some(name) => Some(
                self.media
                    .resolve(Some(name))
                    .map_err(DriverError::Invalid)?,
            ),
            None => None,
        };

        let mut guard = self.entries.write().unwrap();
        let indices: Vec<usize> = match channel {
            Some(ch) => {
                if ch == 0 || usize::from(ch) > guard.len() {
                    return Err(DriverError::Invalid(format!(
                        "通道须在 1–{} 之间",
                        guard.len()
                    )));
                }
                vec![usize::from(ch - 1)]
            }
            None => (0..guard.len()).collect(),
        };

        let mut last = None;
        for idx in indices {
            let target = if sub_stream {
                &mut guard[idx].sub
            } else {
                &mut guard[idx].main
            };
            let clip = resolved_clip
                .as_ref()
                .map(Arc::clone)
                .unwrap_or_else(|| Arc::clone(&target.clip));
            let next = StreamProfile::with_audio(
                clip,
                fps.or(Some(target.fps)),
                bitrate_kbps.or(target.bitrate_kbps),
                audio_mode.unwrap_or(target.audio_mode),
            );
            *target = next.clone();
            last = Some(next);
        }
        Ok(last.unwrap())
    }
}

pub(crate) fn fault_action_descriptor() -> ActionDescriptor {
    ActionDescriptor {
        id: SET_FAULT_PROFILE.into(),
        description:
            "实时配置弱网与推流故障注入（丢包、突发丢包、延迟、抖动、丢关键帧、卡顿冻结）。".into(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "enabled": { "type": "boolean", "default": true },
                "packet_loss_pct": { "type": "number", "minimum": 0, "maximum": 50, "default": 0 },
                "burst_loss_len": { "type": "integer", "minimum": 0, "maximum": 20, "default": 1 },
                "delay_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "default": 0 },
                "jitter_ms": { "type": "integer", "minimum": 0, "maximum": 1000, "default": 0 },
                "drop_keyframes": { "type": "boolean", "default": false },
                "corrupt_pct": { "type": "number", "minimum": 0, "maximum": 20, "default": 0 },
                "freeze_ms": { "type": "integer", "minimum": 0, "maximum": 60000, "default": 0 }
            }
        }),
    }
}

pub(crate) fn apply_fault_action(
    fault: &SharedFaultProfile,
    params: &Value,
) -> Result<Value, DriverError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct FaultActionInput {
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        packet_loss_pct: Option<f32>,
        #[serde(default)]
        burst_loss_len: Option<u8>,
        #[serde(default)]
        delay_ms: Option<u32>,
        #[serde(default)]
        jitter_ms: Option<u32>,
        #[serde(default)]
        drop_keyframes: Option<bool>,
        #[serde(default)]
        corrupt_pct: Option<f32>,
        #[serde(default)]
        freeze_ms: Option<u64>,
    }

    let input = config::<FaultActionInput>(params)?;
    let mut next = fault.get();
    if let Some(v) = input.enabled {
        next.enabled = v;
    } else if input.packet_loss_pct.is_some()
        || input.delay_ms.is_some()
        || input.jitter_ms.is_some()
        || input.drop_keyframes.is_some()
        || input.corrupt_pct.is_some()
        || input.freeze_ms.is_some_and(|ms| ms > 0)
    {
        next.enabled = true;
    }
    if let Some(v) = input.packet_loss_pct {
        next.packet_loss_pct = v;
    }
    if let Some(v) = input.burst_loss_len {
        next.burst_loss_len = v;
    }
    if let Some(v) = input.delay_ms {
        next.delay_ms = v;
    }
    if let Some(v) = input.jitter_ms {
        next.jitter_ms = v;
    }
    if let Some(v) = input.drop_keyframes {
        next.drop_keyframes = v;
    }
    if let Some(v) = input.corrupt_pct {
        next.corrupt_pct = v;
    }
    if let Some(ms) = input.freeze_ms {
        if ms > 60_000 {
            return Err(DriverError::Invalid(
                "冻结时长 (freeze_ms) 不能超过 60000 ms".into(),
            ));
        }
        next.freeze_until_ms = if ms > 0 {
            sim_media::fault::now_unix_ms().saturating_add(ms)
        } else {
            0
        };
    }
    next.validate().map_err(DriverError::Invalid)?;
    fault.set(next.clone());
    Ok(json!(next))
}

pub(crate) fn switch_media_action_descriptor(max_channels: u16) -> ActionDescriptor {
    ActionDescriptor {
        id: SWITCH_MEDIA.into(),
        description: "运行期动态切换指定通道（或全部通道）的推流片源、帧率、码率或音频模式。"
            .into(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "channel": { "type": "integer", "minimum": 1, "maximum": max_channels },
                "sub_stream": { "type": "boolean", "default": false },
                "media_file": { "type": "string" },
                "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                "audio_mode": { "type": "string", "enum": ["auto", "force_pcma", "force_aac", "disabled"] }
            }
        }),
    }
}

pub(crate) fn apply_switch_media_action(
    router: &ChannelMediaRouter,
    params: &Value,
) -> Result<Value, DriverError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SwitchInput {
        #[serde(default)]
        channel: Option<u16>,
        #[serde(default)]
        sub_stream: bool,
        #[serde(default)]
        media_file: Option<String>,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        bitrate_kbps: Option<u32>,
        #[serde(default)]
        audio_mode: Option<String>,
    }

    let input = config::<SwitchInput>(params)?;
    let audio_mode = match input.audio_mode.as_deref() {
        Some(raw) => Some(parse_audio_mode(Some(raw))?),
        None => None,
    };
    let next = router.switch_media(
        input.channel,
        input.sub_stream,
        input.media_file.as_deref(),
        input.fps,
        input.bitrate_kbps,
        audio_mode,
    )?;
    Ok(json!({
        "channel": input.channel,
        "sub_stream": input.sub_stream,
        "media_file": next.clip.id,
        "codec": next.codec_label(),
        "fps": next.fps,
        "bitrate_kbps": next.effective_bitrate_kbps(),
    }))
}

pub(crate) fn audio_mode_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["auto", "force_pcma", "force_aac", "disabled"],
        "default": "auto"
    })
}

pub(crate) fn resolve_fault_profile(
    fault: Option<NetFaultProfile>,
) -> Result<SharedFaultProfile, DriverError> {
    let profile = fault.unwrap_or_default();
    profile.validate().map_err(DriverError::Invalid)?;
    Ok(SharedFaultProfile::new(profile))
}
