//! May Otto use the local network? Since macOS 15 that needs the yes of the
//! person at this Mac, and macOS has no call that tells: a packet to a local
//! address is refused, with error 65, also while its question is still open. A
//! way over Tailscale is not local. The daemon is allowed by itself, the app is
//! not.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

/// Where a person allows it, on the Mac that must.
pub const PLACE: &str = "System Settings > Privacy & Security > Local Network";
/// "Discard": nobody answers there.
const DISCARD: u16 = 9;

const UNKNOWN: u8 = 0;
const NO: u8 = 1;
const YES: u8 = 2;
/// What the last real attempt showed.
static LAST: AtomicU8 = AtomicU8::new(UNKNOWN);

/// For the daemon, every two seconds. Looks again after a no, as the person may
/// have allowed it since, and once at the start when macOS has asked before.
pub fn allowed() -> Option<bool> {
    match LAST.load(Ordering::SeqCst) {
        YES => {}
        NO => attempt(),
        _ if asked_before() => attempt(),
        _ => {}
    }
    known()
}

fn known() -> Option<bool> {
    match LAST.load(Ordering::SeqCst) {
        UNKNOWN => None,
        last => Some(last == YES),
    }
}

/// A person wants it allowed. macOS puts its question only once, so after that
/// the page in System Settings is opened. Not for the main thread.
pub fn ask() {
    let before = asked_before();
    attempt();
    if before && known() == Some(false) {
        let page = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";
        let _ = std::process::Command::new("/usr/bin/open")
            .arg(page)
            .status();
    }
}

/// Have macOS ask now, while someone is likely to be here, and not in the
/// middle of the first session.
pub fn ask_once() {
    if known().is_none() {
        attempt();
    }
}

/// Did macOS refuse this? Then it is remembered.
pub fn refused(to: SocketAddr, error: &io::Error) -> bool {
    let no = is_no(error) && local(to);
    if no {
        note(NO);
    }
    no
}

/// A connection from `from` to `to` stands.
pub fn worked(from: SocketAddr, to: SocketAddr) {
    if known() != Some(true) && direct(from.ip(), to.ip(), &networks()) {
        note(YES);
    }
}

/// For a local address. A neighbour that is switched off gives another error;
/// for any other address this one means that the router is gone.
fn is_no(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EHOSTUNREACH)
}

fn note(now: u8) {
    if LAST.swap(now, Ordering::SeqCst) != now {
        remember_asked();
    }
}

/// One byte to a neighbour, as macOS only decides about real traffic. Without a
/// local network nothing is learned.
fn attempt() {
    if apart() {
        return;
    }
    for network in networks() {
        let Some(to) = network.neighbour() else {
            continue;
        };
        let to = SocketAddr::new(to, DISCARD);
        match bound(network.interface, to).and_then(|s| s.send(&[0])) {
            Ok(_) => return note(YES),
            Err(e) if is_no(&e) => return note(NO),
            // This network is on its way out. Another may do.
            Err(_) => {}
        }
    }
}

/// A socket that uses this interface only. A VPN or Tailscale can have a route for
/// the same addresses, and what goes that way needs no permission.
fn bound(interface: u32, to: SocketAddr) -> io::Result<UdpSocket> {
    let (any, level, option): (IpAddr, _, _) = if to.is_ipv4() {
        let any = Ipv4Addr::UNSPECIFIED.into();
        (any, libc::IPPROTO_IP, libc::IP_BOUND_IF)
    } else {
        let any = Ipv6Addr::UNSPECIFIED.into();
        (any, libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
    };
    let socket = UdpSocket::bind((any, 0))?;
    // SAFETY: an open socket and an int that lives through the call.
    let done = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            option,
            std::ptr::from_ref(&interface).cast(),
            size_of_val(&interface) as libc::socklen_t,
        )
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.set_nonblocking(true)?;
    socket.connect(to)?;
    Ok(socket)
}

// ---- asked before -----------------------------------------------------------

/// A test or the screen probe: another program to macOS, whose answer says
/// nothing about Otto, but with the same folder.
fn apart() -> bool {
    cfg!(test) || crate::native::probe::MODE.get().is_some()
}

fn marker() -> Option<PathBuf> {
    if apart() {
        return None;
    }
    let dir = crate::native::app().app_data_dir().ok()?;
    Some(dir.join("asked-local-network"))
}

fn asked_before() -> bool {
    marker().is_some_and(|m| m.exists())
}

fn remember_asked() {
    if let Some(marker) = marker().filter(|m| !m.exists()) {
        if let Err(e) = crate::fs_atomic::write_atomic(&marker, b"1") {
            crate::lifecycle::event(&format!("local network marker failed: {e}"));
        }
    }
}

// ---- what is local ----------------------------------------------------------

/// A network this Mac is on, by an interface that can broadcast: Wi-Fi and
/// Ethernet, but no VPN. That is what macOS calls local.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Network {
    own: IpAddr,
    /// Bits of the address that name the network.
    prefix: u32,
    /// The number macOS has for the interface.
    interface: u32,
}

/// As a number with its first bit on top, whichever family.
fn bits(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(ip) => u128::from(ip.to_bits()) << 96,
        IpAddr::V6(ip) => ip.to_bits(),
    }
}

impl Network {
    fn mask(&self) -> u128 {
        u128::MAX.checked_shl(128 - self.prefix).unwrap_or(0)
    }

    fn holds(&self, ip: IpAddr) -> bool {
        ip.is_ipv4() == self.own.is_ipv4() && (bits(ip) ^ bits(self.own)) & self.mask() == 0
    }

    /// The first other address, as a rule the router.
    fn neighbour(&self) -> Option<IpAddr> {
        let (step, longest) = if self.own.is_ipv4() {
            (1 << 96, 30)
        } else {
            (1, 126)
        };
        // One that works only with the name of its interface.
        let bound = matches!(self.own, IpAddr::V6(ip) if ip.is_unicast_link_local());
        if self.prefix > longest || bound {
            return None;
        }
        let first = (bits(self.own) & self.mask()) + step;
        let other = if first == bits(self.own) {
            first + step
        } else {
            first
        };
        Some(if self.own.is_ipv4() {
            Ipv4Addr::from_bits((other >> 96) as u32).into()
        } else {
            Ipv6Addr::from_bits(other).into()
        })
    }
}

fn is_local(ip: IpAddr, networks: &[Network]) -> bool {
    let ip = ip.to_canonical();
    matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local())
        || networks.iter().any(|n| n.holds(ip))
}

/// Whether that goes over a local network itself. Through a VPN it would come from
/// the address this Mac has there.
fn direct(from: IpAddr, to: IpAddr, networks: &[Network]) -> bool {
    let (from, to) = (from.to_canonical(), to.to_canonical());
    networks.iter().any(|n| n.own == from && n.holds(to))
}

/// On this Mac's own network, so its permission counts.
pub fn local(to: SocketAddr) -> bool {
    is_local(to.ip(), &networks())
}

/// The address in `from`, read as one of `family`: a mask may not name its own,
/// and may leave out the zeros at its end.
///
/// # Safety
/// `from` is NULL or what getifaddrs gave.
unsafe fn ip(from: *const libc::sockaddr, family: libc::sa_family_t) -> Option<IpAddr> {
    if from.is_null() {
        return None;
    }
    let mut whole = [0; size_of::<libc::sockaddr_in6>()];
    let length = usize::from((*from).sa_len).min(whole.len());
    std::ptr::copy_nonoverlapping(from.cast::<u8>(), whole.as_mut_ptr(), length);
    let at = whole.as_ptr();
    match i32::from(family) {
        libc::AF_INET => {
            let v4 = at.cast::<libc::sockaddr_in>().read_unaligned();
            Some(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)).into())
        }
        libc::AF_INET6 => {
            let v6 = at.cast::<libc::sockaddr_in6>().read_unaligned();
            Some(Ipv6Addr::from(v6.sin6_addr.s6_addr).into())
        }
        _ => None,
    }
}

/// IPv4 first: it has a router to talk to in almost every home.
fn networks() -> Vec<Network> {
    let mut all = Vec::new();
    let mut first = std::ptr::null_mut();
    // SAFETY: getifaddrs gives a list that stays until freeifaddrs, once.
    unsafe {
        if libc::getifaddrs(&mut first) != 0 {
            return all;
        }
        let mut next = first;
        while let Some(one) = next.as_ref() {
            next = one.ifa_next;
            let flags = one.ifa_flags as i32;
            if flags & libc::IFF_BROADCAST == 0 || flags & libc::IFF_UP == 0 {
                continue;
            }
            let Some(family) = one.ifa_addr.as_ref().map(|a| a.sa_family) else {
                continue;
            };
            let (own, mask) = (ip(one.ifa_addr, family), ip(one.ifa_netmask, family));
            let (Some(own), Some(mask)) = (own, mask) else {
                continue;
            };
            let prefix = bits(mask).leading_ones();
            let interface = libc::if_nametoindex(one.ifa_name);
            // 0: gone since. It would stand for any interface.
            if interface != 0 {
                all.push(Network {
                    own,
                    prefix,
                    interface,
                });
            }
        }
        libc::freeifaddrs(first);
    }
    all.sort_by_key(|n| n.own.is_ipv6());
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(own: &str, prefix: u32) -> Network {
        Network {
            own: own.parse().unwrap(),
            prefix,
            interface: 1,
        }
    }

    #[test]
    fn local_is_what_this_mac_reaches_without_a_router_or_a_vpn() {
        let home = [network("192.168.1.20", 24), network("2001:db8:5::20", 64)];
        for local in [
            "192.168.1.1",
            "192.168.1.254",
            // How a socket for both families names an IPv4 address.
            "::ffff:192.168.1.7",
            "2001:db8:5::1",
            "fe80::1",
        ] {
            assert!(is_local(local.parse().unwrap(), &home), "{local}");
        }
        for other in [
            // Tailscale, another private network behind the router, and loopback.
            "100.101.102.103",
            "fd7a:115c:a1e0::1",
            "192.168.2.1",
            "10.0.0.1",
            "127.0.0.1",
            "2001:db8:6::1",
            "17.253.144.10",
        ] {
            assert!(!is_local(other.parse().unwrap(), &home), "{other}");
        }
        assert!(!is_local("192.168.1.1".parse().unwrap(), &[]));
    }

    #[test]
    fn a_way_through_a_vpn_is_no_yes_for_the_local_network() {
        let home = [network("192.168.1.20", 24), network("10.0.0.5", 24)];
        let direct = |from: &str, to: &str| {
            let [from, to] = [from, to].map(|ip| ip.parse().unwrap());
            super::direct(from, to, &home)
        };
        assert!(direct("192.168.1.20", "192.168.1.7"));
        // Tailscale with a route for the network at home.
        assert!(!direct("100.101.102.103", "192.168.1.7"));
        assert!(!direct("10.0.0.5", "192.168.1.7"));
        assert!(!direct("192.168.1.20", "100.101.102.104"));
    }

    #[test]
    fn the_test_socket_stays_on_its_interface() {
        // SAFETY: a string that lives through the call.
        let loopback = unsafe { libc::if_nametoindex(c"lo0".as_ptr()) };
        assert_ne!(loopback, 0);
        for (to, level, option) in [
            ("127.0.0.1:9", libc::IPPROTO_IP, libc::IP_BOUND_IF),
            ("[::1]:9", libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF),
        ] {
            let socket = bound(loopback, to.parse().unwrap()).unwrap();
            let mut is = 0_u32;
            let mut size = size_of_val(&is) as libc::socklen_t;
            let out = std::ptr::from_mut(&mut is).cast();
            // SAFETY: room for the int that is asked for.
            let done =
                unsafe { libc::getsockopt(socket.as_raw_fd(), level, option, out, &mut size) };
            assert_eq!((done, is), (0, loopback), "{to}");
        }
        assert!(bound(u32::MAX, "127.0.0.1:9".parse().unwrap()).is_err());
    }

    #[test]
    fn the_attempt_goes_to_a_neighbour_and_never_to_this_mac() {
        let to = |own: &str, prefix| network(own, prefix).neighbour().map(|ip| ip.to_string());
        assert_eq!(to("192.168.1.20", 24).as_deref(), Some("192.168.1.1"));
        assert_eq!(to("192.168.1.1", 24).as_deref(), Some("192.168.1.2"));
        assert_eq!(to("172.20.10.5", 28).as_deref(), Some("172.20.10.1"));
        assert_eq!(to("2001:db8:5::1", 64).as_deref(), Some("2001:db8:5::2"));
        // Nobody else fits in, or the interface would have to be named.
        assert_eq!(to("10.0.0.1", 32), None);
        assert_eq!(to("10.0.0.0", 31), None);
        assert_eq!(to("fe80::5", 64), None);
    }

    #[test]
    fn only_error_65_for_a_local_address_is_a_no() {
        let error = io::Error::from_raw_os_error;
        assert!(is_no(&error(65)));
        for other in [libc::EHOSTDOWN, libc::ENETUNREACH, libc::ECONNREFUSED] {
            assert!(!is_no(&error(other)), "{other}");
        }
        // Tailscale with its router gone: no permission would help.
        let far = "100.101.102.103:9".parse().unwrap();
        assert!(!refused(far, &error(libc::EHOSTUNREACH)));
    }

    #[test]
    fn a_short_mask_without_a_family_is_read_right() {
        let mut mask = [0xff_u8; 28];
        // Length 7, no family, then the port and the first three bytes.
        (mask[0], mask[1]) = (7, 0);
        let from = mask.as_ptr().cast();
        // SAFETY: as long as any address.
        let read = unsafe { ip(from, libc::AF_INET as libc::sa_family_t) };
        assert_eq!(read, Some(Ipv4Addr::new(255, 255, 255, 0).into()));
    }

    #[test]
    fn macos_lists_the_networks_of_this_mac() {
        let out = std::process::Command::new("/sbin/ifconfig").output();
        let listed = String::from_utf8(out.expect("ifconfig runs").stdout).unwrap();
        for n in networks().iter().filter(|n| n.own.is_ipv4()) {
            let mask = (n.mask() >> 96) as u32;
            let line = format!("inet {} netmask {mask:#010x} broadcast", n.own);
            assert!(listed.contains(&line), "{line}");
        }
        for n in networks() {
            assert!(n.prefix <= 128 && !n.own.is_loopback(), "{n:?}");
            assert!(n.holds(n.own) && n.interface != 0, "{n:?}");
            assert!(
                n.neighbour().is_none_or(|to| to != n.own && n.holds(to)),
                "{n:?}"
            );
        }
    }
}
