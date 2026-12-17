//! Embedded, locally generated H.264 test pattern and RTP packetization.
//!
//! The sample is 320×180 constrained baseline, 10 fps, 20 access units,
//! starting with two closed GOPs. Generated at development time with:
//! `ffmpeg -f lavfi -i testsrc2=size=320x180:rate=10 -frames:v 20 -pix_fmt yuv420p -c:v libx264 -profile:v baseline -preset veryfast -tune zerolatency -x264-params keyint=10:min-keyint=10:scenecut=0:aud=1:repeat-headers=1 -f h264 assets/sample.h264`

use std::sync::OnceLock;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};

const SAMPLE: &[u8] = include_bytes!("../assets/sample.h264");
pub const FPS: u32 = 10;
pub const FRAME_PERIOD: Duration = Duration::from_millis(1000 / FPS as u64);
pub const RTP_TICKS_PER_FRAME: u32 = 90_000 / FPS;
pub const RTP_PAYLOAD_TYPE: u8 = 96;
pub const RTP_HEADER_LEN: usize = 12;
// 1212 byte RTP datagrams fit a typical 1500-byte MTU with UDP/IP headers.
const MAX_PAYLOAD: usize = 1200;

pub struct AccessUnit {
    pub nalus: Vec<&'static [u8]>,
    pub is_key_frame: bool,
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

fn annex_b_nalus(data: &[u8]) -> impl Iterator<Item = &[u8]> {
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
        .collect::<Vec<_>>()
        .into_iter()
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
        format!(
            "packetization-mode=1;profile-level-id={:02X}{:02X}{:02X};sprop-parameter-sets={},{}",
            sps[1],
            sps[2],
            sps[3],
            STANDARD.encode(sps),
            STANDARD.encode(pps)
        )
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
        let mut packets = Vec::new();
        for (i, &nalu) in unit.nalus.iter().enumerate() {
            let last = i + 1 == unit.nalus.len();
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
}
