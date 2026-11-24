//! Parallel DNS provider latency benchmark.
//!
//! Probes major public DNS providers (Cloudflare, Google, Quad9, AdGuard,
//! OpenDNS) in parallel using real RFC 1035 UDP/53 DNS `A` queries (with
//! real RFC 1035 TCP/53 DNS fallback if UDP/53 is blocked) and validates both
//! transaction ID and `RCODE == 0` so blocked resolvers are never recommended.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

/// Static definition of a well-known public DNS provider.
#[derive(Debug, Clone, Copy)]
pub struct DnsProviderSpec {
    pub name: &'static str,
    pub primary_ip: &'static str,
    pub secondary_ip: &'static str,
    pub note: &'static str,
}

/// Public DNS providers benchmarked by HardwareForge.
pub const PROVIDERS: [DnsProviderSpec; 5] = [
    DnsProviderSpec {
        name: "Cloudflare",
        primary_ip: "1.1.1.1",
        secondary_ip: "1.0.0.1",
        note: "Baja latencia global, privacidad sin logs",
    },
    DnsProviderSpec {
        name: "Google DNS",
        primary_ip: "8.8.8.8",
        secondary_ip: "8.8.4.4",
        note: "Alta disponibilidad y peering global",
    },
    DnsProviderSpec {
        name: "Quad9",
        primary_ip: "9.9.9.9",
        secondary_ip: "149.112.112.112",
        note: "Bloqueo automático de dominios maliciosos",
    },
    DnsProviderSpec {
        name: "AdGuard DNS",
        primary_ip: "94.140.14.14",
        secondary_ip: "94.140.15.15",
        note: "Bloqueo integrado de anuncios y rastreadores",
    },
    DnsProviderSpec {
        name: "OpenDNS",
        primary_ip: "208.67.222.222",
        secondary_ip: "208.67.220.220",
        note: "Protección anti-phishing de Cisco",
    },
];

/// Ranked benchmark result for a single DNS provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DnsProviderResult {
    pub name: String,
    pub servers_csv: String,
    pub note: String,
    pub avg_ms: Option<f64>,
    pub reachable: bool,
}

/// Builds a minimal RFC 1035 DNS standard query (`A` / `IN`, recursion desired)
/// for `domain` with transaction ID `tx_id`.
pub fn build_dns_a_query(tx_id: u16, domain: &str) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // Standard query, RD=1
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT=0
    pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT=0
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT=0
    for label in domain.split('.').filter(|l| !l.is_empty()) {
        let bytes = label.as_bytes();
        pkt.push(bytes.len() as u8);
        pkt.extend_from_slice(bytes);
    }
    pkt.push(0); // Root label
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QTYPE=A
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS=IN
    pkt
}

/// Validates an RFC 1035 DNS response header: minimum 12 bytes, matching `tx_id`,
/// `QR == 1` (response bit set), and `RCODE == 0` (NOERROR, rejecting REFUSED/SERVFAIL).
pub fn is_valid_dns_response(buf: &[u8], tx_id: u16) -> bool {
    buf.len() >= 12
        && u16::from_be_bytes([buf[0], buf[1]]) == tx_id
        && (buf[2] & 0x80) != 0
        && (buf[3] & 0x0F) == 0
}

/// Sends a real UDP/53 DNS query to `addr` and returns round-trip time in ms.
fn probe_dns_udp(addr: SocketAddr, tx_id: u16, domain: &str) -> Option<f64> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket
        .set_read_timeout(Some(Duration::from_millis(1200)))
        .ok()?;
    socket
        .set_write_timeout(Some(Duration::from_millis(1200)))
        .ok()?;
    let query = build_dns_a_query(tx_id, domain);
    let mut buf = [0u8; 512];
    let t = Instant::now();
    socket.send_to(&query, addr).ok()?;
    let (len, from_addr) = socket.recv_from(&mut buf).ok()?;
    if from_addr.ip() == addr.ip() && is_valid_dns_response(&buf[..len], tx_id) {
        Some(t.elapsed().as_secs_f64() * 1000.0)
    } else {
        None
    }
}

/// Sends a real RFC 1035 TCP/53 DNS query (2-byte length prefix) as fallback when
/// UDP/53 is filtered, verifying `RCODE == 0` so non-DNS ports are never mistaken for DNS.
fn probe_dns_tcp53(addr: SocketAddr, tx_id: u16, domain: &str) -> Option<f64> {
    let query = build_dns_a_query(tx_id, domain);
    let len_prefix = (query.len() as u16).to_be_bytes();
    let t = Instant::now();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1200)));
    stream.write_all(&len_prefix).ok()?;
    stream.write_all(&query).ok()?;
    let mut resp_len_buf = [0u8; 2];
    stream.read_exact(&mut resp_len_buf).ok()?;
    let resp_len = u16::from_be_bytes(resp_len_buf) as usize;
    if !(12..=4096).contains(&resp_len) {
        return None;
    }
    let mut resp = vec![0u8; resp_len];
    stream.read_exact(&mut resp).ok()?;
    if is_valid_dns_response(&resp, tx_id) {
        Some(t.elapsed().as_secs_f64() * 1000.0)
    } else {
        None
    }
}

/// Benchmarks all [`PROVIDERS`] concurrently (3 real UDP/53 DNS queries each,
/// falling back to real TCP/53 DNS if UDP/53 is blocked) and returns them sorted
/// from fastest to slowest (unreachable providers last).
pub fn run_dns_benchmark() -> Vec<DnsProviderResult> {
    const DOMAINS: [&str; 3] = ["cloudflare.com", "github.com", "google.com"];
    let mut handles = Vec::with_capacity(PROVIDERS.len());
    for (p_idx, spec) in PROVIDERS.into_iter().enumerate() {
        handles.push(thread::spawn(move || {
            let ip: IpAddr = spec.primary_ip.parse().expect("valid dns ip");
            let dns_addr = SocketAddr::new(ip, 53);
            let mut times = Vec::with_capacity(3);
            for (q_idx, domain) in DOMAINS.iter().enumerate() {
                let tx_id = 0x4800u16 + ((p_idx as u16) << 4) + q_idx as u16;
                if let Some(ms) = probe_dns_udp(dns_addr, tx_id, domain)
                    .or_else(|| probe_dns_tcp53(dns_addr, tx_id, domain))
                {
                    times.push(ms);
                }
            }
            let avg_ms = if times.is_empty() {
                None
            } else {
                Some(times.iter().sum::<f64>() / times.len() as f64)
            };
            DnsProviderResult {
                name: spec.name.to_string(),
                servers_csv: format!("{}, {}", spec.primary_ip, spec.secondary_ip),
                note: spec.note.to_string(),
                avg_ms,
                reachable: avg_ms.is_some(),
            }
        }));
    }

    let mut results: Vec<DnsProviderResult> =
        handles.into_iter().filter_map(|h| h.join().ok()).collect();
    sort_dns_results(&mut results);
    results
}

/// Sorts DNS benchmark results from fastest reachable latency to slowest.
pub fn sort_dns_results(results: &mut [DnsProviderResult]) {
    results.sort_by(|a, b| match (a.avg_ms, b.avg_ms) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.name.cmp(&b.name),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_fastest_reachable_provider_first() {
        let mut items = vec![
            DnsProviderResult {
                name: "Slow".into(),
                servers_csv: "8.8.8.8, 8.8.4.4".into(),
                note: String::new(),
                avg_ms: Some(32.5),
                reachable: true,
            },
            DnsProviderResult {
                name: "Offline".into(),
                servers_csv: "9.9.9.9".into(),
                note: String::new(),
                avg_ms: None,
                reachable: false,
            },
            DnsProviderResult {
                name: "Fast".into(),
                servers_csv: "1.1.1.1, 1.0.0.1".into(),
                note: String::new(),
                avg_ms: Some(9.2),
                reachable: true,
            },
        ];
        sort_dns_results(&mut items);
        assert_eq!(items[0].name, "Fast");
        assert_eq!(items[1].name, "Slow");
        assert_eq!(items[2].name, "Offline");
    }

    #[test]
    fn builds_valid_rfc1035_dns_a_query() {
        let pkt = build_dns_a_query(0x1234, "cloudflare.com");
        assert_eq!(&pkt[0..2], &[0x12, 0x34]); // tx id
        assert_eq!(&pkt[2..4], &[0x01, 0x00]); // RD=1
        assert_eq!(&pkt[4..6], &[0x00, 0x01]); // QDCOUNT=1
        assert_eq!(pkt[12], 10); // "cloudflare".len()
        assert_eq!(&pkt[13..23], b"cloudflare");
        assert_eq!(pkt[23], 3); // "com".len()
        assert_eq!(&pkt[24..27], b"com");
        assert_eq!(pkt[27], 0); // root terminator
        assert_eq!(&pkt[28..32], &[0x00, 0x01, 0x00, 0x01]); // QTYPE=A, QCLASS=IN
    }

    #[test]
    fn dns_response_validator_rejects_refused_servfail_and_bad_txid() {
        let mut ok_resp = [0u8; 12];
        ok_resp[0..2].copy_from_slice(&0x4801u16.to_be_bytes());
        ok_resp[2] = 0x81; // QR=1, RD=1
        ok_resp[3] = 0x80; // RA=1, RCODE=0 (NOERROR)
        assert!(is_valid_dns_response(&ok_resp, 0x4801));
        assert!(!is_valid_dns_response(&ok_resp, 0x9999));

        let mut refused = ok_resp;
        refused[3] = 0x85; // RCODE=5 (REFUSED)
        assert!(!is_valid_dns_response(&refused, 0x4801));

        let mut servfail = ok_resp;
        servfail[3] = 0x82; // RCODE=2 (SERVFAIL)
        assert!(!is_valid_dns_response(&servfail, 0x4801));

        let mut query_only = ok_resp;
        query_only[2] = 0x01; // QR=0
        assert!(!is_valid_dns_response(&query_only, 0x4801));

        assert!(!is_valid_dns_response(&ok_resp[..8], 0x4801));
    }
}
