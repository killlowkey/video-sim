//! Reusable local UDP/TCP media port pool supporting optional [min, max] ranges.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicU16, Ordering};

use tokio::net::{TcpListener, UdpSocket};

use crate::bind_tcp_v4;

#[derive(Clone, Debug)]
pub(crate) struct PortPool {
    min: u16,
    max: u16,
    cursor: std::sync::Arc<AtomicU16>,
}

impl PortPool {
    pub(crate) fn new(min: u16, max: u16) -> Result<Self, String> {
        if min == 0 && max == 0 {
            return Ok(Self {
                min: 0,
                max: 0,
                cursor: std::sync::Arc::new(AtomicU16::new(0)),
            });
        }
        if min < 1024 || max < min {
            return Err("媒体端口范围无效（须为 0 或满足 1024 <= min <= max）".into());
        }
        Ok(Self {
            min,
            max,
            cursor: std::sync::Arc::new(AtomicU16::new(min)),
        })
    }

    pub(crate) fn is_ranged(&self) -> bool {
        self.min > 0 && self.max >= self.min
    }

    /// Ensure the configured range contains at least one even/odd UDP pair `[2k, 2k+1]`.
    pub fn validate_udp_pair_range(&self) -> Result<(), String> {
        if !self.is_ranged() {
            return Ok(());
        }
        let first_even = if self.min.is_multiple_of(2) {
            self.min
        } else {
            self.min.saturating_add(1)
        };
        if first_even >= self.max {
            return Err(
                "UDP 端口范围不足以分配 RTP/RTCP 端口对（至少需要一对连续偶奇端口）".into(),
            );
        }
        Ok(())
    }

    /// Bind a single UDP socket on `ip`, respecting the configured port range when set.
    pub(crate) async fn bind_udp(&self, ip: Ipv4Addr) -> io::Result<UdpSocket> {
        if !self.is_ranged() {
            return UdpSocket::bind(SocketAddrV4::new(ip, 0)).await;
        }
        let span = u32::from(self.max - self.min) + 1;
        let start = self.next_offset(span);
        let mut last_err = None;
        for step in 0..span {
            let port = self.min + ((start + step) % span) as u16;
            match UdpSocket::bind(SocketAddrV4::new(ip, port)).await {
                Ok(sock) => return Ok(sock),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "端口池已耗尽")))
    }

    /// Bind an even/odd UDP RTP+RTCP socket pair (RFC 3550 convention).
    pub(crate) async fn bind_udp_pair(&self, ip: Ipv4Addr) -> io::Result<(UdpSocket, UdpSocket)> {
        if !self.is_ranged() {
            let mut last_err = None;
            for _ in 0..64 {
                let sock = UdpSocket::bind(SocketAddrV4::new(ip, 0)).await?;
                let port = sock.local_addr()?.port();
                if port.is_multiple_of(2) {
                    match UdpSocket::bind(SocketAddrV4::new(ip, port + 1)).await {
                        Ok(rtcp) => return Ok((sock, rtcp)),
                        Err(err) => last_err = Some(err),
                    }
                } else if port > 1024 {
                    match UdpSocket::bind(SocketAddrV4::new(ip, port - 1)).await {
                        Ok(rtp) => return Ok((rtp, sock)),
                        Err(err) => last_err = Some(err),
                    }
                }
            }
            return Err(last_err.unwrap_or_else(|| {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "无法分配连续偶奇 UDP RTP/RTCP 端口对",
                )
            }));
        }

        self.validate_udp_pair_range()
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        let first_even = if self.min.is_multiple_of(2) {
            self.min
        } else {
            self.min.saturating_add(1)
        };
        let pairs = u32::from((self.max - first_even - 1) / 2) + 1;
        let start = self.next_offset(pairs);
        let mut last_err = None;
        for step in 0..pairs {
            let rtp_port = first_even + (((start + step) % pairs) as u16) * 2;
            match UdpSocket::bind(SocketAddrV4::new(ip, rtp_port)).await {
                Ok(rtp) => match UdpSocket::bind(SocketAddrV4::new(ip, rtp_port + 1)).await {
                    Ok(rtcp) => return Ok((rtp, rtcp)),
                    Err(err) => last_err = Some(err),
                },
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err
            .unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "UDP 端口池已耗尽")))
    }

    /// Bind a TCP listener on `ip` within the configured port range when set.
    pub(crate) fn bind_tcp(&self, ip: Ipv4Addr) -> io::Result<TcpListener> {
        if !self.is_ranged() {
            return bind_tcp_v4(SocketAddrV4::new(ip, 0));
        }
        let span = u32::from(self.max - self.min) + 1;
        let start = self.next_offset(span);
        let mut last_err = None;
        for step in 0..span {
            let port = self.min + ((start + step) % span) as u16;
            match bind_tcp_v4(SocketAddrV4::new(ip, port)) {
                Ok(listener) => return Ok(listener),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err
            .unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "TCP 端口池已耗尽")))
    }

    fn next_offset(&self, span: u32) -> u32 {
        if span == 0 {
            return 0;
        }
        let prev = self.cursor.fetch_add(1, Ordering::Relaxed);
        u32::from(prev) % span
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_udp_pair_range_rejects_narrow_ranges() {
        assert!(
            PortPool::new(0, 0)
                .unwrap()
                .validate_udp_pair_range()
                .is_ok()
        );
        assert!(
            PortPool::new(20000, 20000)
                .unwrap()
                .validate_udp_pair_range()
                .is_err()
        );
        assert!(
            PortPool::new(20001, 20002)
                .unwrap()
                .validate_udp_pair_range()
                .is_err()
        );
        assert!(
            PortPool::new(65535, 65535)
                .unwrap()
                .validate_udp_pair_range()
                .is_err()
        );
        assert!(
            PortPool::new(20000, 20001)
                .unwrap()
                .validate_udp_pair_range()
                .is_ok()
        );
        assert!(
            PortPool::new(20001, 20003)
                .unwrap()
                .validate_udp_pair_range()
                .is_ok()
        );
        assert!(
            PortPool::new(65534, 65535)
                .unwrap()
                .validate_udp_pair_range()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn unranged_bind_udp_pair_guarantees_even_odd_pair() {
        let pool = PortPool::new(0, 0).unwrap();
        for _ in 0..8 {
            let (rtp, rtcp) = pool.bind_udp_pair(Ipv4Addr::LOCALHOST).await.unwrap();
            let rtp_port = rtp.local_addr().unwrap().port();
            let rtcp_port = rtcp.local_addr().unwrap().port();
            assert!(rtp_port.is_multiple_of(2), "rtp_port={rtp_port}");
            assert_eq!(rtcp_port, rtp_port + 1);
        }
    }
}
