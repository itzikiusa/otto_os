//! A person's Send to a service behind an access gate, with the sign-in their
//! environment uses (Settings, Sign-ins).
//!
//! Only the owner's own Send takes it: never an agent, a run, a stream or
//! another person of the workspace, who could aim it at any path of the service.
//! The cookies are added where the connection is made ([`Pass`]), so no request
//! snapshot, trace or cookie list ever holds them, and no redirect takes them to
//! another host.

use otto_core::signin::{self, Answer, Gate, GateError, SigninConsumer, SigninCookies};
use reqwest::cookie::CookieStore;
use reqwest::header::HeaderValue;
use reqwest::Url;

use super::*;

/// The person's cookie jar, plus the gate's cookies for one origin.
pub(crate) struct Pass {
    jar: Arc<CookieJar>,
    /// `scheme://host[:port]`
    origin: String,
    header: String,
}

/// Cookies of the gate itself. They never enter the jar, which the person can
/// list.
fn is_gate_cookie(set_cookie: &[u8]) -> bool {
    set_cookie
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"CF_"))
}

/// The values an answer must not repeat. A service's own cookies hold settings
/// too (`lang=en`, `theme=light`), and those words are in every other page: of
/// them, only one long enough to be a session.
fn secret_values(header: &str) -> impl Iterator<Item = String> + '_ {
    header.split("; ").filter_map(|pair| {
        let (_, value) = pair.split_once('=')?;
        let least = if is_gate_cookie(pair.as_bytes()) {
            4
        } else {
            16
        };
        (value.len() >= least).then(|| value.to_string())
    })
}

impl CookieStore for Pass {
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        let mut own = headers.filter(|h| !is_gate_cookie(h.as_bytes()));
        self.jar.set_cookies(&mut own, url);
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        let jar = self.jar.cookies(url);
        if url.origin().ascii_serialization() != self.origin {
            return jar;
        }
        let mut value = self.header.clone();
        if let Some(own) = jar.as_ref().and_then(|v| v.to_str().ok()) {
            value = format!("{own}; {value}");
        }
        let mut value = HeaderValue::from_str(&value).ok()?;
        value.set_sensitive(true);
        Some(value)
    }
}

/// The sign-in `environment` gives `user` for `url`, if any.
pub(crate) async fn gate_for(
    ctx: &dyn ApiClientCtx,
    environment: Option<&ApiEnvironment>,
    user: &User,
    url: &str,
) -> Option<(Gate, Url)> {
    let gate = Gate::new(ctx.signins()?, SigninConsumer::ApiEnv, &environment?.id);
    let used = gate.used().await.ok()??;
    let url = Url::parse(url).ok()?;
    let its_own = Url::parse(&used.url).ok()?;
    // An environment reaches many hosts; the sign-in is for one.
    let same = its_own.origin() == url.origin();
    (same && used.owner_id == user.id).then_some((gate, url))
}

fn repeats(raw: &[u8], values: &[String]) -> bool {
    values
        .iter()
        .any(|s| raw.windows(s.len()).any(|w| w == s.as_bytes()))
}

/// The trace step of an answer that shows an ended session of the service.
const SESSION_ENDED: &str = "Session ended";

/// Where the last redirect that was followed led (its trace step).
fn final_url(resp: &ApiResponse) -> Option<Url> {
    let step = resp.trace.iter().rfind(|s| s.level == "redirect")?;
    Url::parse(step.detail.trim_start_matches("→ ")).ok()
}

/// [`build_and_send_captured`] through `gate`. The answer never repeats the
/// cookies, also when the service echoes its request.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_signed_in(
    (gate, url): &(Gate, Url),
    scope: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    allow_local: bool,
    capture: BodyCapture,
    secrets: &mut Vec<String>,
) -> Result<(ApiResponse, Vec<u8>), String> {
    if req.verify_ssl == Some(false) {
        return Err(
            "This environment uses a sign-in, which is only sent to a verified server. Turn on TLS verification in the request's Settings."
                .into(),
        );
    }
    // A Cookie row of the request would replace the jar's and the gate's.
    let own = enabled_kv(&req.headers)
        .iter()
        .find(|(name, _)| substitute(name, vars).trim().eq_ignore_ascii_case("cookie"))
        .map(|(_, value)| substitute(value, vars));
    let mut req = req.clone();
    if own.is_some() {
        if let Some(rows) = req.headers.as_array_mut() {
            rows.retain(|row| {
                row.get("key")
                    .and_then(Value::as_str)
                    .is_none_or(|k| !substitute(k, vars).trim().eq_ignore_ascii_case("cookie"))
            });
        }
    }
    // An answer that says the service's own session ended is still the answer to
    // the person's request: it is shown, with the way back in beside it.
    let ended = std::sync::OnceLock::new();
    let who = |(resp, _): &(ApiResponse, Vec<u8>), used: Option<&SigninCookies>| {
        let header = |name: &str| {
            let rows = resp.headers.as_array()?;
            let row = rows.iter().find(|h| {
                h["key"]
                    .as_str()
                    .is_some_and(|k| k.eq_ignore_ascii_case(name))
            })?;
            row["value"].as_str().map(str::to_string)
        };
        let at = final_url(resp).unwrap_or_else(|| url.clone());
        match signin::who_answered(resp.status, url, &at, header, used) {
            Answer::LoggedOut => {
                if let Some(used) = used {
                    let _ = ended.set(used.signed_out_message());
                }
                Answer::Service
            }
            a => a,
        }
    };
    let mut passes: Vec<String> = Vec::new();
    let send = |cookie: Option<String>| {
        let header = cookie.unwrap_or_default();
        passes.extend(secret_values(&header));
        let pass = Arc::new(Pass {
            jar: cookie_jar(scope),
            origin: url.origin().ascii_serialization(),
            header: match &own {
                Some(own) => format!("{own}; {header}"),
                None => header,
            },
        });
        let req = &req;
        async move {
            let direct = Via::proxy(None);
            build_and_send_passing(
                scope,
                req,
                vars,
                direct,
                allow_local,
                true,
                capture,
                Some(pass),
            )
            .await
        }
    };
    let sent = signin::through(Some(gate), url, who, send).await;
    let (mut resp, mut raw) = sent.map_err(|e| match e {
        GateError::SignedOut(m) | GateError::Refused(m) | GateError::Send(m) => m,
        GateError::NoSignin => signin::GATE_WITHOUT_SIGNIN.into(),
    })?;
    if repeats(&raw, &passes) {
        raw.clear();
    }
    secrets.extend(passes);
    if let Some(sentence) = ended.into_inner() {
        resp.trace
            .push(trace_step(SESSION_ENDED, &sentence, None, "error"));
    }
    if let Some(rows) = resp.headers.as_array_mut() {
        rows.retain(|h| {
            let is = |k: &str, start: &str| {
                let text = h[k].as_str().unwrap_or_default().as_bytes();
                text.get(..start.len())
                    .is_some_and(|t| t.eq_ignore_ascii_case(start.as_bytes()))
            };
            !(is("key", "set-cookie") && is("value", "CF_"))
        });
    }
    api_secrets::scrub_string_in_place(&mut resp.body, secrets);
    api_secrets::scrub_json(&mut resp.headers, secrets);
    Ok((resp, raw))
}

#[cfg(test)]
#[path = "signin_tests.rs"]
mod tests;
