//! Pure-Rust H.264 / H.265 (HEVC) video and AAC / G.711 audio extractor for ISO BMFF
//! (.mp4 / .mov), including fragmented MP4 (fMP4).

use bytes::Bytes;

use crate::audio::{
    AudioCodec, AudioFrame, AudioTrack, aac_specific_config, parse_aac_specific_config,
};
use crate::{OwnedAccessUnit, VideoCodec, annex_b_nalus};

const MAX_MP4_SAMPLES: usize = 500_000;

fn max_extracted_bytes(file_len: usize) -> usize {
    file_len.saturating_mul(4).max(64 * 1024 * 1024)
}

pub struct ExtractedMp4 {
    pub video_codec: VideoCodec,
    pub vps: Option<Bytes>,
    pub sps: Bytes,
    pub pps: Bytes,
    pub units: Vec<OwnedAccessUnit>,
    pub native_fps: u32,
    pub audio: Option<AudioTrack>,
}

#[derive(Clone, Copy)]
struct BoxSlice<'a> {
    kind: [u8; 4],
    offset: usize,
    payload: &'a [u8],
}

fn iter_boxes(data: &[u8]) -> Vec<BoxSlice<'_>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let slice = &data[pos..];
        let size32 = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
        let kind = [slice[4], slice[5], slice[6], slice[7]];
        let (header, total) = if size32 == 1 {
            if slice.len() < 16 {
                break;
            }
            let Ok(size64) = usize::try_from(u64::from_be_bytes(slice[8..16].try_into().unwrap()))
            else {
                break;
            };
            if size64 < 16 || size64 > slice.len() {
                break;
            }
            (16, size64)
        } else if size32 == 0 {
            (8, slice.len())
        } else {
            if size32 < 8 || size32 > slice.len() {
                break;
            }
            (8, size32)
        };
        out.push(BoxSlice {
            kind,
            offset: pos,
            payload: &slice[header..total],
        });
        pos += total;
    }
    out
}

fn find_box<'a>(data: &'a [u8], target: &[u8; 4]) -> Option<&'a [u8]> {
    iter_boxes(data)
        .into_iter()
        .find(|b| &b.kind == target)
        .map(|b| b.payload)
}

pub fn looks_like_mp4(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    let kind = &data[4..8];
    if !matches!(
        kind,
        b"ftyp" | b"moov" | b"mdat" | b"free" | b"skip" | b"wide" | b"styp" | b"moof"
    ) {
        return false;
    }
    !iter_boxes(data).is_empty()
}

pub fn extract_media(data: &[u8]) -> Result<ExtractedMp4, String> {
    let top_boxes = iter_boxes(data);
    let moov = top_boxes
        .iter()
        .find(|b| &b.kind == b"moov")
        .map(|b| b.payload)
        .ok_or_else(|| "MP4 缺少 moov 索引，暂不支持".to_owned())?;

    let trex_defaults = parse_mvex_trex(moov);
    let mut non_supported_codec: Option<&'static str> = None;
    let mut video_out: Option<ExtractedVideo> = None;
    let mut audio_out: Option<AudioTrack> = None;

    for trak in iter_boxes(moov).into_iter().filter(|b| &b.kind == b"trak") {
        if video_out.is_none() {
            match parse_video_track(data, &top_boxes, trak.payload, &trex_defaults)? {
                VideoTrackOutcome::Extracted(extracted) => {
                    video_out = Some(extracted);
                    continue;
                }
                VideoTrackOutcome::OtherVideoCodec(codec) => {
                    non_supported_codec.get_or_insert(codec);
                    continue;
                }
                VideoTrackOutcome::NotVideo => {}
            }
        }
        if audio_out.is_none()
            && let Ok(Some(track)) =
                parse_audio_track(data, &top_boxes, trak.payload, &trex_defaults)
        {
            audio_out = Some(track);
        }
    }

    if let Some(video) = video_out {
        return Ok(ExtractedMp4 {
            video_codec: video.video_codec,
            vps: video.vps,
            sps: video.sps,
            pps: video.pps,
            units: video.units,
            native_fps: video.native_fps,
            audio: audio_out,
        });
    }

    if let Some(codec) = non_supported_codec {
        return Err(format!(
            "该 MP4 视频编码为 {codec}，纯 Rust 路径支持 H.264 (AVC) 与 H.265 (HEVC)"
        ));
    }
    Err("MP4 文件中未找到 H.264/H.265 视频轨".into())
}

struct ExtractedVideo {
    video_codec: VideoCodec,
    vps: Option<Bytes>,
    sps: Bytes,
    pps: Bytes,
    units: Vec<OwnedAccessUnit>,
    native_fps: u32,
}

enum VideoTrackOutcome {
    Extracted(ExtractedVideo),
    OtherVideoCodec(&'static str),
    NotVideo,
}

#[derive(Clone, Copy, Default)]
struct TrexDefaults {
    track_id: u32,
    default_sample_duration: u32,
    default_sample_size: u32,
}

fn parse_mvex_trex(moov: &[u8]) -> Vec<TrexDefaults> {
    let Some(mvex) = find_box(moov, b"mvex") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for bx in iter_boxes(mvex) {
        if &bx.kind != b"trex" || bx.payload.len() < 24 {
            continue;
        }
        let track_id = u32::from_be_bytes(bx.payload[4..8].try_into().unwrap());
        let default_sample_duration = u32::from_be_bytes(bx.payload[12..16].try_into().unwrap());
        let default_sample_size = u32::from_be_bytes(bx.payload[16..20].try_into().unwrap());
        out.push(TrexDefaults {
            track_id,
            default_sample_duration,
            default_sample_size,
        });
    }
    out
}

fn parse_tkhd_track_id(trak: &[u8]) -> Option<u32> {
    let tkhd = find_box(trak, b"tkhd")?;
    match *tkhd.first()? {
        0 => Some(u32::from_be_bytes(tkhd.get(12..16)?.try_into().ok()?)),
        1 => Some(u32::from_be_bytes(tkhd.get(20..24)?.try_into().ok()?)),
        _ => None,
    }
}

fn collect_track_sample_offsets(
    top_boxes: &[BoxSlice<'_>],
    trak: &[u8],
    stbl: &[u8],
    trex_list: &[TrexDefaults],
) -> Result<(Vec<(usize, usize)>, u64), String> {
    let mut offsets: Vec<(usize, usize)> = Vec::new();
    let mut frag_duration_sum: u64 = 0;

    if let Some(stsz) = find_box(stbl, b"stsz") {
        let sample_sizes = parse_stsz(stsz)?;
        if !sample_sizes.is_empty() {
            let chunk_offsets = if let Some(stco) = find_box(stbl, b"stco") {
                parse_stco(stco)?
            } else if let Some(co64) = find_box(stbl, b"co64") {
                parse_co64(co64)?
            } else {
                return Err("MP4 轨道缺少 stco/co64".into());
            };
            let stsc =
                parse_stsc(find_box(stbl, b"stsc").ok_or_else(|| "MP4 轨道缺少 stsc".to_owned())?)?;
            offsets = expand_sample_offsets(&sample_sizes, &chunk_offsets, &stsc)?;
        }
    }

    if offsets.is_empty() {
        let track_id = parse_tkhd_track_id(trak);
        let trex = track_id
            .and_then(|id| trex_list.iter().find(|t| t.track_id == id).copied())
            .unwrap_or_default();
        let (frag_offsets, dur_sum) = extract_fragment_offsets(top_boxes, track_id, trex)?;
        offsets = frag_offsets;
        frag_duration_sum = dur_sum;
    }

    Ok((offsets, frag_duration_sum))
}

fn parse_video_track(
    file: &[u8],
    top_boxes: &[BoxSlice<'_>],
    trak: &[u8],
    trex_list: &[TrexDefaults],
) -> Result<VideoTrackOutcome, String> {
    let Some(mdia) = find_box(trak, b"mdia") else {
        return Ok(VideoTrackOutcome::NotVideo);
    };
    let Some(minf) = find_box(mdia, b"minf") else {
        return Ok(VideoTrackOutcome::NotVideo);
    };
    let Some(stbl) = find_box(minf, b"stbl") else {
        return Ok(VideoTrackOutcome::NotVideo);
    };
    let Some(stsd) = find_box(stbl, b"stsd") else {
        return Ok(VideoTrackOutcome::NotVideo);
    };

    let codec_cfg = match parse_stsd_video(stsd)? {
        StsdVideoMatch::Supported(info) => info,
        StsdVideoMatch::OtherVideo(codec) => return Ok(VideoTrackOutcome::OtherVideoCodec(codec)),
        StsdVideoMatch::None => return Ok(VideoTrackOutcome::NotVideo),
    };

    let (offsets, frag_duration_sum) =
        collect_track_sample_offsets(top_boxes, trak, stbl, trex_list)?;
    if offsets.is_empty() {
        return Err("MP4 视频轨没有有效帧".into());
    }

    let native_fps = estimate_fps(mdia, stbl, offsets.len(), frag_duration_sum)
        .unwrap_or(25)
        .clamp(1, 60);

    let video_codec = codec_cfg.codec;
    let mut vps = codec_cfg.vps;
    let mut sps = codec_cfg.sps;
    let mut pps = codec_cfg.pps;
    let mut units = Vec::with_capacity(offsets.len());
    let max_bytes = max_extracted_bytes(file.len());
    let mut extracted_bytes = 0usize;

    for (offset, size) in offsets {
        let end = offset
            .checked_add(size)
            .ok_or_else(|| "MP4 采样偏移溢出".to_owned())?;
        if end > file.len() {
            return Err("MP4 文件不完整或已损坏".into());
        }
        extracted_bytes = extracted_bytes.saturating_add(size);
        if extracted_bytes > max_bytes {
            return Err("MP4 视频轨提取数据量超过上限".into());
        }
        let sample_bytes = &file[offset..end];
        let mut nalus = extract_sample_nalus(sample_bytes, codec_cfg.length_size);
        if nalus.is_empty() {
            continue;
        }
        let mut is_key = false;
        for nalu in &nalus {
            match video_codec {
                VideoCodec::H264 => {
                    let nalu_type = nalu[0] & 31;
                    if nalu_type == 5 {
                        is_key = true;
                    } else if nalu_type == 7 && sps.is_none() {
                        sps = Some(nalu.clone());
                    } else if nalu_type == 8 && pps.is_none() {
                        pps = Some(nalu.clone());
                    }
                }
                VideoCodec::H265 => {
                    if nalu.len() >= 2 {
                        let nalu_type = (nalu[0] >> 1) & 0x3f;
                        if matches!(nalu_type, 16..=21) {
                            is_key = true;
                        } else if nalu_type == 32 && vps.is_none() {
                            vps = Some(nalu.clone());
                        } else if nalu_type == 33 && sps.is_none() {
                            sps = Some(nalu.clone());
                        } else if nalu_type == 34 && pps.is_none() {
                            pps = Some(nalu.clone());
                        }
                    }
                }
            }
        }
        if is_key {
            nalus = ensure_keyframe_param_sets(
                video_codec,
                nalus,
                vps.as_ref(),
                sps.as_ref(),
                pps.as_ref(),
            );
        }
        units.push(OwnedAccessUnit {
            nalus,
            is_key_frame: is_key,
        });
    }

    let sps = sps.ok_or_else(|| format!("MP4 {} 视频轨缺少 SPS 参数集", video_codec.as_str()))?;
    let pps = pps.ok_or_else(|| format!("MP4 {} 视频轨缺少 PPS 参数集", video_codec.as_str()))?;

    if units.is_empty() {
        return Err("MP4 未提取到有效视频帧".into());
    }
    if !units.iter().any(|u| u.is_key_frame) {
        units[0].is_key_frame = true;
    }
    for unit in &mut units {
        if unit.is_key_frame {
            unit.nalus = ensure_keyframe_param_sets(
                video_codec,
                std::mem::take(&mut unit.nalus),
                vps.as_ref(),
                Some(&sps),
                Some(&pps),
            );
        }
    }

    Ok(VideoTrackOutcome::Extracted(ExtractedVideo {
        video_codec,
        vps,
        sps,
        pps,
        units,
        native_fps,
    }))
}

fn ensure_keyframe_param_sets(
    codec: VideoCodec,
    nalus: Vec<Bytes>,
    vps: Option<&Bytes>,
    sps: Option<&Bytes>,
    pps: Option<&Bytes>,
) -> Vec<Bytes> {
    match codec {
        VideoCodec::H264 => {
            let has_sps = nalus.iter().any(|n| !n.is_empty() && n[0] & 31 == 7);
            let has_pps = nalus.iter().any(|n| !n.is_empty() && n[0] & 31 == 8);
            if has_sps && has_pps {
                return nalus;
            }
            let mut full = Vec::with_capacity(nalus.len() + 2);
            if !has_sps && let Some(s) = sps {
                full.push(s.clone());
            }
            if !has_pps && let Some(p) = pps {
                full.push(p.clone());
            }
            full.extend(nalus);
            full
        }
        VideoCodec::H265 => {
            let has_vps = nalus
                .iter()
                .any(|n| n.len() >= 2 && (n[0] >> 1) & 0x3f == 32);
            let has_sps = nalus
                .iter()
                .any(|n| n.len() >= 2 && (n[0] >> 1) & 0x3f == 33);
            let has_pps = nalus
                .iter()
                .any(|n| n.len() >= 2 && (n[0] >> 1) & 0x3f == 34);
            if (has_vps || vps.is_none()) && has_sps && has_pps {
                return nalus;
            }
            let mut full = Vec::with_capacity(nalus.len() + 3);
            if !has_vps && let Some(v) = vps {
                full.push(v.clone());
            }
            if !has_sps && let Some(s) = sps {
                full.push(s.clone());
            }
            if !has_pps && let Some(p) = pps {
                full.push(p.clone());
            }
            full.extend(nalus);
            full
        }
    }
}

fn parse_audio_track(
    file: &[u8],
    top_boxes: &[BoxSlice<'_>],
    trak: &[u8],
    trex_list: &[TrexDefaults],
) -> Result<Option<AudioTrack>, String> {
    let Some(mdia) = find_box(trak, b"mdia") else {
        return Ok(None);
    };
    let Some(minf) = find_box(mdia, b"minf") else {
        return Ok(None);
    };
    let Some(stbl) = find_box(minf, b"stbl") else {
        return Ok(None);
    };
    let Some(stsd) = find_box(stbl, b"stsd") else {
        return Ok(None);
    };
    let Some(audio_cfg) = parse_stsd_audio(stsd) else {
        return Ok(None);
    };

    let (offsets, _) = collect_track_sample_offsets(top_boxes, trak, stbl, trex_list)?;
    if offsets.is_empty() {
        return Ok(None);
    }

    let max_bytes = max_extracted_bytes(file.len());
    match audio_cfg.codec {
        AudioCodec::Aac => {
            let default_ticks = parse_first_stts_delta(stbl)
                .unwrap_or(1024)
                .clamp(128, 4096);
            let mut frames = Vec::with_capacity(offsets.len());
            let mut extracted_bytes = 0usize;
            for (offset, size) in offsets {
                let Some(end) = offset.checked_add(size) else {
                    continue;
                };
                if end > file.len() || size == 0 {
                    continue;
                }
                extracted_bytes = extracted_bytes.saturating_add(size);
                if extracted_bytes > max_bytes {
                    return Err("MP4 音频轨提取数据量超过上限".into());
                }
                frames.push(AudioFrame {
                    data: Bytes::copy_from_slice(&file[offset..end]),
                    duration_ticks: default_ticks,
                });
            }
            if frames.is_empty() {
                return Ok(None);
            }
            let config = if audio_cfg.config.is_empty() {
                Bytes::copy_from_slice(&aac_specific_config(
                    audio_cfg.sample_rate,
                    audio_cfg.channels,
                ))
            } else {
                audio_cfg.config
            };
            Ok(Some(AudioTrack {
                codec: AudioCodec::Aac,
                sample_rate: audio_cfg.sample_rate,
                channels: audio_cfg.channels,
                config,
                frames,
            }))
        }
        AudioCodec::Pcma | AudioCodec::Pcmu => {
            // Re-chunk G.711 samples into standard 20ms RTP frames (160 bytes @ 8kHz mono).
            let chunk_bytes = ((audio_cfg.sample_rate as usize / 50)
                * usize::from(audio_cfg.channels.max(1)))
            .clamp(80, 1024);
            let mut raw = Vec::new();
            let mut extracted_bytes = 0usize;
            for (offset, size) in offsets {
                if let Some(end) = offset.checked_add(size)
                    && end <= file.len()
                {
                    extracted_bytes = extracted_bytes.saturating_add(size);
                    if extracted_bytes > max_bytes {
                        return Err("MP4 音频轨提取数据量超过上限".into());
                    }
                    raw.extend_from_slice(&file[offset..end]);
                }
            }
            if raw.is_empty() {
                return Ok(None);
            }
            let frames: Vec<AudioFrame> = raw
                .chunks(chunk_bytes)
                .filter(|c| !c.is_empty())
                .map(|c| AudioFrame {
                    data: Bytes::copy_from_slice(c),
                    duration_ticks: (c.len() / usize::from(audio_cfg.channels.max(1))).max(1)
                        as u32,
                })
                .collect();
            Ok(Some(AudioTrack {
                codec: audio_cfg.codec,
                sample_rate: audio_cfg.sample_rate,
                channels: audio_cfg.channels,
                config: Bytes::new(),
                frames,
            }))
        }
    }
}

fn parse_first_stts_delta(stbl: &[u8]) -> Option<u32> {
    let stts = find_box(stbl, b"stts")?;
    if stts.len() < 16 {
        return None;
    }
    let delta = u32::from_be_bytes(stts[12..16].try_into().ok()?);
    (delta > 0).then_some(delta)
}

fn extract_sample_nalus(sample_bytes: &[u8], length_size: usize) -> Vec<Bytes> {
    let mut nalus = Vec::new();
    let mut pos = 0usize;
    let mut valid_avcc = true;
    while pos + length_size <= sample_bytes.len() {
        let mut nalu_len = 0usize;
        for b in &sample_bytes[pos..pos + length_size] {
            nalu_len = (nalu_len << 8) | usize::from(*b);
        }
        pos += length_size;
        if nalu_len == 0 || pos + nalu_len > sample_bytes.len() {
            valid_avcc = false;
            break;
        }
        let nalu = &sample_bytes[pos..pos + nalu_len];
        pos += nalu_len;
        if !nalu.is_empty() {
            nalus.push(Bytes::copy_from_slice(nalu));
        }
    }
    if !nalus.is_empty() && valid_avcc {
        return nalus;
    }
    let fallback = annex_b_nalus(sample_bytes);
    if !fallback.is_empty() {
        return fallback.into_iter().map(Bytes::copy_from_slice).collect();
    }
    nalus
}

fn extract_fragment_offsets(
    top_boxes: &[BoxSlice<'_>],
    target_track_id: Option<u32>,
    trex: TrexDefaults,
) -> Result<(Vec<(usize, usize)>, u64), String> {
    let mut out = Vec::new();
    let mut total_duration: u64 = 0;
    let mut total_samples_seen: usize = 0;

    for moof in top_boxes.iter().filter(|b| &b.kind == b"moof") {
        let moof_offset = moof.offset;
        for traf in iter_boxes(moof.payload)
            .into_iter()
            .filter(|b| &b.kind == b"traf")
        {
            let Some(tfhd) = find_box(traf.payload, b"tfhd") else {
                continue;
            };
            if tfhd.len() < 8 {
                continue;
            }
            let flags = u32::from_be_bytes([0, tfhd[1], tfhd[2], tfhd[3]]);
            let track_id = u32::from_be_bytes(tfhd[4..8].try_into().unwrap());
            if let Some(target) = target_track_id
                && track_id != target
            {
                continue;
            }

            let mut p = 8usize;
            let mut base_data_offset = moof_offset;
            if flags & 0x000001 != 0 {
                if p + 8 > tfhd.len() {
                    continue;
                }
                let base_u64 = u64::from_be_bytes(tfhd[p..p + 8].try_into().unwrap());
                base_data_offset =
                    usize::try_from(base_u64).map_err(|_| "MP4 分片基础偏移溢出".to_owned())?;
                p += 8;
            }
            if flags & 0x000002 != 0 {
                p += 4;
            }
            let mut default_duration = trex.default_sample_duration;
            if flags & 0x000008 != 0 {
                if p + 4 > tfhd.len() {
                    continue;
                }
                default_duration = u32::from_be_bytes(tfhd[p..p + 4].try_into().unwrap());
                p += 4;
            }
            let mut default_size = trex.default_sample_size;
            if flags & 0x000010 != 0 {
                if p + 4 > tfhd.len() {
                    continue;
                }
                default_size = u32::from_be_bytes(tfhd[p..p + 4].try_into().unwrap());
                p += 4;
            }
            let _ = p;

            let mut running_offset = base_data_offset;
            for trun in iter_boxes(traf.payload)
                .into_iter()
                .filter(|b| &b.kind == b"trun")
            {
                let d = trun.payload;
                if d.len() < 8 {
                    continue;
                }
                let trun_flags = u32::from_be_bytes([0, d[1], d[2], d[3]]);
                let sample_count = u32::from_be_bytes(d[4..8].try_into().unwrap()) as usize;
                total_samples_seen = total_samples_seen.saturating_add(sample_count);
                if total_samples_seen > MAX_MP4_SAMPLES {
                    return Err("媒体帧数超过上限".into());
                }
                let mut tp = 8usize;
                let mut cur_offset = if trun_flags & 0x000001 != 0 {
                    if tp + 4 > d.len() {
                        continue;
                    }
                    let rel = i32::from_be_bytes(d[tp..tp + 4].try_into().unwrap()) as isize;
                    tp += 4;
                    base_data_offset
                        .checked_add_signed(rel)
                        .ok_or_else(|| "MP4 分片采样偏移无效".to_owned())?
                } else {
                    running_offset
                };
                if trun_flags & 0x000004 != 0 {
                    tp += 4;
                }
                if trun_flags & 0x000F00 == 0 && default_size == 0 {
                    running_offset = cur_offset;
                    continue;
                }

                for _ in 0..sample_count {
                    let dur = if trun_flags & 0x000100 != 0 {
                        if tp + 4 > d.len() {
                            break;
                        }
                        let v = u32::from_be_bytes(d[tp..tp + 4].try_into().unwrap());
                        tp += 4;
                        v
                    } else {
                        default_duration
                    };
                    let size = if trun_flags & 0x000200 != 0 {
                        if tp + 4 > d.len() {
                            break;
                        }
                        let v = u32::from_be_bytes(d[tp..tp + 4].try_into().unwrap()) as usize;
                        tp += 4;
                        v
                    } else {
                        default_size as usize
                    };
                    if trun_flags & 0x000400 != 0 {
                        if tp + 4 > d.len() {
                            break;
                        }
                        tp += 4;
                    }
                    if trun_flags & 0x000800 != 0 {
                        if tp + 4 > d.len() {
                            break;
                        }
                        tp += 4;
                    }
                    if size > 0 {
                        out.push((cur_offset, size));
                        cur_offset = cur_offset
                            .checked_add(size)
                            .ok_or_else(|| "MP4 分片偏移溢出".to_owned())?;
                        total_duration = total_duration.saturating_add(u64::from(dur));
                    }
                }
                running_offset = cur_offset;
            }
        }
    }

    Ok((out, total_duration))
}

struct VideoCodecConfig {
    codec: VideoCodec,
    length_size: usize,
    vps: Option<Bytes>,
    sps: Option<Bytes>,
    pps: Option<Bytes>,
}

enum StsdVideoMatch {
    Supported(VideoCodecConfig),
    OtherVideo(&'static str),
    None,
}

fn parse_stsd_video(stsd: &[u8]) -> Result<StsdVideoMatch, String> {
    if stsd.len() < 8 {
        return Ok(StsdVideoMatch::None);
    }
    let entries = &stsd[8..];
    let mut other_video = None;
    for entry in iter_boxes(entries) {
        if matches!(&entry.kind, b"avc1" | b"avc2" | b"avc3" | b"avc4") {
            if entry.payload.len() <= 78 {
                continue;
            }
            if let Some(avcc) = find_box(&entry.payload[78..], b"avcC") {
                return parse_avcc(avcc).map(StsdVideoMatch::Supported);
            }
        } else if matches!(&entry.kind, b"hvc1" | b"hev1") {
            if entry.payload.len() <= 78 {
                continue;
            }
            if let Some(hvcc) = find_box(&entry.payload[78..], b"hvcC") {
                return parse_hvcc(hvcc).map(StsdVideoMatch::Supported);
            }
        } else if &entry.kind == b"av01" {
            other_video.get_or_insert("AV1");
        } else if matches!(&entry.kind, b"vp09" | b"vp08") {
            other_video.get_or_insert("VP8/VP9");
        } else if &entry.kind == b"mp4v" {
            other_video.get_or_insert("MPEG-4");
        }
    }
    Ok(match other_video {
        Some(codec) => StsdVideoMatch::OtherVideo(codec),
        None => StsdVideoMatch::None,
    })
}

fn parse_avcc(data: &[u8]) -> Result<VideoCodecConfig, String> {
    if data.len() < 7 {
        return Err("MP4 avcC 头长度无效".into());
    }
    let length_size = usize::from((data[4] & 0x03) + 1);
    let num_sps = usize::from(data[5] & 0x1f);
    let mut pos = 6usize;
    let mut sps = None;
    for _ in 0..num_sps {
        if pos + 2 > data.len() {
            return Err("MP4 avcC SPS 数据损坏".into());
        }
        let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        if pos + len > data.len() {
            return Err("MP4 avcC SPS 越界".into());
        }
        if sps.is_none() && len > 0 {
            sps = Some(Bytes::copy_from_slice(&data[pos..pos + len]));
        }
        pos += len;
    }
    let mut pps = None;
    if pos < data.len() {
        let num_pps = usize::from(data[pos]);
        pos += 1;
        for _ in 0..num_pps {
            if pos + 2 > data.len() {
                return Err("MP4 avcC PPS 数据损坏".into());
            }
            let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if pos + len > data.len() {
                return Err("MP4 avcC PPS 越界".into());
            }
            if pps.is_none() && len > 0 {
                pps = Some(Bytes::copy_from_slice(&data[pos..pos + len]));
            }
            pos += len;
        }
    }
    Ok(VideoCodecConfig {
        codec: VideoCodec::H264,
        length_size,
        vps: None,
        sps,
        pps,
    })
}

fn parse_hvcc(data: &[u8]) -> Result<VideoCodecConfig, String> {
    if data.len() < 23 {
        return Err("MP4 hvcC 头长度无效".into());
    }
    let length_size = usize::from((data[21] & 0x03) + 1);
    let num_arrays = usize::from(data[22]);
    let mut pos = 23usize;
    let mut vps = None;
    let mut sps = None;
    let mut pps = None;

    for _ in 0..num_arrays {
        if pos + 3 > data.len() {
            break;
        }
        let nalu_type = data[pos] & 0x3f;
        let num_nalus = u16::from_be_bytes([data[pos + 1], data[pos + 2]]) as usize;
        pos += 3;
        for _ in 0..num_nalus {
            if pos + 2 > data.len() {
                return Err("MP4 hvcC NALU 数据损坏".into());
            }
            let len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            if pos + len > data.len() {
                return Err("MP4 hvcC NALU 越界".into());
            }
            if len > 0 {
                let bytes = Bytes::copy_from_slice(&data[pos..pos + len]);
                match nalu_type {
                    32 if vps.is_none() => vps = Some(bytes),
                    33 if sps.is_none() => sps = Some(bytes),
                    34 if pps.is_none() => pps = Some(bytes),
                    _ => {}
                }
            }
            pos += len;
        }
    }

    Ok(VideoCodecConfig {
        codec: VideoCodec::H265,
        length_size,
        vps,
        sps,
        pps,
    })
}

struct AudioCodecConfig {
    codec: AudioCodec,
    sample_rate: u32,
    channels: u8,
    config: Bytes,
}

fn parse_stsd_audio(stsd: &[u8]) -> Option<AudioCodecConfig> {
    if stsd.len() < 8 {
        return None;
    }
    for entry in iter_boxes(&stsd[8..]) {
        if entry.payload.len() < 28 {
            continue;
        }
        let version = u16::from_be_bytes([entry.payload[8], entry.payload[9]]);
        let (channels, sample_rate) = if version == 2 && entry.payload.len() >= 44 {
            let sr_f64 = f64::from_be_bytes(entry.payload[32..40].try_into().unwrap());
            let sr = if sr_f64.is_finite() && sr_f64 > 0.0 && sr_f64 <= f64::from(u32::MAX) {
                sr_f64.round() as u32
            } else {
                0
            };
            let ch =
                u32::from_be_bytes(entry.payload[40..44].try_into().unwrap()).clamp(1, 8) as u8;
            (ch, sr)
        } else {
            let ch = u16::from_be_bytes([entry.payload[16], entry.payload[17]]).clamp(1, 8) as u8;
            let sr = u32::from(u16::from_be_bytes([entry.payload[24], entry.payload[25]]));
            (ch, sr)
        };
        let child_offset = match version {
            0 => 28,
            1 => 44,
            2 => 64,
            _ => 28,
        };
        let children = entry.payload.get(child_offset..).unwrap_or(&[]);

        match &entry.kind {
            b"mp4a" => {
                let esds = find_box(children, b"esds").or_else(|| {
                    find_box(children, b"wave").and_then(|wave| find_box(wave, b"esds"))
                });
                let asc = esds.and_then(parse_esds_asc);
                let (sr, ch, config) = if let Some(asc_bytes) = asc {
                    let (asr, ach) = parse_aac_specific_config(&asc_bytes)
                        .unwrap_or((if sample_rate > 0 { sample_rate } else { 48_000 }, channels));
                    (asr, ach, asc_bytes)
                } else {
                    let sr = if sample_rate > 0 { sample_rate } else { 48_000 };
                    (
                        sr,
                        channels,
                        Bytes::copy_from_slice(&aac_specific_config(sr, channels)),
                    )
                };
                return Some(AudioCodecConfig {
                    codec: AudioCodec::Aac,
                    sample_rate: sr,
                    channels: ch,
                    config,
                });
            }
            b"alaw" => {
                return Some(AudioCodecConfig {
                    codec: AudioCodec::Pcma,
                    sample_rate: if sample_rate > 0 { sample_rate } else { 8000 },
                    channels,
                    config: Bytes::new(),
                });
            }
            b"ulaw" => {
                return Some(AudioCodecConfig {
                    codec: AudioCodec::Pcmu,
                    sample_rate: if sample_rate > 0 { sample_rate } else { 8000 },
                    channels,
                    config: Bytes::new(),
                });
            }
            _ => {}
        }
    }
    None
}

fn read_mp4_descr_len(data: &[u8], pos: &mut usize) -> Option<usize> {
    let mut len = 0usize;
    for _ in 0..4 {
        if *pos >= data.len() {
            return None;
        }
        let b = data[*pos];
        *pos += 1;
        len = (len << 7) | usize::from(b & 0x7f);
        if b & 0x80 == 0 {
            return Some(len);
        }
    }
    Some(len)
}

fn parse_esds_asc(esds: &[u8]) -> Option<Bytes> {
    if esds.len() < 8 {
        return None;
    }
    let mut pos = 4usize; // Skip FullBox version + flags
    while pos < esds.len() {
        let tag = esds[pos];
        pos += 1;
        let len = read_mp4_descr_len(esds, &mut pos)?;
        let end = pos.checked_add(len)?.min(esds.len());
        match tag {
            0x03 => {
                // ES_DescrTag: 2B ES_ID + 1B flags
                if pos + 3 > end {
                    return None;
                }
                let flags = esds[pos + 2];
                pos += 3;
                if flags & 0x80 != 0 {
                    pos = pos.saturating_add(2);
                }
                if flags & 0x40 != 0 && pos < end {
                    let url_len = usize::from(esds[pos]);
                    pos = pos.saturating_add(1 + url_len);
                }
                if flags & 0x20 != 0 {
                    pos = pos.saturating_add(2);
                }
            }
            0x04 => {
                // DecoderConfigDescrTag: 1B objectType + 12B fixed fields
                if pos + 13 > end {
                    return None;
                }
                let object_type = esds[pos];
                // 0x40 = MPEG-4 Audio (AAC), 0x67 = MPEG-2 AAC-LC
                if object_type != 0x40 && object_type != 0x67 {
                    return None;
                }
                pos += 13;
            }
            0x05 => {
                // DecSpecificInfoTag => AudioSpecificConfig
                if end > pos {
                    return Some(Bytes::copy_from_slice(&esds[pos..end]));
                }
                return None;
            }
            _ => {
                pos = end;
            }
        }
    }
    None
}

fn parse_stsz(data: &[u8]) -> Result<Vec<usize>, String> {
    if data.len() < 12 {
        return Err("MP4 stsz 长度无效".into());
    }
    let default_size = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let count = u32::from_be_bytes(data[8..12].try_into().unwrap()) as usize;
    if count > MAX_MP4_SAMPLES {
        return Err("媒体帧数超过上限".into());
    }
    if default_size != 0 {
        return Ok(vec![default_size; count]);
    }
    if data.len() < 12 + count * 4 {
        return Err("MP4 stsz 数据不完整".into());
    }
    let mut sizes = Vec::with_capacity(count);
    for chunk in data[12..12 + count * 4].as_chunks::<4>().0 {
        sizes.push(u32::from_be_bytes(*chunk) as usize);
    }
    Ok(sizes)
}

fn parse_stco(data: &[u8]) -> Result<Vec<usize>, String> {
    if data.len() < 8 {
        return Err("MP4 stco 长度无效".into());
    }
    let count = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let Some(end) = count.checked_mul(4).and_then(|n| n.checked_add(8)) else {
        return Err("MP4 stco 数据不完整".into());
    };
    if data.len() < end {
        return Err("MP4 stco 数据不完整".into());
    }
    Ok(data[8..end]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_be_bytes(*c) as usize)
        .collect())
}

fn parse_co64(data: &[u8]) -> Result<Vec<usize>, String> {
    if data.len() < 8 {
        return Err("MP4 co64 长度无效".into());
    }
    let count = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let Some(end) = count.checked_mul(8).and_then(|n| n.checked_add(8)) else {
        return Err("MP4 co64 数据不完整".into());
    };
    if data.len() < end {
        return Err("MP4 co64 数据不完整".into());
    }
    data[8..end]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| {
            usize::try_from(u64::from_be_bytes(*c)).map_err(|_| "MP4 co64 偏移溢出".to_owned())
        })
        .collect()
}

struct StscEntry {
    first_chunk: usize,
    samples_per_chunk: usize,
}

fn parse_stsc(data: &[u8]) -> Result<Vec<StscEntry>, String> {
    if data.len() < 8 {
        return Err("MP4 stsc 长度无效".into());
    }
    let count = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let Some(end) = count.checked_mul(12).and_then(|n| n.checked_add(8)) else {
        return Err("MP4 stsc 数据不完整".into());
    };
    if data.len() < end {
        return Err("MP4 stsc 数据不完整".into());
    }
    let mut entries = Vec::with_capacity(count);
    for chunk in data[8..end].as_chunks::<12>().0 {
        let first_chunk = u32::from_be_bytes(chunk[0..4].try_into().unwrap()) as usize;
        let samples_per_chunk = u32::from_be_bytes(chunk[4..8].try_into().unwrap()) as usize;
        entries.push(StscEntry {
            first_chunk,
            samples_per_chunk,
        });
    }
    Ok(entries)
}

fn expand_sample_offsets(
    sample_sizes: &[usize],
    chunk_offsets: &[usize],
    stsc: &[StscEntry],
) -> Result<Vec<(usize, usize)>, String> {
    let mut prev_first_chunk = 0usize;
    for entry in stsc {
        if entry.first_chunk == 0 || entry.first_chunk <= prev_first_chunk {
            return Err("MP4 stsc 分块索引无效或非严格递增".into());
        }
        prev_first_chunk = entry.first_chunk;
    }

    let mut out = Vec::with_capacity(sample_sizes.len());
    let mut sample_idx = 0usize;
    let total_chunks = chunk_offsets.len();
    for (entry_idx, entry) in stsc.iter().enumerate() {
        let start_chunk = entry.first_chunk.saturating_sub(1).min(total_chunks);
        let end_chunk = stsc
            .get(entry_idx + 1)
            .map(|next| next.first_chunk.saturating_sub(1))
            .unwrap_or(total_chunks)
            .min(total_chunks);
        if entry.samples_per_chunk == 0 || start_chunk >= end_chunk {
            continue;
        }
        for &chunk_offset in &chunk_offsets[start_chunk..end_chunk] {
            let mut offset = chunk_offset;
            for _ in 0..entry.samples_per_chunk {
                if sample_idx >= sample_sizes.len() {
                    return Ok(out);
                }
                let size = sample_sizes[sample_idx];
                out.push((offset, size));
                offset = offset
                    .checked_add(size)
                    .ok_or_else(|| "MP4 偏移溢出".to_owned())?;
                sample_idx += 1;
            }
        }
    }
    Ok(out)
}

fn estimate_fps(
    mdia: &[u8],
    stbl: &[u8],
    sample_count: usize,
    frag_duration_sum: u64,
) -> Option<u32> {
    let mdhd = find_box(mdia, b"mdhd")?;
    let (timescale, duration) = match *mdhd.first()? {
        0 => {
            let ts = u32::from_be_bytes(mdhd.get(12..16)?.try_into().ok()?);
            let dur = u32::from_be_bytes(mdhd.get(16..20)?.try_into().ok()?);
            let dur = if dur == u32::MAX { 0 } else { u64::from(dur) };
            (u64::from(ts), dur)
        }
        1 => {
            let ts = u32::from_be_bytes(mdhd.get(20..24)?.try_into().ok()?);
            let dur = u64::from_be_bytes(mdhd.get(24..32)?.try_into().ok()?);
            let dur = if dur == u64::MAX { 0 } else { dur };
            (u64::from(ts), dur)
        }
        _ => return None,
    };
    let effective_duration = if duration > 0 {
        duration
    } else {
        frag_duration_sum
    };
    if timescale > 0 && effective_duration > 0 && sample_count > 0 {
        let fps =
            (sample_count as f64 * timescale as f64 / effective_duration as f64).round() as u32;
        if fps > 0 {
            return Some(fps);
        }
    }
    let stts = find_box(stbl, b"stts")?;
    if stts.len() >= 16 && timescale > 0 {
        let delta = u32::from_be_bytes(stts[12..16].try_into().ok()?);
        if delta > 0 {
            return Some((timescale / u64::from(delta)).max(1) as u32);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn extract_fragment_offsets_handles_signed_overflow_and_zero_size_trun_cap() {
        // Case 1: base_data_offset = u64::MAX with positive rel = +1 must error, not panic/wrap.
        let mut tfhd_payload = vec![0, 0, 0, 0x01]; // flags = base_data_offset_present
        tfhd_payload.extend_from_slice(&1u32.to_be_bytes()); // track_id = 1
        tfhd_payload.extend_from_slice(&u64::MAX.to_be_bytes());

        let mut trun_payload = vec![0, 0, 0, 0x01]; // flags = data_offset_present
        trun_payload.extend_from_slice(&1u32.to_be_bytes()); // sample_count = 1
        trun_payload.extend_from_slice(&1i32.to_be_bytes()); // rel = +1

        let mut traf_payload = make_box(b"tfhd", &tfhd_payload);
        traf_payload.extend_from_slice(&make_box(b"trun", &trun_payload));
        let moof_payload = make_box(b"traf", &traf_payload);
        let moof_box = make_box(b"moof", &moof_payload);
        let top = iter_boxes(&moof_box);
        assert!(extract_fragment_offsets(&top, Some(1), TrexDefaults::default()).is_err());

        // Case 2: base_data_offset = (isize::MAX as u64) + 1 with rel = i32::MIN must NOT panic.
        let mut tfhd_payload2 = vec![0, 0, 0, 0x01];
        tfhd_payload2.extend_from_slice(&1u32.to_be_bytes());
        tfhd_payload2.extend_from_slice(&((isize::MAX as u64) + 1).to_be_bytes());

        let mut trun_payload2 = vec![0, 0, 0, 0x01];
        trun_payload2.extend_from_slice(&1u32.to_be_bytes());
        trun_payload2.extend_from_slice(&i32::MIN.to_be_bytes());

        let mut traf2 = make_box(b"tfhd", &tfhd_payload2);
        traf2.extend_from_slice(&make_box(b"trun", &trun_payload2));
        let moof2 = make_box(b"moof", &make_box(b"traf", &traf2));
        let top2 = iter_boxes(&moof2);
        let res2 = extract_fragment_offsets(&top2, Some(1), TrexDefaults::default());
        assert!(res2.is_ok());

        // Case 3: multiple zero-size trun boxes exceeding 500_000 total samples must error.
        let mut tfhd3 = vec![0, 0, 0, 0x00];
        tfhd3.extend_from_slice(&1u32.to_be_bytes());
        let mut trun3 = vec![0, 0, 0, 0x00];
        trun3.extend_from_slice(&300_000u32.to_be_bytes());
        let mut traf3 = make_box(b"tfhd", &tfhd3);
        traf3.extend_from_slice(&make_box(b"trun", &trun3));
        traf3.extend_from_slice(&make_box(b"trun", &trun3));
        let moof3 = make_box(b"moof", &make_box(b"traf", &traf3));
        let top3 = iter_boxes(&moof3);
        assert!(extract_fragment_offsets(&top3, Some(1), TrexDefaults::default()).is_err());
    }

    #[test]
    fn expand_sample_offsets_rejects_non_monotonic_stsc_and_skips_zero_spc() {
        let non_mono = [
            StscEntry {
                first_chunk: 2,
                samples_per_chunk: 1,
            },
            StscEntry {
                first_chunk: 2,
                samples_per_chunk: 1,
            },
        ];
        assert!(expand_sample_offsets(&[10, 10], &[0, 100], &non_mono).is_err());

        let zero_first = [StscEntry {
            first_chunk: 0,
            samples_per_chunk: 1,
        }];
        assert!(expand_sample_offsets(&[10], &[0], &zero_first).is_err());

        let with_zero_spc = [
            StscEntry {
                first_chunk: 1,
                samples_per_chunk: 0,
            },
            StscEntry {
                first_chunk: 2,
                samples_per_chunk: 2,
            },
        ];
        let offsets = expand_sample_offsets(&[4, 5], &[0, 100], &with_zero_spc).unwrap();
        assert_eq!(offsets, vec![(100, 4), (104, 5)]);
    }

    #[test]
    fn parse_stsd_audio_reads_quicktime_v2_sample_rate_and_channels() {
        let mut entry = vec![0u8; 64];
        entry[8..10].copy_from_slice(&2u16.to_be_bytes()); // version = 2
        entry[16..18].copy_from_slice(&3u16.to_be_bytes()); // always3
        entry[24..26].copy_from_slice(&1u16.to_be_bytes()); // always65536 high word
        entry[32..40].copy_from_slice(&44_100.0f64.to_be_bytes()); // audioSampleRate
        entry[40..44].copy_from_slice(&2u32.to_be_bytes()); // numAudioChannels
        let alaw = make_box(b"alaw", &entry);
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&alaw);

        let cfg = parse_stsd_audio(&stsd).unwrap();
        assert_eq!(cfg.codec, AudioCodec::Pcma);
        assert_eq!(cfg.sample_rate, 44_100);
        assert_eq!(cfg.channels, 2);
    }

    #[test]
    fn tkhd_and_mdhd_strict_version_and_unknown_duration_sentinel() {
        // Truncated v1 tkhd (20 bytes < 24) must return None instead of falling back to v0.
        let mut bad_tkhd = vec![0u8; 20];
        bad_tkhd[0] = 1;
        bad_tkhd[12..16].copy_from_slice(&99u32.to_be_bytes());
        assert_eq!(parse_tkhd_track_id(&make_box(b"tkhd", &bad_tkhd)), None);

        // Valid v1 tkhd (24 bytes) reads track_id at 20..24.
        let mut ok_tkhd = vec![0u8; 24];
        ok_tkhd[0] = 1;
        ok_tkhd[20..24].copy_from_slice(&7u32.to_be_bytes());
        assert_eq!(parse_tkhd_track_id(&make_box(b"tkhd", &ok_tkhd)), Some(7));

        // mdhd v0 with duration == u32::MAX must fall back to frag_duration_sum.
        let mut mdhd_v0 = vec![0u8; 20];
        mdhd_v0[0] = 0;
        mdhd_v0[12..16].copy_from_slice(&90_000u32.to_be_bytes());
        mdhd_v0[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        let mdia_v0 = make_box(b"mdhd", &mdhd_v0);
        // 30 samples over 90_000 ticks (1s) => 30 fps
        assert_eq!(estimate_fps(&mdia_v0, &[], 30, 90_000), Some(30));

        // mdhd v1 with duration == u64::MAX must fall back to frag_duration_sum.
        let mut mdhd_v1 = vec![0u8; 32];
        mdhd_v1[0] = 1;
        mdhd_v1[20..24].copy_from_slice(&90_000u32.to_be_bytes());
        mdhd_v1[24..32].copy_from_slice(&u64::MAX.to_be_bytes());
        let mdia_v1 = make_box(b"mdhd", &mdhd_v1);
        assert_eq!(estimate_fps(&mdia_v1, &[], 25, 90_000), Some(25));

        // Truncated v1 mdhd (20 bytes < 32) must return None.
        let mut bad_mdhd = vec![0u8; 20];
        bad_mdhd[0] = 1;
        bad_mdhd[12..16].copy_from_slice(&90_000u32.to_be_bytes());
        bad_mdhd[16..20].copy_from_slice(&90_000u32.to_be_bytes());
        assert_eq!(
            estimate_fps(&make_box(b"mdhd", &bad_mdhd), &[], 25, 90_000),
            None
        );
    }

    #[test]
    fn parse_video_track_rejects_overlapping_offsets_oom_amplification() {
        // Minimal valid H.264 avcC with SPS + PPS and 100 KB mdat sample repeated 1000 times
        // (> 64 MiB cumulative limit).
        let sps = [0x67u8, 0x42, 0xe0, 0x1e];
        let pps = [0x68u8, 0xce, 0x38, 0x80];
        let mut avcc = vec![1, 0x42, 0xe0, 0x1e, 0xff, 0xe1];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&sps);
        avcc.push(1);
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&pps);

        let mut avc1_payload = vec![0u8; 78];
        avc1_payload.extend_from_slice(&make_box(b"avcC", &avcc));
        let mut stsd_payload = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd_payload.extend_from_slice(&make_box(b"avc1", &avc1_payload));

        let sample_size: u32 = 100_000;
        let sample_count: u32 = 700; // 70 MB > 64 MiB limit
        let mut stsz = vec![0, 0, 0, 0];
        stsz.extend_from_slice(&sample_size.to_be_bytes());
        stsz.extend_from_slice(&sample_count.to_be_bytes());

        // 700 chunks all pointing to offset 0 (overlapping!)
        let mut stco = vec![0, 0, 0, 0];
        stco.extend_from_slice(&sample_count.to_be_bytes());
        for _ in 0..sample_count {
            stco.extend_from_slice(&0u32.to_be_bytes());
        }

        let mut stsc = vec![0, 0, 0, 0];
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());

        let mut stbl_payload = make_box(b"stsd", &stsd_payload);
        stbl_payload.extend_from_slice(&make_box(b"stsz", &stsz));
        stbl_payload.extend_from_slice(&make_box(b"stco", &stco));
        stbl_payload.extend_from_slice(&make_box(b"stsc", &stsc));
        let minf = make_box(b"minf", &make_box(b"stbl", &stbl_payload));
        let mdia = make_box(b"mdia", &minf);
        let trak_payload = mdia;

        let fake_file = vec![0u8; sample_size as usize];
        let res = parse_video_track(&fake_file, &[], &trak_payload, &[]);
        assert!(res.is_err());
    }
}
