use std::sync::atomic::{AtomicU64, Ordering};

use otto_core::auth::BoxFuture;
use otto_state::K8sClusterSource;

use super::*;

/// The gate takes pass 2. A renewal gives it, until the person is signed out.
#[derive(Default)]
struct Passes {
    now: AtomicU64,
    signed_out: bool,
    unbound: std::sync::atomic::AtomicBool,
    tcp: bool,
    url: String,
    /// Replaced when the person signs out.
    session: Mutex<tokio::sync::watch::Sender<()>>,
}

impl Passes {
    fn pass(&self, generation: u64) -> SigninCookies {
        let mut pass = pass(generation);
        pass.session = Session::of(&self.session.lock().unwrap());
        pass
    }
    fn sign_out(&self) {
        *self.session.lock().unwrap() = Default::default();
    }
}

fn pass(generation: u64) -> SigninCookies {
    SigninCookies::new(
        format!("CF_Authorization=pass{generation}; CF_Binding=b"),
        generation,
        "s1".into(),
        "K8s".into(),
    )
}

impl SigninSource for Passes {
    fn cookies<'a>(
        &'a self,
        kind: SigninConsumer,
        _: &'a str,
        _: &'a Url,
    ) -> BoxFuture<'a, Result<Option<SigninCookies>>> {
        assert_eq!(kind, SigninConsumer::K8s);
        Box::pin(async move { Ok(Some(self.pass(self.now.load(Ordering::SeqCst)))) })
    }
    fn renew<'a>(
        &'a self,
        _: SigninConsumer,
        _: &'a str,
        _: &'a Url,
        _: u64,
    ) -> BoxFuture<'a, Result<SigninCookies>> {
        Box::pin(async move {
            if self.signed_out {
                return Err(signin::signed_out("K8s", "s1"));
            }
            self.now.store(2, Ordering::SeqCst);
            Ok(self.pass(2))
        })
    }
    fn used<'a>(
        &'a self,
        _: SigninConsumer,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<SigninUsed>>> {
        Box::pin(async move {
            Ok((!self.unbound.load(Ordering::SeqCst)).then(|| SigninUsed {
                url: self.url.clone(),
                owner_id: "me".into(),
                tcp: self.tcp,
            }))
        })
    }
}

type Heads = Arc<Mutex<Vec<String>>>;

/// The gate and the API server behind it. An upgrade echoes.
async fn cluster() -> (String, Heads) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let heads = Heads::default();
    let seen = heads.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let Some(head) = read_head(&mut socket).await else {
                    return;
                };
                seen.lock().unwrap().push(head.clone());
                let lower = head.to_ascii_lowercase();
                let answer = if !lower.contains("cf_authorization=pass2") {
                    "HTTP/1.1 302 Found\r\nLocation: https://team.cloudflareaccess.com/cdn-cgi/access/login/k8s\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else if lower.contains("upgrade: websocket") {
                    "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nSet-Cookie: CF_Authorization=pass3\r\nContent-Length: 4\r\nConnection: close\r\n\r\npods"
                };
                let _ = socket.write_all(answer.as_bytes()).await;
                if answer.contains(" 101 ") {
                    let (mut r, mut w) = socket.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                }
            });
        }
    });
    (base, heads)
}

fn a_route(server: &str, tcp: bool) -> Route {
    Route {
        server: Url::parse(server).unwrap(),
        gated: Url::parse(server).unwrap(),
        tcp,
        ca_pem: None,
        proxy: None,
    }
}

fn gate_of(source: Passes) -> Gate {
    Gate::new(Arc::new(source), SigninConsumer::K8s, "c1")
}

/// What kubectl does with the kubeconfig: a TLS name of its own, one root.
fn kubectl(relay: &Relay, name: &str) -> (reqwest::Client, String) {
    let Access::Name { cert_pem, .. } = &relay.access else {
        panic!("not an HTTP relay");
    };
    let client = reqwest::Client::builder()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only([reqwest::Certificate::from_pem(cert_pem.as_bytes()).unwrap()])
        .resolve(name, ([127, 0, 0, 1], relay.port).into())
        .build()
        .unwrap();
    (client, format!("https://{name}:{}", relay.port))
}

fn name_of(relay: &Relay) -> String {
    match &relay.access {
        Access::Name { name, .. } => name.clone(),
        Access::Password(_) => panic!("not an HTTP relay"),
    }
}

#[tokio::test]
async fn kubectl_passes_the_gate_and_never_sees_the_cookie() {
    let (server, heads) = cluster().await;
    let relay = http_relay(gate_of(Passes::default()), &a_route(&server, false))
        .await
        .unwrap();
    let (http, base) = kubectl(&relay, &name_of(&relay));
    let resp = http
        .get(format!("{base}/pre/api/v1/pods?watch=1"))
        .bearer_auth("kube-token")
        .header("cookie", "CF_Authorization=mine")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers().get("set-cookie").is_none());
    assert_eq!(resp.text().await.unwrap(), "pods");

    let heads = heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 2, "one refusal, one renewal, one repeat");
    let last = heads[1].to_ascii_lowercase();
    assert!(last.starts_with("get /pre/api/v1/pods?watch=1 "));
    assert!(last.contains("authorization: bearer kube-token"));
    assert!(last.contains("cookie: cf_authorization=pass2; cf_binding=b"));
    assert!(!last.contains("mine"));
}

/// Another process of this Mac finds the port, not the name.
#[tokio::test]
async fn without_the_kubeconfigs_name_the_relay_does_not_answer() {
    let (server, heads) = cluster().await;
    let relay = http_relay(gate_of(Passes::default()), &a_route(&server, false))
        .await
        .unwrap();
    for name in ["guess.otto.invalid", "localhost"] {
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .resolve(name, ([127, 0, 0, 1], relay.port).into())
            .build()
            .unwrap();
        let url = format!("https://{name}:{}/api", relay.port);
        assert!(http.get(url).send().await.is_err(), "{name}");
    }
    let http = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let url = format!("https://127.0.0.1:{}/api", relay.port);
    assert!(http.get(url).send().await.is_err(), "no name at all");
    assert!(heads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn signed_out_reads_the_same_through_kubectl() {
    let (server, _) = cluster().await;
    let out = Passes {
        signed_out: true,
        ..Passes::default()
    };
    let relay = http_relay(gate_of(out), &a_route(&server, false))
        .await
        .unwrap();
    let (http, base) = kubectl(&relay, &name_of(&relay));
    let resp = http.get(format!("{base}/api")).send().await.unwrap();
    assert_eq!(resp.status(), 403);
    let text = resp.text().await.unwrap();
    assert_eq!(text, signin::signed_out_message("K8s", "s1"));
    // As kubectl 1.30 prints it.
    let stderr = format!("Error from server (Forbidden): {text}\n");
    let e = crate::cli::classify_failure("kubectl", &stderr);
    assert_eq!(e.code(), "signed_out");
}

#[tokio::test]
async fn an_exec_keeps_its_two_way_connection() {
    let (server, _) = cluster().await;
    let source = Passes {
        now: AtomicU64::new(2),
        ..Passes::default()
    };
    let relay = http_relay(gate_of(source), &a_route(&server, false))
        .await
        .unwrap();
    let (http, base) = kubectl(&relay, &name_of(&relay));
    let resp = http
        .get(format!("{base}/api/v1/namespaces/n/pods/p/exec"))
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 101);
    let mut io = resp.upgrade().await.unwrap();
    io.write_all(b"ls\n").await.unwrap();
    let mut back = [0u8; 3];
    io.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ls\n");
}

/// A TCP cluster behind the gate: echoes the bytes of its WebSocket.
async fn tcp_cluster() -> (String, Heads) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let heads = Heads::default();
    let seen = heads.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut peek = vec![0u8; 4096];
            // The head arrives in one piece on loopback.
            let n = socket.peek(&mut peek).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&peek[..n]).to_ascii_lowercase();
            seen.lock().unwrap().push(head.clone());
            if !head.contains("cf-access-token: pass2") {
                let _ = read_head(&mut socket).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 302 Found\r\nLocation: https://team.cloudflareaccess.com/x\r\nContent-Length: 0\r\n\r\n")
                    .await;
                continue;
            }
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                while let Some(Ok(m)) = ws.next().await {
                    if m.is_binary() && ws.send(m).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (base, heads)
}

async fn connect(relay: &Relay, target: &str, password: &str) -> (TcpStream, String) {
    let mut socket = TcpStream::connect(("127.0.0.1", relay.port)).await.unwrap();
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("otto:{password}"));
    let head = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Basic {basic}\r\n\r\n"
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    let answer = read_head(&mut socket).await.unwrap();
    (socket, answer)
}

#[tokio::test]
async fn a_tcp_cluster_is_reached_through_the_websocket() {
    let (gated, heads) = tcp_cluster().await;
    let mut route = a_route("https://k8s.internal:6443", true);
    route.gated = Url::parse(&gated).unwrap();
    let relay = tcp_relay(gate_of(Passes::default()), &route).await.unwrap();
    let Access::Password(password) = &relay.access else {
        panic!("not a TCP relay");
    };

    let (_, answer) = connect(&relay, "k8s.internal:6443", "wrong").await;
    assert!(answer.starts_with("HTTP/1.1 407 "), "{answer}");
    let (_, answer) = connect(&relay, "10.0.0.1:22", password).await;
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
    assert!(heads.lock().unwrap().is_empty(), "nothing left this Mac");

    let (mut socket, answer) = connect(&relay, "k8s.internal:6443", password).await;
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    socket.write_all(b"tls bytes").await.unwrap();
    let mut back = [0u8; 9];
    socket.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"tls bytes");
    assert_eq!(heads.lock().unwrap().len(), 2, "one renewal");
}

/// Nothing comes any more: closed, not only quiet.
async fn closed(mut io: impl tokio::io::AsyncRead + Unpin) -> bool {
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(5), io.read(&mut byte)).await;
    matches!(read, Ok(Ok(0) | Err(_)))
}

/// k9s keeps its connection for hours: the gate is asked once, at the start.
#[tokio::test]
async fn an_open_tunnel_ends_with_the_session_and_not_with_a_renewal() {
    let (gated, _) = tcp_cluster().await;
    let mut route = a_route("https://k8s.internal:6443", true);
    route.gated = Url::parse(&gated).unwrap();
    let source = Arc::new(Passes::default());
    let gate = Gate::new(source.clone(), SigninConsumer::K8s, "c1");
    let relay = tcp_relay(gate.clone(), &route).await.unwrap();
    let Access::Password(password) = &relay.access else {
        panic!("not a TCP relay");
    };
    let (mut socket, answer) = connect(&relay, "k8s.internal:6443", password).await;
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    gate.renew(&route.gated, &pass(2)).await.unwrap();
    let mut back = [0u8; 4];
    socket.write_all(b"more").await.unwrap();
    socket.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"more");
    source.sign_out();
    assert!(closed(socket).await);
}

#[tokio::test]
async fn an_open_exec_ends_with_the_session() {
    let (server, _) = cluster().await;
    let source = Arc::new(Passes::default());
    let gate = Gate::new(source.clone(), SigninConsumer::K8s, "c1");
    let relay = http_relay(gate, &a_route(&server, false)).await.unwrap();
    let (http, base) = kubectl(&relay, &name_of(&relay));
    let resp = http
        .get(format!("{base}/api/v1/namespaces/n/pods/p/exec"))
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .send()
        .await
        .unwrap();
    let mut io = resp.upgrade().await.unwrap();
    io.write_all(b"ls\n").await.unwrap();
    let mut back = [0u8; 3];
    io.read_exact(&mut back).await.unwrap();
    source.sign_out();
    assert!(closed(io).await);
}

/// `kubectl logs -f`: an answer that never ends by itself.
#[tokio::test]
async fn a_followed_log_ends_with_the_session() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_head(&mut socket).await.unwrap();
        let answer = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nline\r\n";
        socket.write_all(answer.as_bytes()).await.unwrap();
        std::future::pending::<()>().await;
    });
    let source = Arc::new(Passes::default());
    let gate = Gate::new(source.clone(), SigninConsumer::K8s, "c1");
    let relay = http_relay(gate, &a_route(&server, false)).await.unwrap();
    let (http, base) = kubectl(&relay, &name_of(&relay));
    let mut resp = http.get(format!("{base}/log")).send().await.unwrap();
    assert_eq!(resp.chunk().await.unwrap().unwrap(), "line");
    source.sign_out();
    let rest = tokio::time::timeout(Duration::from_secs(5), resp.chunk()).await;
    assert!(matches!(rest, Ok(Ok(None) | Err(_))), "{rest:?}");
}

/// A WebSocket echo over TLS as `localhost`, and the CA that issued its
/// certificate. The dates and the usage are what macOS asks of a server.
async fn tls_cluster() -> (Url, rustls::pki_types::CertificateDer<'static>) {
    use chrono::Datelike;
    let day = |days: i64| {
        let d = chrono::Utc::now() + chrono::Duration::days(days);
        rcgen::date_time_ymd(d.year(), d.month() as u8, d.day() as u8)
    };
    let params = |names: Vec<String>| {
        let mut p = rcgen::CertificateParams::new(names).unwrap();
        (p.not_before, p.not_after) = (day(-2), day(90));
        p
    };
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca = params(Vec::new());
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    let ca_der = ca.self_signed(&ca_key).unwrap().der().clone();
    let key = rcgen::KeyPair::generate().unwrap();
    let mut leaf = params(vec!["localhost".into()]);
    leaf.distinguished_name
        .push(rcgen::DnType::CommonName, "localhost");
    leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let chain = vec![leaf.signed_by(&key, &issuer).unwrap().der().clone()];
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der());
    let server =
        rustls::ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key.into())
            .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(socket).await else {
                    return; // A caller that does not trust the CA.
                };
                let mut ws = tokio_tungstenite::accept_async(tls).await.unwrap();
                while let Some(Ok(m)) = ws.next().await {
                    if m.is_binary() && ws.send(m).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    let url = Url::parse(&format!("https://localhost:{at}/")).unwrap();
    (url, ca_der)
}

/// The published address is https, always.
#[tokio::test]
async fn a_tcp_cluster_is_dialled_over_tls() {
    let (gated, ca) = tls_cluster().await;
    let mut route = a_route("https://k8s.internal:6443", true);
    route.gated = gated;
    let relay = tcp_relay_over(
        gate_of(Passes::default()),
        &route,
        dial_tls(vec![ca]).unwrap(),
    )
    .await
    .unwrap();
    let Access::Password(password) = &relay.access else {
        panic!("not a TCP relay");
    };
    let (mut socket, answer) = connect(&relay, "k8s.internal:6443", password).await;
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    socket.write_all(b"tls in tls").await.unwrap();
    let mut back = [0u8; 10];
    socket.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"tls in tls");
}

/// What a company's inspection CA looks like before the Mac trusts it.
#[tokio::test]
async fn a_refused_certificate_says_so_on_both_ways() {
    let (gated, _) = tls_cluster().await;
    let clear = |e: Error| {
        let said = e.to_string();
        assert_eq!(e.code(), "upstream", "{said}");
        for part in ["the certificate of localhost was refused", "Always Trust"] {
            assert!(said.contains(part), "{said}");
        }
    };

    let mut route = a_route("https://k8s.internal:6443", true);
    route.gated = gated.clone();
    let relay = tcp_relay(gate_of(Passes::default()), &route).await.unwrap();
    let Access::Password(password) = &relay.access else {
        panic!("not a TCP relay");
    };
    let (_, answer) = connect(&relay, "k8s.internal:6443", password).await;
    let line = answer.lines().next().unwrap();
    let phrase = line.strip_prefix("HTTP/1.1 503 ").expect(line);
    let stderr = format!("Unable to connect to the server: {phrase}");
    clear(crate::cli::classify_failure("kubectl", &stderr));

    let mut route = a_route(gated.as_str(), false);
    route.gated = gated;
    let relay = http_relay(gate_of(Passes::default()), &route)
        .await
        .unwrap();
    let (http, base) = kubectl(&relay, &name_of(&relay));
    let resp = http.get(format!("{base}/version")).send().await.unwrap();
    let body = resp.text().await.unwrap();
    let stderr = format!("Error from server (Forbidden): {body}");
    clear(crate::cli::classify_failure("kubectl", &stderr));
}

#[tokio::test]
async fn a_signed_out_tcp_cluster_says_so_in_the_proxys_answer() {
    let (gated, _) = tcp_cluster().await;
    let mut route = a_route("https://k8s.internal:6443", true);
    route.gated = Url::parse(&gated).unwrap();
    let out = Passes {
        signed_out: true,
        ..Passes::default()
    };
    let relay = tcp_relay(gate_of(out), &route).await.unwrap();
    let Access::Password(password) = &relay.access else {
        panic!("not a TCP relay");
    };
    let (_, answer) = connect(&relay, "k8s.internal:6443", password).await;
    // As kubectl 1.30 prints it: the reason phrase after the address.
    let stderr = format!(
        "Unable to connect to the server: {}",
        answer.lines().next().unwrap()
    );
    let e = crate::cli::classify_failure("kubectl", &stderr);
    assert_eq!(e.code(), "signed_out", "{answer}");
}

const KUBECONFIG: &str = r#"{"apiVersion":"v1","kind":"Config","current-context":"ctx",
 "contexts":[{"name":"ctx","context":{"cluster":"c","user":"u"}}],
 "clusters":[{"name":"c","cluster":{"server":"https://k8s.example.com/pre","insecure-skip-tls-verify":true}}],
 "users":[{"name":"u","user":{"token":"kube-token"}}]}"#;

fn a_cluster(id: &str, dir: &Path) -> (String, K8sCluster) {
    use std::os::unix::fs::PermissionsExt;
    let config = dir.join("config");
    std::fs::write(&config, KUBECONFIG).unwrap();
    let program = dir.join("kubectl");
    let script = format!("#!/bin/sh\ncat '{}'\n", config.display());
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let now = chrono::Utc::now();
    let cluster = K8sCluster {
        id: id.into(),
        name: "c".into(),
        source: K8sClusterSource::Kubeconfig,
        kubeconfig_path: Some(config.to_string_lossy().into_owned()),
        context_name: "ctx".into(),
        default_namespace: None,
        aws_account_id: None,
        environment: otto_core::domain::Environment::Dev,
        color: None,
        known_namespaces: Vec::new(),
        params: json!({}),
        capabilities: None,
        created_by: None,
        created_at: now,
        updated_at: now,
        last_used_at: None,
    };
    (program.to_string_lossy().into_owned(), cluster)
}

#[tokio::test]
async fn a_cluster_gets_its_own_kubeconfig_and_loses_it_with_the_sign_in() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (program, cluster) = a_cluster("gate-files", dir.path());
    let source = Arc::new(Passes {
        url: "https://k8s.example.com/".into(),
        ..Passes::default()
    });
    let through = |reader| {
        let source: Arc<dyn SigninSource> = source.clone();
        through_signin(Some(source), &program, dir.path(), &cluster, &[], reader)
    };
    let first = through(Reader::Kubectl).await.unwrap();
    let path = PathBuf::from(first.kubeconfig_path.clone().unwrap());
    let text = std::fs::read_to_string(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(!text.contains("pass"), "the cookie is never in the file");
    let cfg: Value = serde_json::from_str(&text).unwrap();
    let target = &cfg["clusters"][0]["cluster"];
    let server = Url::parse(target["server"].as_str().unwrap()).unwrap();
    assert_eq!(
        (server.host_str(), server.path()),
        (Some("127.0.0.1"), "/pre")
    );
    assert!(target.get("insecure-skip-tls-verify").is_none());
    assert_eq!(cfg["users"][0]["user"]["token"], "kube-token");

    // The same relay for the next call and for k9s, each with its own file.
    let again = through(Reader::Kubectl).await.unwrap();
    assert_eq!(again.kubeconfig_path, first.kubeconfig_path);
    let k9s = through(Reader::K9s).await.unwrap();
    assert_ne!(k9s.kubeconfig_path, first.kubeconfig_path);
    let other = std::fs::read_to_string(k9s.kubeconfig_path.unwrap()).unwrap();
    let other: Value = serde_json::from_str(&other).unwrap();
    assert_eq!(other["clusters"][0]["cluster"]["server"], target["server"]);

    source.unbound.store(true, Ordering::SeqCst);
    let plain = through(Reader::Kubectl).await.unwrap();
    assert_eq!(plain.kubeconfig_path, cluster.kubeconfig_path);
    assert!(!path.exists());
    let port = server.port().unwrap();
    // The aborted relay closes its port as soon as the runtime drops it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
}

/// k9s stays on the relay: a file that cannot be written must not close it.
#[tokio::test]
async fn a_kubeconfig_that_cannot_be_written_leaves_the_relay_running() {
    let dir = tempfile::tempdir().unwrap();
    let (program, cluster) = a_cluster("gate-stays", dir.path());
    let source = Arc::new(Passes {
        url: "https://k8s.example.com/".into(),
        ..Passes::default()
    });
    let through = |reader| {
        let source: Arc<dyn SigninSource> = source.clone();
        through_signin(Some(source), &program, dir.path(), &cluster, &[], reader)
    };
    through(Reader::K9s).await.unwrap();
    let port = entries()[&cluster.id].relay.port;
    // Something is in the place of the other file.
    let blocked = file_of(dir.path(), &cluster.id, Reader::Kubectl);
    std::fs::create_dir_all(blocked.join("x")).unwrap();
    assert!(through(Reader::Kubectl).await.is_err());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_ok());
    std::fs::remove_dir_all(&blocked).unwrap();
    through(Reader::Kubectl).await.unwrap();
    assert_eq!(entries()[&cluster.id].relay.port, port, "the same relay");
    forget(&cluster.id, dir.path());
}

#[test]
fn a_client_certificate_cannot_pass_an_http_gate() {
    let mut cfg: Value = serde_json::from_str(KUBECONFIG).unwrap();
    cfg["users"][0]["user"] = json!({"client-certificate-data": "x", "client-key-data": "y"});
    let mut used = SigninUsed {
        url: "https://k8s.example.com/login?x=1".into(),
        owner_id: "me".into(),
        tcp: false,
    };
    let e = route(&cfg, &used).unwrap_err();
    assert!(e.to_string().contains("Published as TCP"), "{e}");
    used.tcp = true;
    let r = route(&cfg, &used).unwrap();
    assert_eq!(r.gated.as_str(), "https://k8s.example.com/");
}
