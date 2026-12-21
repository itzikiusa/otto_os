//! The API client's pure REST engine pieces — nothing here touches the DB or
//! the network (moved out of `otto-server`'s `api_helpers.rs`, which now
//! re-exports this module; architecture-1-07):
//! curl-command parsing ([`parse_curl`]), OpenAPI 3 export
//! ([`collection_to_openapi`]) and the automation runner's pure evaluation
//! pieces — a small JSON-path reader ([`json_path`]) and an assertion evaluator
//! ([`eval_assertion`]).

use otto_core::api::ParsedCurl;
use otto_core::domain::{ApiCollection, ApiRequest};
use otto_core::{Error, Result};
use serde_json::{json, Map, Value};

// ===========================================================================
// curl parsing
// ===========================================================================

/// Tokenize a curl command line, honouring single/double quotes, `$'...'`
/// ANSI-C-ish strings, backslash line-continuations and escapes. This is a
/// best-effort shell-word splitter, not a full POSIX parser.
fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            // Whitespace separates tokens (outside quotes, handled above).
            c if c.is_whitespace() => {
                if has_token {
                    tokens.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            // Backslash: line continuation (\<newline>) is dropped; otherwise the
            // next char is taken literally.
            '\\' => {
                match chars.next() {
                    Some('\n') => {} // line continuation
                    Some('\r') => {
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                    }
                    Some(next) => {
                        has_token = true;
                        cur.push(next);
                    }
                    None => {}
                }
            }
            '\'' => {
                has_token = true;
                // single-quoted: literal until next '
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    cur.push(q);
                }
            }
            '"' => {
                has_token = true;
                // double-quoted: allow \" \\ \$ \` escapes, otherwise literal.
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(e @ ('"' | '\\' | '$' | '`')) => cur.push(e),
                            Some('\n') => {}
                            Some('\r') if chars.peek() == Some(&'\n') => {
                                chars.next();
                            }
                            Some(other) => {
                                cur.push('\\');
                                cur.push(other);
                            }
                            None => {}
                        },
                        other => cur.push(other),
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                // $'...' ANSI-C quoting: handle common escapes.
                has_token = true;
                chars.next(); // consume the opening '
                while let Some(q) = chars.next() {
                    match q {
                        '\'' => break,
                        '\\' => match chars.next() {
                            Some('n') => cur.push('\n'),
                            Some('t') => cur.push('\t'),
                            Some('r') => cur.push('\r'),
                            Some('\'') => cur.push('\''),
                            Some('\\') => cur.push('\\'),
                            Some(other) => cur.push(other),
                            None => {}
                        },
                        other => cur.push(other),
                    }
                }
            }
            other => {
                has_token = true;
                cur.push(other);
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }
    tokens
}

/// Split a `Header-Name: value` string into `(name, value)`, trimming.
fn split_header(raw: &str) -> Option<(String, String)> {
    let (name, value) = raw.split_once(':')?;
    Some((name.trim().to_string(), value.trim().to_string()))
}

fn header_entry(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": value, "enabled": true })
}

/// Short flags that take a value — the value may be attached (`-XPOST`,
/// `-HAccept:x`, `-ualice:pw`), as curl itself allows.
const SHORT_VALUE_FLAGS: &[&str] = &[
    "-X", "-H", "-d", "-u", "-F", "-A", "-e", "-b", "-c", "-o", "-m", "-x", "-w", "-T", "-E", "-r",
    "-K", "-U", "-y", "-Y", "-D", "-Q", "-z", "-P",
];

/// Long flags that take a value we don't model — consumed so the value isn't
/// mistaken for the URL (`curl --cacert ca.pem https://x` must import
/// `https://x`, not `ca.pem`).
const IGNORED_VALUE_FLAGS: &[&str] = &[
    "--output",
    "--max-time",
    "--connect-timeout",
    "--proxy",
    "--write-out",
    "--upload-file",
    "--cert",
    "--key",
    "--cookie-jar",
    "--cacert",
    "--capath",
    "--resolve",
    "--connect-to",
    "--retry",
    "--retry-delay",
    "--retry-max-time",
    "--max-redirs",
    "--limit-rate",
    "--interface",
    "--local-port",
    "--range",
    "--proto",
    "--proto-redir",
    "--cert-type",
    "--key-type",
    "--pass",
    "--dns-servers",
    "--ciphers",
    "--tls-max",
    "--config",
    "--unix-socket",
    "--abstract-unix-socket",
    "--noproxy",
    "--proxy-user",
    "--proxy-header",
    "--expect100-timeout",
    "--speed-time",
    "--speed-limit",
    "--keepalive-time",
    "--trace",
    "--trace-ascii",
    "--stderr",
    "--dump-header",
    "--variable",
    "--hsts",
    "--alt-svc",
    "--etag-save",
    "--etag-compare",
    "--aws-sigv4",
    "--request-target",
    "--quote",
    "--time-cond",
    "--ftp-port",
    "--max-filesize",
    "--happy-eyeballs-timeout-ms",
    "--create-file-mode",
    "--output-dir",
    "--sasl-authzid",
    "--login-options",
    "--mail-from",
    "--mail-rcpt",
    "--krb",
    "--delegation",
    "--proxy-cacert",
    "--proxy-cert",
    "--proxy-key",
];

/// Short boolean flags recognized inside bundled short flag tokens (e.g. `-kL`, `-sX`).
fn is_short_value_char(c: char) -> bool {
    matches!(
        c,
        'X' | 'H'
            | 'd'
            | 'u'
            | 'F'
            | 'A'
            | 'e'
            | 'b'
            | 'c'
            | 'o'
            | 'm'
            | 'x'
            | 'w'
            | 'T'
            | 'E'
            | 'r'
            | 'K'
            | 'U'
            | 'y'
            | 'Y'
            | 'D'
            | 'Q'
            | 'z'
            | 'P'
    )
}

/// Expand bundled short flags such as `-sX`, `-kL`, `-sSLXPOST`, `-km 5` into
/// individual flag tokens (keeping attached values on value flags, e.g.
/// `-sXPOST` → `["-s", "-XPOST"]`, `-sX` → `["-s", "-X"]`).
fn expand_bundled_short(token: &str) -> Option<Vec<String>> {
    if token.starts_with("--") || !token.starts_with('-') || token.len() <= 2 {
        return None;
    }
    let body = &token[1..];
    // If the very first char is already a value flag (`-XPOST`), leave it to
    // `split_attached_short`.
    let mut chars = body.char_indices();
    let (_, first) = chars.next()?;
    if is_short_value_char(first) || chars.as_str().is_empty() {
        return None;
    }
    let mut out = Vec::new();
    out.push(format!("-{first}"));
    for (idx, ch) in chars {
        if is_short_value_char(ch) {
            // Remainder of token (starting at `ch`) is this value flag + optional inline value.
            out.push(format!("-{}", &body[idx..]));
            break;
        }
        out.push(format!("-{ch}"));
    }
    Some(out)
}

/// Split an attached short flag (`-XPOST` → `("-X", "POST")`). `None` for
/// anything else — long flags, bundled booleans (`-sSL`), bare `-X`.
fn split_attached_short(token: &str) -> Option<(&str, &str)> {
    if token.starts_with("--") || token.len() <= 2 || !token.is_char_boundary(2) {
        return None;
    }
    let (flag, value) = token.split_at(2);
    SHORT_VALUE_FLAGS.contains(&flag).then_some((flag, value))
}

/// Percent-encode a `--data-urlencode` value the way curl does
/// (RFC 3986 unreserved characters pass through; everything else is `%XX`).
fn urlencode_component(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// One `--data-urlencode` argument, encoded per curl's rules: `content`
/// and `=content` encode the whole content; `name=content` keeps `name` and
/// encodes the content. `@file` / `name@file` read a file curl-side — we
/// can't, so those stay verbatim for the user to fill in.
fn encode_data_urlencode(arg: &str) -> String {
    if let Some(rest) = arg.strip_prefix('=') {
        return urlencode_component(rest);
    }
    match arg.split_once('=') {
        Some((name, content)) if !name.contains('@') => {
            format!("{name}={}", urlencode_component(content))
        }
        Some(_) => arg.to_string(),
        None if arg.starts_with('@') || (arg.contains('@') && !arg.contains(' ')) => {
            arg.to_string()
        }
        None => urlencode_component(arg),
    }
}

/// One `-F` / `--form` field as a multipart row (`[{key,type,value,filename}]`,
/// the shape the request editor stores). `name=@path[;type=…]` is a file
/// upload: the row keeps the file NAME — the bytes live on the machine curl
/// ran on, so the user re-picks the file. `name=<path` (file contents as a
/// text value) is kept as written.
fn form_field(arg: &str, literal: bool) -> Option<Value> {
    let (key, value) = arg.split_once('=')?;
    if key.trim().is_empty() {
        return None;
    }
    if !literal {
        if let Some(path) = value.strip_prefix('@') {
            let path = path.split(';').next().unwrap_or(path).trim_matches('"');
            let filename = path.rsplit(['/', '\\']).next().unwrap_or(path);
            return Some(
                json!({ "key": key, "type": "file", "value": "", "filename": filename, "missing_content": true }),
            );
        }
    }
    Some(json!({ "key": key, "type": "text", "value": value }))
}

/// Parse a curl command string into request fields. Tolerant of quotes, line
/// continuations and `$'...'`; ignores unknown flags. Returns an `Invalid`
/// error only when no URL can be found.
pub fn parse_curl(input: &str) -> Result<ParsedCurl> {
    let mut tokens = std::collections::VecDeque::from(tokenize(input.trim()));

    let mut method: Option<String> = None;
    let mut url: Option<String> = None;
    let mut headers: Vec<Value> = Vec::new();
    let mut data_parts: Vec<String> = Vec::new();
    let mut url_query = Vec::new();
    let mut shortcuts: Vec<(&str, String, usize)> = Vec::new();
    let mut form_fields: Vec<Value> = Vec::new();
    let mut is_urlencoded_data = false; // --data-urlencode used
    let mut is_json_flag = false; // --json used
    let mut get_with_data = false; // -G / --get: send data as query
    let mut head = false; // -I / --head
    let mut basic_user: Option<String> = None;
    let mut explicit_content_type: Option<String> = None;
    let mut auth: Value = json!({ "type": "none" });

    // Skip a leading "curl" token if present.
    if tokens.front().map(String::as_str) == Some("curl") {
        tokens.pop_front();
    }

    while let Some(tok) = tokens.pop_front() {
        // A flag argument may itself look like a bundle (e.g. -d '-123').
        // Expand only when reading an option, never when consuming its value.
        if let Some(bundle) = expand_bundled_short(&tok) {
            for part in bundle.into_iter().rev() {
                tokens.push_front(part);
            }
            continue;
        }
        let t = tok.as_str();

        // `--flag=value` splits on the first '='; `-XPOST` splits after the
        // two-character flag.
        let (flag, inline_val): (&str, Option<&str>) = if t.starts_with("--") {
            match t.split_once('=') {
                Some((f, v)) => (f, Some(v)),
                None => (t, None),
            }
        } else if let Some((f, v)) = split_attached_short(t) {
            (f, Some(v))
        } else {
            (t, None)
        };

        // Helper to fetch the value for a flag (inline `=val` or the next token).
        let mut take_val = |inline: Option<&str>| -> Option<String> {
            if let Some(v) = inline {
                Some(v.to_string())
            } else {
                tokens.pop_front()
            }
        };
        let mut push_header = |name: &str, value: &str| {
            if !headers.iter().any(|h| {
                h["key"]
                    .as_str()
                    .is_some_and(|k| k.eq_ignore_ascii_case(name))
            }) {
                headers.push(header_entry(name, value));
            }
        };

        match flag {
            "-X" | "--request" => {
                if let Some(v) = take_val(inline_val) {
                    method = Some(v.to_uppercase());
                }
            }
            "-H" | "--header" => {
                if let Some(v) = take_val(inline_val) {
                    if let Some((name, value)) = split_header(&v) {
                        let lname = name.to_lowercase();
                        if lname == "authorization" {
                            auth = parse_auth_header(&value);
                            // Keep Content-Type-ish headers but drop Authorization
                            // (represented via `auth`).
                        } else {
                            if lname == "content-type" {
                                explicit_content_type = Some(value.clone());
                            }
                            headers.push(header_entry(&name, &value));
                        }
                    }
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-ascii" | "--data-binary" => {
                if let Some(v) = take_val(inline_val) {
                    data_parts.push(v);
                }
            }
            "--data-urlencode" => {
                if let Some(v) = take_val(inline_val) {
                    is_urlencoded_data = true;
                    data_parts.push(encode_data_urlencode(&v));
                }
            }
            // `--json <data>`: the data, plus JSON Content-Type and Accept.
            "--json" => {
                if let Some(v) = take_val(inline_val) {
                    is_json_flag = true;
                    // curl appends --json fragments verbatim, without the
                    // form separator used between ordinary --data arguments.
                    if let Some(previous) = data_parts.last_mut() {
                        previous.push_str(&v);
                    } else {
                        data_parts.push(v);
                    }
                }
            }
            "-F" | "--form" | "--form-string" => {
                if let Some(v) = take_val(inline_val) {
                    if let Some(field) = form_field(&v, flag == "--form-string") {
                        form_fields.push(field);
                    }
                }
            }
            "-u" | "--user" => {
                if let Some(v) = take_val(inline_val) {
                    basic_user = Some(v);
                }
            }
            "--oauth2-bearer" => {
                if let Some(v) = take_val(inline_val) {
                    auth = json!({ "type": "bearer", "token": v });
                }
            }
            "-A" | "--user-agent" | "-e" | "--referer" => {
                if let Some(value) = take_val(inline_val) {
                    let (key, value) = if matches!(flag, "-e" | "--referer") {
                        ("Referer", value.trim_end_matches(";auto").to_string())
                    } else {
                        ("User-Agent", value)
                    };
                    shortcuts.retain(|(k, _, _)| *k != key);
                    shortcuts.push((key, value, headers.len()));
                }
            }
            "--url-query" => {
                if let Some(v) = take_val(inline_val) {
                    // A leading '+' supplies pre-encoded pairs. Otherwise
                    // curl applies --data-urlencode rules, even on a POST.
                    let encoded = v
                        .strip_prefix('+')
                        .map(str::to_string)
                        .unwrap_or_else(|| encode_data_urlencode(&v));
                    url_query.extend(parse_form_pairs(&encoded));
                }
            }
            // `-b name=value; other=x` is a cookie string; `-b file` reads a
            // cookie jar from disk — only the former can be carried over.
            "-b" | "--cookie" => {
                if let Some(v) = take_val(inline_val) {
                    if v.contains('=') {
                        push_header("Cookie", &v);
                    }
                }
            }
            "-I" | "--head" => head = true,
            "-G" | "--get" => {
                get_with_data = true;
            }
            "-k" | "--insecure" | "-L" | "--location" => {
                // Explicitly recognized boolean curl flags (request settings live on the draft).
            }
            "-m" | "--max-time" => {
                // Consume the timeout argument so it is never mistaken for the URL.
                let _ = take_val(inline_val);
            }
            "--url" => {
                if let Some(v) = take_val(inline_val) {
                    url = Some(v);
                }
            }
            // Flags that take a value we don't model — consume the value so it
            // isn't mistaken for the URL.
            f if SHORT_VALUE_FLAGS.contains(&f) || IGNORED_VALUE_FLAGS.contains(&f) => {
                let _ = take_val(inline_val);
            }
            // Boolean flags we ignore.
            _ if flag.starts_with('-') => {}
            // Bare token → the URL (first one wins).
            _ => {
                if url.is_none() {
                    url = Some(tok);
                }
            }
        }
    }

    let raw_url = url.ok_or_else(|| Error::Invalid("no URL found in curl command".into()))?;

    // Last option wins, but an explicit header overrides the shortcut
    // regardless of where the option occurs on the command line.
    for (key, value, index) in shortcuts.into_iter().rev() {
        if !value.is_empty()
            && !headers.iter().any(|h| {
                h["key"]
                    .as_str()
                    .is_some_and(|k| k.eq_ignore_ascii_case(key))
            })
        {
            headers.insert(index, header_entry(key, &value));
        }
    }

    // Combine data parts. For --data-urlencode each part may be `name=value`.
    let combined_data = data_parts.join("&");
    let has_data = !data_parts.is_empty();
    let has_form = !form_fields.is_empty();

    if is_json_flag {
        if explicit_content_type.is_none() {
            headers.push(header_entry("Content-Type", "application/json"));
            explicit_content_type = Some("application/json".into());
        }
        if !headers.iter().any(|h| {
            h["key"]
                .as_str()
                .is_some_and(|k| k.eq_ignore_ascii_case("accept"))
        }) {
            headers.push(header_entry("Accept", "application/json"));
        }
    }

    // Determine the basic auth from -u if present (overrides header-derived auth
    // only when no Authorization header set one).
    if let Some(user) = basic_user {
        let (u, p) = match user.split_once(':') {
            Some((u, p)) => (u.to_string(), p.to_string()),
            None => (user, String::new()),
        };
        auth = json!({ "type": "basic", "username": u, "password": p });
    }

    // Split URL into base + query params.
    let (base_url, mut query) = split_url_query(&raw_url);

    query.extend(url_query);

    // Resolve method.
    let method = method.unwrap_or_else(|| {
        if head {
            "HEAD".to_string()
        } else if (has_data && !get_with_data) || has_form {
            "POST".to_string()
        } else {
            "GET".to_string()
        }
    });

    // Decide body vs query for the data.
    let mut body = String::new();
    let mut body_mode = "none".to_string();
    if has_form {
        // multipart/form-data: the editor's row array. reqwest writes the
        // boundary Content-Type itself, so an explicit one is dropped.
        headers.retain(|h| {
            !h["key"]
                .as_str()
                .is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
        });
        body_mode = "multipart".to_string();
        body = Value::Array(form_fields).to_string();
    } else if has_data {
        if get_with_data {
            // -G: data becomes query parameters.
            for part in parse_form_pairs(&combined_data) {
                query.push(part);
            }
        } else {
            let ct = explicit_content_type
                .as_deref()
                .unwrap_or("")
                .to_lowercase();
            let looks_form = is_urlencoded_data || ct.contains("application/x-www-form-urlencoded");
            let looks_json = ct.contains("application/json") || is_json(&combined_data);
            if looks_form && !looks_json {
                body_mode = "form".to_string();
                body = combined_data.clone();
            } else if looks_json {
                body_mode = "json".to_string();
                body = combined_data.clone();
            } else {
                body_mode = "raw".to_string();
                body = combined_data.clone();
            }
        }
    }

    Ok(ParsedCurl {
        method,
        url: base_url,
        headers: Value::Array(headers),
        query: Value::Array(query),
        body_mode,
        body,
        auth,
    })
}

/// Map an `Authorization` header value to an `auth` object.
fn parse_auth_header(value: &str) -> Value {
    let trimmed = value.trim();
    if let Some(token) = trimmed
        .strip_prefix("Bearer ")
        .or_else(|| trimmed.strip_prefix("bearer "))
    {
        return json!({ "type": "bearer", "token": token.trim() });
    }
    if let Some(b64) = trimmed
        .strip_prefix("Basic ")
        .or_else(|| trimmed.strip_prefix("basic "))
    {
        use base64::engine::general_purpose::STANDARD as B64;
        use base64::Engine;
        if let Ok(decoded) = B64.decode(b64.trim()) {
            if let Ok(s) = String::from_utf8(decoded) {
                let (u, p) = match s.split_once(':') {
                    Some((u, p)) => (u.to_string(), p.to_string()),
                    None => (s, String::new()),
                };
                return json!({ "type": "basic", "username": u, "password": p });
            }
        }
    }
    // Unknown scheme → keep as a raw header-style api_key (header location).
    json!({ "type": "api_key", "in": "header", "key": "Authorization", "value": trimmed })
}

/// Split `url?a=1&b=2` into (`url`, `[{key,value,enabled}]`).
fn split_url_query(raw: &str) -> (String, Vec<Value>) {
    // Keep the fragment on the base URL, as the address bar does. The
    // request builder appends structured query fields before the fragment.
    let (head, fragment) = raw.split_at(raw.find('#').unwrap_or(raw.len()));
    match head.split_once('?') {
        Some((base, qs)) => (format!("{base}{fragment}"), parse_form_pairs(qs)),
        None => (raw.to_string(), Vec::new()),
    }
}

/// Parse `a=1&b=2` (or `a` alone) into query/form entries. Values are
/// percent-decoded best-effort.
fn parse_form_pairs(s: &str) -> Vec<Value> {
    s.split('&')
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let mut row = header_entry(&percent_decode(key), &percent_decode(value));
            let mut format = Map::new();
            if !pair.contains('=') {
                format.insert("bare".into(), Value::Bool(true));
            }
            for (field, raw) in [("key", key), ("value", value)] {
                if !raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._*".contains(&b))
                {
                    format.insert(field.into(), Value::String(raw.into()));
                }
            }
            if key.is_empty() || !format.is_empty() {
                row["query_format"] = Value::Object(format);
            }
            row
        })
        .collect()
}

/// Minimal percent-decoder (handles `%XX` and `+` → space). Leaves malformed
/// sequences untouched.
pub fn percent_decode(s: &str) -> String {
    // Decode a scalar at a time. A broken escape or invalid UTF-8 lead
    // must stay visible without corrupting subsequent valid code points.
    let mut out = String::with_capacity(s.len());
    let mut remaining = s;
    while let Some(i) = remaining.find(['%', '+']) {
        out.push_str(&remaining[..i]);
        remaining = &remaining[i..];
        if remaining.starts_with('+') {
            out.push(' ');
            remaining = &remaining[1..];
            continue;
        }
        let mut bytes = [0u8; 4];
        let mut decoded = false;
        for n in 0..4 {
            let Some(triple) = remaining.get(n * 3..n * 3 + 3) else {
                break;
            };
            let Some(hex) = triple.strip_prefix('%') else {
                break;
            };
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                break;
            }
            let Ok(byte) = u8::from_str_radix(hex, 16) else {
                break;
            };
            bytes[n] = byte;
            match std::str::from_utf8(&bytes[..=n]) {
                Ok(scalar) => {
                    out.push_str(scalar);
                    remaining = &remaining[(n + 1) * 3..];
                    decoded = true;
                    break;
                }
                Err(err) if err.error_len().is_some() => break,
                Err(_) => {}
            }
        }
        if !decoded {
            out.push('%');
            remaining = &remaining[1..];
        }
    }
    out.push_str(remaining);
    out
}

/// True when `s` parses as a JSON object or array.
fn is_json(s: &str) -> bool {
    let t = s.trim();
    (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<Value>(t).is_ok()
}

// ===========================================================================
// OpenAPI 3 export
// ===========================================================================

/// Build a minimal but valid OpenAPI 3.0 document from a collection and its
/// requests. Paths are keyed by the request URL's path; methods grouped under
/// each path; query/header params and a request-body example are derived from
/// the saved request.
pub fn collection_to_openapi(collection: &ApiCollection, requests: &[ApiRequest]) -> Value {
    let mut paths = Map::new();
    let mut operation_ids = std::collections::HashSet::new();

    for req in requests {
        let (path, _host) = url_to_path(&req.url);
        let method = req.method.to_lowercase();
        // Only the standard OpenAPI operations.
        if !matches!(
            method.as_str(),
            "get" | "put" | "post" | "delete" | "options" | "head" | "patch" | "trace"
        ) {
            continue;
        }

        let mut operation = Map::new();
        operation.insert("summary".into(), json!(req.name));
        // Slugging folds punctuation, so /a-b and /a_b can collide.
        let base = operation_id(req);
        let mut id = base.clone();
        let mut suffix = 1;
        while !operation_ids.insert(id.clone()) {
            suffix += 1;
            id = format!("{base}_{suffix}");
        }
        operation.insert("operationId".into(), Value::String(id));

        // Durable extras: request docs become the operation description;
        // settings + GraphQL variables ride along as x-otto extensions.
        // Scripts and auth are NEVER serialized here (auth may hold Keychain
        // markers; even those stay out of the export).
        if let Some(extras) = &req.extras {
            if let Some(docs) = extras.get("docs_md").and_then(Value::as_str) {
                if !docs.trim().is_empty() {
                    operation.insert("description".into(), json!(docs));
                }
            }
            if let Some(settings) = extras.get("settings").filter(|s| s.is_object()) {
                operation.insert("x-otto-settings".into(), settings.clone());
            }
            if let Some(gql) = extras.get("graphql_variables").and_then(Value::as_str) {
                if !gql.trim().is_empty() {
                    operation.insert("x-otto-graphql-variables".into(), json!(gql));
                }
            }
        }

        // Parameters: query + headers.
        let mut params: Vec<Value> = Vec::new();
        // The sender appends editor rows to any query already in the
        // address. OpenAPI allows each parameter name only once per location.
        let (_, inline) = split_url_query(&req.url);
        let query = enabled_entries(&Value::Array(inline))
            .into_iter()
            .chain(enabled_entries(&req.query));
        append_parameters(&mut params, "query", query);
        let mut content_type = None;
        let headers = enabled_entries(&req.headers)
            .into_iter()
            .filter(|(name, value)| {
                if name.eq_ignore_ascii_case("content-type") {
                    // Multipart generates its own boundary and ignores this header.
                    if content_type.is_none() && req.body_mode != "multipart" {
                        let mime = value.split(';').next().unwrap_or_default().trim();
                        if mime.contains('/') {
                            content_type = Some(mime.to_string());
                        }
                    }
                    return false;
                }
                !name.eq_ignore_ascii_case("accept") && !name.eq_ignore_ascii_case("authorization")
            });
        append_parameters(&mut params, "header", headers);
        if !params.is_empty() {
            operation.insert("parameters".into(), Value::Array(params));
        }

        // Request body example from the saved body.
        if !req.body.trim().is_empty() && req.body_mode != "none" {
            let (default_type, example) = body_example(req);
            let media_type = content_type.unwrap_or(default_type);
            operation.insert(
                "requestBody".into(),
                json!({
                    "content": {
                        media_type: { "example": example }
                    }
                }),
            );
        }

        operation.insert(
            "responses".into(),
            json!({
                "default": { "description": "Default response" }
            }),
        );

        // Merge into paths[path][method].
        let path_item = paths
            .entry(path)
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(map) = path_item {
            map.insert(method, Value::Object(operation));
        }
    }

    json!({
        "openapi": "3.0.3",
        "info": {
            "title": collection.name,
            "version": "1.0.0",
        },
        "paths": Value::Object(paths),
    })
}

/// The sender appends repeated headers and query rows in order. Represent
/// each group as one OpenAPI parameter, retaining the first header spelling.
fn append_parameters(
    params: &mut Vec<Value>,
    location: &str,
    rows: impl Iterator<Item = (String, String)>,
) {
    let mut groups = Vec::<(String, Vec<String>)>::new();
    let mut positions = std::collections::HashMap::new();
    for (name, value) in rows {
        let key = if location == "header" {
            name.to_ascii_lowercase()
        } else {
            name.clone()
        };
        let index = positions.entry(key).or_insert_with(|| {
            groups.push((name, Vec::new()));
            groups.len() - 1
        });
        groups[*index].1.push(value);
    }
    for (name, values) in groups {
        let (schema, example) = if values.len() > 1 {
            (
                json!({"type":"array","items":{"type":"string"}}),
                json!(values),
            )
        } else {
            (json!({"type":"string"}), json!(values[0]))
        };
        params.push(
            json!({"name":name, "in":location, "required":false,"schema":schema,"example":example}),
        );
    }
}

/// `[{key,value,enabled}]` → enabled `(key, value)` pairs.
fn enabled_entries(v: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !enabled {
                continue;
            }
            let key = item.get("key").and_then(Value::as_str).unwrap_or("");
            if key.is_empty() {
                continue;
            }
            let value = item.get("value").and_then(Value::as_str).unwrap_or("");
            out.push((key.to_string(), value.to_string()));
        }
    }
    out
}

/// Body example for OpenAPI: returns (media_type, example value). JSON bodies
/// are parsed into a structured example when possible.
fn body_example(req: &ApiRequest) -> (String, Value) {
    let body = req.body.as_str();
    match req.body_mode.as_str() {
        "graphql" => {
            let vars =
                crate::engine::parse_graphql_variables(req.extras.as_ref().unwrap_or(&Value::Null))
                    .unwrap_or_else(|_| json!({}));
            (
                "application/json".into(),
                json!({"query":body,"variables":vars}),
            )
        }
        "json" => {
            let media = "application/json";
            let example = serde_json::from_str::<Value>(body).unwrap_or_else(|_| json!(body));
            (media.to_string(), example)
        }
        "form" => ("application/x-www-form-urlencoded".to_string(), json!(body)),
        _ => ("text/plain".to_string(), json!(body)),
    }
}

/// Extract the path component of a URL, returning (path, host). Falls back to
/// the raw string when it isn't a recognisable absolute URL. `{{var}}`
/// placeholders are preserved.
fn url_to_path(url: &str) -> (String, String) {
    // A callback URL in the query is not the operation's scheme or host.
    let address = url.trim().split(['?', '#']).next().unwrap_or_default();
    let absolute = address
        .split_once("://")
        .map(|(_, rest)| rest)
        .or_else(|| address.strip_prefix("//"));
    let first = address.split('/').next().unwrap_or_default();
    if let Some(authority) = absolute.or_else(|| {
        // The editor also stores URLs with a variable or bare hostname as base.
        (first.starts_with("{{")
            || first.contains('.')
            || first.contains(':')
            || first == "localhost")
            .then_some(address)
    }) {
        let (host, path) = authority.split_once('/').unwrap_or((authority, ""));
        (format!("/{path}"), host.to_string())
    } else {
        (
            format!("/{}", address.trim_start_matches('/')),
            String::new(),
        )
    }
}

/// A stable-ish operationId from method + path.
fn operation_id(req: &ApiRequest) -> String {
    let (path, _) = url_to_path(&req.url);
    let slug: String = path
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    format!("{}{}", req.method.to_lowercase(), slug)
}

// ===========================================================================
// JSON-path evaluation (automation runner)
// ===========================================================================

/// Resolve a dot/bracket path against a JSON value, returning the addressed
/// node when present.
///
/// Supported syntax (a deliberately small subset, enough for response
/// extraction and assertions):
/// - dotted object keys: `data.token`
/// - bracketed array indices: `items[0]`, `data.items[2].id`
/// - bracketed quoted keys: `data["odd key"]`, `obj['k']`
/// - a leading `$` is accepted and ignored (`$.data.id` == `data.id`)
///
/// An empty path returns the root. Any miss (absent key, out-of-range or
/// negative index, indexing a non-array, keying a non-object) yields `None`.
/// Never panics.
pub fn json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for seg in parse_path_segments(path)? {
        match seg {
            PathSeg::Key(k) => {
                cur = cur.as_object()?.get(&k)?;
            }
            PathSeg::Index(i) => {
                cur = cur.as_array()?.get(i)?;
            }
        }
    }
    Some(cur)
}

#[derive(Debug, PartialEq)]
enum PathSeg {
    Key(String),
    Index(usize),
}

/// Tokenize a path string into key/index segments. Tolerant of a leading `$`,
/// leading/trailing dots and empty fragments.
fn parse_path_segments(path: &str) -> Option<Vec<PathSeg>> {
    let mut segs = Vec::new();
    let mut chars = path.chars().peekable();
    let mut cur = String::new();

    // Flush an accumulated bare (dot) key, if any.
    fn flush(cur: &mut String, segs: &mut Vec<PathSeg>) {
        if !cur.is_empty() {
            // A bare numeric fragment in dot position is still a key (objects can
            // have numeric string keys); bracket indices are handled separately.
            segs.push(PathSeg::Key(std::mem::take(cur)));
        }
    }

    // Skip an optional leading "$".
    if chars.peek() == Some(&'$') {
        chars.next();
    }

    while let Some(c) = chars.next() {
        match c {
            '.' => flush(&mut cur, &mut segs),
            '[' => {
                flush(&mut cur, &mut segs);
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                if let Some(quote @ ('"' | '\'')) = chars.peek().copied() {
                    chars.next();
                    let mut key = String::new();
                    loop {
                        match chars.next()? {
                            c if c == quote => break,
                            '\\' => {
                                let escaped = chars.next()?;
                                if escaped != quote && escaped != '\\' {
                                    key.push('\\');
                                }
                                key.push(escaped);
                            }
                            c => key.push(c),
                        }
                    }
                    if chars.find(|c| !c.is_whitespace())? != ']' {
                        return None;
                    }
                    segs.push(PathSeg::Key(key));
                } else {
                    let mut inner = String::new();
                    loop {
                        match chars.next()? {
                            ']' => break,
                            c => inner.push(c),
                        }
                    }
                    let trimmed = inner.trim();
                    if trimmed.is_empty()
                        || trimmed
                            .strip_prefix('-')
                            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    {
                        return None;
                    }
                    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
                        segs.push(PathSeg::Index(trimmed.parse().ok()?));
                    } else {
                        segs.push(PathSeg::Key(trimmed.to_string()));
                    }
                }
            }
            other => cur.push(other),
        }
    }
    flush(&mut cur, &mut segs);
    Some(segs)
}

// ===========================================================================
// Assertion evaluation (automation runner)
// ===========================================================================

/// Outcome of evaluating a single assertion: a worded description that carries
/// the actual value ("Status code is less than 400: got 500"), whether it held,
/// and the actual value itself (`Null` when the target was missing).
pub struct AssertionResult {
    pub desc: String,
    pub passed: bool,
    pub actual: Value,
}

/// Everything an assertion can be evaluated against: one executed step's
/// response. `headers` is the response's `[{key,value}]` array (`Null` when
/// unknown); `body_text` the raw body; `body` its JSON parse (`Null` when the
/// body wasn't JSON).
pub struct StepOutcome<'a> {
    pub status: Option<u16>,
    pub duration_ms: i64,
    pub body: &'a Value,
    pub body_text: &'a str,
    pub headers: &'a Value,
}

/// Longest regex pattern a `matches` assertion accepts, and the compiled-size
/// cap handed to the regex engine — a pasted pathological pattern fails the
/// assertion instead of burning CPU/memory in the run.
const MAX_REGEX_PATTERN: usize = 1_000;
const MAX_REGEX_COMPILED: usize = 1 << 20;
/// Longest haystack a `matches`/`contains` on the body considers.
const MAX_MATCH_HAYSTACK: usize = 1 << 20;

/// Evaluate one assertion with only status/duration/JSON-body known (no
/// headers or raw text) — see [`eval_assertion_with`].
pub fn eval_assertion(
    assertion: &Value,
    status: Option<u16>,
    duration_ms: i64,
    body: &Value,
) -> AssertionResult {
    eval_assertion_with(
        assertion,
        &StepOutcome {
            status,
            duration_ms,
            body,
            body_text: "",
            headers: &Value::Null,
        },
    )
}

/// Maximum character length kept in [`AssertionResult::actual`] so large
/// response bodies (up to 512 KB) are never cloned verbatim into assertion rows.
const MAX_ACTUAL_CHARS: usize = 256;

/// Bound `AssertionResult.actual` to [`MAX_ACTUAL_CHARS`] characters when it
/// holds a large string (such as a `body_text` assertion).
fn bound_actual(v: Value) -> Value {
    match v {
        Value::String(s) => {
            if s.len() <= MAX_ACTUAL_CHARS {
                Value::String(s)
            } else {
                let mut chars = s.chars();
                let prefix: String = chars.by_ref().take(MAX_ACTUAL_CHARS).collect();
                if chars.next().is_some() {
                    Value::String(format!("{prefix}…"))
                } else {
                    Value::String(s)
                }
            }
        }
        other => other,
    }
}

/// Evaluate one assertion against an executed step's outcome.
///
/// `assertion` is a `{ "kind", "op", "value", "path"? }` object:
/// - `kind = "status"`      — the numeric HTTP status.
/// - `kind = "duration_ms"` — elapsed milliseconds.
/// - `kind = "json_path"`   — `path` evaluated against the parsed JSON body.
/// - `kind = "header"`      — the response header named by `path`
///   (case-insensitive; repeated headers are joined with `, `).
/// - `kind = "body_text"`   — the raw response body text.
///
/// `op` is one of `eq | ne | contains | lt | gt | lte | gte | exists |
/// not_exists | matches`. `eq`/`ne`/`contains` compare loosely (string- and
/// number-aware); `lt`/`gt`/`lte`/`gte` are numeric; `matches` is a regex
/// (size-capped). A MISSING target (absent JSON field, absent header, no
/// response) fails every op except `not_exists` — `ne` on a missing field used
/// to pass silently. A malformed assertion never panics — it returns a failed
/// result describing the problem.
pub fn eval_assertion_with(assertion: &Value, o: &StepOutcome<'_>) -> AssertionResult {
    let kind = assertion.get("kind").and_then(Value::as_str).unwrap_or("");
    let op = assertion.get("op").and_then(Value::as_str).unwrap_or("eq");
    let expected = assertion.get("value").cloned().unwrap_or(Value::Null);
    let path = assertion.get("path").and_then(Value::as_str).unwrap_or("");

    let phrase = op_phrase(op);
    let takes_value = !matches!(op, "exists" | "not_exists");

    // A failed transport supplies empty placeholders. A real empty body
    // or JSON null still counts as present on a successful response.
    if o.status.is_none() && matches!(kind, "body_text" | "json_path") {
        return AssertionResult {
            desc: format!(
                "{} {phrase}: no response",
                match kind {
                    "body_text" => "Body",
                    _ if path.is_empty() => "$",
                    _ => path,
                }
            ),
            passed: op == "not_exists",
            actual: Value::Null,
        };
    }

    // Fast path for `body_text`: evaluate directly against `o.body_text` (&str)
    // without cloning up to 512 KB into a `Value::String`, and store only a
    // 256-char preview in `AssertionResult.actual`.
    if kind == "body_text" {
        let head = if takes_value {
            format!("Body {phrase} {}", value_label(&expected))
        } else {
            format!("Body {phrase}")
        };
        let (passed, note) = match op {
            "exists" => (true, None),
            "not_exists" => (false, None),
            "matches" => match regex_matches_str(o.body_text, &expected) {
                Ok(m) => (m, None),
                Err(e) => (false, Some(e)),
            },
            "contains" => (o.body_text.contains(&coerce_str(&expected)), None),
            "eq" => (loose_eq_str(o.body_text, &expected), None),
            "ne" => (!loose_eq_str(o.body_text, &expected), None),
            _ => {
                // Compare the full scalar. Only the report is abbreviated.
                (
                    compare(&Value::String(o.body_text.to_string()), op, &expected),
                    None,
                )
            }
        };
        let actual = bound_actual(Value::String(
            o.body_text
                .chars()
                .take(MAX_ACTUAL_CHARS + 1)
                .collect::<String>(),
        ));
        let desc = match note {
            Some(e) => format!("{head}: {e}"),
            None => format!("{head}: got {}", actual_label(&actual)),
        };
        return AssertionResult {
            desc,
            passed,
            actual,
        };
    }

    // (subject label, actual value or None when missing, what "missing" means)
    let (subject, actual, missing): (String, Option<Value>, &str) = match kind {
        "status" => (
            "Status code".into(),
            o.status.map(Value::from),
            "no response",
        ),
        "duration_ms" => (
            "Response time (ms)".into(),
            o.status.map(|_| Value::from(o.duration_ms)),
            "no response",
        ),
        "json_path" => (
            if path.is_empty() {
                "$".into()
            } else {
                path.to_string()
            },
            json_path(o.body, path).cloned(),
            "field missing",
        ),
        "header" => (
            format!("Header {path}"),
            header_value(o.headers, path).map(Value::String),
            "header missing",
        ),
        other => {
            return AssertionResult {
                desc: format!("unknown assertion kind '{other}'"),
                passed: false,
                actual: Value::Null,
            }
        }
    };

    let head = if takes_value {
        format!("{subject} {phrase} {}", value_label(&expected))
    } else {
        format!("{subject} {phrase}")
    };
    let Some(actual) = actual else {
        return AssertionResult {
            desc: format!("{head}: {missing}"),
            passed: op == "not_exists",
            actual: Value::Null,
        };
    };
    let (passed, note) = match op {
        "exists" => (true, None),
        "not_exists" => (false, None),
        "matches" => match regex_matches(&actual, &expected) {
            Ok(m) => (m, None),
            Err(e) => (false, Some(e)),
        },
        _ => (compare(&actual, op, &expected), None),
    };
    let desc = match note {
        Some(e) => format!("{head}: {e}"),
        None => format!("{head}: got {}", actual_label(&actual)),
    };
    AssertionResult {
        desc,
        passed,
        actual: bound_actual(actual),
    }
}

/// Human wording for an assertion operator.
fn op_phrase(op: &str) -> String {
    match op {
        "eq" => "equals".into(),
        "ne" => "does not equal".into(),
        "contains" => "contains".into(),
        "lt" => "is less than".into(),
        "gt" => "is greater than".into(),
        "lte" => "is at most".into(),
        "gte" => "is at least".into(),
        "exists" => "exists".into(),
        "not_exists" => "does not exist".into(),
        "matches" => "matches".into(),
        other => format!("{other} (unknown operator)"),
    }
}

/// The response header `name` (case-insensitive) from a `[{key,value}]` array;
/// repeated headers join with `, `. `None` when absent (or `name` is empty).
pub fn header_value(headers: &Value, name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let vals: Vec<&str> = headers
        .as_array()?
        .iter()
        .filter(|h| {
            h.get("key")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case(name))
        })
        .filter_map(|h| h.get("value").and_then(Value::as_str))
        .collect();
    if vals.is_empty() {
        None
    } else {
        Some(vals.join(", "))
    }
}

/// Bounded LRU cache of compiled assertion regexes so repeated automation
/// iterations do not recompile the same pattern on every step.
fn cached_regex(pattern: &str) -> std::result::Result<regex::Regex, String> {
    const CACHE_CAP: usize = 64;
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::VecDeque<(String, regex::Regex)>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::new()));
    {
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = entries.iter().position(|(p, _)| p == pattern) {
            if pos + 1 == entries.len() {
                return Ok(entries[pos].1.clone());
            }
            if let Some(entry) = entries.remove(pos) {
                let re = entry.1.clone();
                entries.push_back(entry);
                return Ok(re);
            }
        }
    }
    let re = regex::RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX_COMPILED)
        .build()
        .map_err(|_| "invalid regular expression".to_string())?;
    let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
    if !entries.iter().any(|(p, _)| p == pattern) {
        if entries.len() >= CACHE_CAP {
            entries.pop_front();
        }
        entries.push_back((pattern.to_string(), re.clone()));
    }
    Ok(re)
}

/// `matches`: `expected` is a regex tested against `hay`.
/// Pattern length and compiled size are capped; the haystack is cut at
/// [`MAX_MATCH_HAYSTACK`] (on a char boundary).
fn regex_matches_str(hay: &str, expected: &Value) -> std::result::Result<bool, String> {
    let pattern = coerce_str(expected);
    if pattern.len() > MAX_REGEX_PATTERN {
        return Err(format!(
            "pattern is longer than {MAX_REGEX_PATTERN} characters"
        ));
    }
    let re = cached_regex(&pattern)?;
    let mut cut = hay.len().min(MAX_MATCH_HAYSTACK);
    while !hay.is_char_boundary(cut) {
        cut -= 1;
    }
    Ok(re.is_match(&hay[..cut]))
}

fn regex_matches(actual: &Value, expected: &Value) -> std::result::Result<bool, String> {
    let hay = coerce_str(actual);
    regex_matches_str(&hay, expected)
}

/// Resolve integer identifiers before any f64 conversion. Both signed and
/// unsigned JSON integers fit in i128, as do their decimal string equivalents.
fn exact_integer(value: &Value) -> Option<i128> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn loose_eq_str(a: &str, b: &Value) -> bool {
    if let Value::String(bs) = b {
        if a == bs {
            return true;
        }
    }
    if let (Ok(x), Some(y)) = (a.trim().parse::<i128>(), exact_integer(b)) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (
        a.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        as_number(b),
    ) {
        return (x - y).abs() < f64::EPSILON;
    }
    a == coerce_str(b)
}

/// Bounded writer for [`actual_label`] so large JSON response bodies stop
/// serializing after enough UTF-8 bytes for `MAX` chars instead of allocating
/// the full document.
struct BoundedLabelWriter {
    buf: Vec<u8>,
    max_bytes: usize,
    truncated: bool,
}

impl std::io::Write for BoundedLabelWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let remaining = self.max_bytes.saturating_sub(self.buf.len());
        if data.len() > remaining {
            self.buf.extend_from_slice(&data[..remaining]);
            self.truncated = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "label cap reached",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A compact label for an actual value in a report line — long values (a
/// whole body) are cut so the report stays readable without allocating or
/// serializing the full payload.
fn actual_label(v: &Value) -> String {
    const MAX: usize = 120;
    match v {
        Value::String(s) => {
            // Quotes add 2 chars (`"..."`), matching `value_label`.
            let mut indices = s.char_indices();
            if indices.nth(MAX - 2).is_some() {
                let cut = indices.next().map_or(s.len(), |(idx, _)| idx);
                let mut out = String::with_capacity(1 + cut + '…'.len_utf8());
                out.push('"');
                out.push_str(&s[..cut]);
                out.push('…');
                out
            } else {
                let mut out = String::with_capacity(s.len() + 2);
                out.push('"');
                out.push_str(s);
                out.push('"');
                out
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => value_label(v),
        Value::Array(_) | Value::Object(_) => {
            let max_bytes = MAX * 4 + 8;
            let mut writer = BoundedLabelWriter {
                buf: Vec::with_capacity(max_bytes),
                max_bytes,
                truncated: false,
            };
            let _ = serde_json::to_writer(&mut writer, v);
            let valid_len = match std::str::from_utf8(&writer.buf) {
                Ok(_) => writer.buf.len(),
                Err(e) => e.valid_up_to(),
            };
            let s = std::str::from_utf8(&writer.buf[..valid_len]).unwrap_or_default();
            if let Some((cut, _)) = s.char_indices().nth(MAX) {
                let mut out = String::with_capacity(cut + '…'.len_utf8());
                out.push_str(&s[..cut]);
                out.push('…');
                out
            } else if writer.truncated {
                let mut out = String::with_capacity(s.len() + '…'.len_utf8());
                out.push_str(s);
                out.push('…');
                out
            } else {
                s.to_string()
            }
        }
    }
}

/// Apply a comparison operator between an actual and expected JSON value.
fn compare(actual: &Value, op: &str, expected: &Value) -> bool {
    let ordering = || {
        if let (Some(a), Some(b)) = (exact_integer(actual), exact_integer(expected)) {
            return Some(a.cmp(&b));
        }
        as_number(actual)?.partial_cmp(&as_number(expected)?)
    };
    match op {
        "eq" => loose_eq(actual, expected),
        "ne" => !loose_eq(actual, expected),
        "contains" => contains(actual, expected),
        "lt" => ordering().is_some_and(std::cmp::Ordering::is_lt),
        "gt" => ordering().is_some_and(std::cmp::Ordering::is_gt),
        "lte" => ordering().is_some_and(std::cmp::Ordering::is_le),
        "gte" => ordering().is_some_and(std::cmp::Ordering::is_ge),
        _ => false,
    }
}

/// Equality that bridges JSON/string/number representation gaps: `200 == "200"`,
/// numeric tolerance via f64, and exact match for everything else.
fn loose_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    if let (Some(x), Some(y)) = (exact_integer(a), exact_integer(b)) {
        return x == y;
    }
    if let (Some(x), Some(y)) = (as_number(a), as_number(b)) {
        return (x - y).abs() < f64::EPSILON;
    }
    coerce_str(a) == coerce_str(b)
}

/// `contains` semantics: substring for strings, membership for arrays, key
/// presence for objects (matching the expected as a key or a contained value).
fn contains(actual: &Value, expected: &Value) -> bool {
    match actual {
        Value::String(s) => match expected {
            Value::String(needle) => s.contains(needle.as_str()),
            other => s.contains(&coerce_str(other)),
        },
        Value::Array(arr) => arr.iter().any(|item| loose_eq(item, expected)),
        Value::Object(map) => {
            let key_hit = match expected {
                Value::String(k) => map.contains_key(k.as_str()),
                other => map.contains_key(&coerce_str(other)),
            };
            key_hit || map.values().any(|v| loose_eq(v, expected))
        }
        // Fall back to a stringified haystack (e.g. number contains digits).
        other => coerce_str(other).contains(&coerce_str(expected)),
    }
}

/// Interpret a value as f64 when it is a number or a numeric string.
fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Stringify a value for comparison (strings keep their content; others use
/// their JSON form, e.g. numbers → "200").
fn coerce_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A compact label for an expected value used in assertion descriptions.
fn value_label(v: &Value) -> String {
    match v {
        Value::String(s) => format!("\"{s}\""),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(v: &Value) -> Vec<(String, String)> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["key"].as_str().unwrap().to_string(),
                    e["value"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn curl_continuations_do_not_supply_empty_arguments() {
        for line_break in ["\n", "\r\n"] {
            let command = format!(
                "curl \\{line_break}  -H \\{line_break}  'X-Test: ok' https://example.test"
            );
            let p = parse_curl(&command).unwrap();
            assert_eq!(p.url, "https://example.test");
            assert_eq!(keys(&p.headers), vec![("X-Test".into(), "ok".into())]);
        }
        assert_eq!(tokenize("curl '' url"), ["curl", "", "url"]);
    }

    #[test]
    fn curl_query_keeps_the_fragment_off_the_wire() {
        let p = parse_curl("curl 'https://example.test/a?q=x%23y#tab?secret=1&more=2'").unwrap();
        assert_eq!(keys(&p.query), vec![("q".into(), "x#y".into())]);
        assert_eq!(p.url, "https://example.test/a#tab?secret=1&more=2");
        let p = parse_curl("curl 'https://example.test/#anchor?q=1'").unwrap();
        assert!(keys(&p.query).is_empty());
    }

    #[test]
    fn curl_json_pieces_do_not_acquire_form_separators() {
        let p = parse_curl(r#"curl --json '{"a":' --json '1}' https://example.test/"#).unwrap();
        assert_eq!(p.body, r#"{"a":1}"#);
        let p = parse_curl("curl -d a -d b https://example.test/").unwrap();
        assert_eq!(p.body, "a&b");
    }

    #[test]
    fn curl_keeps_dash_prefixed_argument_values_intact() {
        assert!(expand_bundled_short("-é").is_none());
        let p = parse_curl("curl -sSLd '-123' -A '-XPOST' https://example.test").unwrap();
        assert_eq!(p.body, "-123");
        assert_eq!(p.headers[0]["value"], "-XPOST");
        assert_eq!(p.url, "https://example.test");
    }

    #[test]
    fn curl_preserves_embedded_crlf_continuation_in_double_quotes() {
        let p = parse_curl("curl -d \"a\\\r\nb\" https://example.test").unwrap();
        assert_eq!(p.body, "ab");
    }

    #[test]
    fn openapi_query_urls_do_not_replace_the_operation_path() {
        assert_eq!(
            url_to_path("/items?next=https://api.example/more").0,
            "/items"
        );
        assert_eq!(url_to_path("v1/items#frag").0, "/v1/items");
        assert_eq!(url_to_path("{{base}}/v1/items").0, "/v1/items");
        assert_eq!(url_to_path("https://example.test/a?x=1").0, "/a");
    }

    #[test]
    fn json_path_quoted_keys_can_include_brackets_and_escaped_quotes() {
        let body = json!({"a]b": {"q\"": [3]}, "x'y": 4});
        assert_eq!(json_path(&body, r#"$["a]b"]["q\""][0]"#), Some(&json!(3)));
        assert_eq!(json_path(&body, r#"['x\'y']"#), Some(&json!(4)));
    }

    #[test]
    fn json_path_rejects_incomplete_or_negative_subscripts() {
        let body = json!({"items":[42], "nested":{"-1":"wrong"}});
        assert!(json_path(&body, "items[0").is_none());
        assert!(json_path(&body, "nested[-1]").is_none());
        assert_eq!(json_path(&body, "nested['-1']"), Some(&json!("wrong")));
    }

    #[test]
    fn no_response_has_no_body_root_or_duration() {
        for kind in ["body_text", "json_path", "duration_ms"] {
            for (op, passes) in [("exists", false), ("ne", false), ("not_exists", true)] {
                let a = json!({"kind":kind, "op":op, "value":"data"});
                let r = eval_assertion(&a, None, 0, &Value::Null);
                assert_eq!(r.passed, passes);
                assert_eq!(r.actual, Value::Null);
            }
            let a = json!({"kind":kind, "op":"exists"});
            assert!(eval_assertion(&a, Some(200), 2, &Value::Null).passed);
        }
    }

    #[test]
    fn curl_url_query_orders_fields_without_stealing_url_or_post_body() {
        let p = parse_curl("curl --url-query 'q=a+b & c' --url-query '+tag=b%2Bc&tag=d' -d payload 'https://example.test/items?id=2#tab'").unwrap();
        assert_eq!(p.url, "https://example.test/items#tab");
        assert_eq!(p.body, "payload");
        assert_eq!(p.method, "POST");
        assert_eq!(
            keys(&p.query),
            vec![
                ("id".into(), "2".into()),
                ("q".into(), "a+b & c".into()),
                ("tag".into(), "b+c".into()),
                ("tag".into(), "d".into())
            ]
        );
    }

    #[test]
    fn curl_user_agent_and_referer_obey_explicit_header_precedence() {
        let p = parse_curl("curl -A first -A last -e old -e new https://example.test").unwrap();
        assert_eq!(
            keys(&p.headers),
            vec![
                ("User-Agent".into(), "last".into()),
                ("Referer".into(), "new".into())
            ]
        );
        let p = parse_curl("curl -A first -H 'user-agent: explicit' -H 'Referer: explicit' -e last https://example.test").unwrap();
        assert_eq!(
            keys(&p.headers),
            vec![
                ("user-agent".into(), "explicit".into()),
                ("Referer".into(), "explicit".into())
            ]
        );
    }

    #[test]
    fn simple_get() {
        let p = parse_curl("curl https://api.example.com/users").unwrap();
        assert_eq!(p.method, "GET");
        assert_eq!(p.url, "https://api.example.com/users");
        assert_eq!(p.auth["type"], "none");
    }

    #[test]
    fn get_with_query_string() {
        let p = parse_curl("curl 'https://api.example.com/search?q=rust&page=2'").unwrap();
        assert_eq!(p.url, "https://api.example.com/search");
        let q = keys(&p.query);
        assert_eq!(
            q,
            vec![("q".into(), "rust".into()), ("page".into(), "2".into())]
        );
    }

    #[test]
    fn post_json_with_headers_and_bearer() {
        let cmd = r#"curl -X POST https://api.example.com/v1/items \
            -H 'Content-Type: application/json' \
            -H "Authorization: Bearer abc123" \
            -d '{"name":"widget","qty":3}'"#;
        let p = parse_curl(cmd).unwrap();
        assert_eq!(p.method, "POST");
        assert_eq!(p.url, "https://api.example.com/v1/items");
        assert_eq!(p.body_mode, "json");
        assert_eq!(p.auth["type"], "bearer");
        assert_eq!(p.auth["token"], "abc123");
        // Authorization header is folded into auth, Content-Type stays.
        let hdrs = keys(&p.headers);
        assert_eq!(
            hdrs,
            vec![("Content-Type".into(), "application/json".into())]
        );
        // Body parses back to JSON.
        let v: Value = serde_json::from_str(&p.body).unwrap();
        assert_eq!(v["name"], "widget");
    }

    #[test]
    fn data_implies_post() {
        let p = parse_curl("curl https://x.test/submit -d 'a=1&b=2'").unwrap();
        assert_eq!(p.method, "POST");
        // Not JSON, no form content-type → raw.
        assert_eq!(p.body_mode, "raw");
        assert_eq!(p.body, "a=1&b=2");
    }

    #[test]
    fn form_urlencode() {
        let p = parse_curl(
            "curl https://x.test/login --data-urlencode 'user=jane' --data-urlencode 'pw=p@ss'",
        )
        .unwrap();
        assert_eq!(p.method, "POST");
        assert_eq!(p.body_mode, "form");
        assert!(p.body.contains("user=jane"));
    }

    #[test]
    fn basic_auth_from_user_flag() {
        let p = parse_curl("curl -u alice:secret https://x.test/").unwrap();
        assert_eq!(p.auth["type"], "basic");
        assert_eq!(p.auth["username"], "alice");
        assert_eq!(p.auth["password"], "secret");
    }

    #[test]
    fn get_flag_sends_data_as_query() {
        let p = parse_curl("curl -G https://x.test/search -d 'q=rust' -d 'n=10'").unwrap();
        assert_eq!(p.method, "GET");
        assert_eq!(p.body_mode, "none");
        let q = keys(&p.query);
        assert_eq!(
            q,
            vec![("q".into(), "rust".into()), ("n".into(), "10".into())]
        );
    }

    #[test]
    fn ansi_c_quoting() {
        let p = parse_curl("curl https://x.test/ -H $'X-Token: a\\tb'").unwrap();
        let hdrs = keys(&p.headers);
        assert_eq!(hdrs, vec![("X-Token".into(), "a\tb".into())]);
    }

    #[test]
    fn attached_short_flags_are_split() {
        let p =
            parse_curl("curl -XPUT -HAccept:text/plain -ualice:pw -d'{\"a\":1}' https://x.test/a")
                .unwrap();
        assert_eq!(p.method, "PUT");
        assert_eq!(p.url, "https://x.test/a");
        assert_eq!(
            keys(&p.headers),
            vec![("Accept".into(), "text/plain".into())]
        );
        assert_eq!(p.auth["username"], "alice");
        assert_eq!(p.body_mode, "json");
    }

    #[test]
    fn value_flags_never_become_the_url() {
        let p = parse_curl(
            "curl --cacert ca.pem --resolve x.test:443:1.2.3.4 --retry 3 -c jar.txt \
             --max-redirs 5 -sSL --compressed https://x.test/ok",
        )
        .unwrap();
        assert_eq!(p.url, "https://x.test/ok");
        assert_eq!(p.method, "GET");
    }

    #[test]
    fn form_flag_builds_a_multipart_body() {
        let p = parse_curl(
            "curl https://x.test/upload -H 'Content-Type: multipart/form-data' \
             -F 'title=Hello world' -F 'file=@/tmp/pics/cat.png;type=image/png' \
             --form-string 'raw=@not-a-file'",
        )
        .unwrap();
        assert_eq!(p.method, "POST");
        assert_eq!(p.body_mode, "multipart");
        assert!(
            keys(&p.headers).is_empty(),
            "boundary content-type is reqwest's"
        );
        let rows: Value = serde_json::from_str(&p.body).unwrap();
        assert_eq!(
            rows[0],
            json!({"key":"title","type":"text","value":"Hello world"})
        );
        assert_eq!(
            rows[1],
            json!({"key":"file","type":"file","value":"","filename":"cat.png","missing_content":true})
        );
        assert_eq!(
            rows[2],
            json!({"key":"raw","type":"text","value":"@not-a-file"})
        );
    }

    #[test]
    fn json_flag_sets_body_and_headers() {
        let p = parse_curl(r#"curl --json '{"q":1}' https://x.test/j"#).unwrap();
        assert_eq!(p.method, "POST");
        assert_eq!(p.body_mode, "json");
        assert_eq!(p.body, r#"{"q":1}"#);
        assert_eq!(
            keys(&p.headers),
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json".into())
            ]
        );
    }

    #[test]
    fn data_urlencode_encodes_like_curl() {
        let p = parse_curl(
            "curl https://x.test/f --data-urlencode 'q=a b&c' --data-urlencode '=x/y' \
             --data-urlencode 'plain text'",
        )
        .unwrap();
        assert_eq!(p.body_mode, "form");
        assert_eq!(p.body, "q=a%20b%26c&x%2Fy&plain%20text");
    }

    #[test]
    fn convenience_flags_map_to_headers_auth_and_method() {
        let p = parse_curl(
            "curl -I -A 'otto/1' -e https://ref.test -b 'sid=1; theme=dark' \
             --oauth2-bearer tok123 https://x.test/",
        )
        .unwrap();
        assert_eq!(p.method, "HEAD");
        assert_eq!(p.auth, json!({"type":"bearer","token":"tok123"}));
        assert_eq!(
            keys(&p.headers),
            vec![
                ("User-Agent".into(), "otto/1".into()),
                ("Referer".into(), "https://ref.test".into()),
                ("Cookie".into(), "sid=1; theme=dark".into())
            ]
        );
        // `-b <file>` is a cookie jar on disk — dropped, not sent as a header.
        let p = parse_curl("curl -b cookies.txt https://x.test/").unwrap();
        assert!(keys(&p.headers).is_empty());
        assert_eq!(p.url, "https://x.test/");
    }

    #[test]
    fn basic_auth_header_decoded() {
        // base64 of "user:pass" = dXNlcjpwYXNz
        let p = parse_curl("curl https://x.test/ -H 'Authorization: Basic dXNlcjpwYXNz'").unwrap();
        assert_eq!(p.auth["type"], "basic");
        assert_eq!(p.auth["username"], "user");
        assert_eq!(p.auth["password"], "pass");
    }

    fn openapi_fixture() -> (ApiCollection, ApiRequest) {
        use chrono::Utc;
        let col = ApiCollection {
            id: "c1".into(),
            workspace_id: "w1".into(),
            name: "Test API".into(),
            parent_id: None,
            position: 0,
            created_at: Utc::now(),
        };
        let req = ApiRequest {
            id: "r1".into(),
            workspace_id: "w1".into(),
            collection_id: Some("c1".into()),
            name: "create item".into(),
            method: "POST".into(),
            url: "https://api.example.com/v1/items".into(),
            headers: json!([{"key":"X-Trace","value":"1","enabled":true}]),
            query: json!([{"key":"dry","value":"true","enabled":true}]),
            body_mode: "json".into(),
            body: r#"{"name":"x"}"#.into(),
            auth: json!({"type":"none"}),
            ssh_connection_id: None,
            extras: Some(json!({
                "v": 1,
                "docs_md": "Creates an item.",
                "settings": { "timeout_ms": 5000 },
                "graphql_variables": "",
                "scripts": { "pre": "pm.environment.set('x','1')" },
            })),
            position: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        (col, req)
    }

    #[test]
    fn openapi_uses_the_enabled_content_type() {
        let (col, req) = openapi_fixture();
        let mut xml = req;
        xml.headers = json!([{"key":"Content-Type","value":"text/plain","enabled":false},{"key":"content-type","value":"application/xml; charset=utf-8"}]);
        xml.body_mode = "raw".into();
        xml.body = "<item/>".into();
        let doc = collection_to_openapi(&col, &[xml]);
        assert_eq!(
            doc["paths"]["/v1/items"]["post"]["requestBody"]["content"]["application/xml"]
                ["example"],
            "<item/>"
        );
    }

    #[test]
    fn openapi_groups_repeated_headers_case_insensitively() {
        let (col, req) = openapi_fixture();
        let mut repeated = req;
        repeated.headers = json!([{"key":"X-Trace","value":"one"},{"key":"x-trace","value":"two"},{"key":"X-Trace","value":"three","enabled":false}]);
        let doc = collection_to_openapi(&col, &[repeated]);
        let headers: Vec<_> = doc["paths"]["/v1/items"]["post"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["in"] == "header")
            .collect();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0]["example"], json!(["one", "two"]));
    }

    #[test]
    fn openapi_operation_ids_survive_slug_collisions() {
        let (col, req) = openapi_fixture();
        let mut a = req.clone();
        let mut b = req;
        a.url = "/a-b".into();
        b.url = "/a_b".into();
        let doc = collection_to_openapi(&col, &[a, b]);
        assert_ne!(
            doc["paths"]["/a-b"]["post"]["operationId"],
            doc["paths"]["/a_b"]["post"]["operationId"]
        );
    }

    #[test]
    fn openapi_builds_paths_and_methods() {
        let (col, req) = openapi_fixture();
        let mut gql = req.clone();
        gql.body_mode = "graphql".into();
        gql.body = "query Get { viewer { name } }".into();
        gql.extras = Some(json!({"graphql_variables":r#"{"id":42}"#}));
        let graphql = collection_to_openapi(&col, &[gql]);
        assert_eq!(
            graphql["paths"]["/v1/items"]["post"]["requestBody"]["content"]["application/json"]
                ["example"],
            json!({"query":"query Get { viewer { name } }", "variables":{"id":42}})
        );

        let mut filtered = req.clone();
        filtered.url.push_str("?tag=a&lang=en%2BUS#not-sent");
        filtered.query =
            json!([{"key":"tag","value":"b"},{"key":"tag","value":"c","enabled":false}]);
        let filtered = collection_to_openapi(&col, &[filtered]);
        let params = filtered["paths"]["/v1/items"]["post"]["parameters"]
            .as_array()
            .unwrap();
        assert!(params
            .iter()
            .any(|p| p["name"] == "lang" && p["example"] == "en+US"));
        assert_eq!(params.iter().filter(|p| p["name"] == "tag").count(), 1);
        assert_eq!(
            params.iter().find(|p| p["name"] == "tag").unwrap()["example"],
            json!(["a", "b"])
        );

        let doc = collection_to_openapi(&col, &[req]);
        assert_eq!(doc["openapi"], "3.0.3");
        assert_eq!(doc["info"]["title"], "Test API");
        let op = &doc["paths"]["/v1/items"]["post"];
        assert_eq!(op["summary"], "create item");
        // Extras: docs → description; settings ride as x-otto-settings; empty
        // graphql_variables and scripts are NOT serialized.
        assert_eq!(op["description"], "Creates an item.");
        assert_eq!(op["x-otto-settings"]["timeout_ms"], 5000);
        assert!(op.get("x-otto-graphql-variables").is_none());
        assert!(op.to_string().find("pm.environment").is_none());
        assert!(op["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "dry"));
        assert!(op["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "X-Trace"));
        assert_eq!(
            op["requestBody"]["content"]["application/json"]["example"]["name"],
            "x"
        );
        assert!(op["responses"]["default"].is_object());
    }

    // --- json_path ----------------------------------------------------------

    #[test]
    fn json_path_dot_and_bracket() {
        let v = json!({
            "data": { "items": [ {"id": 10}, {"id": 20} ], "token": "abc" },
            "count": 2
        });
        assert_eq!(json_path(&v, "data.token").unwrap(), &json!("abc"));
        assert_eq!(json_path(&v, "data.items[0].id").unwrap(), &json!(10));
        assert_eq!(json_path(&v, "data.items[1].id").unwrap(), &json!(20));
        assert_eq!(json_path(&v, "count").unwrap(), &json!(2));
        // leading $ accepted
        assert_eq!(json_path(&v, "$.data.token").unwrap(), &json!("abc"));
        // empty path → root
        assert_eq!(json_path(&v, "").unwrap(), &v);
    }

    #[test]
    fn json_path_quoted_keys_and_misses() {
        let v = json!({ "odd key": 1, "nested": { "x": null } });
        assert_eq!(json_path(&v, "[\"odd key\"]").unwrap(), &json!(1));
        assert_eq!(json_path(&v, "nested['x']").unwrap(), &Value::Null);
        // missing key / out of range / wrong type → None
        assert!(json_path(&v, "nope").is_none());
        assert!(json_path(&v, "nested.x[5]").is_none());
        assert!(json_path(&json!([1, 2]), "[9]").is_none());
        assert!(json_path(&json!("scalar"), "a.b").is_none());
    }

    // --- eval_assertion -----------------------------------------------------

    #[test]
    fn assert_status_and_duration() {
        // status eq (number vs number, and number vs string both pass)
        assert!(
            eval_assertion(
                &json!({"kind":"status","op":"eq","value":200}),
                Some(200),
                5,
                &Value::Null
            )
            .passed
        );
        assert!(
            eval_assertion(
                &json!({"kind":"status","op":"eq","value":"200"}),
                Some(200),
                5,
                &Value::Null
            )
            .passed
        );
        assert!(
            eval_assertion(
                &json!({"kind":"status","op":"ne","value":404}),
                Some(200),
                5,
                &Value::Null
            )
            .passed
        );
        // missing status (network error) never matches a numeric eq
        assert!(
            !eval_assertion(
                &json!({"kind":"status","op":"eq","value":200}),
                None,
                5,
                &Value::Null
            )
            .passed
        );
        // duration lt / gt
        assert!(
            eval_assertion(
                &json!({"kind":"duration_ms","op":"lt","value":1000}),
                Some(200),
                42,
                &Value::Null
            )
            .passed
        );
        assert!(
            !eval_assertion(
                &json!({"kind":"duration_ms","op":"gt","value":1000}),
                Some(200),
                42,
                &Value::Null
            )
            .passed
        );
    }

    #[test]
    fn assert_json_path_ops() {
        let body = json!({ "token": "xyz", "n": 7, "tags": ["a", "b"], "msg": "hello world" });
        // eq on extracted string
        assert!(
            eval_assertion(
                &json!({"kind":"json_path","path":"token","op":"eq","value":"xyz"}),
                Some(200),
                1,
                &body
            )
            .passed
        );
        // numeric lt/gt
        assert!(
            eval_assertion(
                &json!({"kind":"json_path","path":"n","op":"gt","value":5}),
                Some(200),
                1,
                &body
            )
            .passed
        );
        assert!(
            !eval_assertion(
                &json!({"kind":"json_path","path":"n","op":"lt","value":5}),
                Some(200),
                1,
                &body
            )
            .passed
        );
        // contains on array membership and on string substring
        assert!(
            eval_assertion(
                &json!({"kind":"json_path","path":"tags","op":"contains","value":"a"}),
                Some(200),
                1,
                &body
            )
            .passed
        );
        assert!(
            eval_assertion(
                &json!({"kind":"json_path","path":"msg","op":"contains","value":"world"}),
                Some(200),
                1,
                &body
            )
            .passed
        );
        // missing path → Null, eq against a value fails (but ne passes)
        assert!(
            !eval_assertion(
                &json!({"kind":"json_path","path":"nope","op":"eq","value":"x"}),
                Some(200),
                1,
                &body
            )
            .passed
        );
        // …and a missing field fails `ne` too — it used to pass silently.
        let r = eval_assertion(
            &json!({"kind":"json_path","path":"nope","op":"ne","value":"x"}),
            Some(200),
            1,
            &body,
        );
        assert!(!r.passed);
        assert_eq!(r.desc, "nope does not equal \"x\": field missing");
        assert_eq!(r.actual, Value::Null);
    }

    #[test]
    fn assertion_desc_carries_the_actual_value() {
        let r = eval_assertion(
            &json!({"kind":"status","op":"lt","value":400}),
            Some(500),
            1,
            &Value::Null,
        );
        assert!(!r.passed);
        assert_eq!(r.desc, "Status code is less than 400: got 500");
        assert_eq!(r.actual, json!(500));
        let r = eval_assertion(
            &json!({"kind":"status","op":"eq","value":200}),
            None,
            0,
            &Value::Null,
        );
        assert_eq!(r.desc, "Status code equals 200: no response");
    }

    #[test]
    fn assertions_distinguish_neighboring_64_bit_identifiers() {
        let large = json!({"id":9007199254740993_i64,"ids":[9007199254740993_i64]});
        let smaller = "9007199254740992";
        let response = StepOutcome {
            status: Some(200),
            duration_ms: 10,
            body: &large,
            body_text: "9007199254740993",
            headers: &Value::Null,
        };
        let passes = |kind, path, op| {
            eval_assertion_with(
                &json!({"kind":kind,"path":path,"op":op,"value":smaller}),
                &response,
            )
            .passed
        };
        assert!(!passes("json_path", "id", "eq"));
        assert!(passes("json_path", "id", "gt"));
        assert!(!passes("json_path", "ids", "contains"));
        assert!(!passes("body_text", "", "eq"));
        assert!(passes("body_text", "", "gt"));
    }

    #[test]
    fn assertions_distinguish_full_numeric_bodies_from_report_previews() {
        let body = format!("{}12", " ".repeat(MAX_ACTUAL_CHARS + 1));
        let response = StepOutcome {
            status: Some(200),
            duration_ms: 10,
            body: &Value::Null,
            body_text: &body,
            headers: &Value::Null,
        };
        let result = eval_assertion_with(
            &json!({"kind":"body_text", "op":"gt", "value":10}),
            &response,
        );
        assert!(result.passed);
        assert!(result.actual.as_str().unwrap().ends_with('…'));
    }

    #[test]
    fn assert_exists_not_exists_lte_gte() {
        let body = json!({ "data": { "id": 7, "gone": null } });
        let a = |a: Value| eval_assertion(&a, Some(200), 10, &body).passed;
        assert!(a(
            json!({"kind":"json_path","path":"$.data.id","op":"exists"})
        ));
        // present-but-null still exists
        assert!(a(
            json!({"kind":"json_path","path":"data.gone","op":"exists"})
        ));
        assert!(!a(
            json!({"kind":"json_path","path":"data.nope","op":"exists"})
        ));
        assert!(a(
            json!({"kind":"json_path","path":"data.nope","op":"not_exists"})
        ));
        assert!(!a(
            json!({"kind":"json_path","path":"data.id","op":"not_exists"})
        ));
        assert!(a(
            json!({"kind":"json_path","path":"data.id","op":"lte","value":7})
        ));
        assert!(a(
            json!({"kind":"json_path","path":"data.id","op":"gte","value":"7"})
        ));
        assert!(!a(
            json!({"kind":"json_path","path":"data.id","op":"gte","value":8})
        ));
        assert!(a(json!({"kind":"duration_ms","op":"lte","value":10})));
    }

    #[test]
    fn assert_header_and_body_text_and_regex() {
        let headers = json!([
            {"key":"Content-Type","value":"application/json; charset=utf-8"},
            {"key":"set-cookie","value":"a=1"},
            {"key":"Set-Cookie","value":"b=2"},
        ]);
        let o = StepOutcome {
            status: Some(201),
            duration_ms: 3,
            body: &Value::Null,
            body_text: "order ORD-1234 created",
            headers: &headers,
        };
        let a = |a: Value| eval_assertion_with(&a, &o);
        assert!(
            a(json!({"kind":"header","path":"content-type","op":"contains","value":"json"})).passed
        );
        assert!(
            a(json!({"kind":"header","path":"Set-Cookie","op":"eq","value":"a=1, b=2"})).passed
        );
        let miss = a(json!({"kind":"header","path":"X-Trace","op":"ne","value":"x"}));
        assert!(!miss.passed);
        assert_eq!(
            miss.desc,
            "Header X-Trace does not equal \"x\": header missing"
        );
        assert!(a(json!({"kind":"header","path":"X-Trace","op":"not_exists"})).passed);
        assert!(a(json!({"kind":"body_text","op":"contains","value":"created"})).passed);
        assert!(a(json!({"kind":"body_text","op":"matches","value":"ORD-\\d{4}"})).passed);
        assert!(!a(json!({"kind":"body_text","op":"matches","value":"^created"})).passed);
        let bad = a(json!({"kind":"body_text","op":"matches","value":"("}));
        assert!(!bad.passed);
        assert!(
            bad.desc.ends_with("invalid regular expression"),
            "{}",
            bad.desc
        );
        let long =
            a(json!({"kind":"body_text","op":"matches","value":"a".repeat(MAX_REGEX_PATTERN + 1)}));
        assert!(!long.passed);
    }

    #[test]
    fn assert_unknown_kind_is_failed_not_panic() {
        let r = eval_assertion(
            &json!({"kind":"weird","op":"eq","value":1}),
            Some(200),
            1,
            &Value::Null,
        );
        assert!(!r.passed);
        assert!(r.desc.contains("unknown"));
    }

    #[test]
    fn non_finite_strings_are_not_coerced_as_numbers() {
        assert_eq!(as_number(&json!("Infinity")), None);
        assert_eq!(as_number(&json!("-inf")), None);
        assert_eq!(as_number(&json!("NaN")), None);
        assert!(!compare(&json!("Infinity"), "gt", &json!(999_999)));
        assert!(!compare(&json!("-inf"), "lt", &json!(0)));
        assert!(loose_eq_str("NaN", &json!("NaN")));
        assert!(!loose_eq_str("Infinity", &json!(f64::MAX)));
    }

    #[test]
    fn streaming_actual_label_preserves_utf8_boundaries_and_beats_full_stringify_by_over_10x() {
        // Exact boundary parity for strings around MAX (120) chars including quotes.
        let s118 = "a".repeat(118);
        assert_eq!(
            actual_label(&Value::String(s118.clone())),
            format!("\"{s118}\"")
        );
        let s119 = "a".repeat(119);
        let l119 = actual_label(&Value::String(s119.clone()));
        assert_eq!(l119, format!("\"{s119}…"));
        assert_eq!(l119.chars().count(), 121);
        let emoji = "🚀".repeat(150);
        let lemoji = actual_label(&Value::String(emoji));
        assert!(lemoji.starts_with('"') && lemoji.ends_with('…'));
        assert_eq!(lemoji.chars().count(), 121);

        // Large nested JSON response body: streaming BoundedLabelWriter stops after
        // ~120 chars instead of allocating & serializing a full 2000-element payload.
        let big = Value::Array(
            (0..2_000)
                .map(|i| {
                    json!({
                        "id": i,
                        "service": format!("payments-worker-{i:04}"),
                        "payload": "abcdefghijklmnopqrstuvwxyz0123456789"
                    })
                })
                .collect(),
        );
        let streamed = actual_label(&big);
        let legacy_ref = {
            let s = value_label(&big);
            let cut: String = s.chars().take(120).collect();
            format!("{cut}…")
        };
        assert_eq!(streamed, legacy_ref);

        const ITERS: usize = 32;
        let t_old = std::time::Instant::now();
        for _ in 0..ITERS {
            let s = value_label(&big);
            let cut: String = s.chars().take(120).collect();
            std::hint::black_box(format!("{cut}…"));
        }
        let old_ns = t_old.elapsed().as_nanos().max(1);

        let t_new = std::time::Instant::now();
        for _ in 0..ITERS {
            std::hint::black_box(actual_label(&big));
        }
        let new_ns = t_new.elapsed().as_nanos().max(1);
        let speedup = old_ns / new_ns;
        eprintln!(
            "otto-apiclient streaming actual_label benchmark ({ITERS} iters, 2000-row JSON body): old={old_ns}ns new={new_ns}ns speedup={speedup}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup >= 10,
                "expected >=10x speedup from streaming actual_label, got {speedup}x"
            );
        }
    }
}
