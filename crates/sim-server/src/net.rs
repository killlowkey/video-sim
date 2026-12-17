use serde::Serialize;
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};

#[derive(Clone, Debug, Serialize)]
pub struct NetworkInterface {
    pub name: String,
    pub ip: String,
    pub loopback: bool,
}

fn ip_rank(ip: Ipv4Addr) -> u8 {
    if ip.is_loopback() {
        3
    } else if ip.is_link_local() {
        2
    } else if ip.is_private() {
        0
    } else {
        1
    }
}

pub fn list_ipv4_interfaces() -> Vec<NetworkInterface> {
    let mut seen = HashSet::new();
    let mut items: Vec<(u8, String, NetworkInterface)> = Vec::new();

    if let Ok(addrs) = if_addrs::get_if_addrs() {
        for iface in addrs {
            let IpAddr::V4(ipv4) = iface.addr.ip() else {
                continue;
            };
            if ipv4.is_unspecified() || ipv4.is_multicast() || ipv4.is_broadcast() {
                continue;
            }
            let ip_str = ipv4.to_string();
            if !seen.insert(ip_str.clone()) {
                continue;
            }
            let rank = ip_rank(ipv4);
            let name = iface.name.trim().to_owned();
            let sort_name = name.to_lowercase();
            items.push((
                rank,
                sort_name,
                NetworkInterface {
                    name: if name.is_empty() {
                        if ipv4.is_loopback() {
                            "Loopback".into()
                        } else {
                            "NIC".into()
                        }
                    } else {
                        name
                    },
                    ip: ip_str,
                    loopback: ipv4.is_loopback(),
                },
            ));
        }
    }

    if seen.insert("127.0.0.1".into()) {
        items.push((
            3,
            "loopback".into(),
            NetworkInterface {
                name: "Loopback".into(),
                ip: "127.0.0.1".into(),
                loopback: true,
            },
        ));
    }

    items.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.ip.cmp(&b.2.ip))
    });

    items.into_iter().map(|(_, _, item)| item).collect()
}
