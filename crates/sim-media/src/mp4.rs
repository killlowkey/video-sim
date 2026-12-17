//! Pure-Rust H.264 extractor for ISO BMFF (.mp4 / .mov) files.

use crate::OwnedAccessUnit;

pub struct ExtractedMp4 {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    pub units: Vec<OwnedAccessUnit>,
    pub native_fps: u32,
}

#[derive(Clone, Copy)]
struct BoxSlice<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
}

fn iter_boxes(mut data: &[u8]) -> Vec<BoxSlice<'_>> {
    let mut out = Vec::new();
    while data.len() >= 8 {
        let size32 = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let kind = [data[4], data[5], data[6], data[7]];
        let (header, total) = if size32 == 1 {
            if data.len() < 16 {
                break;
            }
            let size64 = u64::from_be_bytes(data[8..16].try_into().unwrap()) as usize;
            if size64 < 16 || size64 > data.len() {
                break;
            }
            (16, size64)
        } else if size32 == 0 {
            (8, data.len())
        } else {
            if size32 < 8 || size32 > data.len() {
                break;
            }
            (8, size32)
        };
        out.push(BoxSlice {
            kind,
            payload: &data[header..total],
        });
        data = &data[total..];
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
    data.len() >= 12 && &data[4..8] == b"ftyp"
}

pub fn extract_h264(data: &[u8]) -> Result<ExtractedMp4, String> {
    let moov = find_box(data, b"moov").ok_or_else(|| "MP4 缺少 moov 索引，暂不支持".to_owned())?;
    for trak in iter_boxes(moov).into_iter().filter(|b| &b.kind == b"trak") {
        if let Some(extracted) = parse_video_track(data, trak.payload)? {
            return Ok(extracted);
        }
    }
    Err("MP4 文件中未找到 H.264 (AVC) 视频轨".into())
}

fn parse_video_track(file: &[u8], trak: &[u8]) -> Result<Option<ExtractedMp4>, String> {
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
    let Some(avcc) = parse_stsd_avcc(stsd)? else {
        return Ok(None);
    };

    let sample_sizes =
        parse_stsz(find_box(stbl, b"stsz").ok_or_else(|| "MP4 视频轨缺少 stsz".to_owned())?)?;
    let chunk_offsets = if let Some(stco) = find_box(stbl, b"stco") {
        parse_stco(stco)?
    } else if let Some(co64) = find_box(stbl, b"co64") {
        parse_co64(co64)?
    } else {
        return Err("MP4 视频轨缺少 stco/co64".into());
    };
    let stsc =
        parse_stsc(find_box(stbl, b"stsc").ok_or_else(|| "MP4 视频轨缺少 stsc".to_owned())?)?;

    let native_fps = estimate_fps(mdia, stbl, sample_sizes.len())
        .unwrap_or(25)
        .clamp(1, 60);

    let offsets = expand_sample_offsets(&sample_sizes, &chunk_offsets, &stsc)?;
    if offsets.is_empty() {
        return Err("MP4 视频轨没有有效帧".into());
    }

    let mut units = Vec::with_capacity(offsets.len());
    for (offset, size) in offsets {
        let end = offset
            .checked_add(size)
            .ok_or_else(|| "MP4 采样偏移溢出".to_owned())?;
        if end > file.len() {
            return Err("MP4 文件不完整或已损坏".into());
        }
        let sample_bytes = &file[offset..end];
        let mut nalus = Vec::new();
        let mut is_key = false;
        let mut pos = 0usize;
        while pos + avcc.length_size <= sample_bytes.len() {
            let mut nalu_len = 0usize;
            for b in &sample_bytes[pos..pos + avcc.length_size] {
                nalu_len = (nalu_len << 8) | usize::from(*b);
            }
            pos += avcc.length_size;
            if nalu_len == 0 || pos + nalu_len > sample_bytes.len() {
                break;
            }
            let nalu = &sample_bytes[pos..pos + nalu_len];
            pos += nalu_len;
            let nalu_type = nalu[0] & 31;
            if nalu_type == 5 {
                is_key = true;
            }
            nalus.push(nalu.to_vec());
        }
        if nalus.is_empty() {
            continue;
        }
        if is_key {
            let has_sps = nalus.iter().any(|n| n[0] & 31 == 7);
            let has_pps = nalus.iter().any(|n| n[0] & 31 == 8);
            let mut full = Vec::with_capacity(nalus.len() + 2);
            if !has_sps {
                full.push(avcc.sps.clone());
            }
            if !has_pps {
                full.push(avcc.pps.clone());
            }
            full.extend(nalus);
            nalus = full;
        }
        units.push(OwnedAccessUnit {
            nalus,
            is_key_frame: is_key,
        });
    }

    if units.is_empty() {
        return Err("MP4 未提取到有效 H.264 帧".into());
    }
    if !units.iter().any(|u| u.is_key_frame) {
        units[0].is_key_frame = true;
        units[0].nalus.insert(0, avcc.pps.clone());
        units[0].nalus.insert(0, avcc.sps.clone());
    }

    Ok(Some(ExtractedMp4 {
        sps: avcc.sps,
        pps: avcc.pps,
        units,
        native_fps,
    }))
}

struct AvccInfo {
    length_size: usize,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

fn parse_stsd_avcc(stsd: &[u8]) -> Result<Option<AvccInfo>, String> {
    if stsd.len() < 8 {
        return Ok(None);
    }
    let entries = &stsd[8..];
    for entry in iter_boxes(entries) {
        if &entry.kind != b"avc1" && &entry.kind != b"avc3" {
            continue;
        }
        // VisualSampleEntry has 78 bytes of fixed fields before child boxes
        if entry.payload.len() <= 78 {
            continue;
        }
        if let Some(avcc) = find_box(&entry.payload[78..], b"avcC") {
            return parse_avcc(avcc).map(Some);
        }
    }
    Ok(None)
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
    if pos >= data.len() {
        return Err("MP4 avcC 缺少 PPS".into());
    }
    let num_pps = usize::from(data[pos]);
    pos += 1;
    let mut pps = None;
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
    Ok(AvccInfo {
        length_size,
        sps: sps.ok_or_else(|| "MP4 avcC 缺少 SPS".to_owned())?,
        pps: pps.ok_or_else(|| "MP4 avcC 缺少 PPS".to_owned())?,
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
        let start_chunk = entry.first_chunk.saturating_sub(1);
        let end_chunk = stsc
            .get(entry_idx + 1)
            .map(|next| next.first_chunk.saturating_sub(1))
            .unwrap_or(total_chunks)
            .min(total_chunks);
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

fn estimate_fps(mdia: &[u8], stbl: &[u8], sample_count: usize) -> Option<u32> {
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
    if timescale > 0 && duration > 0 && sample_count > 0 {
        let fps = (sample_count as f64 * timescale as f64 / duration as f64).round() as u32;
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
