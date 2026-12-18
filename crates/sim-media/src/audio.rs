//! Pure-Rust audio track model, built-in test audio generators (G.711A / AAC-LC), and ADTS framing.

use std::sync::OnceLock;

use bytes::Bytes;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum AudioCodec {
    Pcma,
    Pcmu,
    Aac,
}

impl AudioCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pcma => "PCMA",
            Self::Pcmu => "PCMU",
            Self::Aac => "AAC",
        }
    }

    pub fn rtp_payload_type(self) -> u8 {
        match self {
            Self::Pcma => 8,
            Self::Pcmu => 0,
            Self::Aac => 97,
        }
    }

    pub fn ps_stream_type(self) -> u8 {
        match self {
            Self::Pcma => 0x90,
            Self::Pcmu => 0x91,
            Self::Aac => 0x0F,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    /// Use the clip's own audio track when present; remain video-only if none.
    #[default]
    Auto,
    /// Always enable audio: use the clip's PCMA track or synthesize a 440Hz G.711A test tone.
    ForcePcma,
    /// Always enable audio: use the clip's AAC track or fall back to built-in silent AAC-LC frames.
    ForceAac,
    /// Explicitly disable audio streaming even if the media file contains an audio track.
    Disabled,
}

#[derive(Clone, Debug)]
pub struct AudioFrame {
    pub data: Bytes,
    /// Duration in `sample_rate` ticks (e.g. 160 for 20ms @ 8kHz G.711, 1024 for AAC-LC).
    pub duration_ticks: u32,
}

#[derive(Clone, Debug)]
pub struct AudioTrack {
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u8,
    /// AAC AudioSpecificConfig (empty for G.711).
    pub config: Bytes,
    pub frames: Vec<AudioFrame>,
}

impl AudioTrack {
    pub fn frame_duration(&self, index: usize) -> std::time::Duration {
        if self.frames.is_empty() || self.sample_rate == 0 {
            return std::time::Duration::from_millis(20);
        }
        let ticks = u64::from(self.frames[index % self.frames.len()].duration_ticks.max(1));
        let micros = (ticks * 1_000_000) / u64::from(self.sample_rate);
        std::time::Duration::from_micros(micros.max(1_000))
    }

    pub fn sdp_lines(&self, track_id: u8) -> String {
        let pt = self.codec.rtp_payload_type();
        match self.codec {
            AudioCodec::Pcma => format!(
                "m=audio 0 RTP/AVP {pt}\r\na=rtpmap:{pt} PCMA/{}\r\na=control:trackID={track_id}\r\n",
                self.sample_rate
            ),
            AudioCodec::Pcmu => format!(
                "m=audio 0 RTP/AVP {pt}\r\na=rtpmap:{pt} PCMU/{}\r\na=control:trackID={track_id}\r\n",
                self.sample_rate
            ),
            AudioCodec::Aac => {
                let config_hex = if self.config.is_empty() {
                    encode_hex(&aac_specific_config(self.sample_rate, self.channels))
                } else {
                    encode_hex(&self.config)
                };
                format!(
                    "m=audio 0 RTP/AVP {pt}\r\na=rtpmap:{pt} mpeg4-generic/{}/{}\r\na=fmtp:{pt} streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;indexdeltalength=3;config={config_hex}\r\na=control:trackID={track_id}\r\n",
                    self.sample_rate,
                    self.channels.max(1)
                )
            }
        }
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// ITU-T G.711 A-law encoding from signed 16-bit linear PCM.
pub fn linear_to_alaw(sample: i16) -> u8 {
    let sign = if sample < 0 { 0x00 } else { 0x80 };
    let mut pcm = if sample == i16::MIN {
        32767u16
    } else {
        sample.unsigned_abs()
    };
    if pcm > 32635 {
        pcm = 32635;
    }
    let companded = if pcm >= 256 {
        let mut exp = 7u8;
        let mut mask = 0x4000u16;
        while exp > 1 && (pcm & mask) == 0 {
            exp -= 1;
            mask >>= 1;
        }
        let mantissa = ((pcm >> (exp + 3)) & 0x0f) as u8;
        (exp << 4) | mantissa
    } else {
        (pcm >> 4) as u8
    };
    (sign | companded) ^ 0x55
}

/// Built-in 1-second 8kHz mono G.711A (PCMA) 440Hz gentle test tone (50 × 20ms frames).
pub fn builtin_pcma_track() -> &'static AudioTrack {
    static TRACK: OnceLock<AudioTrack> = OnceLock::new();
    TRACK.get_or_init(|| {
        const SAMPLE_RATE: u32 = 8000;
        const SAMPLES_PER_FRAME: usize = 160; // 20ms
        const FRAME_COUNT: usize = 50; // 1.0s exact 440 cycles => seamless loop
        let mut frames = Vec::with_capacity(FRAME_COUNT);
        for f in 0..FRAME_COUNT {
            let mut buf = Vec::with_capacity(SAMPLES_PER_FRAME);
            for s in 0..SAMPLES_PER_FRAME {
                let idx = f * SAMPLES_PER_FRAME + s;
                let t = idx as f64 / f64::from(SAMPLE_RATE);
                let val = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 2400.0;
                buf.push(linear_to_alaw(val as i16));
            }
            frames.push(AudioFrame {
                data: Bytes::from(buf),
                duration_ticks: SAMPLES_PER_FRAME as u32,
            });
        }
        AudioTrack {
            codec: AudioCodec::Pcma,
            sample_rate: SAMPLE_RATE,
            channels: 1,
            config: Bytes::new(),
            frames,
        }
    })
}

/// Built-in valid 48kHz mono AAC-LC silent frame track (ISO/IEC 14496-3).
pub fn builtin_aac_track() -> &'static AudioTrack {
    static TRACK: OnceLock<AudioTrack> = OnceLock::new();
    TRACK.get_or_init(|| {
        // Valid AAC-LC single-channel-element silent access unit (max_sfb = 0, ID_END).
        static SILENT_AAC: &[u8] = &[0x01, 0x18, 0x20, 0x07];
        // AudioSpecificConfig: AAC-LC (2), 48kHz (idx 3), mono (1) => 0x11 0x88
        static ASC: &[u8] = &[0x11, 0x88];
        AudioTrack {
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 1,
            config: Bytes::from_static(ASC),
            frames: vec![AudioFrame {
                data: Bytes::from_static(SILENT_AAC),
                duration_ticks: 1024,
            }],
        }
    })
}

pub fn aac_sampling_freq_index(sample_rate: u32) -> u8 {
    match sample_rate {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        16_000 => 8,
        12_000 => 9,
        11_025 => 10,
        8_000 => 11,
        7_350 => 12,
        _ => 3, // default 48kHz
    }
}

pub fn aac_sample_rate_from_index(idx: u8) -> Option<u32> {
    match idx {
        0 => Some(96_000),
        1 => Some(88_200),
        2 => Some(64_000),
        3 => Some(48_000),
        4 => Some(44_100),
        5 => Some(32_000),
        6 => Some(24_000),
        7 => Some(22_050),
        8 => Some(16_000),
        9 => Some(12_000),
        10 => Some(11_025),
        11 => Some(8_000),
        12 => Some(7_350),
        _ => None,
    }
}

/// Build a 2-byte AAC-LC AudioSpecificConfig from sample rate and channel count.
pub fn aac_specific_config(sample_rate: u32, channels: u8) -> [u8; 2] {
    let freq_idx = aac_sampling_freq_index(sample_rate);
    let ch = channels.clamp(1, 7);
    let obj_type = 2u8; // AAC-LC
    let b0 = (obj_type << 3) | (freq_idx >> 1);
    let b1 = ((freq_idx & 1) << 7) | (ch << 3);
    [b0, b1]
}

/// Parse (sample_rate, channels) from an AAC AudioSpecificConfig.
pub fn parse_aac_specific_config(asc: &[u8]) -> Option<(u32, u8)> {
    if asc.len() < 2 {
        return None;
    }
    let freq_idx = ((asc[0] & 0x07) << 1) | ((asc[1] >> 7) & 0x01);
    let channels = (asc[1] >> 3) & 0x0f;
    let sample_rate = aac_sample_rate_from_index(freq_idx)?;
    Some((sample_rate, channels.max(1)))
}

/// Append an ADTS header (7 bytes) followed by the raw AAC frame payload into `out`.
pub fn write_adts_frame(raw_aac: &[u8], sample_rate: u32, channels: u8, out: &mut Vec<u8>) {
    let frame_len = raw_aac.len() + 7;
    if frame_len > 0x1fff {
        return;
    }
    let profile = 1u8; // AAC-LC = object_type(2) - 1
    let freq_idx = aac_sampling_freq_index(sample_rate);
    let ch = channels.clamp(1, 7);
    let len = frame_len as u16;
    out.reserve(frame_len);
    out.push(0xFF);
    out.push(0xF1);
    out.push((profile << 6) | (freq_idx << 2) | ((ch >> 2) & 0x01));
    out.push(((ch & 0x03) << 6) | (((len >> 11) & 0x03) as u8));
    out.push(((len >> 3) & 0xFF) as u8);
    out.push((((len & 0x07) as u8) << 5) | 0x1F);
    out.push(0xFC);
    out.extend_from_slice(raw_aac);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_audio_tracks_are_valid() {
        let pcma = builtin_pcma_track();
        assert_eq!(pcma.codec, AudioCodec::Pcma);
        assert_eq!(pcma.sample_rate, 8000);
        assert_eq!(pcma.frames.len(), 50);
        assert_eq!(pcma.frames[0].data.len(), 160);
        assert!(pcma.sdp_lines(1).contains("PCMA/8000"));

        let aac = builtin_aac_track();
        assert_eq!(aac.codec, AudioCodec::Aac);
        assert_eq!(parse_aac_specific_config(&aac.config), Some((48_000, 1)));
        let mut adts = Vec::new();
        write_adts_frame(
            &aac.frames[0].data,
            aac.sample_rate,
            aac.channels,
            &mut adts,
        );
        assert_eq!(adts.len(), 7 + aac.frames[0].data.len());
        assert_eq!(adts[0], 0xFF);
        assert_eq!(adts[1], 0xF1);
        let parsed_len = (((adts[3] & 0x03) as usize) << 11)
            | ((adts[4] as usize) << 3)
            | ((adts[5] >> 5) as usize);
        assert_eq!(parsed_len, adts.len());
    }
}
