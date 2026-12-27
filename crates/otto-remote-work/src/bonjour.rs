//! Finding each other on the same network, with the system's own `dns-sd`.
//!
//! What is announced is what a person would type: a name, an address, a port
//! and the certificate's fingerprint. It gives no access, and it is not
//! trusted: the code on both screens decides, and then the pinned key.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use crate::types::Nearby;

const SERVICE: &str = "_otto-work._tcp";
const DNS_SD: &str = "/usr/bin/dns-sd";

/// Runs while its input is open, so the announcement ends with Otto, however
/// Otto ends.
const HOLD: &str = "\"$@\" >/dev/null 2>&1 & p=$!; /bin/cat >/dev/null; kill $p";

/// The announcement of this Mac. Dropping it takes it back.
pub struct Announcement(#[allow(dead_code)] Child);

pub fn announce(name: &str, port: u16, fingerprint: &str) -> Option<Announcement> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    Command::new("/bin/sh")
        .args([
            "-c",
            HOLD,
            "otto-announce",
            DNS_SD,
            "-R",
            name,
            SERVICE,
            "local",
        ])
        .arg(port.to_string())
        .arg(format!("fp={fingerprint}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(Announcement)
        .inspect_err(|e| tracing::warn!(error = %e, "remote work: could not announce this Mac"))
        .ok()
}

/// The Macs that announce themselves now.
pub async fn browse(wait: Duration) -> Vec<Nearby> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let Ok(mut child) = Command::new(DNS_SD)
        .args(["-Z", SERVICE, "local"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        // It never ends by itself: read what comes in time.
        let mut stdout = stdout.take(256 * 1024);
        let _ = tokio::time::timeout(wait, stdout.read_to_end(&mut out)).await;
    }
    let _ = child.kill().await;
    parse(&String::from_utf8_lossy(&out))
}

/// `My\032Studio` → `My Studio` (decimal escapes, UTF-8 bytes).
fn unescape(raw: &str) -> String {
    let b = raw.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let code = b
            .get(i + 1..i + 4)
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| d.parse::<u8>().ok());
        match code {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.extend(b.get(i + 1));
                i += 2;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse(zone: &str) -> Vec<Nearby> {
    let mut found: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    for line in zone.lines() {
        let mut parts = line.split_whitespace();
        let (Some(owner), Some(kind)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some(label) = owner.strip_suffix(&format!(".{SERVICE}")) else {
            continue;
        };
        let at = found.iter().position(|f| f.0 == label).unwrap_or_else(|| {
            found.push((label.to_string(), None, None));
            found.len() - 1
        });
        match kind {
            // priority weight port host
            "SRV" => {
                let v: Vec<&str> = parts.take(4).collect();
                if let [_, _, port, host] = v[..] {
                    let host = host.trim_end_matches('.');
                    found[at].1 = crate::ident::clean_address(&format!("{host}:{port}")).ok();
                }
            }
            "TXT" => {
                found[at].2 = parts
                    .filter_map(|p| p.trim_matches('"').strip_prefix("fp="))
                    .find_map(|fp| crate::ident::clean_fingerprint(fp).ok());
            }
            _ => {}
        }
    }
    found
        .into_iter()
        .filter_map(|(label, address, fingerprint)| {
            let address = address?;
            Some(Nearby {
                name: crate::worker::clean_name(&unescape(&label)),
                addresses: vec![address.clone()],
                address,
                fingerprint,
                paired: false,
            })
        })
        .collect()
}

/// The name people know this Mac by (System Settings > General > Sharing).
#[allow(clippy::disallowed_methods)] // one ~ms local read, memoized
pub fn computer_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Mac".into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_dns_sd_prints() {
        let fp = "ab".repeat(32);
        // Copied from `dns-sd -Z` on macOS 27.
        let zone = format!(
            "Browsing for _otto-work._tcp.local\n\
             ; To direct clients to browse a different domain\n\
             lb._dns-sd._udp    PTR     @\n\
             _otto-work._tcp    PTR     My\\032Studio\\032(2)._otto-work._tcp\n\
             My\\032Studio\\032(2)._otto-work._tcp   SRV     0 0 7701 studio.local. ; Replace with\n\
             My\\032Studio\\032(2)._otto-work._tcp   TXT     \"fp={fp}\" \"v=1\"\n\
             Half._otto-work._tcp   TXT     \"fp=zz\"\n"
        );
        assert_eq!(
            parse(&zone),
            [Nearby {
                name: "My Studio (2)".into(),
                address: "https://studio.local:7701".into(),
                addresses: vec!["https://studio.local:7701".into()],
                fingerprint: Some(fp),
                paired: false,
            }]
        );
    }

    #[test]
    fn names_are_unescaped_as_bytes() {
        assert_eq!(unescape("Caf\\195\\169\\.x"), "Café.x");
    }
}
