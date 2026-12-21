//! Remote stdio → Streamable HTTP. The caller supplies a verified leaf pin and
//! an HTTPS origin. Neither credentials nor trust settings come from local Otto.
use std::{sync::Arc, time::Duration};

use reqwest::{StatusCode, Url};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    crypto::{self, CryptoProvider},
    pki_types::{CertificateDer, ServerName, UnixTime},
    CertificateError, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{invoke_timeout, rpc_err, CALL_TIMEOUT};

const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const BAD_RESPONSE: &str = "Invalid response from remote Otto MCP";

pub(super) struct Target {
    endpoint: Url,
    pin: String,
}

impl Target {
    pub(super) fn new(origin: &str, fingerprint: &str) -> Result<Self, String> {
        const BAD_ORIGIN: &str =
            "Use a plain HTTPS origin for --remote, e.g. https://studio.local:7701";
        let mut endpoint = Url::parse(origin).map_err(|_| BAD_ORIGIN)?;
        // Do not silently accept normalized dot segments, userinfo, fragments
        // or a caller-selected path. The pairing sheet supplies this exact origin.
        if endpoint.scheme() != "https"
            || endpoint.port() == Some(0)
            || origin.strip_suffix('/').unwrap_or(origin) != endpoint.origin().ascii_serialization()
        {
            return Err(BAD_ORIGIN.into());
        }
        endpoint.set_path("/api/v1/mcp/http");
        let pin = fingerprint.replace(':', "").to_ascii_uppercase();
        if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Expected a SHA-256 certificate fingerprint".into());
        }
        Ok(Self { endpoint, pin })
    }

    pub(super) fn connect(self, profile: Option<&str>) -> Result<Client, String> {
        let prefix = &self.pin[..self.pin.floor_char_boundary(16)];
        let name = format!("OTTO_REMOTE_MCP_TOKEN_{prefix}");
        let token = std::env::var(&name)
            .ok()
            .filter(|v| !v.is_empty() && !v.starts_with("${"))
            .ok_or_else(|| format!("Set {name} to an MCP access token from the paired Otto"))?;
        self.client(profile, token)
    }

    fn client(mut self, profile: Option<&str>, token: String) -> Result<Client, String> {
        if let Some(profile) = profile {
            self.endpoint
                .query_pairs_mut()
                .append_pair("profile", profile);
        }
        let provider = Arc::new(crypto::aws_lc_rs::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned {
                pin: self.pin,
                provider,
            }))
            .with_no_client_auth();
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(8))
            .build()
            .map_err(|e| format!("build remote MCP client: {e}"))?;
        Ok(Client {
            client_info: super::ClientInfo::default(),
            paired: true,
            http,
            endpoint: self.endpoint,
            token,
        })
    }
}

fn fingerprint(der: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(der) {
        let _ = write!(hex, "{byte:02X}");
    }
    hex
}

/// On every handshake check the exact leaf, then let rustls validate Otto's
/// self-signed certificate (including SAN, validity and signature) using only
/// that certificate as the trust anchor. Trust never escapes this client.
#[derive(Debug)]
struct Pinned {
    pin: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if fingerprint(leaf.as_ref()) != self.pin {
            return Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        let mut trust = RootCertStore::empty();
        trust.add(leaf.clone().into_owned())?;
        WebPkiServerVerifier::builder_with_provider(Arc::new(trust), self.provider.clone())
            .build()
            .map_err(|e| Error::General(e.to_string()))?
            .verify_server_cert(leaf, intermediates, name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        crypto::verify_tls12_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        crypto::verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(super) struct Client {
    client_info: super::ClientInfo,
    paired: bool,
    http: reqwest::Client,
    endpoint: Url,
    token: String,
}

impl Client {
    pub(super) fn use_code_mode(&mut self) {
        self.endpoint.query_pairs_mut().append_pair("mode", "code");
    }

    // Reuse the authenticated HTTP transport so discovery respects the
    // caller's token scope, including with local external stdio clients.
    pub(super) fn local_code(ctx: super::Ctx) -> Result<Self, String> {
        let mut endpoint = Url::parse(&format!(
            "{}/api/v1/mcp/http",
            ctx.base.trim_end_matches('/')
        ))
        .map_err(|_| "Invalid Otto base URL")?;
        if let Some(p) = ctx.profiles {
            endpoint.query_pairs_mut().append_pair("profile", &p);
        }
        let mut client = Self {
            client_info: ctx.client_info,
            paired: false,
            http: ctx.http,
            token: ctx.token,
            endpoint,
        };
        client.use_code_mode();
        Ok(client)
    }

    pub(super) async fn retire(&self) {
        // Paired credentials may reach only their pinned MCP HTTP endpoint.
        // The local Code Mode bridge uses the same origin as its JSON-RPC calls.
        if !self.paired {
            let base = self.endpoint.origin().ascii_serialization();
            self.client_info
                .retire_local(&self.http, &base, &self.token)
                .await;
        }
    }

    pub(super) async fn handle(&self, msg: Value) -> Option<Value> {
        // The outward endpoint is stateless. Like local stdio, never execute
        // an id-less request (including a tools/call disguised as a notification).
        let id = msg.get("id")?.clone();
        if !(id.is_string() || id.is_number()) {
            return Some(rpc_err(Value::Null, -32600, "Invalid request id"));
        }
        if msg["method"] == "initialize" {
            self.client_info.initialize(&msg);
        }
        Some(
            self.forward(&msg)
                .await
                .unwrap_or_else(|why| rpc_err(id, -32000, why)),
        )
    }

    async fn forward(&self, msg: &Value) -> Result<Value, &'static str> {
        let timeout = if msg["method"] == "tools/call" {
            invoke_timeout(
                msg["params"]["name"].as_str().unwrap_or(""),
                &msg["params"]["arguments"],
            )
        } else {
            CALL_TIMEOUT
        };
        let transport = if self.paired {
            "paired_remote"
        } else {
            "local_stdio"
        };
        let request = self
            .client_info
            .tag(self.http.post(self.endpoint.clone()), transport);
        let mut response = request
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
            .timeout(timeout)
            .json(msg)
            .send().await
            .map_err(|e| if e.is_connect() {
                "Cannot connect to remote Otto. Check the address and verify its certificate in Settings."
            } else {
                "Remote Otto request interrupted. Check the remote activity log before retrying."
            })?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err("Remote Otto denied access. Check the remote MCP token and its scope.")
            }
            status if status.is_redirection() => {
                return Err("Remote Otto redirected the request. Check the paired address.")
            }
            _ => return Err("Remote Otto MCP request failed. Check the server and profile."),
        }
        if let Some(cl) = response.content_length() {
            if cl > MAX_RESPONSE_BYTES as u64 {
                return Err("Remote Otto MCP response exceeded 32 MiB");
            }
        }
        let mut body = Vec::with_capacity(
            response
                .content_length()
                .map(|n| (n as usize).min(1024 * 1024))
                .unwrap_or(0),
        );
        while let Some(chunk) = response.chunk().await.map_err(|_| BAD_RESPONSE)? {
            if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err("Remote Otto MCP response exceeded 32 MiB");
            }
            body.extend_from_slice(&chunk);
        }
        let reply: Value = serde_json::from_slice(&body).map_err(|_| BAD_RESPONSE)?;
        if reply["jsonrpc"] != "2.0"
            || reply["id"] != msg["id"]
            || reply.get("result").is_some() == reply.get("error").is_some()
        {
            return Err(BAD_RESPONSE);
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::TcpListener,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use axum::{
        extract::Query,
        http::HeaderMap,
        response::{IntoResponse, Redirect},
        routing::post,
        Json, Router,
    };
    use serde_json::json;

    use super::*;

    const TOKEN: &str = "fixture-mcp-token";

    #[test]
    fn rejects_partial_or_ambiguous_remote_configuration() {
        let origin = "https://studio.local:7701";
        let pin = "ab".repeat(32);
        for args in [
            vec!["--remote", origin],
            vec!["--fingerprint", &pin],
            vec!["--remot", origin],
            vec!["--remote", origin, "--fingerprint", "aa"],
            vec![
                "--remote",
                origin,
                "--fingerprint",
                &pin,
                "--remote",
                origin,
            ],
            vec!["--profile", "--remote", origin, "--fingerprint", &pin],
        ] {
            assert!(super::super::Options::parse(args.into_iter().map(str::to_owned)).is_err());
        }
        for origin in [
            "http://studio.local",
            "https://user@host",
            "https://host/path",
            "https://host/../",
            "https://host#x",
            "https://host?query",
            "https://host:0",
        ] {
            assert!(Target::new(origin, &pin).is_err(), "{origin}");
        }
        let target = Target::new("https://[2001:db8::1]:7701/", &["ab"; 32].join(":")).unwrap();
        assert_eq!(target.pin, pin.to_ascii_uppercase());
        assert_eq!(
            target.endpoint.as_str(),
            "https://[2001:db8::1]:7701/api/v1/mcp/http"
        );
    }

    struct Fixture {
        origin: String,
        pin: String,
        requests: Arc<AtomicUsize>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl Fixture {
        async fn serve(san: &str) -> Self {
            let _ = crypto::aws_lc_rs::default_provider().install_default();
            let key = rcgen::generate_simple_self_signed(vec![san.to_owned()]).unwrap();
            let pin = fingerprint(key.cert.der());
            let config = axum_server::tls_rustls::RustlsConfig::from_der(
                vec![key.cert.der().to_vec()],
                key.signing_key.serialize_der(),
            )
            .await
            .unwrap();
            let socket = TcpListener::bind("127.0.0.1:0").unwrap();
            socket.set_nonblocking(true).unwrap();
            let origin = format!("https://{}", socket.local_addr().unwrap());
            let requests = Arc::new(AtomicUsize::new(0));
            let count = requests.clone();
            let redirect = format!("{origin}/api/v1/mcp/http?profile=git");
            let app = Router::new().route("/api/v1/mcp/http", post(move |
                headers: HeaderMap, Query(query): Query<std::collections::HashMap<String, String>>, Json(msg): Json<Value>
            | async move {
                count.fetch_add(1,Ordering::SeqCst);
                assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
                assert_eq!(query["profile"], "git");
                assert_eq!(headers["x-otto-client-transport"], "paired_remote");
                assert!(uuid::Uuid::parse_str(headers["x-otto-client-instance-id"].to_str().unwrap()).is_ok());
                if msg["id"] == "x" {
                    assert_eq!(headers["x-otto-client-name"], "paired-fixture");
                }
                let result = match msg["method"].as_str().unwrap() {
                    "initialize" => json!({"serverInfo":{"name":"paired"}}),
                    "tools/list" if query.get("mode").is_some_and(|m|m=="code") => json!({"tools":otto_mcp::code_mode::specs()}),
                    "tools/list" => json!({"tools":[{"name":"otto.git"}]}),
                    "tools/call" => json!({"content":[{"type":"text","text":msg["params"]["arguments"]["example"]}]}),
                    "redirect" => return Redirect::temporary(&redirect).into_response(),
                    "deny" => return (StatusCode::UNAUTHORIZED, TOKEN).into_response(),
                    _ => return Json(json!({"jsonrpc":"2.0","id":-1,"result":{}})).into_response(),
                };
                Json(json!({"jsonrpc":"2.0","id":msg["id"],"result":result})).into_response()
            }));
            let server = tokio::spawn(async move {
                axum_server::from_tcp_rustls(socket, config)
                    .unwrap()
                    .serve(app.into_make_service())
                    .await
                    .unwrap()
            });
            Self {
                origin,
                pin,
                requests,
                server,
            }
        }

        fn client(&self, pin: &str) -> Client {
            Target::new(&self.origin, pin)
                .unwrap()
                .client(Some("git"), TOKEN.into())
                .unwrap()
        }
    }

    #[tokio::test]
    async fn paired_code_mode_preserves_the_profile_and_transport() {
        let fixture = Fixture::serve("127.0.0.1").await;
        let mut client = fixture.client(&fixture.pin);
        client.use_code_mode();
        let list = client
            .handle(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .await
            .unwrap();
        assert_eq!(list["result"]["tools"], json!(otto_mcp::code_mode::specs()));
        assert_eq!(fixture.requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn tls_pin_and_ip_san_checked_before_sending_bearer() {
        let fixture = Fixture::serve("127.0.0.1").await;
        let wrong_ip = Fixture::serve("192.0.2.1").await;
        for server in [&fixture, &wrong_ip] {
            let client = server.client(&wrong_ip.pin);
            let reply = client
                .handle(json!({"jsonrpc":"2.0","id":3,"method":"initialize"}))
                .await
                .unwrap();
            assert_eq!(reply["error"]["code"], -32000);
            assert_eq!(server.requests.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn pinned_remote_stdio_preserves_governed_http_scope_and_never_redirects() {
        let fixture = Fixture::serve("127.0.0.1").await;
        let client = fixture.client(&fixture.pin);
        let request = |method| json!({"jsonrpc":"2.0","id":"x","method":method});
        let mut initialize = request("initialize");
        initialize["params"] = json!({"clientInfo":{"name":"paired-fixture"}});
        let init = client.handle(initialize).await.unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "paired", "{init}");
        let list = client.handle(request("tools/list")).await.unwrap();
        assert_eq!(list["result"]["tools"][0]["name"], "otto.git");
        let mut call = request("tools/call");
        call["params"] = json!({"name":"otto.git","arguments":{"example":"hello"}});
        let reply = client.handle(call.clone()).await.unwrap();
        assert_eq!(reply["result"]["content"][0]["text"], "hello");
        call.as_object_mut().unwrap().remove("id");
        assert!(client.handle(call).await.is_none());
        for method in ["redirect", "deny", "wrong_id"] {
            let error = client.handle(request(method)).await.unwrap();
            assert_eq!(error["error"]["code"], -32000);
            assert!(!error.to_string().contains(TOKEN));
        }
        client.retire().await;
        assert_eq!(fixture.requests.load(Ordering::SeqCst), 6);
    }
}
