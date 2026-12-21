//! Pure-Rust MPEG-2 Program Stream (PS) muxer supporting H.264 / H.265 video
//! and optional G.711A / G.711U / AAC-ADTS audio for GB/T 28181.

use crate::VideoCodec;
use crate::audio::{AudioCodec, write_adts_frame};

const MAX_PES_PAYLOAD: usize = 65_000;

/// MPEG-2 CRC32 (polynomial 0x04C11DB7, MSB-first, init 0xFFFFFFFF, no final XOR).
fn mpeg2_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            if crc & 0x8000_0000 != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn write_pack_header(scr: u64, out: &mut Vec<u8>) {
    let scr = scr & 0x1_FFFF_FFFF; // 33-bit 90kHz clock
    out.extend_from_slice(&[0x00, 0x00, 0x01, 0xBA]);
    let b0 = 0x44 | (((scr >> 30) & 0x07) as u8) << 3 | (((scr >> 28) & 0x03) as u8);
    let b1 = ((scr >> 20) & 0xFF) as u8;
    let b2 = 0x04 | ((((scr >> 15) & 0x1F) as u8) << 3) | (((scr >> 13) & 0x03) as u8);
    let b3 = ((scr >> 5) & 0xFF) as u8;
    let b4 = 0x04 | (((scr & 0x1F) as u8) << 3);
    let b5 = 0x01; // SCR_ext = 0, marker = 1
    out.extend_from_slice(&[b0, b1, b2, b3, b4, b5]);
    // program_mux_rate (~2500 kbps) + marker bits (0b11) + stuffing length 0
    out.extend_from_slice(&[0x01, 0x89, 0xC3, 0xF8]);
}

fn write_system_header(has_audio: bool, out: &mut Vec<u8>) {
    let stream_count: u16 = if has_audio { 2 } else { 1 };
    let header_len: u16 = 6 + 3 * stream_count;
    out.extend_from_slice(&[0x00, 0x00, 0x01, 0xBB]);
    out.extend_from_slice(&header_len.to_be_bytes());
    // rate_bound (22 bits) with MSB/LSB markers
    out.extend_from_slice(&[0x80, 0x00, 0x01]);
    // audio_bound (6 bits) | fixed_flag | CSPS_flag
    out.push(if has_audio { 0x04 } else { 0x00 });
    // system_audio_lock | system_video_lock | marker(1) | video_bound(1)
    out.push(0xE1);
    // packet_rate_restriction_flag | reserved(0x7F)
    out.push(0x7F);
    // Video stream 0xE0: P-STD buffer scale=1, size=32*1024
    out.extend_from_slice(&[0xE0, 0xE0, 0x20]);
    if has_audio {
        // Audio stream 0xC0: P-STD buffer scale=0, size=32*128
        out.extend_from_slice(&[0xC0, 0xC0, 0x20]);
    }
}

fn write_psm(video_codec: VideoCodec, audio_codec: Option<AudioCodec>, out: &mut Vec<u8>) {
    let start = out.len();
    let stream_count: u16 = if audio_codec.is_some() { 2 } else { 1 };
    let es_map_len: u16 = 4 * stream_count;
    let psm_len: u16 = 2 + 2 + 2 + es_map_len + 4;

    out.extend_from_slice(&[0x00, 0x00, 0x01, 0xBC]);
    out.extend_from_slice(&psm_len.to_be_bytes());
    out.extend_from_slice(&[0xE1, 0xFF]); // current_next=1, version=1
    out.extend_from_slice(&[0x00, 0x00]); // program_stream_info_length = 0
    out.extend_from_slice(&es_map_len.to_be_bytes());

    let video_type = match video_codec {
        VideoCodec::H264 => 0x1B,
        VideoCodec::H265 => 0x24,
    };
    out.extend_from_slice(&[video_type, 0xE0, 0x00, 0x00]);

    if let Some(audio) = audio_codec {
        out.extend_from_slice(&[audio.ps_stream_type(), 0xC0, 0x00, 0x00]);
    }

    let crc = mpeg2_crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn write_pts(pts: u64, out: &mut Vec<u8>) {
    let pts = pts & 0x1_FFFF_FFFF;
    out.push(0x21 | ((((pts >> 30) & 0x07) as u8) << 1));
    out.push(((pts >> 22) & 0xFF) as u8);
    out.push(0x01 | ((((pts >> 15) & 0x7F) as u8) << 1));
    out.push(((pts >> 7) & 0xFF) as u8);
    out.push(0x01 | (((pts & 0x7F) as u8) << 1));
}

fn write_pes_chunks(stream_id: u8, payload: &[u8], pts: u64, out: &mut Vec<u8>) {
    if payload.is_empty() {
        return;
    }
    for (idx, chunk) in payload.chunks(MAX_PES_PAYLOAD).enumerate() {
        let with_pts = idx == 0;
        let opt_header_len = if with_pts { 5usize } else { 0usize };
        let pes_len = (3 + opt_header_len + chunk.len()) as u16;
        out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
        out.extend_from_slice(&pes_len.to_be_bytes());
        out.push(0x80); // MPEG-2 PES, no scrambling
        out.push(if with_pts { 0x80 } else { 0x00 }); // PTS only on first chunk
        out.push(opt_header_len as u8);
        if with_pts {
            write_pts(pts, out);
        }
        out.extend_from_slice(chunk);
    }
}

/// Mux a single video access unit (H.264 or H.265) into an MPEG-2 PS packet in `out`.
pub fn mux_video_to_ps<T: AsRef<[u8]>>(
    video_codec: VideoCodec,
    audio_codec: Option<AudioCodec>,
    nalus: &[T],
    is_key_frame: bool,
    pts_90k: u64,
    out: &mut Vec<u8>,
) {
    out.clear();
    let total_es: usize = nalus
        .iter()
        .map(AsRef::as_ref)
        .filter(|n| !n.is_empty())
        .map(|n| 4 + n.len())
        .sum();
    if total_es == 0 {
        return;
    }
    write_pack_header(pts_90k, out);
    if is_key_frame {
        write_system_header(audio_codec.is_some(), out);
        write_psm(video_codec, audio_codec, out);
    }

    if total_es <= MAX_PES_PAYLOAD {
        // Fast path: single PES packet without intermediate allocation.
        let pes_len = (3 + 5 + total_es) as u16;
        out.extend_from_slice(&[0x00, 0x00, 0x01, 0xE0]);
        out.extend_from_slice(&pes_len.to_be_bytes());
        out.extend_from_slice(&[0x80, 0x80, 0x05]);
        write_pts(pts_90k, out);
        for nalu in nalus {
            let nalu = nalu.as_ref();
            if nalu.is_empty() {
                continue;
            }
            out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            out.extend_from_slice(nalu);
        }
    } else {
        let mut annex_b = Vec::with_capacity(total_es);
        for nalu in nalus {
            let nalu = nalu.as_ref();
            if nalu.is_empty() {
                continue;
            }
            annex_b.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            annex_b.extend_from_slice(nalu);
        }
        write_pes_chunks(0xE0, &annex_b, pts_90k, out);
    }
}

/// Mux a single audio frame (PCMA/PCMU/AAC) into an MPEG-2 PS packet in `out`.
pub fn mux_audio_to_ps(
    codec: AudioCodec,
    frame: &[u8],
    sample_rate: u32,
    channels: u8,
    pts_90k: u64,
    out: &mut Vec<u8>,
) {
    out.clear();
    if frame.is_empty() {
        return;
    }
    match codec {
        AudioCodec::Pcma | AudioCodec::Pcmu => {
            write_pack_header(pts_90k, out);
            write_pes_chunks(0xC0, frame, pts_90k, out);
        }
        AudioCodec::Aac => {
            let mut adts = Vec::new();
            write_adts_frame(frame, sample_rate, channels, &mut adts);
            if adts.is_empty() {
                return;
            }
            write_pack_header(pts_90k, out);
            write_pes_chunks(0xC0, &adts, pts_90k, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muxes_h265_keyframe_with_audio_psm_and_valid_crc() {
        let vps = vec![0x40, 0x01, 0x0c, 0x01];
        let sps = vec![0x42, 0x01, 0x01, 0x01];
        let pps = vec![0x44, 0x01, 0xc0, 0xf7];
        let idr = vec![0x26, 0x01, 0xaf, 0x01, 0x02];
        let mut ps = Vec::new();
        mux_video_to_ps(
            VideoCodec::H265,
            Some(AudioCodec::Pcma),
            &[vps, sps, pps, idr],
            true,
            90_000,
            &mut ps,
        );
        // Pack header
        assert_eq!(&ps[0..4], &[0x00, 0x00, 0x01, 0xBA]);
        // System header at 14
        assert_eq!(&ps[14..18], &[0x00, 0x00, 0x01, 0xBB]);
        // Find PSM 00 00 01 BC
        let psm_pos = ps.windows(4).position(|w| w == [0, 0, 1, 0xBC]).unwrap();
        let psm_len = u16::from_be_bytes([ps[psm_pos + 4], ps[psm_pos + 5]]) as usize;
        let psm_end = psm_pos + 6 + psm_len;
        let psm_slice = &ps[psm_pos..psm_end];
        // Verify H.265 (0x24) and PCMA (0x90) descriptors
        assert!(psm_slice.windows(2).any(|w| w == [0x24, 0xE0]));
        assert!(psm_slice.windows(2).any(|w| w == [0x90, 0xC0]));
        // Verify CRC32
        let expected_crc = mpeg2_crc32(&psm_slice[..psm_slice.len() - 4]);
        let actual_crc = u32::from_be_bytes(psm_slice[psm_slice.len() - 4..].try_into().unwrap());
        assert_eq!(actual_crc, expected_crc);
    }

    #[test]
    fn muxes_large_video_frame_across_multiple_pes_packets() {
        let mut big = vec![0x65u8; MAX_PES_PAYLOAD + 1000];
        big[0] = 0x65;
        let mut ps = Vec::new();
        mux_video_to_ps(VideoCodec::H264, None, &[big], false, 180_000, &mut ps);
        let pes_count = ps.windows(4).filter(|w| *w == [0, 0, 1, 0xE0]).count();
        assert_eq!(pes_count, 2);
    }

    #[test]
    fn muxes_audio_aac_with_adts_into_ps() {
        let mut ps = Vec::new();
        mux_audio_to_ps(
            AudioCodec::Aac,
            &[0x01, 0x18, 0x20, 0x07],
            48_000,
            1,
            9000,
            &mut ps,
        );
        assert_eq!(&ps[0..4], &[0x00, 0x00, 0x01, 0xBA]);
        assert_eq!(&ps[14..18], &[0x00, 0x00, 0x01, 0xC0]);
        // After 14B pack + 14B PES header (6 + 3 + 5 PTS) = 28, ADTS sync 0xFF 0xF1
        assert_eq!(&ps[28..30], &[0xFF, 0xF1]);
    }

    #[test]
    fn mux_video_ignores_empty_nalus_in_pes_length_and_all_empty_returns_empty() {
        let mut ps = Vec::new();
        let nalus: [&[u8]; 3] = [&[], &[0x65, 0x88, 0x01], &[]];
        mux_video_to_ps(VideoCodec::H264, None, &nalus, false, 90_000, &mut ps);
        // 14B pack header + 4B PES start code + 2B PES length + (3 + 5 + 4 + 3)B
        assert_eq!(&ps[14..18], &[0x00, 0x00, 0x01, 0xE0]);
        let declared_pes_len = u16::from_be_bytes([ps[18], ps[19]]) as usize;
        assert_eq!(declared_pes_len, ps.len() - 20);
        assert_eq!(declared_pes_len, 3 + 5 + 4 + 3);

        // All-empty NALUs must emit nothing (no orphan pack header).
        let empty: [&[u8]; 2] = [&[], &[]];
        mux_video_to_ps(VideoCodec::H264, None, &empty, true, 90_000, &mut ps);
        assert!(ps.is_empty());
    }

    #[test]
    fn mux_audio_aac_oversized_frame_emits_no_orphan_pack_header() {
        let mut ps = vec![0xAA];
        let oversized = vec![0x01u8; 8185]; // 8185 + 7 = 8192 > 0x1fff
        mux_audio_to_ps(AudioCodec::Aac, &oversized, 48_000, 1, 9000, &mut ps);
        assert!(ps.is_empty());
    }
}
