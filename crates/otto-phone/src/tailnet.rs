//! What `tailscale status --json` says about the computers around this Mac: where
//! they are, and how they are reached (remote work, docs/features/remote-work.md).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Clone, Default)]
pub struct Tailnet {
    /// The other Macs that are online, by name.
    pub macs: Vec<(String, IpAddr)>,
    /// Whether a computer is reached without a relay.
    pub ways: HashMap<IpAddr, bool>,
    /// The name and the address of this Mac.
    pub own: Vec<String>,
}

/// The list of computers is asked again every few seconds, and for each one of
/// them; Tailscale is asked once for all.
pub async fn tailnet() -> Tailnet {
    type Known = Option<(Instant, Tailnet)>;
    static KNOWN: Mutex<Known> = Mutex::new(None);
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    const KEEP: Duration = Duration::from_secs(5);
    let _one = ONE.lock().await;
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some((_, tailnet)) = known.filter(|(at, _)| at.elapsed() < KEEP) {
        return tailnet;
    }
    let args = vec!["status".to_string(), "--json".to_string()];
    let cli = crate::tailscale::system();
    let said = tokio::time::timeout(Duration::from_secs(3), cli.run(args)).await;
    let tailnet = match said {
        Ok(Ok(out)) if out.success => serde_json::from_str(&out.stdout)
            .map(|v| Tailnet {
                ways: tailnet_ways(&v),
                own: tailnet_self(&v),
                macs: tailnet_macs(&v),
            })
            .unwrap_or_default(),
        _ => Tailnet::default(),
    };
    *KNOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), tailnet.clone()));
    tailnet
}

/// Of `tailscale status --json`: each address of a computer, and whether it is
/// reached without a relay. One that Tailscale does not talk to now has no way
/// yet, so it is not in the list.
fn tailnet_ways(status: &Value) -> HashMap<IpAddr, bool> {
    let peers = status.get("Peer").and_then(Value::as_object);
    let mut ways = HashMap::new();
    for peer in peers.into_iter().flat_map(|p| p.values()) {
        let text = |key: &str| peer.get(key).and_then(Value::as_str).unwrap_or_default();
        let direct = !text("CurAddr").is_empty();
        let active = peer.get("Active").and_then(Value::as_bool) == Some(true);
        if !direct && (!active || text("Relay").is_empty()) {
            continue;
        }
        let ips = peer.get("TailscaleIPs").and_then(Value::as_array);
        for ip in ips.into_iter().flatten().filter_map(Value::as_str) {
            if let Ok(ip) = ip.parse() {
                ways.insert(ip, direct);
            }
        }
    }
    ways
}

/// Of the same answer: the name and the address this Mac has in the tailnet.
/// The listener is IPv4 only.
fn tailnet_self(status: &Value) -> Vec<String> {
    if status.get("BackendState").and_then(Value::as_str) != Some("Running") {
        return Vec::new();
    }
    let me = |key: &str| status.get("Self").and_then(|s| s.get(key));
    let name = me("DNSName")
        .and_then(Value::as_str)
        .map(|n| n.trim_end_matches('.').to_ascii_lowercase());
    let ips = me("TailscaleIPs").and_then(Value::as_array);
    let ip = ips
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|ip| ip.parse::<Ipv4Addr>().is_ok());
    name.filter(|n| !n.is_empty())
        .into_iter()
        .chain(ip.map(str::to_string))
        .collect()
}

/// Of the same answer: the other Macs that are online, by name and IPv4 (their
/// listener has no other). Tailscale names a Mac once in the whole tailnet.
fn tailnet_macs(status: &Value) -> Vec<(String, IpAddr)> {
    if status.get("BackendState").and_then(Value::as_str) != Some("Running") {
        return Vec::new();
    }
    let peers = status.get("Peer").and_then(Value::as_object);
    let mut macs: Vec<(String, IpAddr)> = peers
        .into_iter()
        .flat_map(|p| p.values())
        .filter_map(|p| {
            let text = |key: &str| p.get(key).and_then(Value::as_str).unwrap_or_default();
            let online = p.get("Online").and_then(Value::as_bool) == Some(true);
            if !online || !["macos", "darwin"].contains(&text("OS").to_ascii_lowercase().as_str()) {
                return None;
            }
            let label = text("DNSName").split('.').next().unwrap_or_default();
            let name = if label.is_empty() {
                text("HostName")
            } else {
                label
            };
            let ips = p.get("TailscaleIPs").and_then(Value::as_array)?;
            let ip = ips
                .iter()
                .filter_map(Value::as_str)
                .find_map(|ip| ip.parse::<Ipv4Addr>().ok())?;
            Some((name.to_string(), IpAddr::V4(ip)))
        })
        .collect();
    macs.sort();
    macs
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn tailscale_says_how_a_computer_is_reached() {
        let ways = tailnet_ways(&json!({"Peer": {
            "a": {"TailscaleIPs": ["100.64.0.2", "fd7a:115c:a1e0::2"],
                  "CurAddr": "192.168.1.4:41641", "Relay": "fra", "Active": true},
            "b": {"TailscaleIPs": ["100.64.0.3"], "CurAddr": "", "Relay": "fra", "Active": true},
            "c": {"TailscaleIPs": ["100.64.0.4"], "CurAddr": "", "Relay": "fra", "Active": false},
            "d": {"CurAddr": "x"},
        }}));
        let way = |ip: &str| ways.get(&ip.parse::<IpAddr>().unwrap()).copied();
        assert_eq!(way("100.64.0.2"), Some(true));
        assert_eq!(way("fd7a:115c:a1e0::2"), Some(true));
        assert_eq!(way("100.64.0.3"), Some(false));
        assert_eq!(way("100.64.0.4"), None, "nobody talks to it now");
        assert!(tailnet_ways(&json!({})).is_empty());
    }

    #[test]
    fn tailscale_says_where_this_mac_is() {
        let mut status = json!({"BackendState": "Running", "Self": {
            "DNSName": "Studio.tail1.ts.net.",
            "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.64.0.2"],
        }});
        assert_eq!(tailnet_self(&status), ["studio.tail1.ts.net", "100.64.0.2"]);
        status["Self"]["DNSName"] = json!("");
        assert_eq!(tailnet_self(&status), ["100.64.0.2"]);
        status["BackendState"] = json!("Stopped");
        assert!(
            tailnet_self(&status).is_empty(),
            "nobody reaches it there now"
        );
        assert!(tailnet_self(&json!({})).is_empty());
    }

    #[test]
    fn the_other_macs_in_the_tailnet_are_found() {
        let mut status = json!({"BackendState": "Running", "Peer": {
            "a": {"DNSName": "studio.tail1.ts.net.", "HostName": "Studio", "OS": "macOS",
                  "Online": true, "TailscaleIPs": ["fd7a:115c:a1e0::2", "100.64.0.2"]},
            "b": {"HostName": "Attic", "OS": "macOS", "Online": true,
                  "TailscaleIPs": ["100.64.0.3"]},
            "off": {"HostName": "x", "OS": "macOS", "Online": false, "TailscaleIPs": ["100.64.0.4"]},
            "phone": {"HostName": "x", "OS": "iOS", "Online": true, "TailscaleIPs": ["100.64.0.5"]},
            "no address": {"HostName": "x", "OS": "macOS", "Online": true},
        }});
        let found = tailnet_macs(&status);
        let found: Vec<_> = found
            .iter()
            .map(|(n, ip)| (n.as_str(), ip.to_string()))
            .collect();
        let want = [("Attic", "100.64.0.3"), ("studio", "100.64.0.2")];
        assert_eq!(found, want.map(|(n, ip)| (n, ip.to_string())));
        status["BackendState"] = json!("Stopped");
        assert!(tailnet_macs(&status).is_empty());
    }
}
