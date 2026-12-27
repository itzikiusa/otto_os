//! Rust web framework, SSR frontend, template engine, and outbound HTTP/RPC client sinks.
//!
//! Safe exemptions:
//! - `Json(...)`, `axum::Json`, `HttpResponse::Ok().json(...)`, `warp::reply::json(...)`
//! - `HttpResponse::Ok().content_type(ContentType::json()).body(...)` and plain-text bodies
//! - Askama / Rinja / Maud / Sailfish / Tera `.render()` auto-escaped rendering
//! - Key-value / database clients (`redis_client.get`, `db_client.delete`, `map.get`) are never SSRF

use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

use super::{code, path, redirect, root_ident, split_callee, ssrf, tail_segment, xss};

/// Dispatches Rust web, template, and outbound HTTP/RPC client sinks.
pub(super) fn match_rust_web_layer_sink(
    f: &str,
    mname: &str,
    args_txt: &[&str],
) -> Option<FrameworkSinkHit> {
    match_rust_web_sink(f, mname, args_txt)
        .or_else(|| match_rust_template_sink(f, mname, args_txt))
        .or_else(|| match_rust_client_sink(f, mname, args_txt))
}

/// Axum, Actix-web / Ntex, Rocket, Warp, Poem, Salvo, Tide, Rouille, Gotham, Viz, Pavex,
/// Trillium, Thruster, Iron, Nickel, Maud, Yew, Leptos, Dioxus, Sycamore, Horrorshow, Sailfish.
fn match_rust_web_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let root = root_ident(f);
    let html_msg = "Tainted data rendered as raw HTML response.";
    let raw_html = matches!(
        mname,
        "Html"
            | "RawHtml"
            | "PreEscaped"
            | "from_html_unchecked"
            | "inner_html"
            | "dangerous_inner_html"
            | "dangerously_set_inner_html"
    ) || matches!(f, "horrorshow::Raw" | "sailfish::runtime::Raw")
        || (tail == "Html" && matches!(mname, "from" | "new"))
        || (tail == "reply" && mname == "html")
        || (matches!(tail, "Response" | "ResponseExt") && mname == "html");
    if raw_html {
        return Some(xss(Index(0), html_msg));
    }
    // Actix / Ntex `HttpResponse::Ok().body(x)`: unless JSON / plain text is declared, the body
    // is served without a safe content type.
    if mname == "body" && (f.starts_with("HttpResponse::") || f.contains("HttpResponseBuilder")) {
        let lower = f.to_ascii_lowercase();
        if contains_any(
            &lower,
            &["json", "text/plain", "plaintext", "octet", "image/"],
        ) {
            return None;
        }
        return Some(xss(Index(0), html_msg));
    }
    // Trillium `conn.with_header(..., "text/html").with_body(x)` and Thruster HTML body.
    if (mname == "with_body" && root == "conn" && f.to_ascii_lowercase().contains("text/html"))
        || (mname == "body"
            && matches!(root, "context" | "thruster_ctx")
            && f.to_ascii_lowercase().contains("text/html"))
    {
        return Some(xss(Index(0), html_msg));
    }
    // Gotham `create_response(&state, StatusCode::OK, mime::TEXT_HTML, body)`.
    if mname == "create_response" && args_txt.get(2).is_some_and(|m| m.contains("HTML")) {
        return Some(xss(Index(3), html_msg));
    }
    // Nickel `res.send_file(path)` / `res.redirect(url)`.
    if root == "res" && mname == "send_file" {
        return Some(path(Index(0), "Tainted path reaches Nickel res.send_file."));
    }
    let redir_msg = "Tainted URL reaches HTTP redirect.";
    if matches!(
        f,
        "iron::modifiers::Redirect" | "iron::modifiers::RedirectRaw"
    ) || (root == "res" && mname == "redirect")
    {
        return Some(redirect(Index(0), redir_msg));
    }
    let redirect_ctor = (tail == "Redirect"
        && matches!(
            mname,
            "to" | "permanent"
                | "temporary"
                | "see_other"
                | "found"
                | "other"
                | "moved_permanent"
                | "new"
        ))
        || (f == "warp::redirect")
        || (tail == "redirect"
            && matches!(mname, "found" | "see_other" | "temporary" | "permanent"))
        || (tail == "Response"
            && (mname.starts_with("redirect_30")
                || matches!(
                    mname,
                    "redirect" | "see_other" | "temporary_redirect" | "permanent_redirect"
                )));
    // Use `All` so 2-arg Actix `web::Redirect::new(from, to)` checks `to` (arg 1) and never
    // refutes on a constant `from` path at arg 0.
    if redirect_ctor {
        return Some(redirect(All, redir_msg));
    }
    // Actix `.append_header((header::LOCATION, url))` / `.insert_header(("Location", url))`
    // / `.header("Location", url)`.
    if matches!(mname, "append_header" | "insert_header" | "header")
        && args_txt
            .first()
            .is_some_and(|a| a.to_ascii_lowercase().contains("location"))
    {
        return Some(redirect(All, redir_msg));
    }
    None
}

/// Tera / Handlebars / MiniJinja / Liquid / Ramhorns / TinyTemplate template injection &
/// autoescape disabling. Askama / Rinja / Sailfish `.render()` auto-escape and return `None`.
fn match_rust_template_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    let lower_recv = recv.to_ascii_lowercase();
    let ssti = "Tainted template source compiled by a Rust template engine.";
    if tail == "Tera" && mname == "one_off" {
        if args_txt.get(2).is_some_and(|a| a.trim() == "false") {
            return Some(xss(All, "Tera::one_off renders with autoescape disabled."));
        }
        return Some(code(Index(0), ssti));
    }
    let disables_escape = (mname == "register_escape_fn"
        && args_txt.first().is_some_and(|a| a.contains("no_escape")))
        || (mname == "set_auto_escape_callback"
            && args_txt
                .first()
                .is_some_and(|a| a.contains("AutoEscape::None")))
        || (mname == "autoescape_on"
            && args_txt
                .first()
                .is_some_and(|a| a.replace(' ', "") == "vec![]"))
        || (mname == "set_default_formatter"
            && args_txt
                .first()
                .is_some_and(|a| a.contains("format_unescaped")));
    if disables_escape {
        return Some(xss(Unconditional, "Template HTML auto-escaping disabled."));
    }
    if f == "ramhorns::Template::new" {
        return Some(code(Index(0), ssti));
    }
    // liquid `liquid::ParserBuilder::with_stdlib().build().parse(src)` / `liquid_parser.parse`.
    if (f.contains("liquid::") || lower_recv.contains("liquid")) && mname == "parse" {
        return Some(code(Index(0), ssti));
    }
    if (f.contains("liquid::") || lower_recv.contains("liquid")) && mname == "parse_file" {
        return Some(path(
            Index(0),
            "Tainted path reaches liquid parser.parse_file.",
        ));
    }
    let h = match mname {
        "render_str" | "render_template" | "template_from_str" => code(Index(0), ssti),
        "add_raw_template" | "register_template_string" | "add_template" | "render_named_str" => {
            code(Index(1), ssti)
        }
        _ => return None,
    };
    Some(h)
}

/// True when the raw Rust URL expression starts with a fixed `http://host/` or `https://host/`
/// prefix (or `format!("https://host/...", ...)`), so dynamic path/query segments on a
/// compile-time-constant host cannot redirect the target host (not SSRF).
fn is_fixed_host_rust_url(raw: Option<&&str>) -> bool {
    let Some(r) = raw else {
        return false;
    };
    let mut t = r.trim().trim_start_matches('&').trim_start();
    if let Some(inner) = t.strip_prefix("format!(") {
        t = inner.trim_start();
    }
    let Some(after_quote) = t.strip_prefix('"') else {
        return false;
    };
    let rest = after_quote
        .strip_prefix("https://")
        .or_else(|| after_quote.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty() && !host.contains(['{', '}', '"', '+', '@', ' ', '\t'])
}

/// Outbound HTTP & RPC clients (CWE-918): Reqwest, Ureq, Surf, isahc, attohttpc, Hyper /
/// hyper-util, awc, cyper, nyquest, curl, hreq, minreq, volo_http, tonic Channel/Endpoint.
fn match_rust_client_sink(f: &str, mname: &str, args_txt: &[&str]) -> Option<FrameworkSinkHit> {
    let hit = match_rust_client_sink_raw(f, mname)?;
    if let SinkArgScope::Index(i) = hit.scope {
        if is_fixed_host_rust_url(args_txt.get(i)) {
            return None;
        }
    }
    Some(hit)
}

fn match_rust_client_sink_raw(f: &str, mname: &str) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    const VERBS: &[&str] = &[
        "get",
        "post",
        "put",
        "patch",
        "delete",
        "head",
        "get_async",
        "post_async",
        "put_async",
        "delete_async",
        "head_async",
    ];
    let (recv, _) = split_callee(f);
    let tail = tail_segment(recv);
    // Tonic `Channel::from_shared(uri)` / `Endpoint::from_shared(uri)`.
    if matches!(tail, "Channel" | "Endpoint") && mname == "from_shared" {
        return Some(ssrf(Index(0)));
    }
    // curl `easy.url(url)` / `curl_easy.url(url)`.
    let lower_recv = recv.to_ascii_lowercase();
    if mname == "url" && contains_any(&lower_recv, &["easy", "curl"]) {
        return Some(ssrf(Index(0)));
    }
    let pkg_call = matches!(
        recv,
        "reqwest"
            | "reqwest::blocking"
            | "ureq"
            | "surf"
            | "isahc"
            | "attohttpc"
            | "minreq"
            | "nyquest::Request"
            | "hreq::Request"
            | "volo_http::Client"
    );
    if pkg_call && VERBS.contains(&mname) {
        return Some(ssrf(Index(0)));
    }
    if pkg_call && mname == "request" {
        return Some(ssrf(Index(1)));
    }
    // Fluent client constructors (`awc::Client::default().get`, `cyper::Client::new().get`,
    // `reqwest::Client::new().get`, `ureq::Agent::new().get`, `hyper_util::client::legacy::Client::builder()...`).
    let fluent_http = recv.ends_with("Client::new()")
        || recv.ends_with("Client::default()")
        || recv.ends_with("Agent::new()")
        || recv.ends_with("Agent::new_with_defaults()")
        || recv.ends_with("Agent::config_builder().build()")
        || f.starts_with("ureq::")
        || f.starts_with("awc::")
        || f.starts_with("cyper::")
        || f.starts_with("hyper_util::");
    if fluent_http && VERBS.contains(&mname) {
        return Some(ssrf(Index(0)));
    }
    if fluent_http && mname == "request" {
        return Some(ssrf(Index(1)));
    }
    let client_recv = !recv.contains('(');
    // Field paths decide by their last segment (`self.client.get`, `state.http.post`).
    let recv_name = if client_recv {
        recv.rsplit('.').next().unwrap_or(recv)
    } else {
        root_ident(f)
    };
    let lower = recv_name.to_ascii_lowercase();
    // Key-value / database / messaging clients share `get`/`delete` verbs but are never SSRF.
    let non_http = contains_any(
        &lower,
        &[
            "redis", "cache", "memcache", "etcd", "mongo", "db", "pg", "sql", "s3", "fred",
            "scylla", "neo4j", "surreal", "tiberius", "oracle", "odbc", "kv", "store", "blob",
            "gcs", "dynamo", "cosmos", "vault", "secret", "consul", "nats", "kafka", "ldap",
        ],
    );
    let client_like = client_recv
        && !non_http
        && (lower.contains("client")
            || lower == "agent"
            || lower.ends_with("_agent")
            || lower.contains("ureq")
            || lower.contains("http")
            || lower.contains("awc")
            || lower.contains("cyper")
            || lower.contains("nyquest"));
    if client_like && VERBS.contains(&mname) {
        return Some(ssrf(Index(0)));
    }
    if client_like && mname == "request" {
        return Some(ssrf(Index(1)));
    }
    None
}
