//! Weak-network and stream fault injection model for stress/resilience testing.

use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetFaultProfile {
    #[serde(default)]
    pub enabled: bool,
    /// Random RTP packet drop percentage (0.0 – 50.0).
    #[serde(default)]
    pub packet_loss_pct: f32,
    /// Consecutive packets dropped when a loss event triggers (1 – 20).
    #[serde(default)]
    pub burst_loss_len: u8,
    /// Fixed extra send delay in milliseconds (0 – 5000).
    #[serde(default)]
    pub delay_ms: u32,
    /// Random jitter added per frame in milliseconds (0 – 1000).
    #[serde(default)]
    pub jitter_ms: u32,
    /// Drop IDR / key frames to simulate decoder artifacts and recovery.
    #[serde(default)]
    pub drop_keyframes: bool,
    /// Percentage of packets whose payload gets a bit flipped (0.0 – 20.0).
    #[serde(default)]
    pub corrupt_pct: f32,
    /// Pause sending packets until this Unix timestamp (ms), simulating stream freeze.
    #[serde(default)]
    pub freeze_until_ms: u64,
}

impl NetFaultProfile {
    pub fn validate(&self) -> Result<(), String> {
        if !self.packet_loss_pct.is_finite() || !(0.0..=50.0).contains(&self.packet_loss_pct) {
            return Err("丢包率 (packet_loss_pct) 须在 0–50 之间".into());
        }
        if self.burst_loss_len > 20 {
            return Err("突发丢包长度 (burst_loss_len) 不能超过 20".into());
        }
        if self.delay_ms > 5000 {
            return Err("固定延迟 (delay_ms) 不能超过 5000 ms".into());
        }
        if self.jitter_ms > 1000 {
            return Err("抖动 (jitter_ms) 不能超过 1000 ms".into());
        }
        if !self.corrupt_pct.is_finite() || !(0.0..=20.0).contains(&self.corrupt_pct) {
            return Err("载荷损坏率 (corrupt_pct) 须在 0–20 之间".into());
        }
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        if !self.enabled {
            return false;
        }
        self.packet_loss_pct > 0.0
            || self.delay_ms > 0
            || self.jitter_ms > 0
            || self.drop_keyframes
            || self.corrupt_pct > 0.0
            || self.freeze_until_ms > now_unix_ms()
    }
}

/// Shared hot-updatable fault profile handle across all streams of a device.
#[derive(Clone, Debug)]
pub struct SharedFaultProfile(Arc<RwLock<NetFaultProfile>>);

impl Default for SharedFaultProfile {
    fn default() -> Self {
        Self::new(NetFaultProfile::default())
    }
}

impl SharedFaultProfile {
    pub fn new(profile: NetFaultProfile) -> Self {
        Self(Arc::new(RwLock::new(profile)))
    }

    pub fn get(&self) -> NetFaultProfile {
        self.0.read().unwrap().clone()
    }

    pub fn set(&self, profile: NetFaultProfile) {
        *self.0.write().unwrap() = profile;
    }

    pub fn is_active(&self) -> bool {
        self.0.read().unwrap().is_active()
    }
}

/// Per-stream lightweight fault injector using a fast xorshift64 PRNG.
pub struct FaultInjector {
    state: u64,
    burst_remaining: u8,
}

impl FaultInjector {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
            burst_remaining: 0,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn next_pct(&mut self) -> f32 {
        ((self.next_u64() & 0x00FF_FFFF) as f32) / (0x0100_0000 as f32) * 100.0
    }

    pub fn is_frozen(&self, profile: &NetFaultProfile) -> bool {
        profile.enabled && profile.freeze_until_ms > now_unix_ms()
    }

    pub fn should_drop_frame(&self, profile: &NetFaultProfile, is_key_frame: bool) -> bool {
        profile.enabled && profile.drop_keyframes && is_key_frame
    }

    pub fn should_drop_packet(&mut self, profile: &NetFaultProfile) -> bool {
        if !profile.enabled
            || !profile.packet_loss_pct.is_finite()
            || profile.packet_loss_pct <= 0.0
        {
            self.burst_remaining = 0;
            return false;
        }
        if self.burst_remaining > 0 {
            self.burst_remaining -= 1;
            return true;
        }
        let burst = profile.burst_loss_len.max(1);
        let l = (f64::from(profile.packet_loss_pct) / 100.0).clamp(0.0, 1.0);
        let b = f64::from(burst);
        // Exact renewal-process inversion so steady-state drop rate matches packet_loss_pct:
        // l = p * b / (1 + p * (b - 1))  =>  p = l / (b * (1 - l) + l).
        let trigger_pct = (l / (b * (1.0 - l) + l) * 100.0) as f32;
        if self.next_pct() < trigger_pct {
            self.burst_remaining = burst.saturating_sub(1);
            return true;
        }
        false
    }

    pub fn extra_delay(&mut self, profile: &NetFaultProfile) -> Option<Duration> {
        if !profile.enabled || (profile.delay_ms == 0 && profile.jitter_ms == 0) {
            return None;
        }
        let jitter = if profile.jitter_ms > 0 {
            (self.next_u64() % (u64::from(profile.jitter_ms) + 1)) as u32
        } else {
            0
        };
        let total = profile.delay_ms.saturating_add(jitter);
        (total > 0).then(|| Duration::from_millis(u64::from(total)))
    }

    /// Flip a single bit in the payload portion (after `header_skip` bytes) if triggered.
    pub fn maybe_corrupt(
        &mut self,
        profile: &NetFaultProfile,
        packet: &mut [u8],
        header_skip: usize,
    ) {
        if !profile.enabled || profile.corrupt_pct <= 0.0 || packet.len() <= header_skip {
            return;
        }
        if self.next_pct() < profile.corrupt_pct {
            let payload_len = packet.len() - header_skip;
            let idx = header_skip + (self.next_u64() as usize % payload_len);
            let bit = 1u8 << (self.next_u64() & 7);
            packet[idx] ^= bit;
        }
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_injector_respects_loss_burst_and_corruption() {
        let profile = NetFaultProfile {
            enabled: true,
            packet_loss_pct: 20.0,
            burst_loss_len: 4,
            delay_ms: 10,
            jitter_ms: 5,
            drop_keyframes: true,
            corrupt_pct: 10.0,
            freeze_until_ms: 0,
        };
        assert!(profile.validate().is_ok());
        assert!(profile.is_active());

        let mut inj = FaultInjector::new(42);
        assert!(inj.should_drop_frame(&profile, true));
        assert!(!inj.should_drop_frame(&profile, false));

        let mut dropped = 0usize;
        for _ in 0..10_000 {
            if inj.should_drop_packet(&profile) {
                dropped += 1;
            }
        }
        // Expected ~2000 out of 10000
        assert!((1500..=2500).contains(&dropped), "dropped={dropped}");

        let delay = inj.extra_delay(&profile).unwrap();
        assert!(delay >= Duration::from_millis(10) && delay <= Duration::from_millis(15));

        let mut mutated = 0usize;
        for _ in 0..1000 {
            let mut pkt = vec![0u8; 32];
            inj.maybe_corrupt(&profile, &mut pkt, 12);
            if pkt[..12].iter().any(|&b| b != 0) {
                panic!("header must not be corrupted");
            }
            if pkt[12..].iter().any(|&b| b != 0) {
                mutated += 1;
            }
        }
        assert!((50..=160).contains(&mutated), "mutated={mutated}");
    }

    #[test]
    fn burst_loss_rate_matches_target_at_high_loss_and_jitter_no_overflow() {
        let profile = NetFaultProfile {
            enabled: true,
            packet_loss_pct: 50.0,
            burst_loss_len: 10,
            delay_ms: 0,
            jitter_ms: u32::MAX,
            ..Default::default()
        };
        let mut inj = FaultInjector::new(12345);
        let total = 200_000usize;
        let dropped = (0..total)
            .filter(|_| inj.should_drop_packet(&profile))
            .count();
        let rate = dropped as f64 / total as f64;
        // Exact renewal inversion should yield ~0.50 (old formula yielded ~0.357).
        assert!((0.48..=0.52).contains(&rate), "rate={rate}");
        // Must not overflow when jitter_ms == u32::MAX.
        let _ = inj.extra_delay(&profile);
    }
}
