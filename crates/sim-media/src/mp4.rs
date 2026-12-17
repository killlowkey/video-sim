//! Pure-Rust H.264 extractor for ISO BMFF (.mp4 / .mov) files, including fragmented MP4 (fMP4).

use crate::{OwnedAccessUnit, annex_b_nalus};

pub struct ExtractedMp4 {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    pub units: Vec<OwnedAccessUnit>,
    pub native_fps: u32,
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
            let size64 = u64::from_be_bytes(slice[8..16].try_into().unwrap()) as usize;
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

pub fn extract_h264(data: &[u8]) -> Result<ExtractedMp4, String> {
    let top_boxes = iter_boxes(data);
    let moov = top_boxes
        .iter()
        .find(|b| &b.kind == b"moov")
        .map(|b| b.payload)
        .ok_or_else(|| "MP4 缺少 moov 索引，暂不支持".to_owned())?;

    let trex_defaults = parse_mvex_trex(moov);
    let mut non_h264_codec: Option<&'static str> = None;

    for trak in iter_boxes(moov).into_iter().filter(|b| &b.kind == b"trak") {
        match parse_video_track(data, &top_boxes, trak.payload, &trex_defaults)? {
            TrackOutcome::Extracted(extracted) => return Ok(extracted),
            TrackOutcome::OtherVideoCodec(codec) => {
                non_h264_codec.get_or_insert(codec);
            }
            TrackOutcome::NotVideo => {}
        }
    }

    if let Some(codec) = non_h264_codec {
        return Err(format!("该 MP4 视频编码为 {codec}，当前仅支持 H.264 (AVC)"));
    }
    Err("MP4 文件中未找到 H.264 (AVC) 视频轨".into())
}

enum TrackOutcome {
    Extracted(ExtractedMp4),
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
        // FullBox (4) + track_ID (4) + default_sample_description_index (4)
        // + default_sample_duration (4) + default_sample_size (4) + default_sample_flags (4)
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
    if tkhd.is_empty() {
        return None;
    }
    let version = tkhd[0];
    if version == 1 && tkhd.len() >= 24 {
        Some(u32::from_be_bytes(tkhd[20..24].try_into().ok()?))
    } else if tkhd.len() >= 16 {
        Some(u32::from_be_bytes(tkhd[12..16].try_into().ok()?))
    } else {
        None
    }
}

fn parse_video_track(
    file: &[u8],
    top_boxes: &[BoxSlice<'_>],
    trak: &[u8],
    trex_list: &[TrexDefaults],
) -> Result<TrackOutcome, String> {
    let Some(mdia) = find_box(trak, b"mdia") else {
        return Ok(TrackOutcome::NotVideo);
    };
    let Some(minf) = find_box(mdia, b"minf") else {
        return Ok(TrackOutcome::NotVideo);
    };
    let Some(stbl) = find_box(minf, b"stbl") else {
        return Ok(TrackOutcome::NotVideo);
    };
    let Some(stsd) = find_box(stbl, b"stsd") else {
        return Ok(TrackOutcome::NotVideo);
    };
    let avcc = match parse_stsd_avcc(stsd)? {
        StsdMatch::Avcc(info) => info,
        StsdMatch::OtherVideo(codec) => return Ok(TrackOutcome::OtherVideoCodec(codec)),
        StsdMatch::None => return Ok(TrackOutcome::NotVideo),
    };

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
                return Err("MP4 视频轨缺少 stco/co64".into());
            };
            let stsc = parse_stsc(
                find_box(stbl, b"stsc").ok_or_else(|| "MP4 视频轨缺少 stsc".to_owned())?,
            )?;
            offsets = expand_sample_offsets(&sample_sizes, &chunk_offsets, &stsc)?;
        }
    }

    // Fragmented MP4 (fMP4): samples live in top-level `moof` + `mdat` boxes.
    if offsets.is_empty() {
        let track_id = parse_tkhd_track_id(trak);
        let trex = track_id
            .and_then(|id| trex_list.iter().find(|t| t.track_id == id).copied())
            .unwrap_or_default();
        let (frag_offsets, dur_sum) = extract_fragment_offsets(top_boxes, track_id, trex)?;
        offsets = frag_offsets;
        frag_duration_sum = dur_sum;
    }

    if offsets.is_empty() {
        return Err("MP4 视频轨没有有效帧".into());
    }

    let native_fps = estimate_fps(mdia, stbl, offsets.len(), frag_duration_sum)
        .unwrap_or(25)
        .clamp(1, 60);

    let mut sps = avcc.sps;
    let mut pps = avcc.pps;
    let mut units = Vec::with_capacity(offsets.len());

    for (offset, size) in offsets {
        let end = offset
            .checked_add(size)
            .ok_or_else(|| "MP4 采样偏移溢出".to_owned())?;
        if end > file.len() {
            return Err("MP4 文件不完整或已损坏".into());
        }
        let sample_bytes = &file[offset..end];
        let mut nalus = extract_sample_nalus(sample_bytes, avcc.length_size);
        if nalus.is_empty() {
            continue;
        }
        let mut is_key = false;
        for nalu in &nalus {
            let nalu_type = nalu[0] & 31;
            if nalu_type == 5 {
                is_key = true;
            } else if nalu_type == 7 && sps.is_none() {
                sps = Some(nalu.clone());
            } else if nalu_type == 8 && pps.is_none() {
                pps = Some(nalu.clone());
            }
        }
        if is_key {
            let has_sps = nalus.iter().any(|n| n[0] & 31 == 7);
            let has_pps = nalus.iter().any(|n| n[0] & 31 == 8);
            let mut full = Vec::with_capacity(nalus.len() + 2);
            if !has_sps && let Some(ref s) = sps {
                full.push(s.clone());
            }
            if !has_pps && let Some(ref p) = pps {
                full.push(p.clone());
            }
            full.extend(nalus);
            nalus = full;
        }
        units.push(OwnedAccessUnit {
            nalus,
            is_key_frame: is_key,
        });
    }

    let sps = sps.ok_or_else(|| "MP4 视频轨缺少 H.264 SPS 参数集".to_owned())?;
    let pps = pps.ok_or_else(|| "MP4 视频轨缺少 H.264 PPS 参数集".to_owned())?;

    if units.is_empty() {
        return Err("MP4 未提取到有效 H.264 帧".into());
    }
    if !units.iter().any(|u| u.is_key_frame) {
        units[0].is_key_frame = true;
    }
    // Ensure every keyframe carries SPS/PPS (covers in-band avc3 where SPS/PPS appeared later).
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

    Ok(TrackOutcome::Extracted(ExtractedMp4 {
        sps,
        pps,
        units,
        native_fps,
    }))
}

fn extract_sample_nalus(sample_bytes: &[u8], length_size: usize) -> Vec<Vec<u8>> {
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
            nalus.push(nalu.to_vec());
        }
    }
    if !nalus.is_empty() && valid_avcc {
        return nalus;
    }
    // Fallback for non-standard MP4s storing Annex-B start codes inside samples.
    let fallback = annex_b_nalus(sample_bytes);
    if !fallback.is_empty() {
        return fallback.into_iter().map(|n| n.to_vec()).collect();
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
                base_data_offset = u64::from_be_bytes(tfhd[p..p + 8].try_into().unwrap()) as usize;
                p += 8;
            }
            if flags & 0x000002 != 0 {
                p += 4; // sample_description_index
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
                if out.len().saturating_add(sample_count) > 500_000 {
                    return Err("视频帧数超过上限".into());
                }
                let mut tp = 8usize;
                let mut cur_offset = if trun_flags & 0x000001 != 0 {
                    if tp + 4 > d.len() {
                        continue;
                    }
                    let rel = i32::from_be_bytes(d[tp..tp + 4].try_into().unwrap()) as isize;
                    tp += 4;
                    let computed = (base_data_offset as isize) + rel;
                    if computed < 0 {
                        return Err("MP4 分片采样偏移无效".into());
                    }
                    computed as usize
                } else {
                    running_offset
                };
                if trun_flags & 0x000004 != 0 {
                    tp += 4; // first_sample_flags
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
                        tp += 4; // sample_flags
                    }
                    if trun_flags & 0x000800 != 0 {
                        if tp + 4 > d.len() {
                            break;
                        }
                        tp += 4; // sample_composition_time_offset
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

struct AvccInfo {
    length_size: usize,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

enum StsdMatch {
    Avcc(AvccInfo),
    OtherVideo(&'static str),
    None,
}

fn parse_stsd_avcc(stsd: &[u8]) -> Result<StsdMatch, String> {
    if stsd.len() < 8 {
        return Ok(StsdMatch::None);
    }
    let entries = &stsd[8..];
    let mut other_video = None;
    for entry in iter_boxes(entries) {
        if matches!(&entry.kind, b"avc1" | b"avc2" | b"avc3" | b"avc4") {
            // VisualSampleEntry has 78 bytes of fixed fields before child boxes
            if entry.payload.len() <= 78 {
                continue;
            }
            if let Some(avcc) = find_box(&entry.payload[78..], b"avcC") {
                return parse_avcc(avcc).map(StsdMatch::Avcc);
            }
        } else if matches!(&entry.kind, b"hvc1" | b"hev1") {
            other_video.get_or_insert("H.265 (HEVC)");
        } else if &entry.kind == b"av01" {
            other_video.get_or_insert("AV1");
        } else if matches!(&entry.kind, b"vp09" | b"vp08") {
            other_video.get_or_insert("VP8/VP9");
        } else if &entry.kind == b"mp4v" {
            other_video.get_or_insert("MPEG-4");
        }
    }
    Ok(match other_video {
        Some(codec) => StsdMatch::OtherVideo(codec),
        None => StsdMatch::None,
    })
}

fn parse_avcc(data: &[u8]) -> Result<AvccInfo, String> {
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
            sps = Some(data[pos..pos + len].to_vec());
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
                pps = Some(data[pos..pos + len].to_vec());
            }
            pos += len;
        }
    }
    Ok(AvccInfo {
        length_size,
        sps,
        pps,
    })
}

fn parse_stsz(data: &[u8]) -> Result<Vec<usize>, String> {
    if data.len() < 12 {
        return Err("MP4 stsz 长度无效".into());
    }
    let default_size = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    let count = u32::from_be_bytes(data[8..12].try_into().unwrap()) as usize;
    if count > 500_000 {
        return Err("视频帧数超过上限".into());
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
    if data.len() < 8 + count * 4 {
        return Err("MP4 stco 数据不完整".into());
    }
    Ok(data[8..8 + count * 4]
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
    if data.len() < 8 + count * 8 {
        return Err("MP4 co64 数据不完整".into());
    }
    Ok(data[8..8 + count * 8]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_be_bytes(*c) as usize)
        .collect())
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
    if data.len() < 8 + count * 12 {
        return Err("MP4 stsc 数据不完整".into());
    }
    let mut entries = Vec::with_capacity(count);
    for chunk in data[8..8 + count * 12].as_chunks::<12>().0 {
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
        if start_chunk >= end_chunk {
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
    if mdhd.is_empty() {
        return None;
    }
    let version = mdhd[0];
    let (timescale, duration) = if version == 1 && mdhd.len() >= 32 {
        let ts = u32::from_be_bytes(mdhd[20..24].try_into().ok()?);
        let dur = u64::from_be_bytes(mdhd[24..32].try_into().ok()?);
        (u64::from(ts), dur)
    } else if mdhd.len() >= 20 {
        let ts = u32::from_be_bytes(mdhd[12..16].try_into().ok()?);
        let dur = u32::from_be_bytes(mdhd[16..20].try_into().ok()?);
        (u64::from(ts), u64::from(dur))
    } else {
        return None;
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
