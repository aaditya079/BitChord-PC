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

fn read_dns_name(pkt: &[u8], start: usize) -> Option<(String, usize)> {
    let mut pos = start;
    let mut next_offset = None;
    let mut jumps = 0u8;
    let mut labels: Vec<String> = Vec::new();
    let mut total_len = 0usize;

    loop {
        let len = *pkt.get(pos)?;
        if len == 0 {
            let end = next_offset.unwrap_or(pos + 1);
            return Some((labels.join("."), end));
        }
        match len & 0xC0 {
            0xC0 => {
                let b2 = *pkt.get(pos + 1)?;
                let ptr = (((len & 0x3F) as usize) << 8) | (b2 as usize);
                if ptr >= pkt.len() || jumps >= 16 {
                    return None;
                }
                if next_offset.is_none() {
                    next_offset = Some(pos + 2);
                }
                pos = ptr;
                jumps += 1;
            }
            0x00 => {
                let l = len as usize;
                let slice = pkt.get(pos + 1..pos + 1 + l)?;
                total_len = total_len.checked_add(l + 1)?;
                if total_len > 255 {
                    return None;
                }
                labels.push(String::from_utf8_lossy(slice).to_ascii_lowercase());
                pos += 1 + l;
            }
            _ => return None,
        }
    }
}

fn kind_from_service_name(name: &str) -> Option<CastKind> {
    let trimmed = name.trim_end_matches('.');
    if trimmed == "_googlecast._tcp.local" || trimmed.ends_with("._googlecast._tcp.local") {
        Some(CastKind::Chromecast)
    } else if trimmed == "_airplay._tcp.local"
        || trimmed.ends_with("._airplay._tcp.local")
        || trimmed == "_raop._tcp.local"
        || trimmed.ends_with("._raop._tcp.local")
    {
        Some(CastKind::AirPlay)
    } else {
        None
    }
}

fn parse_mdns_response(pkt: &[u8], peer_ip: Option<Ipv4Addr>, out: &mut Vec<CastDevice>) {
    // Must be a standard DNS response (QR=1, RCODE=0) with at least one answer/additional record.
    if pkt.len() < 12 || (pkt[2] & 0x80) == 0 || (pkt[3] & 0x0F) != 0 {
        return;
    }
    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let nscount = u16::from_be_bytes([pkt[8], pkt[9]]) as usize;
    let arcount = u16::from_be_bytes([pkt[10], pkt[11]]) as usize;
    if ancount == 0 {
        return;
    }

    let mut pos = 12;
    for _ in 0..qdcount {
        let Ok((_, next)) = read_dns_name(pkt, pos).ok_or(()) else {
            return;
        };
        if next + 4 > pkt.len() {
            return;
        }
        pos = next + 4;
    }

    let mut found_kind: Option<CastKind> = None;
    let mut srv_port: Option<u16> = None;
    let mut a_ip: Option<Ipv4Addr> = None;

    let total_rrs = ancount.saturating_add(nscount).saturating_add(arcount);
    for rr_idx in 0..total_rrs {
        let Some((name, next)) = read_dns_name(pkt, pos) else {
            return;
        };
        if next + 10 > pkt.len() {
            return;
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rdlength = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let rdata_start = next + 10;
        let Some(rdata_end) = rdata_start.checked_add(rdlength) else {
            return;
        };
        let Some(rdata) = pkt.get(rdata_start..rdata_end) else {
            return;
        };
        pos = rdata_end;

        let is_answer = rr_idx < ancount;
        match rtype {
            // PTR (12) in Answer section
            12 if is_answer => {
                if let Some(kind) = kind_from_service_name(&name)
                    && read_dns_name(pkt, rdata_start).is_some()
                {
                    found_kind.get_or_insert(kind);
                }
            }
            // SRV (33) in Answer or Additional section
            33 if rdata.len() >= 6 => {
                let port = u16::from_be_bytes([rdata[4], rdata[5]]);
                if let Some(kind) = kind_from_service_name(&name) {
                    if is_answer {
                        found_kind.get_or_insert(kind);
                    }
                    if port != 0 {
                        srv_port.get_or_insert(port);
                    }
                } else if found_kind.is_some() && port != 0 {
                    srv_port.get_or_insert(port);
                }
            }
            // A (1)
            1 if rdata.len() == 4 => {
                a_ip.get_or_insert(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]));
            }
            _ => {}
        }
    }

    let Some(kind) = found_kind else {
        return;
    };
    let ip = a_ip.or(peer_ip);
    let port = srv_port.unwrap_or(match kind {
        CastKind::Chromecast => 8009,
        CastKind::AirPlay => 7000,
    });
    let label = ip.map_or_else(|| "LAN Receiver".to_owned(), |addr| addr.to_string());
    if !out.iter().any(|d| d.ip == ip && d.kind == kind) {
        out.push(CastDevice {
            name: match kind {
                CastKind::Chromecast => format!("Chromecast ({label})"),
                CastKind::AirPlay => format!("AirPlay ({label})"),
            },
            kind,
            host: label,
            ip,
            port,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_dns_name(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for label in name.trim_end_matches('.').split('.') {
            if !label.is_empty() {
                out.push(label.len() as u8);
                out.extend_from_slice(label.as_bytes());
            }
        }
        out.push(0);
        out
    }

    #[test]
    fn ptr_query_encodes_googlecast_and_airplay() {
        let q = build_ptr_query("_googlecast._tcp.local.");
        assert_eq!(u16::from_be_bytes([q[4], q[5]]), 1);
        assert!(q.windows(11).any(|w| w == b"_googlecast"));
        assert!(q.ends_with(&[0x00, 0x0C, 0x00, 0x01]));
    }

    #[test]
    fn rejects_spoofed_mdns_packets_without_valid_answer_records() {
        let ip = Some(Ipv4Addr::new(192, 168, 1, 50));
        let mut out = Vec::new();

        // 1. Response flag set, ANCOUNT = 0, arbitrary substring "_googlecast" in trailing garbage.
        let mut spoof_empty = vec![0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        spoof_empty.extend_from_slice(b"_googlecast._tcp.local.");
        parse_mdns_response(&spoof_empty, ip, &mut out);
        assert!(out.is_empty());

        // 2. Question section mentions _airplay._tcp.local., but ANCOUNT = 0.
        let mut spoof_qd_only = vec![0x00, 0x00, 0x84, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        spoof_qd_only.extend_from_slice(&encode_dns_name("_airplay._tcp.local."));
        spoof_qd_only.extend_from_slice(&[0x00, 0x0C, 0x00, 0x01]);
        parse_mdns_response(&spoof_qd_only, ip, &mut out);
        assert!(out.is_empty());

        // 3. Truncated / malformed RR claiming ANCOUNT = 1 with "_raop" substring.
        let mut spoof_malformed = vec![0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
        spoof_malformed.extend_from_slice(b"\x05_raop\x00\x00\x0c\x00\x01\x00\x00\x00\x10\x00\xff");
        parse_mdns_response(&spoof_malformed, ip, &mut out);
        assert!(out.is_empty());

        // 4. Valid PTR answer record for _googlecast._tcp.local. succeeds.
        let mut valid = vec![0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00];
        valid.extend_from_slice(&encode_dns_name("_googlecast._tcp.local."));
        valid.extend_from_slice(&12u16.to_be_bytes()); // PTR
        valid.extend_from_slice(&1u16.to_be_bytes()); // IN
        valid.extend_from_slice(&120u32.to_be_bytes()); // TTL
        let target = encode_dns_name("LivingRoom._googlecast._tcp.local.");
        valid.extend_from_slice(&(target.len() as u16).to_be_bytes());
        valid.extend_from_slice(&target);
        parse_mdns_response(&valid, ip, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, CastKind::Chromecast);
        assert_eq!(out[0].port, 8009);
    }
}
