//! API-client secret handling: Keychain-backed auth members and environment
//! variables (see docs/superpowers/specs/2026-07-04-api-client-durability-secrets-design.md §B).
//!
//! Rows keep structure, the Keychain keeps values. A secret member of an
//! `auth` object is replaced in SQLite by a `{"$secret": "<ref>"}` marker;
//! the value lives in one Keychain entry per request/environment:
//! `otto.api.request.<request_id>` / `otto.api.env.<env_id>` /
//! `otto.api.saved.<part_id>` (a saved login), each a flat JSON
//! map `member → value`. Markers resolve ONLY at execute time (here), never in
//! any export path — exporters read the stored rows and see markers.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine;
use chrono::{DateTime, Utc};
use otto_core::api::ApiResponse;
use otto_core::secrets::SecretStore;
use serde_json::{json, Map, Value};

/// Serialize the two-store request credential mutation across Save, secure-all,
/// delete and OAuth completion. Weak entries do not retain deleted request ids.
pub async fn request_guard(id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static LOCKS: otto_core::keyed_lock::KeyedLocks<String> =
        otto_core::keyed_lock::KeyedLocks::new();
    LOCKS.lock(id).await
}

/// Marker field name inside a `{"$secret": "<ref>"}` object.
pub const MARKER_KEY: &str = "$secret";
/// Mask used in every API-client shape that must not expose credentials.
pub const MASK: &str = "***";
/// Redaction placeholder written into history snapshots.
pub const REDACTED: &str = MASK;

pub fn request_ref(request_id: &str) -> String {
    format!("otto.api.request.{request_id}")
}

pub fn env_ref(env_id: &str) -> String {
    format!("otto.api.env.{env_id}")
}

/// What the `signing_key` marker of a request's `jwt` login names. The value is
/// in the request's own Keychain entry ([`entry_ref`]); the marker reads
/// differently so that a build without this login refuses the request
/// ("unsupported secret ref") instead of sending it with no login at all.
pub fn signing_ref(request_id: &str) -> String {
    format!("{SIGNING_PREFIX}{request_id}")
}

/// The Keychain entry of a saved login. Its blob holds the secret members and
/// the hosts a person let them go to ([`sent_hosts`]), and no bound url.
pub fn saved_ref(part_id: &str) -> String {
    format!("{SAVED_PREFIX}{part_id}")
}

const REQUEST_PREFIX: &str = "otto.api.request.";
const SIGNING_PREFIX: &str = "otto.api.signing.";
const SAVED_PREFIX: &str = "otto.api.saved.";

/// The entity id inside a request's ref, if `r` is one.
pub fn parse_request_ref(r: &str) -> Option<&str> {
    r.strip_prefix(REQUEST_PREFIX)
        .or_else(|| r.strip_prefix(SIGNING_PREFIX))
        .filter(|s| !s.is_empty())
}

/// The id of the saved login `r` names, if it is such a ref.
pub fn parse_saved_ref(r: &str) -> Option<&str> {
    r.strip_prefix(SAVED_PREFIX).filter(|s| !s.is_empty())
}

/// The Keychain entry holding the value of a marker for `r`.
pub(crate) fn entry_ref(r: &str) -> String {
    match r.strip_prefix(SIGNING_PREFIX) {
        Some(id) => request_ref(id),
        None => r.to_string(),
    }
}

/// The marker ref of `member` in an auth object whose Keychain entry is `own_ref`.
fn member_ref(own_ref: &str, member: &str) -> String {
    match own_ref.strip_prefix(REQUEST_PREFIX) {
        Some(id) if member == "signing_key" => signing_ref(id),
        _ => own_ref.to_string(),
    }
}

/// Which members of an `auth` object are secrets, per auth type.
pub fn secret_members(auth_type: &str) -> &'static [&'static str] {
    match auth_type {
        "bearer" => &["token"],
        "basic" => &["password"],
        "api_key" => &["value"],
        "oauth2" => &["client_secret", "refresh_token", "password", "access_token"],
        "jwt" => &["signing_key"],
        _ => &[],
    }
}

/// `Some(ref)` when `v` is a `{"$secret": "<ref>"}` marker object.
pub fn marker_ref(v: &Value) -> Option<&str> {
    v.as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.get(MARKER_KEY))
        .and_then(Value::as_str)
}

pub fn make_marker(r: &str) -> Value {
    json!({ MARKER_KEY: r })
}

/// Member of a stored request's `auth` beside its link to a saved login
/// (`extras.saved.auth`): a marker naming that login. The build before saved
/// logins ignores the link, and by this marker refuses to send the request
/// instead of sending it without its login. Only the daemon writes it.
pub const SAVED_GUARD: &str = "saved";

/// `auth` for a stored request, with the guard it needs: the one of its link to
/// `login`; or, for a `jwt` login of its own without a key, one that names
/// nothing. The build before it does not know that login either, and has no
/// `signing_key` marker to refuse.
pub fn with_saved_guard(auth: Value, login: Option<&str>) -> Value {
    let mut map = match without_guard(auth) {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        other => return other,
    };
    let guard = match login {
        Some(id) => Some(saved_ref(id)),
        None => lacks_signing_key(&map).then(|| SIGNING_PREFIX.to_string()),
    };
    if let Some(guard) = guard {
        map.insert(SAVED_GUARD.into(), make_marker(&guard));
    }
    Value::Object(map)
}

/// `auth` without the daemon's guard.
pub fn without_guard(mut auth: Value) -> Value {
    if let Some(map) = auth.as_object_mut() {
        map.remove(SAVED_GUARD);
    }
    auth
}

fn lacks_signing_key(auth: &Map<String, Value>) -> bool {
    auth.get("type").and_then(Value::as_str) == Some("jwt")
        && match auth.get("signing_key") {
            None | Some(Value::Null) => true,
            Some(Value::String(key)) => key.is_empty(),
            Some(_) => false,
        }
}

/// The saved login `auth`'s guard names.
pub fn saved_guard(auth: &Value) -> Option<&str> {
    parse_saved_ref(marker_ref(auth.get(SAVED_GUARD)?)?)
}

/// Whether `text` is one `{{NAME}}` and nothing else: it names where a
/// secret is, and is none itself.
pub fn is_placeholder(text: &str) -> bool {
    text.trim()
        .strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
        .is_some_and(|name| !name.trim().is_empty() && !name.contains(['{', '}']))
}

/// Split plaintext secret members out of `auth` for persistence (lazy
/// migration on save).
///
/// Returns `(auth_with_markers, blob)`:
/// - a plaintext non-empty secret member moves into `blob` and becomes a
///   marker referencing `own_ref`;
/// - an existing marker for `own_ref` keeps the member's previously stored
///   value (carried over from `existing_blob`); a marker referencing anything
///   else is rejected (prevents grafting another entity's ref onto this row);
/// - empty/absent members simply drop out of the blob.
///
/// An empty returned blob means the Keychain entry should be deleted.
///
/// A blob that carries a stored value forward keeps the url its secrets are
/// bound to ([`bound_url`]) unchanged — moving it is
/// [`split_auth_secrets_for_save`]'s decision, never a side effect of an edit.
pub fn split_auth_secrets(
    auth: &Value,
    own_ref: &str,
    existing_blob: &BTreeMap<String, String>,
) -> Result<(Value, BTreeMap<String, String>), String> {
    let (out, mut blob, carried) = split_members(auth, own_ref, existing_blob)?;
    // Only a value carried forward keeps its binding; freshly typed values
    // start unrecorded (bound to the request's url, see the engine's
    // `marker_bound_host`) until a person's save or send records one.
    if let Some(url) = bound_url(existing_blob).filter(|_| carried) {
        set_bound_url(&mut blob, url);
    }
    carry_sent_hosts(existing_blob, &mut blob);
    Ok((out, blob))
}

/// [`split_auth_secrets`] for a save of the request whose url is `saved_url`,
/// recording where its secrets may be sent ([`bound_url`]):
/// - every stored value is new (typed in this save) → bound to `saved_url`:
///   whoever supplies a secret decides where it goes;
/// - a person's save (`by_person`) → bound to `saved_url` (this is also how a
///   legacy blob with no recorded url gets one);
/// - an agent's save that carries an existing value forward → the recorded
///   url is kept, so an agent moving the url can't move the secret with it.
pub fn split_auth_secrets_for_save(
    auth: &Value,
    own_ref: &str,
    existing_blob: &BTreeMap<String, String>,
    saved_url: &str,
    by_person: bool,
) -> Result<(Value, BTreeMap<String, String>), String> {
    let (out, mut blob, carried) = split_members(auth, own_ref, existing_blob)?;
    if blob.is_empty() {
        return Ok((out, blob));
    }
    if !carried || by_person {
        set_bound_url(&mut blob, saved_url);
    } else if let Some(url) = bound_url(existing_blob) {
        set_bound_url(&mut blob, url);
    }
    carry_sent_hosts(existing_blob, &mut blob);
    Ok((out, blob))
}

/// Blob key prefix that records the url a request's secrets are bound to:
/// `"$bound_url:<url>" → ""`. The url sits in the KEY with an empty value, so
/// paths that scrub every blob VALUE out of their output never mask it, and
/// [`resolve_auth_markers`] (which reads members by name) never sees it.
pub const BOUND_URL_PREFIX: &str = "$bound_url:";

/// The url (raw, `{{vars}}` unresolved) this blob's secrets are bound to;
/// `None` for a legacy blob saved before bindings were recorded.
pub fn bound_url(blob: &BTreeMap<String, String>) -> Option<&str> {
    blob.keys().find_map(|k| k.strip_prefix(BOUND_URL_PREFIX))
}

/// Record (or replace) the url this blob's secrets are bound to. A NEW url
/// drops the hosts a person's sends resolved the old one to ([`sent_hosts`]).
pub fn set_bound_url(blob: &mut BTreeMap<String, String>, url: &str) {
    if bound_url(blob) != Some(url) {
        blob.retain(|k, _| !k.starts_with(SENT_HOST_PREFIX));
    }
    blob.retain(|k, _| !k.starts_with(BOUND_URL_PREFIX));
    blob.insert(format!("{BOUND_URL_PREFIX}{url}"), String::new());
}

/// Blob key prefix recording a host a PERSON's send resolved the bound url
/// to: `"$sent_host:<host>" → ""` (key-only, like [`BOUND_URL_PREFIX`]). An
/// agent's send may reach these hosts only — a `{{base}}` url does not follow
/// the environment an agent selects (see the engine's `agent_marker_hosts`).
pub const SENT_HOST_PREFIX: &str = "$sent_host:";

/// The hosts a person's sends resolved this blob's bound url to.
pub fn sent_hosts(blob: &BTreeMap<String, String>) -> BTreeSet<String> {
    blob.keys()
        .filter_map(|k| k.strip_prefix(SENT_HOST_PREFIX))
        .map(str::to_string)
        .collect()
}

/// Record `host` as one a person's send reached; `true` when it is new.
pub fn add_sent_host(blob: &mut BTreeMap<String, String>, host: &str) -> bool {
    blob.insert(format!("{SENT_HOST_PREFIX}{host}"), String::new())
        .is_none()
}

/// Copy the recorded sent hosts of `existing` into a rebuilt `blob` when both
/// are bound to the same url (a save that kept the binding keeps them).
fn carry_sent_hosts(existing: &BTreeMap<String, String>, blob: &mut BTreeMap<String, String>) {
    if bound_url(blob).is_some() && bound_url(blob) == bound_url(existing) {
        for host in sent_hosts(existing) {
            add_sent_host(blob, &host);
        }
    }
}

/// Whether the blob holds any secret value (not just its binding).
pub fn has_secret_values(blob: &BTreeMap<String, String>) -> bool {
    blob.keys()
        .any(|k| !k.starts_with(BOUND_URL_PREFIX) && !k.starts_with(SENT_HOST_PREFIX))
}

/// The member split behind [`split_auth_secrets`]; the flag says whether any
/// stored value was carried forward from `existing_blob` (a marker kept).
fn split_members(
    auth: &Value,
    own_ref: &str,
    existing_blob: &BTreeMap<String, String>,
) -> Result<(Value, BTreeMap<String, String>, bool), String> {
    let Some(obj) = auth.as_object() else {
        return Ok((auth.clone(), BTreeMap::new(), false));
    };
    let mut carried = false;
    let auth_type = obj.get("type").and_then(Value::as_str).unwrap_or("none");
    let members = secret_members(auth_type);
    let mut out = obj.clone();
    let mut blob: BTreeMap<String, String> = BTreeMap::new();
    for member in members {
        let own_ref = member_ref(own_ref, member);
        match obj.get(*member) {
            // A saved login keeps the NAME of an environment secret in sight;
            // the send fills it in under that secret's own host rule.
            Some(Value::String(s)) if is_placeholder(s) && parse_saved_ref(&own_ref).is_some() => {}
            Some(Value::String(s)) if !s.is_empty() => {
                blob.insert((*member).to_string(), s.clone());
                out.insert((*member).to_string(), make_marker(&own_ref));
            }
            Some(v) => {
                if let Some(r) = marker_ref(v) {
                    if r != own_ref {
                        return Err(format!(
                            "auth member '{member}' references a foreign secret ref"
                        ));
                    }
                    match existing_blob.get(*member) {
                        // Marker kept → carry the stored value forward.
                        Some(prev) => {
                            blob.insert((*member).to_string(), prev.clone());
                            carried = true;
                        }
                        // Dangling marker (no stored value) → clear the field.
                        None => {
                            out.insert((*member).to_string(), Value::String(String::new()));
                        }
                    }
                }
            }
            None => {}
        }
    }
    Ok((Value::Object(out), blob, carried))
}

/// Resolve every `{"$secret": …}` marker in `auth` in-memory, right before
/// send. `allowed_request_ids`: a request-ref marker must name one of these —
/// requests whose workspace the caller already verified (usually exactly
/// one); any other ref is rejected. Values come
/// from the Keychain blob; a missing member resolves to "".
pub fn resolve_auth_markers(
    secrets: &dyn SecretStore,
    auth: &mut Value,
    allowed_request_ids: &[String],
) -> Result<(), String> {
    let Some(obj) = auth.as_object_mut() else {
        return Ok(());
    };
    // Collect the fields to rewrite first (avoid aliasing the map borrow).
    let marked: Vec<(String, String)> = obj
        .iter()
        .filter_map(|(k, v)| marker_ref(v).map(|r| (k.clone(), r.to_string())))
        .collect();
    if marked.is_empty() {
        return Ok(());
    }
    // All markers in one auth object share one ref; load each blob once.
    let allowed: std::collections::HashSet<&str> =
        allowed_request_ids.iter().map(String::as_str).collect();
    let mut blobs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (field, r) in &marked {
        let rid = parse_request_ref(r)
            .ok_or_else(|| format!("auth member '{field}' has an unsupported secret ref"))?;
        if !allowed.contains(rid) {
            return Err(format!(
                "auth member '{field}' references a secret outside this workspace"
            ));
        }
        if !blobs.contains_key(r) {
            blobs.insert(r.clone(), load_blob(secrets, &entry_ref(r)));
        }
    }
    for (field, r) in marked {
        let value = blobs
            .get(&r)
            .and_then(|b| b.get(&field))
            .cloned()
            .unwrap_or_default();
        obj.insert(field, Value::String(value));
    }
    Ok(())
}

/// Redact secret members (plaintext AND markers) of an auth object for the
/// history snapshot. Non-object / typeless auth passes through unchanged.
pub fn redact_auth(auth: &Value) -> Value {
    let Some(obj) = auth.as_object() else {
        return auth.clone();
    };
    let auth_type = obj.get("type").and_then(Value::as_str).unwrap_or("none");
    let mut out = obj.clone();
    out.remove(SAVED_GUARD);
    for member in secret_members(auth_type) {
        match obj.get(*member) {
            Some(Value::String(s)) if !s.is_empty() => {
                out.insert((*member).to_string(), Value::String(REDACTED.into()));
            }
            Some(v) if marker_ref(v).is_some() => {
                out.insert((*member).to_string(), Value::String(REDACTED.into()));
            }
            _ => {}
        }
    }
    Value::Object(out)
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

/// Heuristic used by `secure-all` to decide an environment variable is
/// secret-shaped by NAME (the value itself is never inspected).
pub fn secret_shaped(key: &str) -> bool {
    contains_ascii_ci(key, b"token")
        || contains_ascii_ci(key, b"secret")
        || contains_ascii_ci(key, b"passw")
        || contains_ascii_ci(key, b"apikey")
        || contains_ascii_ci(key, b"api_key")
        || contains_ascii_ci(key, b"api-key")
        || contains_ascii_ci(key, b"authorization")
        || contains_ascii_ci(key, b"credential")
}

/// Whether a header/query-row key commonly carries a credential.
pub fn sensitive_header_key(key: &str) -> bool {
    if secret_shaped(key) {
        return true;
    }
    key.eq_ignore_ascii_case("authorization")
        || key.eq_ignore_ascii_case("proxy-authorization")
        || key.eq_ignore_ascii_case("cookie")
        || key.eq_ignore_ascii_case("set-cookie")
        || key.eq_ignore_ascii_case("x-api-key")
        || key.eq_ignore_ascii_case("x-auth-token")
}

/// Mask values in `[{key,value,enabled}]` rows whose keys are secret-shaped.
pub fn mask_kv_rows(rows: &Value) -> Value {
    let Some(items) = rows.as_array() else {
        return rows.clone();
    };
    Value::Array(
        items
            .iter()
            .map(|item| {
                let mut item = item.clone();
                if item
                    .get("key")
                    .and_then(Value::as_str)
                    .is_some_and(sensitive_header_key)
                {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("value".into(), Value::String(MASK.into()));
                    }
                }
                item
            })
            .collect(),
    )
}

/// Mask values in an environment-variable object whose keys are secret-shaped.
pub fn mask_variables(vars: &Value) -> Value {
    let Some(obj) = vars.as_object() else {
        return vars.clone();
    };
    Value::Object(
        obj.iter()
            .map(|(key, value)| {
                let value = if secret_shaped(key) {
                    Value::String(MASK.into())
                } else {
                    value.clone()
                };
                (key.clone(), value)
            })
            .collect(),
    )
}

/// Compiled single-pass multi-needle scrubber indexed by first byte.
/// Scans each string once (`O(|text|)`) with zero allocations when clean,
/// replacing `O(S * |text|)` repeated `.contains`/`.replace` passes.
struct SecretScrubber<'a> {
    /// Grouped by first byte (`b -> (start, len)` into `needles`), sorted longest-first
    /// within each bucket so longer secrets win at the same start offset.
    buckets: [(u32, u32); 256],
    needles: Vec<&'a [u8]>,
    min_len: usize,
}

impl<'a> SecretScrubber<'a> {
    fn new(secrets: &'a [String]) -> Option<Self> {
        let mut filtered: Vec<&'a [u8]> = secrets
            .iter()
            .filter(|s| s.len() >= 4)
            .map(|s| s.as_bytes())
            .collect();
        if filtered.is_empty() {
            return None;
        }
        // Group by first byte, longest needle first within each bucket, then dedup.
        filtered.sort_unstable_by(|a, b| {
            a[0].cmp(&b[0])
                .then_with(|| b.len().cmp(&a.len()))
                .then_with(|| a.cmp(b))
        });
        filtered.dedup();
        let min_len = filtered.iter().map(|n| n.len()).min().unwrap_or(4);
        let mut buckets = [(0u32, 0u32); 256];
        let mut idx = 0usize;
        while idx < filtered.len() {
            let b = filtered[idx][0] as usize;
            let start = idx;
            while idx < filtered.len() && filtered[idx][0] as usize == b {
                idx += 1;
            }
            buckets[b] = (start as u32, (idx - start) as u32);
        }
        Some(Self {
            buckets,
            needles: filtered,
            min_len,
        })
    }

    /// Returns `Some(scrubbed)` if at least one secret matched, or `None` (0 allocs) if clean.
    fn scrub_opt(&self, input: &str) -> Option<String> {
        let bytes = input.as_bytes();
        if bytes.len() < self.min_len {
            return None;
        }
        let limit = bytes.len() - self.min_len;
        let mut out: Option<String> = None;
        let mut last = 0usize;
        let mut i = 0usize;
        while i <= limit {
            let (start, count) = self.buckets[bytes[i] as usize];
            if count == 0 {
                i += 1;
                continue;
            }
            let bucket = &self.needles[start as usize..(start + count) as usize];
            let tail = &bytes[i..];
            let mut matched = 0usize;
            for &needle in bucket {
                if tail.len() >= needle.len() && tail[..needle.len()] == *needle {
                    matched = needle.len();
                    break;
                }
            }
            if matched > 0 {
                // Every needle is valid UTF-8, so `i` and `i + matched` are char boundaries.
                let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                buf.push_str(&input[last..i]);
                buf.push_str(MASK);
                i += matched;
                last = i;
            } else {
                i += 1;
            }
        }
        if let Some(mut buf) = out {
            buf.push_str(&input[last..]);
            Some(buf)
        } else {
            None
        }
    }

    fn scrub_in_place(&self, text: &mut String) {
        if let Some(replaced) = self.scrub_opt(text) {
            *text = replaced;
        }
    }
}

/// Replace every resolved secret (four or more characters) in a string,
/// avoiding redundant allocations when secrets do not match.
pub fn scrub_str(input: &str, secrets: &[String]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let Some(scrubber) = SecretScrubber::new(secrets) else {
        return input.to_string();
    };
    scrubber
        .scrub_opt(input)
        .unwrap_or_else(|| input.to_string())
}

/// In-place variant of [`scrub_str`]: zero allocations when no secret matches.
pub fn scrub_string_in_place(text: &mut String, secrets: &[String]) {
    if text.is_empty() {
        return;
    }
    if let Some(scrubber) = SecretScrubber::new(secrets) {
        scrubber.scrub_in_place(text);
    }
}

/// Remove resolved secrets from every response echo channel.
/// Scrub every output field, including script labels/errors and nested metadata.
pub fn scrub_json(value: &mut Value, secrets: &[String]) {
    let Some(scrubber) = SecretScrubber::new(secrets) else {
        return;
    };
    scrub_json_inner(value, &scrubber);
}

fn scrub_json_inner(value: &mut Value, scrubber: &SecretScrubber<'_>) {
    match value {
        Value::String(text) => scrubber.scrub_in_place(text),
        Value::Array(items) => items.iter_mut().for_each(|v| scrub_json_inner(v, scrubber)),
        Value::Object(map) => map.values_mut().for_each(|v| scrub_json_inner(v, scrubber)),
        _ => {}
    }
}

pub fn scrub_secrets(resp: &mut ApiResponse, secrets: &[String]) {
    let scrubber = SecretScrubber::new(secrets);
    if let Some(ref sc) = scrubber {
        sc.scrub_in_place(&mut resp.body);
    }
    if let Some(headers) = resp.headers.as_array_mut() {
        for header in headers {
            let set_cookie = header
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| key.eq_ignore_ascii_case("set-cookie"));
            if let Some(obj) = header.as_object_mut() {
                if set_cookie {
                    obj.insert("value".into(), Value::String(MASK.into()));
                } else if let Some(ref sc) = scrubber {
                    if let Some(Value::String(value)) = obj.get_mut("value") {
                        sc.scrub_in_place(value);
                    }
                }
            }
        }
    }
    if let Some(ref sc) = scrubber {
        for step in &mut resp.trace {
            sc.scrub_in_place(&mut step.detail);
        }
    }
}

/// [`scrub_secrets`] on an already-serialized `ApiResponse` (the history
/// copy): same fields, same masking, no typed clone of the body first.
pub fn scrub_response_json(resp: &mut Value, secrets: &[String]) {
    let Some(obj) = resp.as_object_mut() else {
        return;
    };
    let scrubber = SecretScrubber::new(secrets);
    if let Some(ref sc) = scrubber {
        if let Some(Value::String(body)) = obj.get_mut("body") {
            sc.scrub_in_place(body);
        }
    }
    if let Some(headers) = obj.get_mut("headers").and_then(Value::as_array_mut) {
        for header in headers {
            let set_cookie = header
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| key.eq_ignore_ascii_case("set-cookie"));
            if let Some(h) = header.as_object_mut() {
                if set_cookie {
                    h.insert("value".into(), Value::String(MASK.into()));
                } else if let Some(ref sc) = scrubber {
                    if let Some(Value::String(value)) = h.get_mut("value") {
                        sc.scrub_in_place(value);
                    }
                }
            }
        }
    }
    if let Some(ref sc) = scrubber {
        if let Some(trace) = obj.get_mut("trace").and_then(Value::as_array_mut) {
            for step in trace {
                if let Some(Value::String(detail)) = step.get_mut("detail") {
                    sc.scrub_in_place(detail);
                }
            }
        }
    }
}

fn jwt_parts(token: &str) -> Option<(&str, &str, &str)> {
    let mut parts = token.split('.');
    let header = parts.next()?;
    let payload = parts.next()?;
    let signature = parts.next()?;
    if parts.next().is_some()
        || !header.starts_with("eyJ")
        || [header, payload, signature].iter().any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    {
        return None;
    }
    Some((header, payload, signature))
}

fn safe_jwt_claims(token: &str) -> Option<Value> {
    let (_, payload, _) = jwt_parts(token)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(payload))
        .ok()?;
    let decoded: Value = serde_json::from_slice(&bytes).ok()?;
    let obj = decoded.as_object()?;
    let mut safe = Map::new();
    for key in ["exp", "iat", "nbf", "iss", "aud", "scope"] {
        if let Some(value) = obj.get(key) {
            safe.insert(key.into(), value.clone());
        }
    }
    if let Some(exp) = obj.get("exp").and_then(Value::as_i64) {
        if let Some(dt) = DateTime::<Utc>::from_timestamp(exp, 0) {
            safe.insert("exp_iso".into(), Value::String(dt.to_rfc3339()));
        }
        safe.insert(
            "expires_in_s".into(),
            Value::Number(exp.saturating_sub(Utc::now().timestamp()).into()),
        );
    }
    Some(Value::Object(safe))
}

fn push_pointer_segment(out: &mut String, segment: &str) {
    let mut start = 0usize;
    for (i, &b) in segment.as_bytes().iter().enumerate() {
        let rep = match b {
            b'~' => "~0",
            b'/' => "~1",
            _ => continue,
        };
        out.push_str(&segment[start..i]);
        out.push_str(rep);
        start = i + 1;
    }
    out.push_str(&segment[start..]);
}

fn walk_json_jwts(value: &Value, path: &mut String, found: &mut Map<String, Value>) {
    use std::fmt::Write as _;
    if found.len() >= 8 {
        return;
    }
    match value {
        Value::String(token) => {
            if let Some(claims) = safe_jwt_claims(token) {
                found.insert(path.clone(), claims);
            }
        }
        Value::Array(items) => {
            let base_len = path.len();
            for (index, item) in items.iter().enumerate() {
                path.push('/');
                let _ = write!(path, "{index}");
                walk_json_jwts(item, path, found);
                path.truncate(base_len);
                if found.len() >= 8 {
                    break;
                }
            }
        }
        Value::Object(obj) => {
            let base_len = path.len();
            for (key, item) in obj {
                path.push('/');
                push_pointer_segment(path, key);
                walk_json_jwts(item, path, found);
                path.truncate(base_len);
                if found.len() >= 8 {
                    break;
                }
            }
        }
        _ => {}
    }
}

/// Decode a bounded, allow-listed view of JWT claims found in a response body.
pub fn jwt_claims(body: &str) -> Option<Value> {
    if !body.contains("eyJ") {
        return None;
    }
    let mut found = Map::new();
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        let mut path = String::with_capacity(64);
        walk_json_jwts(&value, &mut path, &mut found);
    } else {
        let mut number = 0;
        for token in
            body.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
        {
            if let Some(claims) = safe_jwt_claims(token) {
                number += 1;
                found.insert(format!("text#{number}"), claims);
                if number == 8 {
                    break;
                }
            }
        }
    }
    (!found.is_empty()).then_some(Value::Object(found))
}

/// Replace every JWT-shaped token (header.payload.signature, header starting `eyJ`)
/// in `input` with [`MASK`]. Used after `jwt_claims` has captured the safe claims.
pub fn mask_jwts(input: &str) -> String {
    if !input.contains("eyJ") {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("eyJ") {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')))
            .unwrap_or(tail.len());
        let candidate = &tail[..end];
        if jwt_parts(candidate).is_some() {
            out.push_str(MASK);
        } else {
            out.push_str(candidate);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Read credentials for an operation that may replace them. Only an absent
/// entry means empty; unavailable or corrupt storage must abort the mutation.
/// Error text deliberately excludes the secret store's potentially sensitive
/// payload and serde's offending-value diagnostics.
#[allow(clippy::disallowed_methods)] // pure: only called over a `Prefetched` snapshot (no backend I/O) and in tests
pub fn load_blob_checked(
    secrets: &dyn SecretStore,
    r: &str,
) -> otto_core::Result<BTreeMap<String, String>> {
    let value = secrets.get(r).map_err(|_| otto_core::Error::Internal(
        "Could not read saved credentials from Keychain. Unlock it and retry without replacing credentials.".into()))?;
    match value {
        None => Ok(BTreeMap::new()),
        Some(value) => serde_json::from_str(&value).map_err(|_| otto_core::Error::Internal(
            "Saved credentials are not a valid secret map. Repair the Keychain entry before replacing credentials.".into())),
    }
}

/// Read a Keychain blob (`member → value`); absent/corrupt → empty.
#[allow(clippy::disallowed_methods)] // pure: only reached via resolve_auth_markers over a `Prefetched` snapshot
pub fn load_blob(secrets: &dyn SecretStore, r: &str) -> BTreeMap<String, String> {
    secrets
        .get(r)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Async wrappers — every request handler goes through these, so a Keychain
// miss (IPC, or an ACL dialog waiting on a person) runs on tokio's blocking
// pool instead of parking a runtime worker. Cache hits stay inline.
// ---------------------------------------------------------------------------

/// [`load_blob`] for async callers.
pub async fn load_blob_async(
    secrets: &std::sync::Arc<dyn SecretStore>,
    r: &str,
) -> BTreeMap<String, String> {
    otto_core::secrets::get_async(secrets, r)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// [`load_blob_checked`] for async callers (same error texts).
pub async fn load_blob_checked_async(
    secrets: &std::sync::Arc<dyn SecretStore>,
    r: &str,
) -> otto_core::Result<BTreeMap<String, String>> {
    let value = otto_core::secrets::get_async(secrets, r).await;
    load_blob_checked(&Prefetched::one(r, value), r)
}

/// Write (or delete, when empty) a Keychain blob. The Keychain write runs on
/// the blocking pool via `otto_core::secrets::{put,delete}_async`.
pub async fn store_blob_async(
    secrets: &std::sync::Arc<dyn SecretStore>,
    r: &str,
    blob: &BTreeMap<String, String>,
) -> otto_core::Result<()> {
    if blob.is_empty() {
        otto_core::secrets::delete_async(secrets, r).await
    } else {
        let body = serde_json::to_string(blob)
            .map_err(|e| otto_core::Error::Internal(format!("secret blob serialize: {e}")))?;
        otto_core::secrets::put_async(secrets, r, &body).await
    }
}

/// [`resolve_auth_markers`] for async callers: every referenced blob is read
/// up front via `get_async`, then the (pure) resolver runs over that snapshot.
pub async fn resolve_auth_markers_async(
    secrets: &std::sync::Arc<dyn SecretStore>,
    auth: &mut Value,
    allowed_request_ids: &[String],
) -> Result<(), String> {
    let refs: Vec<String> = auth
        .as_object()
        .map(|o| {
            o.values()
                .filter_map(marker_ref)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let allowed: std::collections::HashSet<&str> =
        allowed_request_ids.iter().map(String::as_str).collect();
    let mut snap = Prefetched::default();
    // Only prefetch refs the resolver will accept — a foreign ref is rejected
    // below without its value ever being read.
    for r in refs
        .into_iter()
        .filter(|r| parse_request_ref(r).is_some_and(|rid| allowed.contains(rid)))
    {
        if let std::collections::btree_map::Entry::Vacant(slot) = snap.0.entry(entry_ref(&r)) {
            let v = otto_core::secrets::get_async(secrets, slot.key()).await;
            slot.insert(v);
        }
    }
    resolve_auth_markers(&snap, auth, allowed_request_ids)
}

/// Read-only snapshot of already-fetched secret reads (results included, so a
/// backend error surfaces exactly as the live store would report it). Lets the
/// pure sync helpers above run over values fetched asynchronously.
#[derive(Default)]
struct Prefetched(BTreeMap<String, otto_core::Result<Option<String>>>);

impl Prefetched {
    fn one(key: &str, value: otto_core::Result<Option<String>>) -> Self {
        Self(BTreeMap::from([(key.to_string(), value)]))
    }
}

impl SecretStore for Prefetched {
    fn put(&self, _key: &str, _value: &str) -> otto_core::Result<()> {
        Err(otto_core::Error::Internal(
            "prefetched secrets are read-only".into(),
        ))
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        match self.0.get(key) {
            Some(Ok(v)) => Ok(v.clone()),
            Some(Err(_)) => Err(otto_core::Error::Internal(
                "secret store read failed".into(),
            )),
            None => Ok(None),
        }
    }
    fn delete(&self, _key: &str) -> otto_core::Result<()> {
        Err(otto_core::Error::Internal(
            "prefetched secrets are read-only".into(),
        ))
    }
}

/// Strip keys listed in `secret_keys` out of a variables object (the row must
/// never hold a secret value once its key is marked secret).
pub fn strip_secret_variables(variables: &Value, secret_keys: &[String]) -> Value {
    let Some(obj) = variables.as_object() else {
        return variables.clone();
    };
    let secret_set: std::collections::HashSet<&str> =
        secret_keys.iter().map(String::as_str).collect();
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        if !secret_set.contains(k.as_str()) {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// Update an environment's Keychain blob in place: renamed secrets carry
/// their stored value to the new name first (`renames` = old → new, only onto
/// a key that is still secret), then values for keys no longer marked secret
/// are dropped, then the write-only new/changed values are overlaid.
pub fn apply_secret_changes(
    blob: &mut BTreeMap<String, String>,
    secret_keys: &[String],
    renames: &BTreeMap<String, String>,
    new_values: BTreeMap<String, String>,
) {
    // Phase 1: extract all renamed sources; Phase 2: overwrite renamed targets;
    // Phase 3: drop non-secrets and apply explicit new-value overrides last.
    let moved: Vec<(String, Option<String>)> = renames
        .iter()
        .filter(|(old, new)| old != new && secret_keys.contains(new))
        .map(|(old, new)| (new.clone(), blob.remove(old)))
        .collect();
    for (new, value) in moved {
        match value {
            Some(v) => {
                blob.insert(new, v);
            }
            None => {
                blob.remove(&new);
            }
        }
    }
    blob.retain(|k, _| secret_keys.contains(k));
    for (k, v) in new_values {
        if secret_keys.contains(&k) {
            blob.insert(k, v);
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / process / secret store is fine
mod tests;
