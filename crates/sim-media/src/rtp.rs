//! RTP packetization for H.264 (RFC 6184), H.265/HEVC (RFC 7798), G.711 (RFC 3551),
//! AAC-LC (RFC 3640), and GB28181 MPEG-PS.

use crate::{AccessUnit, VideoCodec};

pub const RTP_PAYLOAD_TYPE: u8 = 96;
pub const RTP_AUDIO_PCMA_PT: u8 = 8;
pub const RTP_AUDIO_PCMU_PT: u8 = 0;
pub const RTP_AUDIO_AAC_PT: u8 = 97;
pub const RTP_HEADER_LEN: usize = 12;
// 1212 byte RTP datagrams fit a typical 1500-byte MTU with UDP/IP headers.
pub(crate) const MAX_PAYLOAD: usize = 1200;

pub struct RtpPacketizer {
    sequence: u16,
    pub ssrc: u32,
    payload_type: u8,
}

impl RtpPacketizer {
    pub fn new(sequence: u16, ssrc: u32) -> Self {
        Self::with_payload_type(sequence, ssrc, RTP_PAYLOAD_TYPE)
    }

    pub fn with_payload_type(sequence: u16, ssrc: u32, payload_type: u8) -> Self {
        Self {
            sequence,
            ssrc,
            payload_type: payload_type & 0x7f,
        }
    }

    pub fn payload_type(&self) -> u8 {
        self.payload_type
    }

    pub fn next_sequence(&self) -> u16 {
        self.sequence
    }

    fn packet(&mut self, timestamp: u32, marker: bool, prefix: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut packet = Vec::with_capacity(RTP_HEADER_LEN + prefix.len() + payload.len());
        packet.extend_from_slice(&[0x80, (u8::from(marker) << 7) | self.payload_type]);
        packet.extend_from_slice(&self.sequence.to_be_bytes());
        packet.extend_from_slice(&timestamp.to_be_bytes());
        packet.extend_from_slice(&self.ssrc.to_be_bytes());
        packet.extend_from_slice(prefix);
        packet.extend_from_slice(payload);
        self.sequence = self.sequence.wrapping_add(1);
        packet
    }

    /// Packetize NAL units according to the video codec (H.264 RFC 6184 or H.265 RFC 7798).
    pub fn video_nalus<T: AsRef<[u8]>>(
        &mut self,
        codec: VideoCodec,
        nalus: &[T],
        timestamp: u32,
    ) -> Vec<Vec<u8>> {
        match codec {
            VideoCodec::H264 => self.h264_nalus(nalus, timestamp),
            VideoCodec::H265 => self.h265_nalus(nalus, timestamp),
        }
    }

    /// RFC 6184 single NAL and FU-A packets. The RTP marker ends an access unit.
    pub fn h264(&mut self, unit: &AccessUnit, timestamp: u32) -> Vec<Vec<u8>> {
        self.h264_nalus(&unit.nalus, timestamp)
    }

    pub fn h264_nalus<T: AsRef<[u8]>>(&mut self, nalus: &[T], timestamp: u32) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        for nalu in nalus {
            let nalu = nalu.as_ref();
            if nalu.is_empty() {
                continue;
            }
            if nalu.len() <= MAX_PAYLOAD {
                packets.push(self.packet(timestamp, false, &[], nalu));
                continue;
            }
            let indicator = (nalu[0] & 0xe0) | 28;
            let nalu_type = nalu[0] & 31;
            let chunks = nalu[1..].chunks(MAX_PAYLOAD - 2);
            let count = chunks.len();
            for (j, chunk) in chunks.enumerate() {
                let end = j + 1 == count;
                let header = nalu_type | (u8::from(j == 0) << 7) | (u8::from(end) << 6);
                packets.push(self.packet(timestamp, false, &[indicator, header], chunk));
            }
        }
        if let Some(last) = packets.last_mut() {
            last[1] |= 0x80;
        }
        packets
    }

    /// RFC 7798 single NAL and FU (type 49) packets for H.265/HEVC.
    pub fn h265_nalus<T: AsRef<[u8]>>(&mut self, nalus: &[T], timestamp: u32) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        for nalu in nalus {
            let nalu = nalu.as_ref();
            if nalu.len() < 2 {
                continue;
            }
            if nalu.len() <= MAX_PAYLOAD {
                packets.push(self.packet(timestamp, false, &[], nalu));
                continue;
            }
            // RFC 7798 Section 4.4.3: PayloadHdr has Type = 49 (0x31), preserving F, LayerId, TID.
            let payload_hdr0 = (nalu[0] & 0x81) | (49 << 1);
            let payload_hdr1 = nalu[1];
            let fu_type = (nalu[0] >> 1) & 0x3f;
            let chunks = nalu[2..].chunks(MAX_PAYLOAD - 3);
            let count = chunks.len();
            for (j, chunk) in chunks.enumerate() {
                let end = j + 1 == count;
                let fu_header = fu_type | (u8::from(j == 0) << 7) | (u8::from(end) << 6);
                packets.push(self.packet(
                    timestamp,
                    false,
                    &[payload_hdr0, payload_hdr1, fu_header],
                    chunk,
                ));
            }
        }
        if let Some(last) = packets.last_mut() {
            last[1] |= 0x80;
        }
        packets
    }

    /// RFC 3551 G.711 PCMA/PCMU packet.
    pub fn audio_g711(&mut self, frame: &[u8], timestamp: u32, marker: bool) -> Vec<u8> {
        self.packet(timestamp, marker, &[], frame)
    }

    /// RFC 3640 AAC-hbr (mpeg4-generic) single access unit packet.
    pub fn audio_aac(&mut self, raw_aac: &[u8], timestamp: u32) -> Vec<u8> {
        let payload_len = raw_aac.len().min(0x1fff);
        let len = payload_len as u16;
        // AU-headers-length = 16 bits (0x00, 0x10), AU-header = 13-bit size + 3-bit index (0)
        let prefix = [
            0x00,
            0x10,
            ((len >> 5) & 0xff) as u8,
            ((len & 0x1f) << 3) as u8,
        ];
        self.packet(timestamp, true, &prefix, &raw_aac[..payload_len])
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
    fn h265_fu_fragmentation_roundtrips() {
        let mut large_idr = vec![0u8; MAX_PAYLOAD * 2 + 123];
        // NALU type 19 (IDR_W_RADL): (19 << 1) = 0x26, tid = 1
        large_idr[0] = 19 << 1;
        large_idr[1] = 0x01;
        for (i, b) in large_idr[2..].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let small_vps = vec![32 << 1, 0x01, 0xAA, 0xBB];
        let mut pkt = RtpPacketizer::new(100, 0x12345678);
        let packets = pkt.h265_nalus(&[small_vps.as_slice(), large_idr.as_slice()], 9000);
        assert!(packets.len() >= 4);
        assert_eq!(packets[0][1] >> 7, 0);
        assert_eq!(packets.last().unwrap()[1] >> 7, 1);

        // Reconstruct
        let mut rebuilt = Vec::new();
        let mut fu = Vec::new();
        for p in &packets {
            let payload = &p[12..];
            let nalu_type = (payload[0] >> 1) & 0x3f;
            if nalu_type == 49 {
                let fu_hdr = payload[2];
                if fu_hdr & 0x80 != 0 {
                    fu.clear();
                    let orig_type = fu_hdr & 0x3f;
                    fu.push((payload[0] & 0x81) | (orig_type << 1));
                    fu.push(payload[1]);
                }
                fu.extend_from_slice(&payload[3..]);
                if fu_hdr & 0x40 != 0 {
                    rebuilt.push(std::mem::take(&mut fu));
                }
            } else {
                rebuilt.push(payload.to_vec());
            }
        }
        assert_eq!(rebuilt, vec![small_vps, large_idr]);
    }

    #[test]
    fn aac_rfc3640_packet_encodes_au_header() {
        let mut pkt = RtpPacketizer::with_payload_type(1, 9, RTP_AUDIO_AAC_PT);
        let raw = [0x01, 0x18, 0x20, 0x07];
        let p = pkt.audio_aac(&raw, 1024);
        assert_eq!(p[1], 0x80 | RTP_AUDIO_AAC_PT);
        assert_eq!(&p[12..16], &[0x00, 0x10, 0x00, 0x20]);
        assert_eq!(&p[16..], &raw);
    }

    #[test]
    fn marker_bit_set_when_trailing_nalus_are_skipped() {
        let mut pkt = RtpPacketizer::new(1, 0xABCD);
        let h264: [&[u8]; 3] = [&[0x67, 0x42], &[0x65, 0x88], &[]];
        let packets = pkt.h264_nalus(&h264, 9000);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0][1] >> 7, 0);
        assert_eq!(packets[1][1] >> 7, 1);

        let h265: [&[u8]; 3] = [&[32 << 1, 0x01, 0xAA], &[19 << 1, 0x01, 0xBB], &[0x01]];
        let packets265 = pkt.h265_nalus(&h265, 18000);
        assert_eq!(packets265.len(), 2);
        assert_eq!(packets265[0][1] >> 7, 0);
        assert_eq!(packets265[1][1] >> 7, 1);
    }

    #[test]
    fn audio_aac_truncates_payload_to_match_13bit_au_size() {
        let mut pkt = RtpPacketizer::with_payload_type(1, 9, RTP_AUDIO_AAC_PT);
        let oversized = vec![0x5Au8; 9000];
        let p = pkt.audio_aac(&oversized, 2048);
        let au_size = (((p[14] as usize) << 5) | ((p[15] as usize) >> 3)) & 0x1fff;
        assert_eq!(au_size, 0x1fff);
        assert_eq!(p.len() - RTP_HEADER_LEN - 4, au_size);
    }
}
