//! Code Mode's additional REST operations. The client selects an opaque
//! catalog key, never a URL, verb, header, credential or route template.
//! Regenerate routes.txt via route_inventory::code_mode_inventory_matches_router.
use crate::outward::{settings::SETTINGS_TTL, tool_is_mutating};
use otto_core::{auth::AuthContext, Error, Result};
use otto_state::{DbPool, SettingsRepo};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const KEY: &str = "mcp_code_apis";
const INVENTORY: &str = include_str!("routes.txt");
// An approved REST call remains an agent request, even for an external
// MCP client without an Otto session. This can only restrict the caller.
pub const AGENT_ORIGIN_HEADER: &str = "x-otto-agent-origin";

// Feature policy alone does not describe a route's transport, handling of
// credentials, or in-handler person checks. Keep these additional omissions
// explicit and separate from the generated inventory.
static EXCLUSIONS: std::sync::LazyLock<BTreeSet<(&str, &str)>> = std::sync::LazyLock::new(|| {
    include_str!("excluded.tsv")
        .lines()
        .filter_map(|line| line.split_once('\t')?.0.split_once(' '))
        .collect()
});

struct Operation {
    method: Method,
    template: &'static str,
    hint: &'static str,
}

fn eligible(method: &Method, path: &str) -> bool {
    if !matches!(
        method,
        &Method::GET | &Method::POST | &Method::PATCH | &Method::PUT | &Method::DELETE
    ) || EXCLUSIONS.contains(&(method.as_str(), path))
        || path.contains('*')
        || path.starts_with("/ws/")
    {
        return false;
    }
    // No exempt routes, policy administration, agent-management channels,
    // secrets, approval endpoints, streams or raw file transfers.
    !path.split('/').any(|part| {
        part.starts_with("export-")
            || matches!(
                part,
                "admin"
                    | "auth"
                    | "mcp"
                    | "ui"
                    | "approvals"
                    | "approve"
                    | "decide"
                    | "secrets"
                    | "credentials"
                    | "signins"
                    | "tokens"
                    | "reveal"
                    | "export"
                    | "import"
                    | "download"
                    | "upload"
                    | "files"
                    | "stream"
                    | "raw"
                    | "thumbnail"
                    | "proxy"
                    | "events"
                    | "token"
                    | "cookies"
                    | "oauth2"
                    | "login"
                    | "presign"
                    | "proxy-ticket"
                    | "settings"
                    | "bulk-approve"
                    | "require-approval"
                    | "screenshot"
                    | "attachment"
                    | "artifact"
            )
    })
}

fn params(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
}

pub(crate) async fn enabled(pool: &DbPool) -> BTreeSet<String> {
    SettingsRepo::new(pool.clone())
        .get_cached(KEY, SETTINGS_TTL)
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    path: BTreeMap<String, String>,
    #[serde(default)]
    query: BTreeMap<String, Value>,
    body: Option<Value>,
}

pub struct RestCatalog {
    ops: BTreeMap<String, Operation>,
}
impl RestCatalog {
    pub fn new(allowed: impl Fn(&Method, &str) -> bool) -> Self {
        let mut ops = BTreeMap::new();
        for line in INVENTORY.lines() {
            let (line, hint) = line.split_once('\t').unwrap_or((line, ""));
            let Some((verb, template)) = line.split_once(' ') else {
                continue;
            };
            let Ok(method) = Method::from_bytes(verb.as_bytes()) else {
                continue;
            };
            if !eligible(&method, template) || !allowed(&method, template) {
                continue;
            }
            let key = format!(
                "rest_{}{}",
                verb.to_lowercase(),
                template
                    .replace(['/', '-'], "_")
                    .replace('{', "by_")
                    .replace('}', "")
            );
            assert!(
                ops.insert(
                    key,
                    Operation {
                        method,
                        template,
                        hint
                    }
                )
                .is_none(),
                "duplicate REST operation"
            );
        }
        Self { ops }
    }
    pub fn operations(&self) -> impl Iterator<Item = (&str, &Method, &str)> {
        self.ops
            .iter()
            .map(|(name, op)| (name.as_str(), &op.method, op.template))
    }

    pub fn contains(&self, short: &str) -> bool {
        self.ops.contains_key(short)
    }

    pub async fn visible_tool_names(&self, pool: &DbPool, auth: &AuthContext) -> Vec<String> {
        self.visible(pool, auth)
            .await
            .into_iter()
            .filter(|b| self.ops.contains_key(b))
            .map(|b| format!("otto.{b}"))
            .collect()
    }

    pub fn spec(&self, short: &str) -> Option<Value> {
        let op = self.ops.get(short)?;
        let mut fields = json!({"query":{"type":"object","description":"URL query parameters, scalar values only"}});
        let mut required = Vec::new();
        let keys: Vec<_> = params(op.template).collect();
        if !keys.is_empty() {
            let mut props = json!({});
            for k in &keys {
                props[*k] = json!({"type":"string"})
            }
            fields["path"] = json!({"type":"object","additionalProperties":false,"required":keys,"properties":props});
            required.push("path");
        }
        if op.method != Method::GET {
            fields["body"] = json!({"description":"JSON request body per Otto API contract"})
        }
        let mut description = format!("{} {} · requires human approval", op.method, op.template);
        if !op.hint.is_empty() {
            description.push_str(" · ");
            description.push_str(op.hint);
        }
        Some(
            json!({"name":format!("otto.{short}"),"description":description,
        "inputSchema":{"type":"object","properties":fields,"required":required,"additionalProperties":false}}),
        )
    }

    pub async fn visible(&self, pool: &DbPool, auth: &AuthContext) -> Vec<String> {
        enabled(pool)
            .await
            .into_iter()
            .filter(|name| {
                self.ops.contains_key(name)
                    && auth.mcp_scope.as_ref().is_none_or(|scope| {
                        // Legacy or all-tools credentials do not silently gain raw APIs.
                        // A generic adapter cannot prove ownership of arbitrary sub-ids.
                        scope.workspace_id.is_none()
                            && scope.tools.is_some()
                            && scope
                                .deny_reason(name, tool_is_mutating(name), None)
                                .is_none()
                    })
            })
            .collect()
    }

    pub async fn status(&self, pool: &DbPool) -> Vec<Value> {
        let on = enabled(pool).await;
        self.ops
            .iter()
            .map(|(name, op)| {
                json!({
                    "name":format!("otto.{name}"), "enabled":on.contains(name),
                    "description":format!("{} {}",op.method,op.template),
                    "category":"Code Mode · REST API", "mutating":op.method!=Method::GET,
                    "person_only":true
                })
            })
            .collect()
    }

    pub async fn configure(
        &self,
        pool: &DbPool,
        auth: &AuthContext,
        names: &[String],
    ) -> Result<otto_state::NewAuditEntry> {
        let selected: BTreeSet<_> = names
            .iter()
            .map(|n| n.strip_prefix("otto.").unwrap_or(n))
            .collect();
        if selected.iter().any(|n| !self.ops.contains_key(*n)) {
            return Err(Error::Invalid("Unknown REST operation".into()));
        }
        let before = enabled(pool).await;
        SettingsRepo::new(pool.clone())
            .put(KEY, &json!(selected))
            .await?;
        Ok(otto_state::NewAuditEntry {
            user_id: Some(auth.effective_user.id.clone()),
            action: "mcp.code_apis".into(),
            target: None,
            detail: Some(json!({"from":before,"to":selected})),
            ip: None,
        })
    }

    pub fn approval(&self, short: &str) -> Option<(String, &'static str)> {
        if !short.starts_with("rest_") {
            return None;
        }
        self.ops.get(short).map(|op| {
            (
                format!("Code Mode requests {} {}", op.method, op.template),
                "sensitive",
            )
        })
    }

    fn resolve(&self, short: &str, args: &Value) -> Result<(&Operation, String, Input)> {
        let op = self
            .ops
            .get(short)
            .ok_or_else(|| Error::Invalid("Unknown REST operation".into()))?;
        let input: Input =
            serde_json::from_value(args.clone()).map_err(|e| Error::Invalid(e.to_string()))?;
        if input.path.len() != params(op.template).count()
            || (input.body.is_some() && op.method == Method::GET)
            || input.query.iter().any(|(k, v)| {
                k.eq_ignore_ascii_case("token")
                    || !matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_))
            })
        {
            return Err(Error::Invalid("Invalid REST path, query or body".into()));
        }
        let mut path = op.template.to_owned();
        for key in params(op.template) {
            let value = input
                .path
                .get(key)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 256
                        && !matches!(s.as_str(), "." | "..")
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
                .ok_or_else(|| Error::Invalid(format!("Invalid or missing path.{key}")))?;
            path = path.replace(&format!("{{{key}}}"), value);
        }
        // Never let a path parameter select a more specific route (including
        // one which was filtered out of OPS). Literal routes take precedence.
        if path != op.template
            && INVENTORY
                .lines()
                .filter_map(|s| s.split('\t').next()?.split_once(' '))
                .any(|(_, other)| {
                    other != op.template
                        && other.split('/').count() == path.split('/').count()
                        && other
                            .split('/')
                            .zip(path.split('/'))
                            .all(|(a, b)| a == b || a.starts_with('{'))
                        && other
                            .split('/')
                            .zip(op.template.split('/'))
                            .any(|(a, b)| !a.starts_with('{') && b.starts_with('{'))
                })
        {
            return Err(Error::Invalid("Ambiguous REST target".into()));
        }
        Ok((op, path, input))
    }

    pub fn validate(&self, short: &str, args: &Value) -> Result<()> {
        self.resolve(short, args).map(|_| ())
    }

    pub async fn execute(
        &self,
        client: &reqwest::Client,
        base: &str,
        token: &str,
        short: &str,
        args: &Value,
    ) -> Result<Value> {
        let (op, path, input) = self.resolve(short, args)?;
        let mut req = client
            .request(op.method.clone(), format!("{}/api/v1{path}", base))
            .bearer_auth(token)
            .header(AGENT_ORIGIN_HEADER, "1")
            .query(&input.query)
            .timeout(crate::outward::call_timeout(short, args));
        if let Some(body) = input.body {
            req = req.json(&body)
        }
        let mut response = req.send().await.map_err(|_| {
            Error::Upstream("REST request failed. Verify effects before retrying.".into())
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::Upstream(format!("Otto returned {status}")));
        }
        // A route with multiple representations must never be a channel
        // for file downloads or unbounded event streams.
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or("")
            .trim();
        if !content_type.is_empty()
            && content_type != "application/json"
            && !content_type.ends_with("+json")
        {
            return Err(Error::Upstream(
                "Expected a JSON response. Check effects before retrying.".into(),
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Upstream("REST response interrupted".into()))?
        {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err(Error::Upstream("REST response exceeds 1 MiB".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Ok(json!({"ok":true}));
        }
        let data = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Upstream("Expected a JSON response".into()))?;
        Ok(otto_core::redact::redact_json(&data).value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additional_exclusions_track_real_operations_and_do_not_remove_json_siblings() {
        let catalog = RestCatalog::new(|_, _| true);
        for &(method, path) in EXCLUSIONS.iter() {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            assert!(
                INVENTORY.lines().any(|s| {
                    s.split('\t').next().unwrap().split_once(' ') == Some((method.as_str(), path))
                }),
                "{method} {path}"
            );
            assert!(!eligible(&method, path));
        }
        for key in [
            "rest_get_design_artifacts_by_id",
            "rest_get_issue_accounts",
            "rest_get_aws_accounts_by_id_s3_buckets_by_bucket_preview",
            "rest_get_product_stories_by_sid_attachments",
        ] {
            assert!(catalog.spec(key).is_some(), "{key}");
        }
    }

    #[test]
    fn sensitive_routes_never_enter_the_expanded_catalog() {
        for path in [
            "/workspaces/{wid}/api-client/oauth2/token",
            "/workspaces/{wid}/api-client/cookies",
            "/aws/accounts/{id}/s3/buckets/{bucket}/presign",
            "/browser/proxy-ticket",
            "/workspaces/{wid}/browser/login",
            "/connections/{id}/db/export-to-path",
            "/product/testcase-runs/{rid}/testcases/bulk-approve",
            "/settings/pr-review",
        ] {
            assert!(!eligible(&Method::POST, path), "{path}");
        }
    }

    #[test]
    fn api_path_is_fixed_and_cannot_select_more_specific_routes() {
        let catalog = RestCatalog::new(|_, _| true);
        let key = "rest_get_workflows_by_id";
        assert_eq!(
            catalog
                .resolve(key, &json!({"path":{"id":"abc"}}))
                .unwrap()
                .1,
            "/workflows/abc"
        );
        for id in [
            "templates",
            "node-types",
            "..",
            "/a",
            "a%2fb",
            "x?y",
            "a#b",
            "x\\y",
            "",
        ] {
            assert!(
                catalog.validate(key, &json!({"path":{"id":id}})).is_err(),
                "{id}"
            );
        }
        for args in [
            json!({}),
            json!({"path":{"id":"a"},"method":"DELETE"}),
            json!({"path":{"id":"a"},"query":{"token":"evil"}}),
            json!({"path":{"id":"a"},"body":{"x":1}}),
        ] {
            assert!(catalog.validate(key, &args).is_err())
        }
    }
}
