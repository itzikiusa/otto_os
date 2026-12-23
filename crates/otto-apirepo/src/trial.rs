//! "Try on an environment": separate from building, asked for each time. The
//! person sees the environment, the host and the requests first; only GET is
//! sent, never to production, and through the API client's own guarded send,
//! which is held to the approved origin and follows no redirect.

use std::collections::BTreeMap;

use axum::http::HeaderMap;
use otto_apiclient::engine::{
    host_of, is_override_header, origin_of, redirect_origin, run_saved_within, substitute,
    with_saved_parts,
};
use otto_apiclient::secrets as api_secrets;
use otto_core::api::{ApiResponse, RunSavedRequestReq};
use otto_core::auth::AuthContext;
use otto_core::domain::{ApiEnvironment, ApiRequest, User};
use otto_core::{Error, Id, Result};
use serde_json::{Map, Value};

use crate::make::Desk;
use crate::prod::{judge, Verdict};
use crate::spec::{json_media, mismatch, operation};
use crate::store::{OpRecord, Source, Store};
use crate::types::{TryItem, TryPlan, TryReq, TryResult};
use crate::{view, ApiRepoCtx};

/// One call sends at most this many; the page sends one at a time.
const MAX_REQUESTS: usize = 20;
const TIMEOUT_MS: u64 = 10_000;

/// The names of `{{variables}}` left in `text`.
fn unresolved(text: &str) -> Vec<String> {
    text.split("{{")
        .skip(1)
        .filter_map(|s| s.split_once("}}").map(|(n, _)| n.trim().to_string()))
        // Generated ones ({{$guid}}) are filled at send.
        .filter(|n| !n.is_empty() && !n.starts_with('$'))
        .collect()
}

/// Why `r` is not sent, for a reason of its own.
fn skip(
    r: &ApiRequest,
    vars: &Map<String, Value>,
    missing: &[String],
    base: &OpRecord,
) -> Option<String> {
    if !r.method.eq_ignore_ascii_case("GET") {
        return Some("Only GET requests are sent".into());
    }
    let extras = r.extras.as_ref();
    let transport = extras
        .and_then(|e| e.get("transport"))
        .and_then(Value::as_str)
        .unwrap_or("http");
    if transport != "http" {
        return Some("Not a plain HTTP request".into());
    }
    // The address would name one host and the request reach another.
    if r.k8s_route.is_some() {
        return Some("It is sent through a Kubernetes cluster".into());
    }
    let runs = match extras.and_then(|e| e.pointer("/scripts/pre")) {
        Some(Value::String(script)) => !script.trim().is_empty(),
        // With presets: a list ([`with_saved_parts`]).
        Some(Value::Array(scripts)) => !scripts.is_empty(),
        _ => false,
    };
    if runs {
        // A script may turn a GET into something else after this check.
        return Some("It runs a script before sending".into());
    }
    let mut open = unresolved(&substitute(&r.url, vars));
    for rows in [&r.query, &r.headers] {
        for row in rows.as_array().into_iter().flatten() {
            if row["enabled"] != false {
                let name = substitute(row["key"].as_str().unwrap_or(""), vars);
                if std::ptr::eq(rows, &r.headers) && is_override_header(&name) {
                    return Some(format!("Its {name} header names another host or method"));
                }
                open.extend(unresolved(&substitute(
                    row["value"].as_str().unwrap_or(""),
                    vars,
                )));
            }
        }
    }
    // The login's own variables: named by what Otto wrote, the value itself
    // is in the Keychain and not read here.
    let login = base.generated.auth.to_string();
    let preset = api_secrets::saved_guard(&r.auth).is_some();
    if !preset && r.auth["type"] == base.generated.auth["type"] {
        open.extend(
            missing
                .iter()
                .filter(|n| login.contains(&format!("{{{{{n}}}}}")))
                .cloned(),
        );
    }
    open.sort();
    open.dedup();
    (!open.is_empty()).then(|| format!("Needs a value for {}", open.join(", ")))
}

struct Prepared {
    plan: TryPlan,
    source: Source,
}

async fn prepare(
    ctx: &dyn ApiRepoCtx,
    desk: &Desk,
    ws: &Id,
    collection_id: &Id,
    environment_id: &Id,
) -> Result<Prepared> {
    let store = Store::new(ctx.pool());
    let source = store.get(collection_id).await?;
    let records = store.operations(collection_id).await?;
    let env: ApiEnvironment = desk.repo.get_environment(environment_id).await?;
    if !desk.repo.reaches(&env.workspace_id, ws) {
        return Err(Error::NotFound("api environment".into()));
    }
    let mut vars = env.variables.as_object().cloned().unwrap_or_default();
    let missing = view::missing_vars(desk.engine.as_ref(), &env, &source, &records).await;
    // Values in the Keychain never reach this plan; their names count as set.
    let blob = if env.secret_keys.is_empty() {
        BTreeMap::new()
    } else {
        api_secrets::load_blob_async(desk.engine.secrets(), &api_secrets::env_ref(&env.id)).await
    };
    for k in &env.secret_keys {
        if blob.get(k).is_some_and(|v| !v.is_empty()) {
            vars.insert(k.clone(), Value::String("***".into()));
        }
    }
    let saved = view::requests(&desk.repo, &records).await?;
    let mut requests = Vec::new();
    let mut origins: BTreeMap<String, usize> = BTreeMap::new();
    let mut tunnelled = false;
    for rec in &records {
        let Some(r) = saved.get(&rec.key) else {
            continue;
        };
        let url = substitute(&r.url, &vars);
        let host = host_of(&url);
        // As it is sent: the headers and scripts of its presets count.
        let skip = match with_saved_parts(&desk.repo, ws, r.clone()).await {
            Ok(r) => skip(&r, &vars, &missing, rec),
            Err(error) => Some(error.to_string()),
        };
        if skip.is_none() {
            if let Some(o) = origin_of(&url) {
                *origins.entry(o).or_default() += 1;
            }
            tunnelled |= r.ssh_connection_id.is_some();
        }
        requests.push(TryItem {
            request_id: r.id.clone(),
            name: r.name.clone(),
            method: r.method.to_ascii_uppercase(),
            url,
            host,
            skip,
        });
    }
    // One origin is named and agreed to: the one most requests go to.
    let origin = origins.into_iter().max_by_key(|(_, n)| *n).map(|(o, _)| o);
    let host = origin.as_deref().and_then(host_of);
    for r in requests.iter_mut().filter(|r| r.skip.is_none()) {
        match origin_of(&r.url) {
            None => r.skip = Some("Its address is not complete".into()),
            at if at != origin => r.skip = Some("It goes to another host or port".into()),
            _ => {}
        }
    }
    // A route leads somewhere the address does not name, perhaps production.
    let mut unsure = None;
    let refused = match judge(&env.name, host.as_deref(), tunnelled) {
        Verdict::Production(why) => Some(why),
        _ if env.k8s_route.is_some() => {
            Some(format!("{} sends through a Kubernetes cluster", env.name))
        }
        Verdict::Unknown => {
            unsure = host.as_ref().map(|host| {
                format!(
                    "Otto can't tell whether this is production: {} at {host}",
                    env.name
                )
            });
            None
        }
        Verdict::NotProduction => None,
    };
    Ok(Prepared {
        plan: TryPlan {
            environment_id: env.id,
            environment: env.name,
            host,
            origin,
            refused,
            unsure,
            requests,
        },
        source,
    })
}

/// What would be sent, and where. Sends nothing.
pub async fn plan(
    ctx: &dyn ApiRepoCtx,
    user: &User,
    ws: &Id,
    collection_id: &Id,
    environment_id: &Id,
) -> Result<TryPlan> {
    let desk = Desk::open(ctx, user).await?;
    Ok(prepare(ctx, &desk, ws, collection_id, environment_id)
        .await?
        .plan)
}

/// Send the picked requests, after everything the plan said is checked again:
/// the origin the person agreed to, not production (or a tick that says so when
/// nobody can tell), GET, nothing unfilled.
pub async fn send(
    ctx: &dyn ApiRepoCtx,
    auth: &AuthContext,
    headers: &HeaderMap,
    ws: &Id,
    collection_id: &Id,
    req: &TryReq,
) -> Result<Vec<TryResult>> {
    if req.request_ids.is_empty() || req.request_ids.len() > MAX_REQUESTS {
        return Err(Error::Invalid(format!(
            "Pick between 1 and {MAX_REQUESTS} requests"
        )));
    }
    let user = &auth.effective_user;
    let desk = Desk::open(ctx, user).await?;
    let Prepared { plan, source } =
        prepare(ctx, &desk, ws, collection_id, &req.environment_id).await?;
    if let Some(why) = plan.refused {
        return Err(Error::Forbidden(format!("{why}, so nothing is sent to it")));
    }
    if plan.origin.as_deref() != Some(req.origin.as_str()) {
        return Err(Error::Conflict(
            "The environment changed since you looked; check the host again".into(),
        ));
    }
    if let (Some(why), false) = (&plan.unsure, req.confirm_unknown) {
        return Err(Error::Conflict(format!(
            "needs_confirm=maybe_production: {why}. Nothing was sent; confirm_unknown says a person checked"
        )));
    }
    let records = Store::new(ctx.pool()).operations(collection_id).await?;
    let mut out = Vec::new();
    for id in &req.request_ids {
        let Some(item) = plan.requests.iter().find(|r| r.request_id == *id) else {
            return Err(Error::NotFound("api request".into()));
        };
        if let Some(why) = &item.skip {
            out.push(TryResult {
                error: Some(why.clone()),
                ..empty(id)
            });
            continue;
        }
        let sent = run_saved_within(
            desk.engine.as_ref(),
            ws,
            id,
            user,
            auth,
            headers,
            RunSavedRequestReq {
                environment_id: Some(plan.environment_id.clone()),
                timeout_ms: Some(TIMEOUT_MS),
                // Never set: a request changed to another method since the
                // plan is refused by the engine.
                confirm: false,
                confirm_new_host: req.confirm_new_host,
                vars: None,
                shape: None,
                decode_jwt: None,
            },
            Some(req.origin.as_str()),
        )
        .await;
        out.push(match sent {
            Ok(resp) if redirected(&req.origin, &resp.response).is_some() => TryResult {
                status: Some(resp.response.status),
                duration_ms: Some(resp.response.duration_ms),
                redirects_to: redirected(&req.origin, &resp.response),
                history_id: Some(resp.history_id),
                ..empty(id)
            },
            Ok(resp) => {
                let key = records
                    .iter()
                    .find(|r| r.request_id.as_ref() == Some(id))
                    .map(|r| r.key.as_str())
                    .unwrap_or("");
                let whole = !resp.response.truncated && !resp.response.too_large;
                let (fits, note) = fit(
                    &source.spec,
                    key,
                    resp.response.status,
                    resp.response.body.as_str(),
                    whole,
                );
                TryResult {
                    status: Some(resp.response.status),
                    duration_ms: Some(resp.response.duration_ms),
                    history_id: Some(resp.history_id),
                    fits,
                    note,
                    ..empty(id)
                }
            }
            Err(e) => {
                let e = Error::from(e);
                let text = e.public_message();
                TryResult {
                    needs_confirm: text.contains("needs_confirm=new_host"),
                    error: Some(text),
                    ..empty(id)
                }
            }
        });
    }
    Ok(out)
}

fn empty(id: &Id) -> TryResult {
    TryResult {
        request_id: id.clone(),
        status: None,
        duration_ms: None,
        history_id: None,
        fits: None,
        note: None,
        redirects_to: None,
        needs_confirm: false,
        error: None,
    }
}

/// Where a redirect points, when the answer is one. Only the host is named: the
/// rest of a `Location` often holds a token.
fn redirected(origin: &str, answer: &ApiResponse) -> Option<String> {
    if !(300..400).contains(&answer.status) {
        return None;
    }
    let location = answer.headers.as_array()?.iter().find_map(|h| {
        h["key"]
            .as_str()?
            .eq_ignore_ascii_case("location")
            .then(|| h["value"].as_str())?
    })?;
    let Some(to) = redirect_origin(origin, location) else {
        return Some("another kind of address".into());
    };
    let place = |o: &str| o.split_once("://").map_or(o, |(_, at)| at).to_string();
    // Only the scheme differs: the host alone would hide that.
    Some(if to != origin && place(&to) == place(origin) {
        to
    } else {
        place(&to)
    })
}

/// Does the answer look like the spec says? Only a described JSON answer can
/// tell; the note names the first difference, never a value.
fn fit(
    spec: &Value,
    key: &str,
    status: u16,
    body: &str,
    whole: bool,
) -> (Option<bool>, Option<String>) {
    let Some(op) = operation(spec, key) else {
        return (None, None);
    };
    let Some(answer) = op.get("responses").and_then(|r| r.get(status.to_string())) else {
        return (None, Some(format!("The spec does not describe a {status}")));
    };
    let answer = otto_apispec::deref(spec, answer);
    let schema = json_media(answer.get("content")).and_then(|(_, m)| m.get("schema"));
    let (Some(schema), true) = (schema, whole) else {
        return (None, None);
    };
    match serde_json::from_str::<Value>(body) {
        Err(_) => (Some(false), Some("The answer is not JSON".into())),
        Ok(v) => match mismatch(schema, &v, "response", 0) {
            None => (Some(true), None),
            Some(why) => (Some(false), Some(why)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::{generated, request};
    use crate::types::OpSource;
    use serde_json::json;

    fn record() -> OpRecord {
        OpRecord {
            key: "GET /orders".into(),
            request_id: Some("r1".into()),
            fingerprint: String::new(),
            generated: generated(),
            source: OpSource::default(),
            agent: None,
            removed: false,
            last_change: None,
        }
    }

    fn vars() -> Map<String, Value> {
        json!({"o_url": "https://staging.test"})
            .as_object()
            .cloned()
            .unwrap()
    }

    #[test]
    fn only_a_complete_get_without_a_script_is_sent() {
        let rec = record();
        let ok = request(&rec.generated);
        assert_eq!(skip(&ok, &vars(), &[], &rec), None);

        let mut post = ok.clone();
        post.method = "POST".into();
        assert!(skip(&post, &vars(), &[], &rec).is_some());

        let mut script = ok.clone();
        script.extras = Some(json!({"scripts": {"pre": "pm.request.method = 'DELETE'"}}));
        assert!(skip(&script, &vars(), &[], &rec).is_some());
        script.extras = Some(json!({"scripts": {"pre": [{"name": "Preset", "code": "x()"}]}}));
        assert!(skip(&script, &vars(), &[], &rec).is_some());

        let mut open = ok.clone();
        open.url = "{{o_url}}/orders/{{id}}".into();
        assert_eq!(
            skip(&open, &vars(), &[], &rec).unwrap(),
            "Needs a value for id"
        );
        assert_eq!(
            skip(&ok, &vars(), &["o_token".to_string()], &rec).unwrap(),
            "Needs a value for o_token"
        );
    }

    #[test]
    fn a_header_that_names_another_host_or_method_is_not_sent() {
        let rec = record();
        for name in ["Host", "X-HTTP-Method-Override"] {
            let mut r = request(&rec.generated);
            r.headers = json!([{"key": name, "value": "x", "enabled": true}]);
            assert!(skip(&r, &vars(), &[], &rec).unwrap().contains(name));
            r.headers = json!([{"key": name, "value": "x", "enabled": false}]);
            assert_eq!(skip(&r, &vars(), &[], &rec), None);
        }
    }

    #[test]
    fn a_redirect_names_the_host_and_nothing_else_of_the_address() {
        let answer = |status: u16, location: &str| -> ApiResponse {
            serde_json::from_value(json!({
                "status": status, "status_text": "", "duration_ms": 1, "size_bytes": 0,
                "headers": [{"key": "location", "value": location}], "body": "",
                "truncated": false,
            }))
            .unwrap()
        };
        let to = |location| redirected("https://a.test", &answer(302, location));
        assert_eq!(
            to("https://b.test/cb?token=s3cret").as_deref(),
            Some("b.test")
        );
        assert_eq!(to("//b.test:8443/x").as_deref(), Some("b.test:8443"));
        assert_eq!(to("/login?t=1").as_deref(), Some("a.test"));
        assert_eq!(to("http://a.test/").as_deref(), Some("http://a.test"));
        assert_eq!(to("app://open").as_deref(), Some("another kind of address"));
        assert_eq!(
            redirected("https://a.test", &answer(200, "https://b.test")),
            None
        );
    }

    #[test]
    fn an_answer_is_compared_with_the_spec() {
        let spec = json!({"paths": {"/orders": {"get": {"responses": {"200": {"content": {
            "application/json": {"schema": {"type": "object", "required": ["id"],
                "properties": {"id": {"type": "integer"}}}}}}}}}}});
        let go = |status, body| fit(&spec, "GET /orders", status, body, true);
        assert_eq!(go(200, "{\"id\": 1}"), (Some(true), None));
        assert_eq!(go(200, "{}").0, Some(false));
        assert_eq!(go(404, "{}").0, None);
        // The note never repeats what the server sent.
        assert!(!go(200, "{\"id\": \"s3cret\"}")
            .1
            .unwrap()
            .contains("s3cret"));
    }
}
