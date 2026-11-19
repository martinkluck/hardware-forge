//! Parallel DNS provider latency benchmark.
//!
//! Probes major public DNS providers (Cloudflare, Google, Quad9, AdGuard,
//! OpenDNS) in parallel from the user's network and ranks them by average
//! TCP/53+443 handshake latency so the user can apply the fastest resolver
//! in one click.

use serde::{Deserialize, Serialize};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

/// Static definition of a well-known public DNS provider.
#[derive(Debug, Clone, Copy)]
pub struct DnsProviderSpec {
    pub name: &'static str,
    pub primary_ip: &'static str,
    pub secondary_ip: &'static str,
    pub probe_addr: &'static str,
    pub note: &'static str,
}

/// Public DNS providers benchmarked by HardwareForge.
pub const PROVIDERS: [DnsProviderSpec; 5] = [
    DnsProviderSpec {
        name: "Cloudflare",
        primary_ip: "1.1.1.1",
        secondary_ip: "1.0.0.1",
        probe_addr: "1.1.1.1:443",
        note: "Baja latencia global, privacidad sin logs",
    },
    DnsProviderSpec {
        name: "Google DNS",
        primary_ip: "8.8.8.8",
        secondary_ip: "8.8.4.4",
        probe_addr: "8.8.8.8:443",
        note: "Alta disponibilidad y peering global",
    },
    DnsProviderSpec {
        name: "Quad9",
        primary_ip: "9.9.9.9",
        secondary_ip: "149.112.112.112",
        probe_addr: "9.9.9.9:443",
        note: "Bloqueo automático de dominios maliciosos",
    },
    DnsProviderSpec {
        name: "AdGuard DNS",
        primary_ip: "94.140.14.14",
        secondary_ip: "94.140.15.15",
        probe_addr: "94.140.14.14:443",
        note: "Bloqueo integrado de anuncios y rastreadores",
    },
    DnsProviderSpec {
        name: "OpenDNS",
        primary_ip: "208.67.222.222",
        secondary_ip: "208.67.220.220",
        probe_addr: "208.67.222.222:443",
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

/// Benchmarks all [`PROVIDERS`] concurrently (3 probes each) and returns them
/// sorted from fastest to slowest (unreachable providers last).
pub fn run_dns_benchmark() -> Vec<DnsProviderResult> {
    let mut handles = Vec::with_capacity(PROVIDERS.len());
    for spec in PROVIDERS {
        handles.push(thread::spawn(move || {
            let addr: SocketAddr = spec.probe_addr.parse().expect("valid dns socket addr");
            let mut times = Vec::with_capacity(3);
            for _ in 0..3 {
                let t = Instant::now();
                if TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).is_ok() {
                    times.push(t.elapsed().as_secs_f64() * 1000.0);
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
}
