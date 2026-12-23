use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::Result;

/// UDP port on which every Seestar answers discovery probes.
pub const DISCOVERY_PORT: u16 = 4720;
/// The telescope's address when you join its own Wi-Fi hotspot.
pub const HOTSPOT_IP: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);

const PROBE: &[u8] = b"{\"id\": 1, \"method\": \"scan_iscope\", \"params\": \"\"}\n\n";

/// A telescope that answered a discovery probe.
#[derive(Debug, Clone, PartialEq)]
pub struct Discovered {
    pub serial: String,
    pub ip: IpAddr,
    pub model: String,
    pub ssid: Option<String>,
    /// How many programs are connected to it already.
    pub clients: Option<i64>,
}

/// Find telescopes on the local network by UDP broadcast, as the phone app
/// does. Listens for the whole `timeout`; two seconds is plenty.
///
/// Returns an empty list when nothing answers. Results are ordered by serial
/// number, so the order is stable between runs.
pub fn discover(timeout: Duration) -> Result<Vec<Discovered>> {
    let mut targets: Vec<Ipv4Addr> = if_addrs::get_if_addrs()?
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => v4.broadcast,
            _ => None,
        })
        .collect();
    targets.push(Ipv4Addr::BROADCAST);
    targets.sort();
    targets.dedup();
    probe(&targets, DISCOVERY_PORT, timeout)
}

fn probe(targets: &[Ipv4Addr], port: u16, timeout: Duration) -> Result<Vec<Discovered>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(150)))?;
    let deadline = Instant::now() + timeout;
    let mut next_probe = Instant::now();
    let mut found = BTreeMap::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        if Instant::now() >= next_probe {
            for target in targets {
                // One dead interface must not stop the others.
                let _ = socket.send_to(PROBE, (*target, port));
            }
            next_probe += Duration::from_millis(500);
        }
        // Errors here are timeouts, or Windows relaying an ICMP rejection.
        let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
        if let Some(d) = parse_reply(&buf[..n], from.ip()) {
            found.insert(d.serial.clone(), d);
        }
    }
    Ok(found.into_values().collect())
}

fn parse_reply(data: &[u8], ip: IpAddr) -> Option<Discovered> {
    let msg: Value = serde_json::from_slice(data).ok()?;
    let r = &msg["result"];
    let text = |k: &str| r[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    Some(Discovered {
        serial: text("sn")?,
        ip,
        model: text("product_model").or_else(|| text("model")).unwrap_or_default(),
        ssid: text("ssid"),
        clients: r["tcp_client_num"].as_i64(),
    })
}

impl Discovered {
    /// Connect to this telescope with default settings.
    pub fn connect(&self) -> Result<crate::Seestar> {
        crate::Seestar::connect(&self.ip.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_scope_and_ignores_noise() {
        let scope = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = scope.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            let (n, from) = scope.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..n], PROBE);
            scope.send_to(b"not json", from).unwrap();
            scope.send_to(br#"{"result":{"model":"no serial"}}"#, from).unwrap();
            let reply = br#"{"result":{"sn":"abc123","product_model":"Seestar S50 Pro","tcp_client_num":1}}"#;
            scope.send_to(reply, from).unwrap();
        });
        let found = probe(&[Ipv4Addr::LOCALHOST], port, Duration::from_millis(400)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].serial, "abc123");
        assert_eq!(found[0].model, "Seestar S50 Pro");
        assert_eq!(found[0].clients, Some(1));
    }
}
