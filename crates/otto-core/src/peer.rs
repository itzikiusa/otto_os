//! Who is on the other end of a request, as far as the network can tell —
//! the input to the phone-access rule "a device token works only from the
//! tailnet or this Mac" (`otto_phone`, `otto_rbac::devices`).
//!
//! `tailscale serve` is a reverse proxy inside `tailscaled`: every tailnet
//! request reaches the daemon from `127.0.0.1` with the `Host` the phone used
//! (`<mac>.<tailnet>.ts.net`) and `X-Forwarded-For` SET (not appended) to the
//! tailnet source address; a Funnel (public) request also carries
//! `Tailscale-Funnel-Request`. So a loopback peer is the tailnet only when all
//! of: a `*.ts.net` Host, no Funnel marker, and a forwarded address inside the
//! Tailscale ranges. A direct peer (the optional network listener) is judged
//! by its own address. A process on this Mac can forge those headers — it is
//! on this Mac, which is what the rule admits anyway.
//!
//! `cloudflared` is a loopback proxy too, for the whole internet. Its requests
//! always carry `Cf-Ray` and `Cf-Connecting-Ip`, so a loopback request with one
//! of them is never this Mac, whatever its `Host` says ([`through_cloudflare`]).

use std::net::IpAddr;

/// Where a request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerKind {
    /// This Mac: a loopback peer that addressed the daemon by a loopback name
    /// (the desktop app, a local tool).
    Local,
    /// A device on the owner's tailnet (directly, or via `tailscale serve`).
    Tailnet,
    /// Anyone on the internet, through the Cloudflare tunnel a person turned on
    /// in Settings > Phone access. The host guard lets in a paired phone's
    /// token, the pairing itself and the app's own files, nothing else.
    Tunnel,
    /// Anything else: the LAN, a Cloudflare tunnel, Tailscale Funnel, …
    Other,
}

/// The classified peer of the current request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPeer {
    /// The best-known client address (the forwarded tailnet address behind
    /// `tailscale serve`, else the socket peer).
    pub ip: IpAddr,
    pub kind: PeerKind,
}

impl RequestPeer {
    /// The tailnet, this Mac, or Otto's own tunnel — where a device token may
    /// be used from.
    pub fn trusted_for_devices(&self) -> bool {
        matches!(
            self.kind,
            PeerKind::Local | PeerKind::Tailnet | PeerKind::Tunnel
        )
    }
}

/// A request `cloudflared` on this Mac handed over; `None` when it did not come
/// that way. `tunnel_host` is the public name of the tunnel Otto runs, `None`
/// while it is off: a hidden `Host` is then somebody else's tunnel, and gets no
/// more than any stranger. `cf_ip` is `Cf-Connecting-Ip`, which Cloudflare sets
/// itself.
pub fn through_cloudflare(
    peer: IpAddr,
    host: Option<&str>,
    cf_ray: bool,
    cf_ip: Option<&str>,
    tunnel_host: Option<&str>,
) -> Option<RequestPeer> {
    if !peer.to_canonical().is_loopback() {
        return None;
    }
    let ours = tunnel_host.is_some() && host == tunnel_host;
    // Rewritten to a loopback name in the tunnel's settings. Another public
    // name (a share link's domain) keeps the rules it has.
    let hidden = (cf_ray || cf_ip.is_some()) && host.is_none_or(is_loopback_host);
    if !ours && !hidden {
        return None;
    }
    Some(RequestPeer {
        ip: cf_ip
            .and_then(|v| v.trim().parse::<IpAddr>().ok())
            .map_or(peer, |ip| ip.to_canonical()),
        kind: if tunnel_host.is_some() {
            PeerKind::Tunnel
        } else {
            PeerKind::Other
        },
    })
}

/// `100.64.0.0/10` (Tailscale's CGNAT range) or `fd7a:115c:a1e0::/48`.
pub fn is_tailnet_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0xC0) == 64
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h == "localhost"
        || h.ends_with(".localhost")
        || h.parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

/// Classify a request. `host` is the port-stripped, lower-cased `Host`;
/// `forwarded_for` the raw `X-Forwarded-For`; `funnel` whether a
/// `Tailscale-Funnel-Request` header is present.
pub fn classify_peer(
    peer: IpAddr,
    host: Option<&str>,
    forwarded_for: Option<&str>,
    funnel: bool,
) -> RequestPeer {
    let peer = peer.to_canonical();
    if is_tailnet_ip(peer) {
        return RequestPeer {
            ip: peer,
            kind: PeerKind::Tailnet,
        };
    }
    if !peer.is_loopback() {
        return RequestPeer {
            ip: peer,
            kind: PeerKind::Other,
        };
    }
    let Some(host) = host.filter(|h| !h.is_empty()) else {
        return RequestPeer {
            ip: peer,
            kind: PeerKind::Other,
        };
    };
    if is_loopback_host(host) {
        return RequestPeer {
            ip: peer,
            kind: PeerKind::Local,
        };
    }
    // The LAST entry is the one the nearest proxy (tailscaled) wrote.
    let fwd = forwarded_for
        .and_then(|v| v.rsplit(',').next())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical());
    match fwd {
        Some(ip) if host.ends_with(".ts.net") && !funnel && is_tailnet_ip(ip) => RequestPeer {
            ip,
            kind: PeerKind::Tailnet,
        },
        Some(ip) => RequestPeer {
            ip,
            kind: PeerKind::Other,
        },
        None => RequestPeer {
            ip: peer,
            kind: PeerKind::Other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn tailnet_ranges() {
        assert!(is_tailnet_ip(ip("100.64.0.1")));
        assert!(is_tailnet_ip(ip("100.111.7.125")));
        assert!(is_tailnet_ip(ip("100.127.255.255")));
        assert!(!is_tailnet_ip(ip("100.128.0.1")));
        assert!(!is_tailnet_ip(ip("100.63.255.255")));
        assert!(!is_tailnet_ip(ip("192.168.1.2")));
        assert!(is_tailnet_ip(ip("fd7a:115c:a1e0::932:77e")));
        assert!(!is_tailnet_ip(ip("fd7a:115c:a1e1::1")));
        assert!(is_tailnet_ip(ip("::ffff:100.100.1.1")));
    }

    #[test]
    fn serve_proxied_tailnet_request_is_tailnet() {
        let p = classify_peer(
            ip("127.0.0.1"),
            Some("mac.tail0b7b6b.ts.net"),
            Some("100.111.7.125"),
            false,
        );
        assert_eq!(p.kind, PeerKind::Tailnet);
        assert_eq!(p.ip, ip("100.111.7.125"));
    }

    #[test]
    fn funnel_lan_tunnel_and_spoofed_hosts_are_not_tailnet() {
        // Funnel: public client, even with a tailnet-looking forwarded value.
        let f = classify_peer(
            ip("127.0.0.1"),
            Some("mac.x.ts.net"),
            Some("100.1.2.3"),
            true,
        );
        assert_eq!(f.kind, PeerKind::Other);
        // A Cloudflare tunnel: loopback peer, foreign host.
        let cf = classify_peer(
            ip("127.0.0.1"),
            Some("otto.example.com"),
            Some("100.64.0.9"),
            false,
        );
        assert_eq!(cf.kind, PeerKind::Other);
        // A ts.net host with a public forwarded address.
        let pubf = classify_peer(
            ip("127.0.0.1"),
            Some("mac.x.ts.net"),
            Some("8.8.8.8"),
            false,
        );
        assert_eq!(pubf.kind, PeerKind::Other);
        // A ts.net host with no forwarded address at all.
        let none = classify_peer(ip("127.0.0.1"), Some("mac.x.ts.net"), None, false);
        assert_eq!(none.kind, PeerKind::Other);
        // A LAN peer.
        let lan = classify_peer(ip("192.168.1.9"), Some("192.168.1.2"), None, false);
        assert_eq!(lan.kind, PeerKind::Other);
        assert!(!lan.trusted_for_devices());
    }

    #[test]
    fn the_tunnel_is_never_this_mac() {
        let lo = ip("127.0.0.1");
        let on = Some("phone.example.com");
        let t = |host, ray, cf, tunnel| through_cloudflare(lo, host, ray, cf, tunnel);
        // Its own name.
        let p = t(on, true, Some("203.0.113.9"), on).unwrap();
        assert_eq!((p.kind, p.ip), (PeerKind::Tunnel, ip("203.0.113.9")));
        // The Host header rewritten to loopback in the tunnel's settings: with
        // either header the request is still from the internet.
        for (ray, cf) in [(true, None), (false, Some("203.0.113.9"))] {
            let p = t(Some("localhost"), ray, cf, on).unwrap();
            assert_eq!(p.kind, PeerKind::Tunnel);
            // Otto's tunnel is off: somebody else's cloudflared.
            let p = t(Some("127.0.0.1"), ray, cf, None).unwrap();
            assert_eq!(p.kind, PeerKind::Other);
        }
        // No Host at all is not a way around it.
        assert_eq!(t(None, true, None, on).unwrap().kind, PeerKind::Tunnel);
        // Everything else is judged as before.
        assert_eq!(t(Some("localhost"), false, None, on), None);
        assert_eq!(t(Some("share.example.com"), true, None, on), None);
        // Another machine cannot claim the name.
        let lan = ip("192.168.1.9");
        assert_eq!(through_cloudflare(lan, on, true, None, on), None);
    }

    #[test]
    fn last_forwarded_entry_wins() {
        // A client-sent value first, the proxy's own last.
        let p = classify_peer(
            ip("127.0.0.1"),
            Some("mac.x.ts.net"),
            Some("100.64.0.1, 8.8.8.8"),
            false,
        );
        assert_eq!(p.kind, PeerKind::Other);
    }

    #[test]
    fn loopback_names_and_direct_tailnet_peers() {
        for h in [Some("localhost"), Some("127.0.0.1"), Some("[::1]")] {
            let p = classify_peer(ip("127.0.0.1"), h, None, false);
            assert_eq!(p.kind, PeerKind::Local, "{h:?}");
            assert!(p.trusted_for_devices());
        }
        // Absent or empty Host / :authority on loopback MUST fail closed.
        for h in [None, Some("")] {
            let p = classify_peer(ip("127.0.0.1"), h, None, false);
            assert_eq!(p.kind, PeerKind::Other, "{h:?}");
            assert!(!p.trusted_for_devices());
        }
        let direct = classify_peer(ip("100.100.3.4"), Some("100.120.1.1"), None, false);
        assert_eq!(direct.kind, PeerKind::Tailnet);
    }
}
