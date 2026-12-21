//! Client inventory and config revision tracking for the outward MCP transports.
//! Client-supplied labels identify observations only. The server still determines
//! the authenticated calling session and checks its grants separately.

use axum::http::HeaderMap;
use otto_core::auth::AuthContext;
use otto_core::Id;
use serde_json::Value;

use crate::client_verify::{derive_client_instance_id, ClientIdentity, ClientTransport};
use crate::outward::tool_is_mutating;
use crate::McpService;

impl ClientTransport {
    /// The gateway defaults to the local bridge unless the connection is remote.
    pub fn for_gateway(headers: &HeaderMap) -> Self {
        headers
            .get("x-otto-client-transport")
            .and_then(|v| v.to_str().ok())
            .map(Self::parse_loose)
            .or_else(|| {
                otto_core::auth::request_peer().map(|p| {
                    if p.kind == otto_core::peer::PeerKind::Local {
                        Self::LocalStdio
                    } else {
                        Self::PairedRemote
                    }
                })
            })
            .unwrap_or(Self::LocalStdio)
    }
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Bridge(Option<&'a Id>),
    Http(&'a Value),
}

fn identify(
    headers: &HeaderMap,
    auth: &AuthContext,
    source: Source<'_>,
) -> (ClientIdentity, String) {
    let hdr = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let peer_label = hdr("x-otto-peer-label").or_else(|| {
        otto_core::auth::request_peer()
            .filter(|p| p.kind != otto_core::peer::PeerKind::Local)
            .map(|p| format!("{:?}", p.kind).to_ascii_lowercase())
    });

    // The HTTP transport prefers the managed bridge identity. On the bridge
    // endpoints, a paired connection instead takes precedence.
    let transport = hdr("x-otto-client-transport")
        .as_deref()
        .map(ClientTransport::parse_loose)
        .unwrap_or_else(|| {
            let managed = auth.mcp_internal || auth.managed_session_id.is_some();
            let paired = auth.device_id.is_some() || peer_label.is_some();
            match source {
                Source::Http(_) if managed => ClientTransport::LocalStdio,
                _ if paired => ClientTransport::PairedRemote,
                Source::Bridge(_) if managed || auth.mcp_session_id.is_some() => {
                    ClientTransport::LocalStdio
                }
                _ => ClientTransport::DirectHttp,
            }
        });
    let (client_name, client_version, session) = match source {
        Source::Bridge(session) => {
            let name = hdr("x-otto-client-name")
                .or_else(|| hdr("user-agent"))
                .unwrap_or_else(|| match transport {
                    ClientTransport::LocalStdio => "ottod-stdio-bridge".into(),
                    ClientTransport::PairedRemote => "paired-mac-bridge".into(),
                    ClientTransport::DirectHttp => "mcp-http-client".into(),
                });
            (name, hdr("x-otto-client-version"), session.cloned())
        }
        Source::Http(body) => {
            let first = body.as_array().and_then(|a| a.first()).unwrap_or(body);
            let info = |path: &str| {
                first
                    .pointer(path)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            };
            let name = hdr("x-otto-client-name")
                .or_else(|| info("/params/clientInfo/name"))
                .or_else(|| hdr("user-agent"))
                .unwrap_or_else(|| "mcp-http-client".into());
            let session = hdr("mcp-session-id")
                .or_else(|| auth.managed_session_id.clone())
                .or_else(|| auth.mcp_session_id.clone());
            (name, info("/params/clientInfo/version"), session)
        }
    };
    let lease = hdr("x-otto-client-instance-id")
        .map(|instance| McpService::helper_lease_id(auth, &instance));
    let instance = lease
        .as_deref()
        .or(auth.managed_session_id.as_deref())
        .or(auth.mcp_session_id.as_deref())
        .or(auth.device_id.as_deref())
        .or(session.as_deref());
    let client_id = hdr("x-otto-client-id").unwrap_or_else(|| {
        derive_client_instance_id(&client_name, transport, peer_label.as_deref(), instance)
    });
    let session_id = lease.unwrap_or_else(|| {
        let id = session.unwrap_or_else(|| client_id.clone());
        // A caller-chosen HTTP session label must never alias a helper lease.
        if id.starts_with("helper:") {
            format!("session:{id}")
        } else {
            id
        }
    });
    (
        ClientIdentity {
            client_id,
            client_name,
            client_version,
            transport,
            peer_label,
        },
        session_id,
    )
}

impl McpService {
    /// Track a stdio or paired helper's session before checking the requested tool.
    pub async fn register_bridge_client(
        &self,
        headers: &HeaderMap,
        auth: &AuthContext,
        session: Option<&Id>,
    ) -> ClientIdentity {
        self.register_outward_client(headers, auth, Source::Bridge(session), false)
            .await
    }

    /// Track one Streamable HTTP request, including a JSON-RPC batch.
    pub async fn register_http_client(
        &self,
        headers: &HeaderMap,
        auth: &AuthContext,
        body: &Value,
        initialize: bool,
    ) -> ClientIdentity {
        self.register_outward_client(headers, auth, Source::Http(body), initialize)
            .await
    }

    async fn register_outward_client(
        &self,
        headers: &HeaderMap,
        auth: &AuthContext,
        source: Source<'_>,
        initialize: bool,
    ) -> ClientIdentity {
        let _ = self.ensure_client_inventory_loaded().await;
        let (client, session_id) = identify(headers, auth, source);
        let connection = session_id
            .starts_with("helper:")
            .then(|| session_id.clone());
        if let Some(lease) = connection
            .as_deref()
            .filter(|_| client.transport != ClientTransport::DirectHttp)
        {
            self.transport_health().record_helper_alive_for_owner(
                &auth.effective_user.id,
                lease,
                client.transport,
                &client.client_name,
            );
        }
        if initialize {
            self.config_revisions().register_new_connection(
                session_id,
                &client.client_name,
                client.transport,
                None,
                connection,
            );
        } else {
            self.config_revisions().register_session_with_connection(
                session_id,
                &client.client_name,
                client.transport,
                None,
                None,
                connection,
                false,
            );
        }
        client
    }

    pub async fn record_bridge_catalog(&self, client: ClientIdentity, count: usize) {
        self.client_verifier()
            .record_observation(client, None, Some(count), None);
        let _ = self.persist_client_verifications().await;
    }

    /// Only a successful, executed read supplies a harmless read proof.
    pub async fn record_bridge_invocation(&self, client: ClientIdentity, tool: &str, env: &Value) {
        let bare = tool.strip_prefix("otto.").unwrap_or(tool);
        let harmless_read =
            (env["executed"] == true && env["is_error"] != true && !tool_is_mutating(bare))
                .then_some(tool);
        self.client_verifier()
            .record_observation(client, None, None, harmless_read);
        let _ = self.persist_client_verifications().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn auth() -> AuthContext {
        let user = otto_core::domain::User {
            id: "u".into(),
            username: "u".into(),
            display_name: "U".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        };
        AuthContext::automation(&user, "test")
    }

    #[test]
    fn same_name_helpers_do_not_combine_proofs_or_share_retirement_keys() {
        let mut auth = auth();
        auth.managed_session_id = Some("session".into());
        let mut headers = HeaderMap::new();
        headers.insert("x-otto-client-name", "same-name".parse().unwrap());
        let mut identify_instance = |instance: &str| {
            headers.insert("x-otto-client-instance-id", instance.parse().unwrap());
            identify(
                &headers,
                &auth,
                Source::Bridge(auth.managed_session_id.as_ref()),
            )
        };
        let (first, first_session) = identify_instance("bridge-a");
        let (second, second_session) = identify_instance("bridge-b");
        assert_ne!(first.client_id, second.client_id);
        assert_ne!(first_session, second_session);
        assert_eq!(
            first_session,
            McpService::helper_lease_id(&auth, "bridge-a")
        );
        assert_eq!(identify_instance("bridge-a").0.client_id, first.client_id);
        let forged = McpService::helper_lease_id(&auth, "bridge-b");
        headers.remove("x-otto-client-instance-id");
        headers.insert("mcp-session-id", forged.parse().unwrap());
        assert_ne!(
            identify(&headers, &auth, Source::Http(&Value::Null)).1,
            forged
        );
    }

    #[test]
    fn paired_bridge_and_http_keep_separate_session_and_transport_precedence() {
        let mut auth = auth();
        auth.managed_session_id = Some("managed".into());
        let mut headers = HeaderMap::new();
        headers.insert("mcp-session-id", "http".parse().unwrap());
        headers.insert("x-otto-peer-label", "other".parse().unwrap());
        headers.insert("x-otto-client-version", "bridge-version".parse().unwrap());
        let body =
            json!([{"params":{"clientInfo":{"name":"http-client","version":"http-version"}}},{}]);
        let (bridge, session) = identify(
            &headers,
            &auth,
            Source::Bridge(auth.managed_session_id.as_ref()),
        );
        assert_eq!(session, "managed");
        assert_eq!(bridge.transport, ClientTransport::PairedRemote);
        assert_eq!(bridge.client_name, "paired-mac-bridge");
        assert_eq!(bridge.client_version.as_deref(), Some("bridge-version"));
        let (http, session) = identify(&headers, &auth, Source::Http(&body));
        assert_eq!(session, "http");
        assert_eq!(http.transport, ClientTransport::LocalStdio);
        assert_eq!(http.client_name, "http-client");
        assert_eq!(http.client_version.as_deref(), Some("http-version"));
    }

    #[test]
    fn explicit_transport_and_client_id_override_defaults_on_all_paths() {
        let mut headers = HeaderMap::new();
        headers.insert("x-otto-client-transport", "paired".parse().unwrap());
        headers.insert("x-otto-client-id", " client ".parse().unwrap());
        assert_eq!(
            ClientTransport::for_gateway(&headers),
            ClientTransport::PairedRemote
        );
        for source in [Source::Bridge(None), Source::Http(&Value::Null)] {
            let (client, session) = identify(&headers, &auth(), source);
            assert_eq!(client.transport, ClientTransport::PairedRemote);
            assert_eq!(client.client_id, "client");
            assert_eq!(session, "client");
        }
    }
}
