//! Embedded and user-supplied H.264 streams, rate control, and RTP packetization.
//!
//! The embedded sample is 320×180 constrained baseline, 10 fps, 20 access units,
//! starting with two closed GOPs.

mod mp4;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};

const SAMPLE: &[u8] = include_bytes!("../assets/sample.h264");
pub const BUILTIN_ID: &str = "builtin";
pub const FPS: u32 = 10;
pub const FRAME_PERIOD: Duration = Duration::from_millis(1000 / FPS as u64);
pub const RTP_TICKS_PER_FRAME: u32 = 90_000 / FPS;
pub const RTP_PAYLOAD_TYPE: u8 = 96;
pub const RTP_HEADER_LEN: usize = 12;
// 1212 byte RTP datagrams fit a typical 1500-byte MTU with UDP/IP headers.
const MAX_PAYLOAD: usize = 1200;
const MAX_FILLER_BYTES: usize = 256 * 1024;

pub struct AccessUnit {
    pub nalus: Vec<&'static [u8]>,
    pub is_key_frame: bool,
}

#[derive(Clone, Debug)]
pub struct OwnedAccessUnit {
    pub nalus: Vec<Vec<u8>>,
    pub is_key_frame: bool,
}

#[derive(Clone, Debug)]
pub struct MediaClip {
    pub id: String,
    pub name: String,
    pub units: Vec<OwnedAccessUnit>,
    pub native_fps: u32,
    pub fmtp: String,
    pub natural_bitrate_kbps: u32,
    pub size_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct MediaEntry {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub size_bytes: u64,
    pub frames: usize,
    pub native_fps: u32,
    pub natural_bitrate_kbps: u32,
}

#[derive(Clone, Debug)]
pub struct StreamProfile {
    pub clip: Arc<MediaClip>,
    pub fps: u32,
    pub bitrate_kbps: Option<u32>,
}

impl StreamProfile {
    pub fn new(clip: Arc<MediaClip>, fps: Option<u32>, bitrate_kbps: Option<u32>) -> Self {
        let fps = fps.unwrap_or(clip.native_fps).clamp(1, 60);
        let bitrate_kbps = bitrate_kbps.filter(|&b| b > 0);
        Self {
            clip,
            fps,
            bitrate_kbps,
        }
    }

    pub fn frame_period(&self) -> Duration {
        Duration::from_micros(1_000_000 / u64::from(self.fps))
    }

    pub fn rtp_ticks_per_frame(&self) -> u32 {
        (90_000 / self.fps).max(1)
    }

    pub fn effective_bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
            .unwrap_or(self.clip.natural_bitrate_kbps)
            .max(1)
    }

    /// Returns NAL units for the given frame index, appending a standard H.264 Filler Data
    /// NAL unit (type 12) when a higher target bitrate is configured.
    pub fn frame_nalus(&self, index: usize) -> (Vec<Vec<u8>>, bool) {
        let unit = &self.clip.units[index % self.clip.units.len()];
        let mut nalus = unit.nalus.clone();
        if let Some(target_kbps) = self.bitrate_kbps {
            let target_bytes = (u64::from(target_kbps) * 1000 / 8 / u64::from(self.fps)) as usize;
            let current_bytes: usize = nalus.iter().map(|n| n.len() + 4).sum();
            if target_bytes > current_bytes + 8 {
                let pad = (target_bytes - current_bytes).min(MAX_FILLER_BYTES);
                let mut filler = vec![0xff; pad];
                filler[0] = 0x0c; // H.264 Filler Data NAL (nal_unit_type = 12)
                if let Some(last) = filler.last_mut() {
                    *last = 0x80; // rbsp_trailing_bits
                }
                nalus.push(filler);
            }
        }
        (nalus, unit.is_key_frame)
    }
}

/// The closed-GOP sample can restart at index zero without a discontinuity in RTP time.
pub fn sample() -> &'static [AccessUnit] {
    static SAMPLE_UNITS: OnceLock<Vec<AccessUnit>> = OnceLock::new();
    SAMPLE_UNITS.get_or_init(|| {
        let mut units: Vec<AccessUnit> = Vec::new();
        for nalu in annex_b_nalus(SAMPLE) {
            let nalu_type = nalu[0] & 31;
            if nalu_type == 9 {
                units.push(AccessUnit {
                    nalus: Vec::new(),
                    is_key_frame: false,
                });
            }
            let unit = units.last_mut().expect("sample must start with an AUD");
            unit.nalus.push(nalu);
            unit.is_key_frame |= nalu_type == 5;
        }
        units
    })
}

pub fn builtin_clip() -> Arc<MediaClip> {
    static CLIP: OnceLock<Arc<MediaClip>> = OnceLock::new();
    Arc::clone(CLIP.get_or_init(|| {
        let units: Vec<OwnedAccessUnit> = sample()
            .iter()
            .map(|u| OwnedAccessUnit {
                nalus: u.nalus.iter().map(|n| n.to_vec()).collect(),
                is_key_frame: u.is_key_frame,
            })
            .collect();
        let natural_bitrate_kbps = estimate_bitrate_kbps(&units, FPS);
        Arc::new(MediaClip {
            id: BUILTIN_ID.into(),
            name: "内置测试流 (H.264 320×180)".into(),
            units,
            native_fps: FPS,
            fmtp: h264_fmtp().to_owned(),
            natural_bitrate_kbps,
            size_bytes: SAMPLE.len() as u64,
        })
    }))
}

pub(crate) fn annex_b_nalus(data: &[u8]) -> Vec<&[u8]> {
    // Recognize both the 3- and 4-byte prefixes and exclude Annex B trailing zeros.
    let starts: Vec<_> = data
        .windows(3)
        .enumerate()
        .filter_map(|(i, b)| (b == [0, 0, 1]).then_some(i))
        .collect();
    let ends = starts
        .iter()
        .copied()
        .skip(1)
        .chain(std::iter::once(data.len()));
    starts
        .iter()
        .zip(ends)
        .filter_map(|(&start, mut end)| {
            let start = start + 3;
            while end > start && data[end - 1] == 0 {
                end -= 1;
            }
            (start < end).then(|| &data[start..end])
        })
        .collect()
}

fn format_fmtp(sps: &[u8], pps: &[u8]) -> String {
    let (p0, p1, p2) = if sps.len() >= 4 {
        (sps[1], sps[2], sps[3])
    } else {
        (0x42, 0xe0, 0x1e)
    };
    format!(
        "packetization-mode=1;profile-level-id={p0:02X}{p1:02X}{p2:02X};sprop-parameter-sets={},{}",
        STANDARD.encode(sps),
        STANDARD.encode(pps)
    )
}

fn estimate_bitrate_kbps(units: &[OwnedAccessUnit], fps: u32) -> u32 {
    if units.is_empty() {
        return 0;
    }
    let total_bytes: u64 = units
        .iter()
        .flat_map(|u| u.nalus.iter())
        .map(|n| (n.len() + 4) as u64)
        .sum();
    let kbps = (total_bytes * 8 * u64::from(fps)) / (units.len() as u64 * 1000);
    (kbps as u32).max(1)
}

pub fn parse_media_bytes(id: String, name: String, data: &[u8]) -> Result<MediaClip, String> {
    if data.is_empty() {
        return Err("媒体文件为空".into());
    }
    if mp4::looks_like_mp4(data) {
        let extracted = mp4::extract_h264(data)?;
        let fmtp = format_fmtp(&extracted.sps, &extracted.pps);
        let natural_bitrate_kbps = estimate_bitrate_kbps(&extracted.units, extracted.native_fps);
        return Ok(MediaClip {
            id,
            name,
            units: extracted.units,
            native_fps: extracted.native_fps,
            fmtp,
            natural_bitrate_kbps,
            size_bytes: data.len() as u64,
        });
    }
    parse_annex_b(id, name, data)
}

fn parse_annex_b(id: String, name: String, data: &[u8]) -> Result<MediaClip, String> {
    let nalus = annex_b_nalus(data);
    if nalus.is_empty() {
        return Err(
            "未检测到有效的 H.264 码流（请上传 .h264/.264 或 H.264 编码的 .mp4 文件）".into(),
        );
    }
    let has_aud = nalus.iter().any(|n| n[0] & 31 == 9);
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut units: Vec<OwnedAccessUnit> = Vec::new();
    let mut current: Vec<Vec<u8>> = Vec::new();
    let mut current_has_vcl = false;
    let mut current_is_key = false;

    for nalu in nalus {
        let nalu_type = nalu[0] & 31;
        if nalu_type == 7 && sps.is_none() {
            sps = Some(nalu.to_vec());
        } else if nalu_type == 8 && pps.is_none() {
            pps = Some(nalu.to_vec());
        }

        let starts_new = if has_aud {
            nalu_type == 9 && !current.is_empty()
        } else {
            matches!(nalu_type, 1 | 5 | 6..=8) && current_has_vcl
        };

        if starts_new && current_has_vcl {
            units.push(OwnedAccessUnit {
                nalus: std::mem::take(&mut current),
                is_key_frame: current_is_key,
            });
            current_has_vcl = false;
            current_is_key = false;
        }

        if matches!(nalu_type, 1 | 5) {
            current_has_vcl = true;
            current_is_key |= nalu_type == 5;
        }
        current.push(nalu.to_vec());
    }

    if current_has_vcl {
        units.push(OwnedAccessUnit {
            nalus: current,
            is_key_frame: current_is_key,
        });
    }

    let sps = sps.ok_or_else(|| "H.264 码流缺少 SPS 参数集".to_owned())?;
    let pps = pps.ok_or_else(|| "H.264 码流缺少 PPS 参数集".to_owned())?;
    if units.is_empty() {
        return Err("H.264 码流中未找到视频帧".into());
    }

    // Ensure keyframes carry SPS/PPS so clients joining mid-loop can decode immediately.
    for unit in &mut units {
        if unit.is_key_frame {
            let has_sps = unit.nalus.iter().any(|n| n[0] & 31 == 7);
            let has_pps = unit.nalus.iter().any(|n| n[0] & 31 == 8);
            if !has_pps {
                unit.nalus.insert(0, pps.clone());
            }
            if !has_sps {
                unit.nalus.insert(0, sps.clone());
            }
        }
    }

    let native_fps = 25;
    let fmtp = format_fmtp(&sps, &pps);
    let natural_bitrate_kbps = estimate_bitrate_kbps(&units, native_fps);

    Ok(MediaClip {
        id,
        name,
        units,
        native_fps,
        fmtp,
        natural_bitrate_kbps,
        size_bytes: data.len() as u64,
    })
}

/// Disk-backed media library with in-memory parsed clip cache.
pub struct MediaLibrary {
    dir: Option<PathBuf>,
    cache: RwLock<HashMap<String, Arc<MediaClip>>>,
}

impl MediaLibrary {
    pub fn open(dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&dir).map_err(|e| format!("无法创建媒体目录: {e}"))?;
        let lib = Self {
            dir: Some(dir),
            cache: RwLock::new(HashMap::new()),
        };
        lib.scan_existing();
        Ok(lib)
    }

    pub fn in_memory() -> Self {
        Self {
            dir: None,
            cache: RwLock::new(HashMap::new()),
        }
    }

    fn scan_existing(&self) {
        let Some(dir) = &self.dir else {
            return;
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Ok(bytes) = fs::read(&path)
                && let Ok(clip) =
                    parse_media_bytes(file_name.to_owned(), file_name.to_owned(), &bytes)
            {
                self.cache
                    .write()
                    .unwrap()
                    .insert(file_name.to_owned(), Arc::new(clip));
            }
        }
    }

    pub fn list(&self) -> Vec<MediaEntry> {
        let builtin = builtin_clip();
        let mut items = vec![MediaEntry {
            id: builtin.id.clone(),
            name: builtin.name.clone(),
            builtin: true,
            size_bytes: builtin.size_bytes,
            frames: builtin.units.len(),
            native_fps: builtin.native_fps,
            natural_bitrate_kbps: builtin.natural_bitrate_kbps,
        }];
        let mut custom: Vec<MediaEntry> = self
            .cache
            .read()
            .unwrap()
            .values()
            .map(|clip| MediaEntry {
                id: clip.id.clone(),
                name: clip.name.clone(),
                builtin: false,
                size_bytes: clip.size_bytes,
                frames: clip.units.len(),
                native_fps: clip.native_fps,
                natural_bitrate_kbps: clip.natural_bitrate_kbps,
            })
            .collect();
        custom.sort_by(|a, b| a.name.cmp(&b.name));
        items.extend(custom);
        items
    }

    pub fn save(&self, raw_filename: &str, bytes: &[u8]) -> Result<MediaEntry, String> {
        let safe_name = sanitize_filename(raw_filename)?;
        let (clip, stored_bytes): (MediaClip, std::borrow::Cow<'_, [u8]>) = match parse_media_bytes(
            safe_name.clone(),
            safe_name.clone(),
            bytes,
        ) {
            Ok(clip) => (clip, std::borrow::Cow::Borrowed(bytes)),
            Err(parse_err) => match transcode_to_h264_with_ffmpeg(bytes, &safe_name) {
                Ok(transcoded) => {
                    let clip = parse_annex_b(safe_name.clone(), safe_name.clone(), &transcoded)?;
                    (clip, std::borrow::Cow::Owned(transcoded))
                }
                Err(FfmpegFallbackError::NotAvailable) => {
                    return Err(format!(
                        "{parse_err}（如需上传 H.265 或其他封装格式，请在运行环境安装 ffmpeg 以自动转码）"
                    ));
                }
                Err(FfmpegFallbackError::Failed(ff_err)) => {
                    return Err(format!("{parse_err}；ffmpeg 自动转码失败：{ff_err}"));
                }
            },
        };
        let clip = Arc::new(clip);
        if let Some(dir) = &self.dir {
            fs::create_dir_all(dir).map_err(|e| format!("无法创建媒体目录: {e}"))?;
            fs::write(dir.join(&safe_name), stored_bytes.as_ref())
                .map_err(|e| format!("保存媒体文件失败: {e}"))?;
        }
        let entry = MediaEntry {
            id: clip.id.clone(),
            name: clip.name.clone(),
            builtin: false,
            size_bytes: clip.size_bytes,
            frames: clip.units.len(),
            native_fps: clip.native_fps,
            natural_bitrate_kbps: clip.natural_bitrate_kbps,
        };
        self.cache.write().unwrap().insert(safe_name, clip);
        Ok(entry)
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        if id == BUILTIN_ID {
            return Err("内置测试流不可删除".into());
        }
        let safe = sanitize_filename(id)?;
        let existed = self.cache.write().unwrap().remove(&safe).is_some();
        if let Some(dir) = &self.dir {
            let path = dir.join(&safe);
            if path.exists() {
                fs::remove_file(&path).map_err(|e| format!("删除文件失败: {e}"))?;
                return Ok(true);
            }
        }
        Ok(existed)
    }

    pub fn resolve(&self, media_file: Option<&str>) -> Result<Arc<MediaClip>, String> {
        let Some(name) = media_file.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(builtin_clip());
        };
        if name == BUILTIN_ID {
            return Ok(builtin_clip());
        }
        if let Some(cached) = self.cache.read().unwrap().get(name) {
            return Ok(Arc::clone(cached));
        }
        // Also allow loading from an existing local path if the operator passed a path.
        if let Some(dir) = &self.dir {
            let safe = sanitize_filename(name);
            if let Ok(safe_name) = safe {
                let candidate = dir.join(&safe_name);
                if candidate.is_file() {
                    let bytes =
                        fs::read(&candidate).map_err(|e| format!("读取媒体文件失败: {e}"))?;
                    let clip = Arc::new(parse_media_bytes(
                        safe_name.clone(),
                        safe_name.clone(),
                        &bytes,
                    )?);
                    self.cache
                        .write()
                        .unwrap()
                        .insert(safe_name, Arc::clone(&clip));
                    return Ok(clip);
                }
            }
        }
        let path = Path::new(name);
        if path.is_file() {
            let bytes = fs::read(path).map_err(|e| format!("读取媒体文件失败: {e}"))?;
            let display = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(name)
                .to_owned();
            return Ok(Arc::new(parse_media_bytes(
                name.to_owned(),
                display,
                &bytes,
            )?));
        }
        Err(format!("找不到推流文件: {name}"))
    }
}

enum FfmpegFallbackError {
    NotAvailable,
    Failed(String),
}

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn transcode_to_h264_with_ffmpeg(
    bytes: &[u8],
    filename: &str,
) -> Result<Vec<u8>, FfmpegFallbackError> {
    if bytes.is_empty() {
        return Err(FfmpegFallbackError::Failed("媒体文件为空".into()));
    }
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .filter(|e| e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    let unique = format!(
        "videosim-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_dir = std::env::temp_dir();
    let in_path = tmp_dir.join(format!("{unique}-in.{ext}"));
    let out_path = tmp_dir.join(format!("{unique}-out.h264"));
    fs::write(&in_path, bytes)
        .map_err(|e| FfmpegFallbackError::Failed(format!("写入临时文件失败: {e}")))?;
    let _in_guard = TempFileGuard(in_path.clone());
    let _out_guard = TempFileGuard(out_path.clone());

    let output = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&in_path)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "baseline",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "25",
            "-f",
            "h264",
        ])
        .arg(&out_path)
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FfmpegFallbackError::NotAvailable
            } else {
                FfmpegFallbackError::Failed(e.to_string())
            }
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(FfmpegFallbackError::Failed(if stderr.is_empty() {
            format!("退出码 {}", output.status)
        } else {
            stderr
        }));
    }
    let data = fs::read(&out_path)
        .map_err(|e| FfmpegFallbackError::Failed(format!("读取转码输出失败: {e}")))?;
    if data.is_empty() {
        return Err(FfmpegFallbackError::Failed("转码输出为空".into()));
    }
    Ok(data)
}

fn sanitize_filename(raw: &str) -> Result<String, String> {
    let base = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if base.is_empty()
        || base.chars().count() > 120
        || base == "."
        || base == ".."
        || base.contains(['/', '\\', '\0'])
        || base.chars().any(char::is_control)
    {
        return Err("无效的媒体文件名".into());
    }
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    let lower = cleaned.to_ascii_lowercase();
    let supported = [
        ".h264", ".264", ".mp4", ".mov", ".mkv", ".ts", ".flv", ".avi", ".webm",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext));
    if !supported {
        return Err("仅支持 .mp4、.h264、.264、.mov、.mkv、.ts、.flv、.avi 或 .webm 文件".into());
    }
    Ok(cleaned)
}

/// RFC 6184 H.264 format parameters for the embedded sample.
pub fn h264_fmtp() -> &'static str {
    static FMTP: OnceLock<String> = OnceLock::new();
    FMTP.get_or_init(|| {
        let param_set = |kind| {
            sample()[0]
                .nalus
                .iter()
                .copied()
                .find(|n| n[0] & 31 == kind)
                .expect("sample must carry SPS and PPS")
        };
        let sps = param_set(7);
        let pps = param_set(8);
        format_fmtp(sps, pps)
    })
}

pub struct RtpPacketizer {
    sequence: u16,
    pub ssrc: u32,
}

impl RtpPacketizer {
    pub fn new(sequence: u16, ssrc: u32) -> Self {
        Self { sequence, ssrc }
    }

    pub fn next_sequence(&self) -> u16 {
        self.sequence
    }

    fn packet(&mut self, timestamp: u32, marker: bool, prefix: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut packet = Vec::with_capacity(RTP_HEADER_LEN + prefix.len() + payload.len());
        packet.extend_from_slice(&[0x80, (u8::from(marker) << 7) | RTP_PAYLOAD_TYPE]);
        packet.extend_from_slice(&self.sequence.to_be_bytes());
        packet.extend_from_slice(&timestamp.to_be_bytes());
        packet.extend_from_slice(&self.ssrc.to_be_bytes());
        packet.extend_from_slice(prefix);
        packet.extend_from_slice(payload);
        self.sequence = self.sequence.wrapping_add(1);
        packet
    }

    /// RFC 6184 single NAL and FU-A packets. The RTP marker ends an access unit.
    pub fn h264(&mut self, unit: &AccessUnit, timestamp: u32) -> Vec<Vec<u8>> {
        self.h264_nalus(&unit.nalus, timestamp)
    }

    pub fn h264_nalus<T: AsRef<[u8]>>(&mut self, nalus: &[T], timestamp: u32) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        for (i, nalu) in nalus.iter().enumerate() {
            let nalu = nalu.as_ref();
            if nalu.is_empty() {
                continue;
            }
            let last = i + 1 == nalus.len();
            if nalu.len() <= MAX_PAYLOAD {
                packets.push(self.packet(timestamp, last, &[], nalu));
                continue;
            }
            let indicator = (nalu[0] & 0xe0) | 28;
            let nalu_type = nalu[0] & 31;
            let chunks = nalu[1..].chunks(MAX_PAYLOAD - 2);
            let count = chunks.len();
            for (j, chunk) in chunks.enumerate() {
                let end = j + 1 == count;
                let header = nalu_type | (u8::from(j == 0) << 7) | (u8::from(end) << 6);
                packets.push(self.packet(timestamp, last && end, &[indicator, header], chunk));
            }
        }
        packets
    }

    /// GB28181 dynamic payload 96, each access unit already muxed into MPEG-PS.
    pub fn program_stream(&mut self, ps: &[u8], timestamp: u32) -> Vec<Vec<u8>> {
        let chunks = ps.chunks(MAX_PAYLOAD);
        let count = chunks.len();
        chunks
            .enumerate()
            .map(|(i, payload)| self.packet(timestamp, i + 1 == count, &[], payload))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_sample_has_two_decodable_gop_boundaries() {
        assert_eq!(sample().len(), 20);
        for (i, frame) in sample().iter().enumerate() {
            assert_eq!(frame.is_key_frame, i % 10 == 0);
            let kinds = frame.nalus.iter().map(|n| n[0] & 31).collect::<Vec<_>>();
            assert_eq!(kinds[0], 9);
            if frame.is_key_frame {
                for kind in [7, 8, 5] {
                    assert!(kinds.contains(&kind));
                }
            } else {
                assert!(kinds.contains(&1));
            }
        }
        assert!(h264_fmtp().contains("sprop-parameter-sets="));
    }

    #[test]
    fn h264_packets_roundtrip_through_fragmentation_and_sequence_wrap() {
        let unit = &sample()[0];
        let mut packetizer = RtpPacketizer::new(u16::MAX, 5);
        let packets = packetizer.h264(unit, 123);
        let mut reconstructed: Vec<Vec<u8>> = Vec::new();
        let mut fu = Vec::new();
        let mut fragments = 0;
        for (i, packet) in packets.iter().enumerate() {
            assert_eq!(packet[0], 0x80);
            assert_eq!(packet[1] & 0x7f, 96);
            assert_eq!(packet[1] >> 7, u8::from(i + 1 == packets.len()));
            assert_eq!(
                u16::from_be_bytes([packet[2], packet[3]]),
                u16::MAX.wrapping_add(i as u16)
            );
            assert_eq!(&packet[4..8], &123_u32.to_be_bytes());
            assert_eq!(&packet[8..12], &5_u32.to_be_bytes());
            let payload = &packet[12..];
            assert!(payload.len() <= MAX_PAYLOAD);
            if payload[0] & 31 == 28 {
                fragments += 1;
                if payload[1] & 0x80 != 0 {
                    assert!(fu.is_empty());
                    fu.push((payload[0] & 0xe0) | (payload[1] & 31));
                }
                fu.extend_from_slice(&payload[2..]);
                if payload[1] & 0x40 != 0 {
                    reconstructed.push(std::mem::take(&mut fu));
                }
            } else {
                reconstructed.push(payload.to_vec());
            }
        }
        assert!(fragments > 1);
        assert!(fu.is_empty());
        assert_eq!(reconstructed, unit.nalus);
    }

    #[test]
    fn program_stream_packets_roundtrip_with_single_marker() {
        let data = vec![0xba; MAX_PAYLOAD * 2 + 1];
        let mut packetizer = RtpPacketizer::new(42, 7);
        let packets = packetizer.program_stream(&data, 9000);
        assert_eq!(
            packets.iter().map(|p| p[1] >> 7).collect::<Vec<_>>(),
            [0, 0, 1]
        );
        assert_eq!(
            packets
                .iter()
                .flat_map(|p| p[12..].iter().copied())
                .collect::<Vec<_>>(),
            data
        );
    }

    #[test]
    fn media_library_parses_annex_b_and_pads_target_bitrate() {
        let lib = MediaLibrary::in_memory();
        let entry = lib.save("clip.h264", SAMPLE).unwrap();
        assert_eq!(entry.frames, 20);
        let clip = lib.resolve(Some("clip.h264")).unwrap();
        let profile = StreamProfile::new(clip, Some(20), Some(2000));
        assert_eq!(profile.frame_period(), Duration::from_millis(50));
        let (nalus, is_key) = profile.frame_nalus(0);
        assert!(is_key);
        assert!(nalus.iter().any(|n| n[0] == 0x0c));
        assert!(lib.delete("clip.h264").unwrap());
    }
}
