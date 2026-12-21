//! Timings for the actual guarded request. No probes, duplicate resolution or
//! per-client "last request" state. Reused sockets do not run the connector.
use super::{trace_step, Duration, Instant};
use otto_core::api::TraceStep;
use otto_netguard::{AllowLocalResolver, Guard, GuardedResolver};
use reqwest::dns::{Name, Resolve, Resolving};
use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tower::Service;

tokio::task_local! {
    static TIMINGS: RefCell<Timings>;
}

#[derive(Default)]
pub(super) struct Timings {
    connections: usize,
    dns: Option<(Duration, Instant)>,
    setup: Option<Duration>,
}

pub(super) async fn send(
    builder: reqwest::RequestBuilder,
) -> reqwest::Result<(reqwest::Response, Timings)> {
    TIMINGS
        .scope(RefCell::default(), async {
            let (client, request) = builder.build_split();
            let request = request?;
            let target = request.url().clone();
            let response = client.execute(request).await?;
            let timings = if response.url() == &target {
                TIMINGS.with(RefCell::take)
            } else {
                Timings::default()
            };
            Ok((response, timings))
        })
        .await
}

/// Preserve the selected guard exactly, including refusing a mixed DNS answer.
/// Tunnel targets resolve on the bastion and have no local phase breakdown.
pub(super) fn instrument(builder: reqwest::ClientBuilder, guard: Guard) -> reqwest::ClientBuilder {
    let builder = match guard {
        Guard::Strict => builder.dns_resolver(Arc::new(TimedResolver(GuardedResolver))),
        Guard::AllowLocal => builder.dns_resolver(Arc::new(TimedResolver(AllowLocalResolver))),
        Guard::Tunnelled => return builder,
    };
    builder.connector_layer(tower::layer::layer_fn(TimedConnector))
}

struct TimedResolver<R>(R);
impl<R: Resolve> Resolve for TimedResolver<R> {
    fn resolve(&self, name: Name) -> Resolving {
        let start = Instant::now();
        let resolution = self.0.resolve(name);
        Box::pin(async move {
            let addrs = resolution.await?;
            let end = Instant::now();
            let _ = TIMINGS.try_with(|m| m.borrow_mut().dns = Some((end - start, end)));
            Ok(addrs)
        })
    }
}

#[derive(Clone)]
struct TimedConnector<S>(S);
impl<S, R> Service<R> for TimedConnector<S>
where
    S: Service<R>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, req: R) -> Self::Future {
        let start = Instant::now();
        let _ = TIMINGS.try_with(|m| m.borrow_mut().connections += 1);
        let connect = self.0.call(req);
        Box::pin(async move {
            let connection = connect.await?;
            let end = Instant::now();
            let _ = TIMINGS.try_with(|cell| {
                let mut m = cell.borrow_mut();
                let ready = m.dns.map_or(start, |(_, resolved)| resolved);
                m.setup = Some(end.saturating_duration_since(ready));
            });
            Ok(connection)
        })
    }
}

impl Timings {
    pub(super) fn append(&self, trace: &mut Vec<TraceStep>, response: &reqwest::Response) {
        // Do not attribute redirects, races or retries to a single connection.
        if self.connections == 1 {
            if let Some((lookup, _)) = self.dns {
                trace.push(trace_step(
                    "DNS",
                    "connect-time guarded lookup",
                    Some(lookup.as_millis() as i64),
                    "timing",
                ));
            }
            if let Some(duration) = self.setup {
                let label = if response.url().scheme() == "https" {
                    "Connection + TLS"
                } else {
                    "Connection"
                };
                trace.push(trace_step(
                    label,
                    "client connection setup after lookup",
                    Some(duration.as_millis() as i64),
                    "timing",
                ));
            }
        }
        // The client cannot isolate server processing or the TLS handshake.
        // Keep explicit Server-Timing metrics separate from local timings.
        for value in response.headers().get_all("server-timing") {
            if let Ok(raw) = value.to_str() {
                add_reported(trace, raw);
            }
        }
    }
}

/// Only named, numeric duration metrics are eligible. Never treat a token
/// inside a quoted description as a second metric.
fn add_reported(trace: &mut Vec<TraceStep>, raw: &str) {
    let (mut start, mut quoted, mut escape) = (0, false, false);
    for (i, byte) in raw.bytes().chain(std::iter::once(b',')).enumerate() {
        if escape {
            escape = false;
        } else if quoted && byte == b'\\' {
            escape = true;
        } else if byte == b'"' {
            quoted = !quoted;
        } else if !quoted && byte == b',' {
            let metric = &raw[start..i];
            start = i + 1;
            let mut params = metric.split(';');
            let name = params.next().unwrap_or_default().trim();
            let label = match name.to_ascii_lowercase().as_str() {
                "dns" => "DNS (reported)",
                "connection" | "connect" | "tcp" => "Connection (reported)",
                "tls" => "TLS (reported)",
                "server" => "Server (reported)",
                _ => continue,
            };
            if trace.iter().any(|t| t.label == label) {
                continue;
            }
            // Skip the rest of a metric at a quoted value. Descriptions and
            // arbitrary server text must never enter the timing detail.
            let duration = params
                .take_while(|part| !part.contains('"'))
                .find_map(|param| {
                    let (key, val) = param.trim().split_once('=')?;
                    if !key.trim().eq_ignore_ascii_case("dur") {
                        return None;
                    }
                    val.trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|n| (0.0..=86_400_000.0).contains(n))
                });
            if let Some(ms) = duration {
                trace.push(trace_step(
                    label,
                    "response Server-Timing header",
                    Some(ms.round() as i64),
                    "timing",
                ));
            }
        }
    }
}

#[test]
fn reported_phases_do_not_parse_quoted_or_invalid_durations() {
    let mut trace = vec![];
    add_reported(
        &mut trace,
        r#"other;desc="value, tls;dur=99", dns;dur=-1, server;dur=NaN, tls;dur=5.6, server;dur=9, tcp;dur=1"#,
    );
    assert_eq!(trace.len(), 3);
    assert_eq!(trace[0].label, "TLS (reported)");
    assert_eq!(trace[0].ms, Some(6));
    assert_eq!(trace[1].ms, Some(9));
    assert_eq!(trace[2].ms, Some(1));
}

#[tokio::test]
async fn measured_lookup_and_setup_stay_with_the_actual_send() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut data = [0; 1024];
        // Two requests on one connection. Only the first performs a lookup.
        for _ in 0..2 {
            assert!(stream.read(&mut data).await.unwrap() > 0);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nServer-Timing: server;dur=7\r\n\r\n",
                )
                .await
                .unwrap();
        }
    });
    let client = instrument(
        otto_netguard::allow_local_client_builder(),
        Guard::AllowLocal,
    )
    .no_proxy()
    .timeout(Duration::from_secs(5))
    .build()
    .unwrap();
    for fresh in [true, false] {
        let (response, measurements) = send(client.get(format!("http://localhost:{port}")))
            .await
            .unwrap();
        let mut trace = vec![];
        measurements.append(&mut trace, &response);
        assert_eq!(trace.iter().any(|t| t.label == "DNS"), fresh);
        assert_eq!(trace.iter().any(|t| t.label == "Connection"), fresh);
        assert!(trace
            .iter()
            .any(|t| t.label == "Server (reported)" && t.ms == Some(7)));
        response.bytes().await.unwrap();
    }
    server.await.unwrap();
}
