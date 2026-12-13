//! LAN Cast discovery for Chromecast (`_googlecast._tcp.local.`) and AirPlay
//! (`_raop._tcp.local.` / `_airplay._tcp.local.`) receivers using pure-std mDNS.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CastKind {
    Chromecast,
    AirPlay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastDevice {
    pub name: String,
    pub kind: CastKind,
    pub host: String,
    pub ip: Option<Ipv4Addr>,
    pub port: u16,
}

/// Builds a standard mDNS PTR query packet for `service` (e.g. `_googlecast._tcp.local.`).
pub fn build_ptr_query(service: &str) -> Vec<u8> {
    let mut pkt = vec![0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    for label in service.trim_end_matches('.').split('.') {
        let bytes = label.as_bytes();
        if !bytes.is_empty() && bytes.len() <= 63 {
            pkt.push(bytes.len() as u8);
            pkt.extend_from_slice(bytes);
        }
    }
    pkt.push(0);
    pkt.extend_from_slice(&12u16.to_be_bytes()); // PTR
    pkt.extend_from_slice(&1u16.to_be_bytes()); // IN
    pkt
}

/// Discovers Chromecast & AirPlay receivers on the local LAN within `timeout`.
pub fn discover(timeout: Duration) -> Vec<CastDevice> {
    let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)) else {
        return Vec::new();
    };
    let _ = sock.set_multicast_ttl_v4(255);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let mcast = SocketAddr::V4(SocketAddrV4::new(MDNS_ADDR, MDNS_PORT));

    for svc in ["_googlecast._tcp.local.", "_airplay._tcp.local.", "_raop._tcp.local."] {
        let _ = sock.send_to(&build_ptr_query(svc), mcast);
    }

    let mut devices = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        let Ok((len, peer)) = sock.recv_from(&mut buf) else {
            continue;
        };
        let peer_ip = match peer {
            SocketAddr::V4(v4) => Some(*v4.ip()),
            SocketAddr::V6(_) => None,
        };
        parse_mdns_response(&buf[..len], peer_ip, &mut devices);
    }
    devices
}

fn parse_mdns_response(pkt: &[u8], peer_ip: Option<Ipv4Addr>, out: &mut Vec<CastDevice>) {
    if pkt.len() < 12 || (pkt[2] & 0x80) == 0 {
        return;
    }
    let text = String::from_utf8_lossy(pkt);
    let kind = if text.contains("_googlecast") {
        CastKind::Chromecast
    } else if text.contains("_airplay") || text.contains("_raop") {
        CastKind::AirPlay
    } else {
        return;
    };
    let default_port = match kind {
        CastKind::Chromecast => 8009,
        CastKind::AirPlay => 7000,
    };
    let label = peer_ip.map_or_else(|| "LAN Receiver".to_owned(), |ip| ip.to_string());
    if !out.iter().any(|d| d.ip == peer_ip && d.kind == kind) {
        out.push(CastDevice {
            name: match kind {
                CastKind::Chromecast => format!("Chromecast ({label})"),
                CastKind::AirPlay => format!("AirPlay ({label})"),
            },
            kind,
            host: label,
            ip: peer_ip,
            port: default_port,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptr_query_encodes_googlecast_and_airplay() {
        let q = build_ptr_query("_googlecast._tcp.local.");
        assert_eq!(u16::from_be_bytes([q[4], q[5]]), 1);
        assert!(q.windows(11).any(|w| w == b"_googlecast"));
        assert!(q.ends_with(&[0x00, 0x0C, 0x00, 0x01]));
    }
}
