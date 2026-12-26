//! Building and sending the outbound request, and describing its failures.

use super::*;

/// Shared HTTP request preparation for long-lived transports, returning the
/// opened [`Route`] alongside the builder: a stream that holds it keeps its
/// SSH tunnel or port-forward past the 10-minute idle TTL. Secrets and
/// environment selection stay workspace-checked exactly as in execute.
///
/// `confirm_allowed` is `false` for a managed agent credential, which can
/// never confirm a new-host secret send (`request.confirm_new_host`) or a
/// change on a production cluster (`request.confirm_target`).
pub async fn prepare_stream_leased(
    ctx: &dyn ApiClientCtx,
    wid: &Id,
    request: &ExecuteApiReq,
    actor: &Id,
    confirm_allowed: bool,
) -> Result<(reqwest::RequestBuilder, Route), String> {
    let repo = ctx.repo_for(actor).await.map_err(|e| e.to_string())?;
    let (mut vars, environment, env_blob) =
        resolve_environment(ctx, &repo, wid, request.environment_id.as_ref())
            .await
            .map_err(|e| e.to_string())?;
    let mut request = request.clone();
    put_saved_login(&repo, wid, &mut request, !confirm_allowed)
        .await
        .map_err(|e| e.to_string())?;
    choose_route(
        &mut request,
        environment.as_ref().and_then(|env| env.k8s_route.as_ref()),
    )
    .map_err(|e| e.to_string())?;
    let request = &request;
    let env_vars = vars.clone();
    if let Some(Value::Object(overrides)) = &request.vars {
        vars.extend(overrides.clone());
    }
    // Same secret ↔ host binding as ad-hoc execute. The stream socket only
    // admits Editor credentials that are not MCP-restricted; a managed agent
    // still can't self-confirm (checked by the caller's token at upgrade).
    let checked = inspect_secret_bindings(
        !confirm_allowed,
        &repo,
        Some(ctx.secrets()),
        wid,
        request,
        &vars,
        &env_vars,
        &env_blob,
        environment
            .as_ref()
            .map(|env| env.secret_keys.as_slice())
            .unwrap_or(&[]),
        None,
    )
    .await
    .map_err(|e| e.to_string())?;
    if let Some(unbound) = &checked.unbound {
        if !request.confirm_new_host || !confirm_allowed {
            return Err(unbound_secret_conflict(unbound, !confirm_allowed).to_string());
        }
    }
    // A host confirmed for a saved login is one of its hosts from now on; a
    // request's own secret stays bound as it was.
    if confirm_allowed {
        let confirmed = checked.unbound.as_ref().map(|_| request.url.as_str());
        let logins: Vec<OwnerBlob> = checked
            .marker_owners
            .iter()
            .filter(|(owner, _)| matches!(owner, SecretOwner::Login(_)))
            .cloned()
            .collect();
        let secrets = ctx.secrets();
        record_person_bindings_with(secrets, request, &vars, &env_vars, confirmed, &logins).await;
    }
    let mut req =
        resolve_exec_auth_with_prefetched(&repo, wid, request, &checked.marker_owners).await?;
    let signed_values = sign_login(&mut req, &vars)?;
    let (route, allow_local) = tokio::join!(
        open_route(ctx, &req, &vars, actor, confirm_allowed),
        workspace_allows_local(ctx, wid),
    );
    let values: Vec<String> = vars
        .values()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .chain(
            req.auth
                .as_object()
                .into_iter()
                .flat_map(|o| o.values())
                .filter_map(Value::as_str)
                .map(str::to_string),
        )
        .chain(signed_values)
        .collect();
    let route = route.map_err(|e| api_secrets::scrub_str(&route_error_text(e), &values))?;
    // No whole-body timeout: a stream's body never "finishes" — the caller
    // bounds only the time to the response head.
    let builder = prepare_request_with(
        &jar_scope(wid, actor),
        &req,
        &vars,
        route.via(),
        allow_local,
        false,
        checked.uses_env_secret,
        None,
    )
    .await
    .map(|p| p.0)
    .map_err(|e| api_secrets::scrub_str(&e, &values))?;
    Ok((builder, route))
}

/// Build the outbound request. `wid` is the cookie-jar scope
/// ([`jar_scope`]: workspace + acting user). `whole_body_timeout`: apply the request's
/// timeout to connect → last body byte (one-shot sends); `false` for streams
/// (SSE / WebSocket), whose callers bound only the wait for the response head.
pub async fn prepare_request(
    wid: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    proxy: Option<&str>,
    allow_local: bool,
    whole_body_timeout: bool,
) -> Result<(reqwest::RequestBuilder, String, usize), String> {
    prepare_request_with(
        wid,
        req,
        vars,
        Via::proxy(proxy),
        allow_local,
        whole_body_timeout,
        false,
        None,
    )
    .await
}

/// [`prepare_request`] for a request the caller knows carries a stored
/// secret (`credentialed`: an environment secret, which may sit in any
/// header or body). Such a request — or one with an API-key header, which
/// reqwest does not strip on a cross-host hop the way it strips
/// `Authorization` — is sent through a client that stops at a redirect to
/// another host instead of carrying the credential there
/// ([`credential_redirect_policy`]). `pass`: the cookies of a sign-in.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_request_with(
    wid: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    via: Via<'_>,
    allow_local: bool,
    whole_body_timeout: bool,
    credentialed: bool,
    pass: Option<Arc<Pass>>,
) -> Result<(reqwest::RequestBuilder, String, usize), String> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
    let credentialed = credentialed || api_key_header_set(&req.auth);

    // --- method ---
    let url = substitute(&req.url, vars);
    // SSRF guard: resolve + classify the target host before connecting.
    // Skipped when (a) the request rides an SSH tunnel — the FAR end resolves
    // and dials, so the local check only false-blocks bastion-only hostnames
    // and RFC1918 targets the tunnel exists to reach; or (b) the workspace has
    // explicitly opted in to local/private targets (dev servers on localhost
    // are the #1 thing an API client is pointed at) — then the allow-local
    // rules still refuse cloud metadata and the daemon's own listener. A
    // tunnelled request still never reaches the BASTION's cloud metadata.
    // A cluster route is the same case: its one way out is the leased address.
    match otto_netguard::Guard::for_fetch(!via.is_direct(), allow_local) {
        // Refused: say whether allowing private addresses would reach it.
        otto_netguard::Guard::Strict => {
            if let Err(e) = otto_netguard::check_url(&url).await {
                return Err(match otto_netguard::precheck_url_allow_local(&url) {
                    Ok(()) => classify_send_failure(std::slice::from_ref(&e)).unwrap_or(e),
                    Err(always) => always,
                });
            }
        }
        // No DNS while preparing: the allow-local client's resolver vets the
        // addresses it dials; literals and the daemon's port are checked here.
        otto_netguard::Guard::AllowLocal => otto_netguard::precheck_url_allow_local(&url)?,
        otto_netguard::Guard::Tunnelled => otto_netguard::precheck_url_tunnelled(&url)?,
    }
    let method = reqwest::Method::from_bytes(req.method.to_uppercase().as_bytes())
        .map_err(|_| format!("invalid HTTP method '{}'", req.method))?;

    // --- query params (enabled only) ---
    let mut query: Vec<(String, String)> = Vec::new();
    for (k, v) in enabled_kv(&req.query) {
        query.push((substitute(&k, vars), substitute(&v, vars)));
    }

    // --- headers (enabled only) ---
    let mut headers = HeaderMap::new();
    for (k, v) in enabled_kv(&req.headers) {
        let name = substitute(&k, vars);
        let value = substitute(&v, vars);
        if name.trim().is_empty() {
            continue;
        }
        let hn = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("invalid header name '{name}'"))?;
        let hv = HeaderValue::from_str(&value)
            .map_err(|_| format!("invalid header value for '{name}'"))?;
        // `append`, not `insert`: two enabled rows with the same name (two
        // `Accept`s, repeated `X-Forwarded-For`) are both sent, as written.
        headers.append(hn, hv);
    }

    // --- auth ---
    apply_auth(&req.auth, vars, &mut headers, &mut query)?;

    // Per-request settings: a custom client when any non-default is set or the
    // request is tunnelled, otherwise the workspace's shared pooled client.
    let client = match build_settings_client_for(wid, req, via, allow_local, credentialed, pass)? {
        Some(custom) => custom,
        None => http_client(wid, allow_local)?,
    };
    let mut builder = client.request(method, &url);
    if whole_body_timeout {
        builder = builder.timeout(effective_timeout(req.timeout_ms));
    }

    // --- body per body_mode ---
    match req.body_mode.as_str() {
        "none" | "" => {}
        "json" => {
            let body = substitute(&req.body, vars);
            if !headers.contains_key(CONTENT_TYPE) {
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            }
            builder = builder.body(body);
        }
        "graphql" => {
            let body = substitute(&req.body, vars);
            if !headers.contains_key(CONTENT_TYPE) {
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            }
            builder = builder.body(body);
        }
        "form" => {
            // The editor/importer stores percent-encoded pairs. Resolve each
            // decoded component before reqwest encodes it exactly once.
            let fields: Vec<(String, String)> = req
                .body
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|pair| {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (
                        substitute(&percent_decode(key), vars),
                        substitute(&percent_decode(value), vars),
                    )
                })
                .collect();
            if !headers.contains_key(CONTENT_TYPE) {
                headers.insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                );
            }
            builder = builder.form(&fields);
        }
        // multipart/form-data: the body is either a JSON array of fields
        // (`[{key,type,value,filename}]`, where a `file` field's value is the
        // base64 of the file's bytes) or the legacy `k=v&...` text encoding.
        // reqwest sets the `Content-Type: multipart/form-data; boundary=…`
        // itself, so any explicit Content-Type must be dropped.
        "multipart" => {
            headers.remove(CONTENT_TYPE);
            builder = builder.multipart(build_multipart(&req.body, vars)?);
        }
        // raw or any other mode → send as text verbatim.
        _ => {
            let body = substitute(&req.body, vars);
            builder = builder.body(body);
        }
    }

    if !query.is_empty() {
        builder = builder.query(&query);
    }
    let header_count = headers.len();
    builder = builder.headers(headers);

    Ok((builder, url, header_count))
}

/// How much of the HTTP response body to retain while streaming chunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyCapture {
    /// Retain up to `MAX_INLINE` (25 MiB) raw bytes for interactive preview / download parking.
    Full,
    /// Retain only the UTF-8 display prefix (512 KiB) and return an empty raw byte vector;
    /// drains small remainders without storing them so keep-alive connections can be reused,
    /// and drops oversized streams early instead of buffering 25 MiB that will be discarded.
    PreviewOnly,
    /// Retain the display prefix and read to EOF for a duration assertion.
    PreviewComplete,
    /// Discard the response body (status/header/timing-only automation steps):
    /// never allocates a body buffer, drains up to a small bounded remainder for
    /// keep-alive reuse, and drops larger responses immediately.
    DrainOnly,
    /// Read to EOF without retaining the body for a duration assertion.
    DrainComplete,
}

/// Build the outbound request and send it, returning an `ApiResponse` plus
/// the raw body bytes, or an error message string (never panics).
pub async fn build_and_send(
    wid: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    proxy: Option<&str>,
    allow_local: bool,
) -> Result<(ApiResponse, Vec<u8>), String> {
    build_and_send_with(wid, req, vars, proxy, allow_local, false).await
}

/// [`build_and_send`] for a request the caller knows carries a stored secret
/// (see [`prepare_request_with`]): a redirect to another host comes back as
/// the 3xx response itself, with a trace note saying why it stopped.
pub async fn build_and_send_with(
    wid: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    proxy: Option<&str>,
    allow_local: bool,
    credentialed: bool,
) -> Result<(ApiResponse, Vec<u8>), String> {
    build_and_send_captured(
        wid,
        req,
        vars,
        Via::proxy(proxy),
        allow_local,
        credentialed,
        BodyCapture::Full,
    )
    .await
}

/// [`build_and_send_with`] with an explicit [`BodyCapture`] mode so preview-only
/// callers (e.g. agent ad-hoc execution) cap body retention early instead of
/// buffering up to 25 MiB of raw bytes only to discard them.
pub async fn build_and_send_captured(
    wid: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    via: Via<'_>,
    allow_local: bool,
    credentialed: bool,
    capture: BodyCapture,
) -> Result<(ApiResponse, Vec<u8>), String> {
    build_and_send_passing(
        wid,
        req,
        vars,
        via,
        allow_local,
        credentialed,
        capture,
        None,
    )
    .await
}

/// [`build_and_send_captured`] with the cookies of a sign-in ([`send_signed_in`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_and_send_passing(
    wid: &Id,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    via: Via<'_>,
    allow_local: bool,
    credentialed: bool,
    capture: BodyCapture,
    pass: Option<Arc<Pass>>,
) -> Result<(ApiResponse, Vec<u8>), String> {
    let credentialed = credentialed || api_key_header_set(&req.auth);
    let guarded = otto_netguard::Guard::for_fetch(!via.is_direct(), allow_local);
    let (builder, url, header_count) =
        prepare_request_with(wid, req, vars, via, allow_local, true, credentialed, pass).await?;
    // Trace: resolved request + per-phase timing for the response "Trace" tab.
    let method_str = req.method.to_uppercase();
    let body_desc = match req.body_mode.as_str() {
        "none" | "" => String::new(),
        m => format!(", {m} body"),
    };
    let mut trace: Vec<otto_core::api::TraceStep> = vec![
        trace_step("Request", &format!("{method_str} {url}"), None, "info"),
        trace_step(
            "Sent request",
            &format!("{header_count} header(s){body_desc}"),
            None,
            "info",
        ),
    ];
    trace.extend(via.trace());

    let timeout = effective_timeout(req.timeout_ms);
    let started = Instant::now();
    let resp = match builder.send().await {
        Ok(resp) => resp,
        Err(e) => return Err(via.explain(describe_reqwest_error(&e, timeout)).await),
    };
    let ttfb_ms = started.elapsed().as_millis() as i64;
    let final_url = resp.url().to_string();
    trace.push(trace_step(
        "Waiting (TTFB)",
        "time to first response byte (includes connect + TLS)",
        Some(ttfb_ms),
        "timing",
    ));
    if final_url != url {
        trace.push(trace_step(
            "Redirected",
            &format!("→ {final_url}"),
            None,
            "redirect",
        ));
    }
    let status = resp.status();
    let status_code = status.as_u16();
    let status_text = status.canonical_reason().unwrap_or("").to_string();
    if req.follow_redirects != Some(false) {
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok());
        let note = match via.cluster() {
            Some(route) => cluster_redirect_note(status, resp.url(), location, route),
            None => unfollowed_redirect_note(status, resp.url(), location, credentialed, guarded),
        };
        if let Some(note) = note {
            trace.push(trace_step("Redirect not followed", &note, None, "error"));
        }
    }

    // Response headers as [{key,value}].
    let resp_headers: Vec<Value> = resp
        .headers()
        .iter()
        .map(|(k, v)| {
            json!({
                "key": k.as_str(),
                // Lossy, not `to_str()`: a non-ASCII value (a UTF-8 filename
                // in Content-Disposition) must not show up blank.
                "value": header_value_text(v),
            })
        })
        .collect();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    // Body: the UTF-8 (lossy) text capped for display goes in the response;
    // the raw bytes go back to the caller, which decides whether the UI gets
    // them (`attach_body`) — never base64 by default. Beyond MAX_INLINE we
    // keep neither. In `PreviewOnly` mode we only buffer the display prefix
    // and drain small remainders without storing them so keep-alive pools stay
    // warm while huge bodies are cut off early.
    const MAX_INLINE: usize = 25 * 1024 * 1024; // 25 MB raw
    const MAX_TEXT_DISPLAY: usize = 512 * 1024; // 512 KB rendered as text
    const PREVIEW_BUF_MAX: usize = MAX_TEXT_DISPLAY + 4;
    const PREVIEW_DRAIN_MAX: u64 = 1024 * 1024; // drain up to 1 MiB for keep-alive reuse
    const DRAIN_ONLY_MAX: u64 = 64 * 1024; // bounded drain for body-free steps
    let dl_start = Instant::now();
    let mut response = resp;
    let declared_len = response.content_length();
    let drain_only = matches!(capture, BodyCapture::DrainOnly | BodyCapture::DrainComplete);
    let preview_only = matches!(
        capture,
        BodyCapture::PreviewOnly | BodyCapture::PreviewComplete
    );
    let drain_complete = matches!(
        capture,
        BodyCapture::DrainComplete | BodyCapture::PreviewComplete
    );
    let (mut bytes, size_bytes, skipped_too_large, preview_truncated, downloaded_bytes) =
        if drain_only {
            let mut total_read: u64 = 0;
            let mut stopped_early = false;
            if !drain_complete && declared_len.is_some_and(|cl| cl > DRAIN_ONLY_MAX) {
                stopped_early = true;
                drop(response);
            } else {
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|e| describe_reqwest_error(&e, timeout))?
                {
                    total_read = total_read.saturating_add(chunk.len() as u64);
                    if !drain_complete && total_read > DRAIN_ONLY_MAX {
                        stopped_early = true;
                        drop(response);
                        break;
                    }
                }
            }
            let reported_size = declared_len.unwrap_or(total_read).min(i64::MAX as u64) as i64;
            let more_bytes =
                stopped_early || total_read > 0 || declared_len.is_some_and(|cl| cl > 0);
            (
                Vec::new(),
                reported_size,
                false,
                more_bytes,
                total_read.min(usize::MAX as u64) as usize,
            )
        } else if let Some(cl) = declared_len.filter(|&cl| !preview_only && cl > MAX_INLINE as u64)
        {
            // Skip downloading bodies whose Content-Length already exceeds MAX_INLINE.
            drop(response);
            (Vec::new(), cl.min(i64::MAX as u64) as i64, true, false, 0)
        } else if preview_only {
            let cap = declared_len
                .map(|cl| (cl as usize).min(PREVIEW_BUF_MAX))
                .unwrap_or(0);
            let mut buf = Vec::with_capacity(cap);
            let mut total_read: u64 = 0;
            let mut stopped_early = false;
            let drain_for_reuse = declared_len.is_none_or(|cl| cl <= PREVIEW_DRAIN_MAX);
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| describe_reqwest_error(&e, timeout))?
            {
                total_read = total_read.saturating_add(chunk.len() as u64);
                if buf.len() < PREVIEW_BUF_MAX {
                    let take = (PREVIEW_BUF_MAX - buf.len()).min(chunk.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
                if !drain_complete
                    && buf.len() >= PREVIEW_BUF_MAX
                    && (!drain_for_reuse || total_read > PREVIEW_DRAIN_MAX)
                {
                    stopped_early = true;
                    drop(response);
                    break;
                }
            }
            let reported_size = declared_len.unwrap_or(total_read).min(i64::MAX as u64) as i64;
            let more_bytes = stopped_early
                || total_read > buf.len() as u64
                || declared_len.is_some_and(|cl| cl > buf.len() as u64);
            (
                buf,
                reported_size,
                false,
                more_bytes,
                total_read.min(usize::MAX as u64) as usize,
            )
        } else {
            let cap = declared_len
                .map(|cl| (cl as usize).min(MAX_INLINE))
                .unwrap_or(0);
            let mut buf = Vec::with_capacity(cap);
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| describe_reqwest_error(&e, timeout))?
            {
                let remaining = (MAX_INLINE + 1).saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                if buf.len() > MAX_INLINE {
                    break;
                }
            }
            let len = buf.len();
            (buf, len as i64, false, false, len)
        };
    let download_ms = dl_start.elapsed().as_millis() as i64;
    let duration_ms = started.elapsed().as_millis() as i64;
    trace.push(trace_step(
        "Downloaded",
        &if skipped_too_large {
            if downloaded_bytes == 0 {
                format!("skipped (> {})", human_bytes(MAX_INLINE))
            } else {
                format!(
                    "stopped at {} (unknown length > preview cap)",
                    human_bytes(downloaded_bytes)
                )
            }
        } else {
            human_bytes(downloaded_bytes)
        },
        Some(download_ms),
        "timing",
    ));
    trace.push(trace_step(
        "Completed",
        &format!("{status_code} {status_text}"),
        Some(duration_ms),
        if status.is_success() {
            "success"
        } else {
            "error"
        },
    ));

    let (body, truncated, too_large) = if drain_only {
        bytes = Vec::new();
        (String::new(), preview_truncated, false)
    } else if skipped_too_large || bytes.len() > MAX_INLINE {
        bytes = Vec::new();
        (String::new(), false, true)
    } else {
        // Decode only the displayed prefix (+ one char's worth of slack) —
        // not the whole body — then cut on a char boundary.
        let prefix = &bytes[..bytes.len().min(PREVIEW_BUF_MAX)];
        let text = body_text(prefix, content_type.as_deref());
        let out =
            if preview_truncated || bytes.len() > prefix.len() || text.len() > MAX_TEXT_DISPLAY {
                let mut end = MAX_TEXT_DISPLAY.min(text.len());
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                (text[..end].to_string(), true, false)
            } else {
                (text.into_owned(), false, false)
            };
        if preview_only {
            bytes = Vec::new();
        }
        out
    };

    Ok((
        ApiResponse {
            status: status_code,
            status_text,
            headers: Value::Array(resp_headers),
            body,
            body_base64: String::new(),
            body_id: None,
            truncated,
            too_large,
            duration_ms,
            size_bytes,
            content_type,
            trace,
        },
        bytes,
    ))
}

/// Parks a body in the response cache and returns its `body_id`.
pub type BodyParker<'a> = &'a dyn Fn(Option<String>, Vec<u8>) -> Id;

/// Largest `image/*` body inlined as base64 for the viewer's preview.
pub(crate) const INLINE_PREVIEW_MAX: usize = 5 * 1024 * 1024;

/// Give the UI what it needs to preview / save the body without shipping the
/// whole thing as base64: an image (≤ 5 MiB) is inlined for the preview; an
/// exact UTF-8 `body` already is the payload; anything else (truncated text,
/// binary) is parked in the bounded response cache behind `body_id` — only
/// when `park` is given (the interactive UI route:
/// [`ApiClientCtx::park_body`] for the caller's workspace + user).
/// A response body as text in its Content-Type charset (UTF-8, lossy, when
/// none is named or the label is unknown). reqwest has already undone any
/// gzip / br / deflate Content-Encoding.
fn body_text<'a>(bytes: &'a [u8], content_type: Option<&str>) -> std::borrow::Cow<'a, str> {
    let charset = content_type.and_then(|ct| {
        ct.split(';').skip(1).find_map(|param| {
            let (key, value) = param.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| value.trim().trim_matches('"'))
        })
    });
    match charset.and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes())) {
        Some(encoding) if encoding != encoding_rs::UTF_8 => {
            encoding.decode_without_bom_handling(bytes).0
        }
        _ => String::from_utf8_lossy(bytes),
    }
}

pub fn attach_body(resp: &mut ApiResponse, raw: Vec<u8>, park: Option<BodyParker<'_>>) {
    if resp.too_large || raw.is_empty() {
        return;
    }
    let image = resp.content_type.as_deref().is_some_and(|c| {
        c.trim_start()
            .as_bytes()
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"image/"))
    });
    if image && raw.len() <= INLINE_PREVIEW_MAX {
        use base64::engine::general_purpose::STANDARD as B64;
        use base64::Engine;
        resp.body_base64 = B64.encode(&raw);
        return;
    }
    let Some(park) = park else {
        return;
    };
    // `resp.body` is already valid UTF-8, so byte equality proves `raw` is
    // exact UTF-8 matching `resp.body` without a redundant 512 KB UTF-8 scan.
    if !resp.truncated && raw.as_slice() == resp.body.as_bytes() {
        return;
    }
    resp.body_id = Some(park(resp.content_type.clone(), raw));
}

pub(crate) fn trace_step(
    label: &str,
    detail: &str,
    ms: Option<i64>,
    level: &str,
) -> otto_core::api::TraceStep {
    otto_core::api::TraceStep {
        label: label.to_string(),
        detail: detail.to_string(),
        ms,
        level: level.to_string(),
    }
}

pub(crate) fn human_bytes(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

/// The per-request timeout actually applied: the request's `timeout_ms`
/// (0 = unset, never an instant failure), else [`EXECUTE_TIMEOUT`].
pub fn effective_timeout(timeout_ms: Option<u64>) -> Duration {
    timeout_ms
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(EXECUTE_TIMEOUT)
}

/// A response header value as display text (UTF-8, lossy).
pub(crate) fn header_value_text(value: &reqwest::header::HeaderValue) -> String {
    String::from_utf8_lossy(value.as_bytes()).into_owned()
}

/// "1.5s" / "60s" / "250ms" — a timeout as the user set it.
pub(crate) fn human_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// Human-friendly message for a reqwest error (timeout / DNS / connect / …).
/// `timeout` is the limit that was applied to this request, so a timeout
/// reports the user's own setting rather than the default. reqwest's own
/// text is only "error sending request for url (…)": the cause lives in the
/// `source()` chain, which is walked and named ([`classify_send_failure`]).
pub fn describe_reqwest_error(e: &reqwest::Error, timeout: Duration) -> String {
    if e.is_timeout() {
        return format!("request timed out after {}", human_duration(timeout));
    }
    let chain = source_chain(e);
    if let Some(cause) = classify_send_failure(&chain) {
        return cause;
    }
    let detail = match chain.last() {
        Some(root) => format!("{e} ({root})"),
        None => e.to_string(),
    };
    if e.is_connect() {
        format!("connection failed: {detail}")
    } else if e.is_request() {
        format!("could not build request: {detail}")
    } else if e.is_body() || e.is_decode() {
        format!("failed reading response: {detail}")
    } else {
        format!("request failed: {detail}")
    }
}

/// The messages of `e`'s `source()` chain below `e` itself, outermost first,
/// without repeats (layers often echo their inner error's text).
pub(crate) fn source_chain(e: &dyn std::error::Error) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut next = e.source();
    while let Some(err) = next {
        let text = err.to_string();
        if !text.is_empty() && out.last() != Some(&text) {
            out.push(text);
        }
        next = err.source();
    }
    out
}

/// Name a send failure from its cause chain ([`source_chain`]): blocked by
/// the private-address guard (the text keeps "SSRF guard", which the UI's
/// "Allow private addresses…" helper keys on), DNS failure, connection
/// refused / reset, a connect timeout, or a TLS certificate problem with its
/// reason. `None` when nothing in the chain is recognised.
pub(crate) fn classify_send_failure(chain: &[String]) -> Option<String> {
    #[inline]
    fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
        let nb = needle.as_bytes();
        let hb = haystack.as_bytes();
        if nb.is_empty() {
            return true;
        }
        hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
    }
    fn first_with<'a>(chain: &'a [String], needles: &[&str]) -> Option<&'a String> {
        chain
            .iter()
            .find(|text| needles.iter().any(|needle| contains_ascii_ci(text, needle)))
    }
    let find = |needles: &[&str]| first_with(chain, needles);
    // Metadata / the daemon's own port: allowing private addresses won't help.
    if let Some(guard) = find(&["always blocked"]) {
        return Some(format!("blocked by the private-address guard: {guard}"));
    }
    if let Some(guard) = find(&["ssrf guard", "blocked address"]) {
        return Some(format!(
            "blocked by the private-address guard: {guard} — to reach it, a workspace admin turns on \"Allow private addresses\" (any request's Settings tab, under Workspace)"
        ));
    }
    if let Some(cert) = find(&["certificate", "unknownissuer", "notvalidforname"]) {
        let reason = if contains_ascii_ci(cert, "unknownissuer")
            || contains_ascii_ci(cert, "unknown issuer")
        {
            "it is signed by an unknown authority (self-signed or a private CA)"
        } else if contains_ascii_ci(cert, "expired") {
            "it has expired"
        } else if contains_ascii_ci(cert, "notvalidforname")
            || contains_ascii_ci(cert, "not valid for name")
        {
            "it is not valid for this host name"
        } else if contains_ascii_ci(cert, "notyetvalid") || contains_ascii_ci(cert, "not yet valid")
        {
            "it is not valid yet"
        } else if contains_ascii_ci(cert, "revoked") {
            "it has been revoked"
        } else {
            "it was rejected"
        };
        return Some(format!(
            "TLS certificate problem: {reason} ({cert}). Turn off TLS verification in the request's Settings only if you trust this server"
        ));
    }
    if let Some(dns) = find(&[
        "dns",
        "failed to lookup address",
        "nodename nor servname",
        "name or service not known",
        "did not resolve",
        "no such host",
    ]) {
        return Some(format!("DNS lookup failed: {dns}"));
    }
    if let Some(refused) = find(&["connection refused"]) {
        return Some(format!(
            "connection refused: nothing is accepting connections at that address and port ({refused})"
        ));
    }
    if let Some(reset) = find(&["connection reset", "broken pipe"]) {
        return Some(format!("connection reset by the server ({reset})"));
    }
    if let Some(slow) = find(&["timed out", "timeout"]) {
        return Some(format!("connection timed out ({slow})"));
    }
    None
}

/// An `api_key` auth sent as a header with a value: a credential reqwest does
/// not strip on a cross-host redirect (it strips only `Authorization`,
/// cookies and proxy auth).
pub(crate) fn api_key_header_set(auth: &Value) -> bool {
    auth.get("type").and_then(Value::as_str) == Some("api_key")
        && auth.get("in").and_then(Value::as_str) != Some("query")
        && auth
            .get("key")
            .and_then(Value::as_str)
            .is_some_and(|key| !key.is_empty())
        && match auth.get("value") {
            Some(Value::String(value)) => !value.is_empty(),
            Some(value) => api_secrets::marker_ref(value).is_some(),
            None => false,
        }
}

/// Why a redirect came back unfollowed, for the response trace: a
/// credential-carrying request stops at a hop to another host
/// ([`credential_redirect_policy`]), and the SSRF guard stops at a hop its
/// mode refuses (a private address literal; in allow-local mode a metadata
/// address or the daemon's port). `None` for anything else (not a redirect,
/// no `Location`, following was simply turned off).
pub(crate) fn unfollowed_redirect_note(
    status: reqwest::StatusCode,
    current: &reqwest::Url,
    location: Option<&str>,
    credentialed: bool,
    guarded: otto_netguard::Guard,
) -> Option<String> {
    if !status.is_redirection() {
        return None;
    }
    let next = current.join(location?).ok()?;
    let host = next.host_str().unwrap_or("?");
    if credentialed && !same_site_hop(current, &next) {
        return Some(format!(
            "redirect to another host ({host}) not followed because this request carries credentials"
        ));
    }
    if !guarded.hop_allowed(&next) {
        return Some(format!(
            "redirect to {host} not followed: blocked address (SSRF guard)"
        ));
    }
    None
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn preview_only_caps_body_and_drops_raw_bytes_early() {
        // Serve a 2 MiB body (> 512 KiB preview, > 1 MiB drain limit, < 25 MiB MAX_INLINE).
        const TOTAL: usize = 2 * 1024 * 1024;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {TOTAL}\r\nConnection: close\r\n\r\n"
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let chunk = vec![b'a'; 64 * 1024];
            let mut sent = 0;
            while sent < TOTAL {
                if sock.write_all(&chunk).await.is_err() {
                    break;
                }
                sent += chunk.len();
            }
        });
        let exec = ExecuteApiReq {
            method: "GET".into(),
            url: format!("http://{addr}/big"),
            headers: Value::Array(vec![]),
            query: Value::Array(vec![]),
            body_mode: "none".into(),
            body: String::new(),
            auth: json!({"type": "none"}),
            environment_id: None,
            timeout_ms: Some(5_000),
            follow_redirects: Some(true),
            verify_ssl: Some(true),
            vars: None,
            ssh_connection_id: None,
            k8s_route: None,
            confirm_new_host: false,
            debug_session_id: None,
            send_direct: false,
            confirm_target: None,
            saved_auth: None,
        };
        let (resp, raw) = build_and_send_captured(
            &"preview-test".into(),
            &exec,
            &serde_json::Map::new(),
            Via::default(),
            true,
            false,
            BodyCapture::PreviewOnly,
        )
        .await
        .unwrap();
        server.abort();
        assert_eq!(resp.status, 200);
        assert!(
            raw.is_empty(),
            "preview-only mode must not retain raw bytes"
        );
        assert!(resp.truncated, "body > 512 KiB must be marked truncated");
        assert!(!resp.too_large);
        assert_eq!(resp.body.len(), 512 * 1024);
        assert_eq!(resp.size_bytes, TOTAL as i64);
    }

    #[tokio::test]
    async fn preview_only_retains_prefix_of_chunked_response_exceeding_cap() {
        // Serve a chunked (unknown-length) body > 1 MiB PREVIEW_DRAIN_MAX.
        const TOTAL: usize = 2 * 1024 * 1024;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;
            let payload = vec![b'z'; 64 * 1024];
            let chunk_hdr = format!("{:x}\r\n", payload.len());
            let mut sent = 0;
            while sent < TOTAL {
                if sock.write_all(chunk_hdr.as_bytes()).await.is_err()
                    || sock.write_all(&payload).await.is_err()
                    || sock.write_all(b"\r\n").await.is_err()
                {
                    break;
                }
                sent += payload.len();
            }
            let _ = sock.write_all(b"0\r\n\r\n").await;
        });
        let exec = ExecuteApiReq {
            method: "GET".into(),
            url: format!("http://{addr}/chunked-big"),
            headers: Value::Array(vec![]),
            query: Value::Array(vec![]),
            body_mode: "none".into(),
            body: String::new(),
            auth: json!({"type": "none"}),
            environment_id: None,
            timeout_ms: Some(5_000),
            follow_redirects: Some(true),
            verify_ssl: Some(true),
            vars: None,
            ssh_connection_id: None,
            k8s_route: None,
            confirm_new_host: false,
            debug_session_id: None,
            send_direct: false,
            confirm_target: None,
            saved_auth: None,
        };
        let (resp, raw) = build_and_send_captured(
            &"preview-chunked-test".into(),
            &exec,
            &serde_json::Map::new(),
            Via::default(),
            true,
            false,
            BodyCapture::PreviewOnly,
        )
        .await
        .unwrap();
        server.abort();
        assert_eq!(resp.status, 200);
        assert!(raw.is_empty());
        assert!(!resp.too_large);
        assert!(resp.truncated);
        assert_eq!(resp.body, "z".repeat(512 * 1024));
    }
}
