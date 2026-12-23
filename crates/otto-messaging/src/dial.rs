//! Getting to a RabbitMQ or ActiveMQ broker: directly (behind the network
//! guard), over an SSH tunnel, or through a Kubernetes route; and the TLS both
//! protocols share.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use otto_apiclient::engine::{ssh_config_from_conn, workspace_allows_local};
use otto_core::domain::User;
use otto_core::k8s_route::{OpenRoute, RouteAsk, RouteUse};
use otto_core::{Error, Id, Result};
use otto_ssh::SshTunnel;
use otto_state::MessageConnectionFields;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::MessagingCtx;

/// Until a broker accepted the connection and the sign-in.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Until the broker says what became of one message.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(15);
/// Addresses tried for one host name.
const MAX_ADDRESSES: usize = 4;

/// A connection with its secrets, only ever held in memory.
#[derive(Clone)]
pub struct Endpoint {
    pub fields: MessageConnectionFields,
    pub password: String,
    pub client_key: String,
}

/// Who opens the connection, for the checks of a Kubernetes route.
#[derive(Clone, Copy)]
pub struct Asker<'a> {
    pub user: &'a User,
    /// A person's own credential is behind it; only then does `confirm` count.
    pub person: bool,
    /// The route's target, typed to confirm a production cluster.
    pub confirm: Option<&'a str>,
    /// One line for the cluster's audit log.
    pub what: &'a str,
}

/// An address ready to be connected to. The tunnel or forward behind it stays
/// up while this lives.
pub struct Dialed {
    pub addr: SocketAddr,
    /// The connector and the name the certificate must carry.
    pub tls: Option<(TlsConnector, String)>,
    route: Option<OpenRoute>,
    _tunnel: Option<SshTunnel>,
}

impl Dialed {
    /// `error`, with the reason the Kubernetes forward gave when it has one.
    pub async fn explain(&self, error: String) -> String {
        match &self.route {
            Some(route) => match route.failure().await {
                Some(cause) => format!("{} ({cause})", route.label()),
                None => error,
            },
            None => error,
        }
    }
}

/// `host[:port], host[:port]` with `port` where none is given.
pub fn parse_hosts(hosts: &str, port: u16) -> Result<Vec<(String, u16)>> {
    let mut out = Vec::new();
    for entry in hosts.split(',').map(str::trim).filter(|h| !h.is_empty()) {
        let bad = || Error::Invalid(format!("'{entry}' is not a host or host:port"));
        let (host, own_port) = if let Some(rest) = entry.strip_prefix('[') {
            let (host, tail) = rest.split_once(']').ok_or_else(bad)?;
            (host, tail.strip_prefix(':'))
        } else if entry.matches(':').count() > 1 {
            (entry, None) // a bare IPv6 address
        } else {
            match entry.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (entry, None),
            }
        };
        let port = match own_port {
            Some(text) => text
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(bad)?,
            None => port,
        };
        let fine = !host.is_empty()
            && !host.starts_with('-')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
        if !fine {
            return Err(bad());
        }
        out.push((host.to_string(), port));
    }
    Ok(out)
}

/// The places to try, in order.
pub fn hosts(fields: &MessageConnectionFields) -> Result<Vec<(String, u16)>> {
    let mut hosts = parse_hosts(&fields.hosts, fields.port)?;
    if let Some(route) = &fields.k8s_route {
        // One forward, one address; a host typed beside it is the name the
        // certificate must carry.
        hosts.truncate(1);
        if hosts.is_empty() {
            hosts.push((
                format!("{}.{}.svc", route.name, route.namespace),
                route.port,
            ));
        }
    }
    if hosts.is_empty() {
        return Err(Error::Invalid("the connection has no host".into()));
    }
    Ok(hosts)
}

/// Open the way to `host:port`.
pub async fn dial(
    ctx: &dyn MessagingCtx,
    wid: &Id,
    asker: Asker<'_>,
    endpoint: &Endpoint,
    host: &str,
    port: u16,
) -> Result<Dialed> {
    let fields = &endpoint.fields;
    let tls = if fields.tls {
        Some((connector(endpoint)?, host.to_string()))
    } else {
        None
    };
    if let Some(target) = &fields.k8s_route {
        let ask = RouteAsk {
            target,
            allowed: RouteUse::Change,
            what: asker.what,
            person: asker.person,
            confirm: asker.confirm,
        };
        let route = ctx.engine().open_k8s_route(ask, &asker.user.id).await?;
        return Ok(Dialed {
            addr: route.addr,
            tls,
            route: Some(route),
            _tunnel: None,
        });
    }
    if let Some(ssh) = &fields.ssh_connection_id {
        let conn = ctx
            .engine()
            .tunnel_connection(ssh, &asker.user.id)
            .await
            .map_err(Error::Upstream)?;
        let config = ssh_config_from_conn(&conn).map_err(Error::Invalid)?;
        // The host is resolved on the far side: a private name is the point.
        let tunnel = SshTunnel::open(&config, host, port).await?;
        return Ok(Dialed {
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), tunnel.local_port()),
            tls,
            route: None,
            _tunnel: Some(tunnel),
        });
    }
    let addresses = vetted(ctx, wid, host, port).await?;
    Ok(Dialed {
        addr: first_answering(&addresses).await?,
        tls,
        route: None,
        _tunnel: None,
    })
}

/// The addresses of `host` the API client may reach in this workspace. They
/// are dialled as they are: the name is not looked up again.
async fn vetted(
    ctx: &dyn MessagingCtx,
    wid: &Id,
    host: &str,
    port: u16,
) -> Result<Vec<SocketAddr>> {
    let bracketed = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    // The guard reads urls; only the host and the port matter to it.
    let probe = format!("http://{bracketed}:{port}/");
    if workspace_allows_local(ctx.engine().as_ref(), wid).await {
        return otto_netguard::resolve_checked_allow_local(&probe)
            .await
            .map(|(_, addrs)| addrs)
            .map_err(Error::Upstream);
    }
    match otto_netguard::resolve_host_checked(host, port).await {
        Ok(addrs) => Ok(addrs),
        Err(reason) => {
            let hint = if otto_netguard::precheck_url_allow_local(&probe).is_ok()
                && reason.contains("blocked")
            {
                " — a workspace admin can allow private addresses in the API client's settings, \
                 or reach the broker over SSH or Kubernetes"
            } else {
                ""
            };
            Err(Error::Upstream(format!("{reason}{hint}")))
        }
    }
}

/// A name with several addresses (`localhost`, a cluster) may answer on one of
/// them only.
async fn first_answering(addresses: &[SocketAddr]) -> Result<SocketAddr> {
    if let [only] = addresses {
        return Ok(*only);
    }
    let mut last = String::from("no address");
    for addr in addresses.iter().take(MAX_ADDRESSES) {
        match tokio::time::timeout(CONNECT_TIMEOUT / 2, TcpStream::connect(addr)).await {
            Ok(Ok(_)) => return Ok(*addr),
            Ok(Err(e)) => last = format!("{addr}: {e}"),
            Err(_) => last = format!("{addr}: no answer"),
        }
    }
    Err(Error::Upstream(format!("can't connect: {last}")))
}

fn certificates(pem: &str, what: &str) -> Result<Vec<CertificateDer<'static>>> {
    let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::Invalid(format!("the {what} is not valid PEM: {e}")))?;
    if certs.is_empty() {
        return Err(Error::Invalid(format!(
            "the {what} holds no certificate (PEM expected)"
        )));
    }
    Ok(certs)
}

/// TLS that trusts the public authorities and the connection's own, and shows
/// the client certificate when there is one.
pub fn connector(endpoint: &Endpoint) -> Result<TlsConnector> {
    let fields = &endpoint.fields;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(pem) = fields.ca_pem.as_deref().filter(|p| !p.trim().is_empty()) {
        for cert in certificates(pem, "CA certificate")? {
            roots
                .add(cert)
                .map_err(|e| Error::Invalid(format!("the CA certificate can't be used: {e}")))?;
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Internal(format!("tls config: {e}")))?
        .with_root_certificates(roots);
    let client = fields
        .client_cert_pem
        .as_deref()
        .filter(|p| !p.trim().is_empty());
    let config = match client {
        Some(pem) => {
            if endpoint.client_key.trim().is_empty() {
                return Err(Error::Invalid(
                    "the client certificate needs its private key".into(),
                ));
            }
            // The parser's error could quote the key: say only that it failed.
            let key = PrivateKeyDer::from_pem_slice(endpoint.client_key.as_bytes())
                .map_err(|_| Error::Invalid("the client key is not a valid PEM key".into()))?;
            builder
                .with_client_auth_cert(certificates(pem, "client certificate")?, key)
                .map_err(|e| Error::Invalid(format!("the client certificate can't be used: {e}")))?
        }
        None => builder.with_no_client_auth(),
    };
    Ok(TlsConnector::from(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::k8s_route::{ForwardKind, ForwardTarget};

    #[test]
    fn hosts_come_with_their_own_port_or_the_common_one() {
        assert_eq!(
            parse_hosts("mq-1, mq-2:5673 ,[::1]:5674,::1", 5672).unwrap(),
            vec![
                ("mq-1".to_string(), 5672),
                ("mq-2".into(), 5673),
                ("::1".into(), 5674),
                ("::1".into(), 5672),
            ]
        );
        for bad in [
            "mq:0",
            "mq:x",
            "a b",
            "u@mq",
            "http://mq",
            "-oProxy",
            "[::1",
        ] {
            assert!(parse_hosts(bad, 5672).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_kubernetes_route_is_one_place_whatever_was_typed() {
        let mut fields = MessageConnectionFields {
            port: 5672,
            k8s_route: Some(ForwardTarget {
                cluster_id: "c".into(),
                namespace: "mq".into(),
                kind: ForwardKind::Service,
                name: "rabbit".into(),
                port: 5672,
            }),
            ..Default::default()
        };
        assert_eq!(
            hosts(&fields).unwrap(),
            [("rabbit.mq.svc".to_string(), 5672)]
        );
        fields.hosts = "mq.example.com,other".into();
        assert_eq!(hosts(&fields).unwrap()[0].0, "mq.example.com");
        assert_eq!(hosts(&fields).unwrap().len(), 1);
        fields.k8s_route = None;
        fields.hosts = " ".into();
        assert!(hosts(&fields).is_err());
    }

    #[test]
    fn a_bad_key_is_not_quoted_back() {
        let endpoint = Endpoint {
            fields: MessageConnectionFields {
                client_cert_pem: Some("nonsense".into()),
                ..Default::default()
            },
            password: String::new(),
            client_key: "hunter2".into(),
        };
        let err = connector(&endpoint).err().unwrap().to_string();
        assert!(!err.contains("hunter2"), "{err}");
    }
}
