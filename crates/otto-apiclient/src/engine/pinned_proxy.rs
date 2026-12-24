//! A SOCKS5 endpoint on loopback that leads to exactly one place: the forwarded
//! port of a cluster route.
//!
//! The HTTP client has no way to connect to another port than the URL's. Given
//! this as its proxy it keeps the URL as typed, so the Host header and the TLS
//! name check use the real name, while every byte goes to the forward. It
//! accepts only the URL's own host and port: nothing else can be reached
//! through it, whatever a redirect says.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use otto_core::k8s_route::OpenRoute;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// The listener; connections already made outlive it and hold the route.
pub(crate) struct PinnedProxy {
    url: String,
    accept: JoinHandle<()>,
}

impl PinnedProxy {
    pub(crate) async fn start(
        route: Arc<OpenRoute>,
        host: String,
        port: u16,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("socks5h://{}", listener.local_addr()?);
        let host: Arc<str> = plain_host(&host).into();
        let accept = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (route, host) = (route.clone(), host.clone());
                tokio::spawn(async move {
                    let _ = relay(socket, &route, &host, port).await;
                });
            }
        });
        Ok(Self { url, accept })
    }

    /// The proxy URL (`socks5h`: the name is handed over, never resolved here).
    pub(crate) fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for PinnedProxy {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// A host for comparison: lower case, no IPv6 brackets.
fn plain_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

/// SOCKS5 reply codes.
const GRANTED: u8 = 0;
const NOT_ALLOWED: u8 = 2;
const UNREACHABLE: u8 = 5;

async fn relay(
    mut client: TcpStream,
    route: &OpenRoute,
    host: &str,
    port: u16,
) -> std::io::Result<()> {
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    if head[0] != 5 {
        return Ok(());
    }
    client.write_all(&[5, 0]).await?;

    let mut ask = [0u8; 4];
    client.read_exact(&mut ask).await?;
    let asked = match ask[3] {
        1 => {
            let mut ip = [0u8; 4];
            client.read_exact(&mut ip).await?;
            IpAddr::from(Ipv4Addr::from(ip)).to_string()
        }
        3 => {
            let mut name = vec![0u8; client.read_u8().await? as usize];
            client.read_exact(&mut name).await?;
            plain_host(&String::from_utf8_lossy(&name))
        }
        4 => {
            let mut ip = [0u8; 16];
            client.read_exact(&mut ip).await?;
            IpAddr::from(Ipv6Addr::from(ip)).to_string()
        }
        _ => return Ok(()),
    };
    let asked_port = client.read_u16().await?;
    if ask[1] != 1 || asked != host || asked_port != port {
        return reply(&mut client, NOT_ALLOWED).await;
    }
    let Ok(mut cluster) = connect(route.addr).await else {
        return reply(&mut client, UNREACHABLE).await;
    };
    reply(&mut client, GRANTED).await?;
    tokio::io::copy_bidirectional(&mut client, &mut cluster).await?;
    Ok(())
}

async fn connect(addr: SocketAddr) -> std::io::Result<TcpStream> {
    let socket = TcpStream::connect(addr).await?;
    let _ = socket.set_nodelay(true);
    Ok(socket)
}

async fn reply(client: &mut TcpStream, code: u8) -> std::io::Result<()> {
    client.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}
