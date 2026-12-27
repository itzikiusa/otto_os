//! The clock, threads and sockets under a link. otto-screen-link decides what
//! is sent and when; nothing here looks into a packet.

use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Mutex;
use std::time::Duration;

pub const MS: u64 = 1_000_000;
pub const SECOND: u64 = 1_000 * MS;

/// Larger than any packet of the link, which fits Tailscale's 1280 bytes.
pub const LARGEST: usize = 2048;
/// A burst of pictures must not overflow the socket while a thread waits its turn.
const BUFFER: libc::c_int = 4 << 20;
/// How soon the receiving thread sees that its session is over.
const RECEIVE_TIMEOUT: Duration = Duration::from_millis(200);

extern "C" {
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
}

/// Nanoseconds on the clock the capture and display times use (CLOCK_UPTIME_RAW).
pub fn now() -> u64 {
    // SAFETY: a clock id the system knows, no pointers.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

/// A thread the scheduler treats like the one that draws the interface: its
/// waits are not stretched to save power.
pub fn thread(name: &str, body: impl FnOnce() + Send + 'static) -> io::Result<()> {
    const USER_INTERACTIVE: u32 = 0x21;
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            // SAFETY: changes this thread only.
            unsafe { pthread_set_qos_class_self_np(USER_INTERACTIVE, 0) };
            body()
        })
        .map(|_| ())
}

fn enlarge(socket: &UdpSocket) {
    for option in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        // SAFETY: an open socket and an int that lives through the call. A
        // refusal leaves the default size, which works too.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                std::ptr::from_ref(&BUFFER).cast(),
                size_of_val(&BUFFER) as libc::socklen_t,
            );
        }
    }
}

/// The controlled Mac's socket, on a port macOS picks. One IPv6 socket takes
/// IPv4 as well; a Mac with IPv6 switched off gets an IPv4 one.
pub fn listen() -> io::Result<(UdpSocket, u16)> {
    let socket = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
        .or_else(|_| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)))?;
    enlarge(&socket);
    socket.set_read_timeout(Some(RECEIVE_TIMEOUT))?;
    let port = socket.local_addr()?.port();
    Ok((socket, port))
}

/// The viewing Mac's socket. Connected, so macOS drops packets from anyone
/// else and says when nobody listens over there.
pub fn connect(to: SocketAddr) -> io::Result<UdpSocket> {
    let socket = if to.is_ipv4() {
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
    } else {
        UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
    }?;
    enlarge(&socket);
    socket.connect(to)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

/// Sends one packet, `to` none on a connected socket. A full interface queue
/// empties within microseconds, so it is worth a few short waits. A packet that
/// still does not fit is dropped like any lost one.
pub fn send(socket: &UdpSocket, to: Option<SocketAddr>, packet: &[u8]) -> io::Result<()> {
    for _ in 0..20 {
        let sent = match to {
            Some(to) => socket.send_to(packet, to),
            None => socket.send(packet),
        };
        match sent {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e)
                if e.kind() == ErrorKind::WouldBlock || e.raw_os_error() == Some(libc::ENOBUFS) =>
            {
                std::thread::sleep(Duration::from_micros(200));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// How the newest packet of a round fared.
#[derive(Debug)]
pub enum Sent {
    Nothing,
    Fine,
    Failed(SocketAddr, io::Error),
}

/// Packets the link handed out, kept until its lock is free again.
#[derive(Default)]
pub struct Outgoing {
    bytes: Vec<u8>,
    packets: Vec<(SocketAddr, usize)>,
}

impl Outgoing {
    pub fn push(&mut self, to: SocketAddr, packet: &[u8]) {
        self.bytes.extend_from_slice(packet);
        self.packets.push((to, self.bytes.len()));
    }
    /// A send that fails is a lost packet: the link asks for it again. The last
    /// error tells the person why nothing arrives.
    pub fn send(&mut self, socket: &UdpSocket) -> Sent {
        let mut sent = Sent::Nothing;
        let mut start = 0;
        for (to, end) in self.packets.drain(..) {
            sent = match send(socket, Some(to), &self.bytes[start..end]) {
                Ok(()) => Sent::Fine,
                Err(e) => Sent::Failed(to, e),
            };
            start = end;
        }
        self.bytes.clear();
        sent
    }
}

/// Lets a thread sleep until a time, a packet, or a [`Waiter::wake`] from any
/// other thread, whichever comes first.
pub struct Waiter(OwnedFd);

impl Waiter {
    pub fn new() -> io::Result<Self> {
        // SAFETY: kqueue() gives a new descriptor or -1.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: open, and owned by nobody else.
        let waiter = Self(unsafe { OwnedFd::from_raw_fd(queue) });
        waiter.change(0, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0)?;
        Ok(waiter)
    }

    /// Also wakes for packets on `socket`. Closing the socket ends that.
    pub fn watch(&self, socket: &UdpSocket) -> io::Result<()> {
        let socket = socket.as_raw_fd() as usize;
        self.change(socket, libc::EVFILT_READ, libc::EV_ADD, 0)
    }

    pub fn wake(&self) {
        let _ = self.change(0, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER);
    }

    /// `until` is a time of [`now`].
    pub fn wait(&self, until: u64) {
        let left = until.saturating_sub(now());
        let timeout = libc::timespec {
            tv_sec: (left / SECOND) as libc::time_t,
            tv_nsec: (left % SECOND) as libc::c_long,
        };
        let mut happened = [event(0, 0, 0, 0), event(0, 0, 0, 0)];
        // SAFETY: room for two events, and a timeout that lives through the call.
        // An early return only makes the caller look again.
        unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                std::ptr::null(),
                0,
                happened.as_mut_ptr(),
                happened.len() as libc::c_int,
                &timeout,
            );
        }
    }

    fn change(&self, ident: usize, filter: i16, flags: u16, fflags: u32) -> io::Result<()> {
        let change = event(ident, filter, flags, fflags);
        // SAFETY: one change that lives through the call, no room for events.
        let done = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if done < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn event(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

/// Work for a link's thread. AppKit, the capture and the encoder must not wait
/// for the network, so all they do is leave something here.
pub struct Inbox<T> {
    work: Mutex<Vec<T>>,
    pub waiter: Waiter,
}

impl<T> Inbox<T> {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            work: Mutex::new(Vec::new()),
            waiter: Waiter::new()?,
        })
    }
    pub fn push(&self, item: T) {
        super::lock(&self.work).push(item);
        self.waiter.wake();
    }
    pub fn take(&self) -> Vec<T> {
        std::mem::take(&mut *super::lock(&self.work))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn one_socket_takes_both_families() {
        let (host, port) = listen().unwrap();
        for to in [
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ] {
            let viewer = connect(to).unwrap();
            send(&viewer, None, b"hello").unwrap();
            let mut buffer = [0; LARGEST];
            let (length, from) = host.recv_from(&mut buffer).unwrap();
            assert_eq!(&buffer[..length], b"hello");
            // The answer finds its way back, whichever family asked.
            let mut out = Outgoing::default();
            out.push(from, b"one");
            out.push(from, b"three");
            assert!(matches!(out.send(&host), Sent::Fine));
            assert!(matches!(out.send(&host), Sent::Nothing));
            let waiter = Waiter::new().unwrap();
            waiter.watch(&viewer).unwrap();
            for answer in [&b"one"[..], b"three"] {
                waiter.wait(now() + 5 * SECOND);
                let length = viewer.recv(&mut buffer).unwrap();
                assert_eq!(&buffer[..length], answer);
            }
        }
    }

    #[test]
    fn a_failed_send_says_where_to_and_why() {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        // Bound to loopback, it cannot reach anything else.
        let to = SocketAddr::from(([192, 0, 2, 1], 9));
        let mut out = Outgoing::default();
        out.push(to, b"hello");
        let Sent::Failed(there, error) = out.send(&socket) else {
            panic!("that cannot have worked");
        };
        assert_eq!(there, to);
        assert!(error.raw_os_error().is_some());
        // The next round starts clean.
        assert!(matches!(out.send(&socket), Sent::Nothing));
    }

    #[test]
    fn a_wait_ends_at_its_time() {
        let waiter = Waiter::new().unwrap();
        let start = now();
        waiter.wait(start + 20 * MS);
        let waited = now() - start;
        assert!(waited >= 19 * MS, "{waited}");
        // A time that has passed does not wait at all.
        waiter.wait(start);
        assert!(now() - start < 5 * SECOND);
    }

    #[test]
    fn work_from_another_thread_wakes_the_wait() {
        let inbox = Arc::new(Inbox::new().unwrap());
        let other = inbox.clone();
        let start = now();
        let pushed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.push(1);
            other.push(2);
        });
        inbox.waiter.wait(start + 30 * SECOND);
        assert!(
            now() - start < 20 * SECOND,
            "the wait slept through the work"
        );
        pushed.join().unwrap();
        assert_eq!(inbox.take(), [1, 2]);
        assert!(inbox.take().is_empty());
        // A wake between two waits is not lost.
        inbox.push(3);
        let again = now();
        inbox.waiter.wait(again + 30 * SECOND);
        assert!(now() - again < 20 * SECOND);
    }
}
