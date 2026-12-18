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
            for _ in 0..32 {
                let rtp = UdpSocket::bind(SocketAddrV4::new(ip, 0)).await?;
                let port = rtp.local_addr()?.port();
                if port < u16::MAX
                    && let Ok(rtcp) = UdpSocket::bind(SocketAddrV4::new(ip, port + 1)).await
                {
                    return Ok((rtp, rtcp));
                }
            }
            // Fallback: any two OS-allocated ports if consecutive pair couldn't be acquired.
            let rtp = UdpSocket::bind(SocketAddrV4::new(ip, 0)).await?;
            let rtcp = UdpSocket::bind(SocketAddrV4::new(ip, 0)).await?;
            return Ok((rtp, rtcp));
        }

        let first_even = if self.min.is_multiple_of(2) {
            self.min
        } else {
            self.min.saturating_add(1)
        };
        if first_even >= self.max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "UDP 端口范围不足以分配 RTP/RTCP 端口对",
            ));
        }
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
