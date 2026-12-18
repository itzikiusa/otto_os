//! JSON-RPC initialize enrichment, configuration replies, Go build-tag
//! diagnostic rewriting, and fast-path client/server routing for [`super::Mux`].

use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use axum::extract::ws::Utf8Bytes;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::super::{eslint, servers};
use super::{Init, Mux};
use crate::go_build_tags::is_gopls_build_tag_exclusion_msg;

struct TopLevelRpc<'a> {
    method: Option<&'a str>,
    id_span: Option<Range<usize>>,
}

#[inline]
fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

#[inline]
fn skip_json_string(b: &[u8], mut i: usize) -> Option<usize> {
    if b.get(i).copied() != Some(b'"') {
        return None;
    }
    i += 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i = i.checked_add(2)?,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

#[inline]
fn skip_json_value(b: &[u8], i: usize) -> Option<usize> {
    let i = skip_ws(b, i);
    let first = *b.get(i)?;
    match first {
        b'"' => skip_json_string(b, i),
        b'{' | b'[' => {
            let mut depth = 1usize;
            let mut cur = i + 1;
            while cur < b.len() && depth > 0 {
                match b[cur] {
                    b'"' => cur = skip_json_string(b, cur)?,
                    b'{' | b'[' => {
                        depth += 1;
                        cur += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        cur += 1;
                    }
                    _ => cur += 1,
                }
            }
            (depth == 0).then_some(cur)
        }
        _ => {
            let mut cur = i;
            while cur < b.len()
                && !matches!(b[cur], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r')
            {
                cur += 1;
            }
            (cur > i).then_some(cur)
        }
    }
}

/// Zero-copy top-level JSON-RPC envelope scanner: locates top-level `"method"`
/// and `"id"` value byte spans without allocating a `serde_json::Value` DOM.
/// Returns `None` on malformed JSON, escaped keys/method names, or duplicate keys
/// so callers fall back cleanly to `serde_json::from_str::<Value>`.
fn scan_top_level_rpc(text: &str) -> Option<TopLevelRpc<'_>> {
    let b = text.as_bytes();
    let mut i = skip_ws(b, 0);
    if b.get(i).copied() != Some(b'{') {
        return None;
    }
    i = skip_ws(b, i + 1);
    let mut method: Option<&str> = None;
    let mut id_span: Option<Range<usize>> = None;
    let mut saw_id = false;
    let mut saw_method = false;

    if b.get(i).copied() == Some(b'}') {
        return Some(TopLevelRpc { method, id_span });
    }

    loop {
        i = skip_ws(b, i);
        let key_start = i;
        let key_end = skip_json_string(b, key_start)?;
        if key_end < key_start + 2 {
            return None;
        }
        let key_inner = text.get(key_start + 1..key_end - 1)?;
        if key_inner.as_bytes().contains(&b'\\') {
            return None;
        }
        i = skip_ws(b, key_end);
        if b.get(i).copied() != Some(b':') {
            return None;
        }
        let val_start = skip_ws(b, i + 1);
        let val_end = skip_json_value(b, val_start)?;

        if key_inner == "id" {
            if saw_id {
                return None;
            }
            saw_id = true;
            let raw = &text[val_start..val_end];
            if raw != "null" {
                id_span = Some(val_start..val_end);
            }
        } else if key_inner == "method" {
            if saw_method {
                return None;
            }
            saw_method = true;
            if b.get(val_start).copied() == Some(b'"') && val_end >= val_start + 2 {
                let inner = &text[val_start + 1..val_end - 1];
                if inner.as_bytes().contains(&b'\\') {
                    return None;
                }
                method = Some(inner);
            }
        }

        i = skip_ws(b, val_end);
        match b.get(i).copied()? {
            b',' => i += 1,
            b'}' => return Some(TopLevelRpc { method, id_span }),
            _ => return None,
        }
    }
}

/// Extract top-level `"params"."uri"` from a `textDocument/publishDiagnostics`
/// JSON-RPC notification without constructing a full `serde_json::Value` DOM.
/// Returns `None` on escaped URI strings or malformed JSON so callers fall back
/// cleanly to `serde_json::from_str::<Value>`.
fn scan_publish_diagnostics_uri(text: &str) -> Option<&str> {
    let b = text.as_bytes();
    let mut i = skip_ws(b, 0);
    if b.get(i).copied() != Some(b'{') {
        return None;
    }
    i = skip_ws(b, i + 1);
    while b.get(i).copied() != Some(b'}') {
        let key_start = i;
        let key_end = skip_json_string(b, key_start)?;
        if key_end < key_start + 2 {
            return None;
        }
        let key = text.get(key_start + 1..key_end - 1)?;
        i = skip_ws(b, key_end);
        if b.get(i).copied() != Some(b':') {
            return None;
        }
        let val_start = skip_ws(b, i + 1);
        if key == "params" && b.get(val_start).copied() == Some(b'{') {
            let mut j = skip_ws(b, val_start + 1);
            while b.get(j).copied() != Some(b'}') {
                let pk_start = j;
                let pk_end = skip_json_string(b, pk_start)?;
                let pk = &text[pk_start + 1..pk_end - 1];
                j = skip_ws(b, pk_end);
                if b.get(j).copied() != Some(b':') {
                    return None;
                }
                let pv_start = skip_ws(b, j + 1);
                let pv_end = skip_json_value(b, pv_start)?;
                if pk == "uri" && b.get(pv_start).copied() == Some(b'"') && pv_end >= pv_start + 2 {
                    let inner = &text[pv_start + 1..pv_end - 1];
                    return (!inner.as_bytes().contains(&b'\\')).then_some(inner);
                }
                j = skip_ws(b, pv_end);
                match b.get(j).copied()? {
                    b',' => j = skip_ws(b, j + 1),
                    b'}' => return None,
                    _ => return None,
                }
            }
            return None;
        }
        let val_end = skip_json_value(b, val_start)?;
        i = skip_ws(b, val_end);
        match b.get(i).copied()? {
            b',' => i = skip_ws(b, i + 1),
            b'}' => return None,
            _ => return None,
        }
    }
    None
}

/// Extract `"params"."textDocument"."uri"` from a JSON-RPC `didChange` notification
/// without constructing a full `serde_json::Value` DOM. Returns `None` if escaped or
/// malformed so callers fall back safely.
fn scan_text_document_uri(text: &str) -> Option<&str> {
    // Locate `"textDocument"` followed by `{ ... "uri" : "..." }`.
    let b = text.as_bytes();
    let needle = b"\"textDocument\"";
    let td_pos = b.windows(needle.len()).position(|w| w == needle)?;
    let mut i = skip_ws(b, td_pos + needle.len());
    if b.get(i).copied() != Some(b':') {
        return None;
    }
    i = skip_ws(b, i + 1);
    if b.get(i).copied() != Some(b'{') {
        return None;
    }
    i = skip_ws(b, i + 1);
    while i < b.len() && b[i] != b'}' {
        let key_start = i;
        let key_end = skip_json_string(b, key_start)?;
        if key_end < key_start + 2 {
            return None;
        }
        let key_inner = text.get(key_start + 1..key_end - 1)?;
        i = skip_ws(b, key_end);
        if b.get(i).copied() != Some(b':') {
            return None;
        }
        let val_start = skip_ws(b, i + 1);
        let val_end = skip_json_value(b, val_start)?;
        if key_inner == "uri" {
            if b.get(val_start).copied() == Some(b'"') && val_end >= val_start + 2 {
                let inner = &text[val_start + 1..val_end - 1];
                if !inner.as_bytes().contains(&b'\\') {
                    return Some(inner);
                }
            }
            return None;
        }
        i = skip_ws(b, val_end);
        match b.get(i).copied() {
            Some(b',') => i = skip_ws(b, i + 1),
            Some(b'}') => break,
            _ => return None,
        }
    }
    None
}

#[inline]
fn rewrite_json_span(text: &str, span: Range<usize>, replacement: &str) -> String {
    if span.start > span.end
        || span.end > text.len()
        || !text.is_char_boundary(span.start)
        || !text.is_char_boundary(span.end)
    {
        return text.to_string();
    }
    let mut out = String::with_capacity(
        text.len()
            .saturating_sub(span.end - span.start)
            .saturating_add(replacement.len()),
    );
    out.push_str(&text[..span.start]);
    out.push_str(replacement);
    out.push_str(&text[span.end..]);
    out
}

#[inline]
fn doc_open_fingerprint(msg: &Value) -> (Option<i64>, [u8; 32]) {
    let version = msg
        .pointer("/params/textDocument/version")
        .and_then(Value::as_i64);
    let text = msg
        .pointer("/params/textDocument/text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
    (version, digest)
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    cur.as_str()
}

pub(crate) fn default_gopls_settings(go_build_tags: &[String]) -> Value {
    let mut build_flags = vec![Value::String("-mod=mod".into())];
    if !go_build_tags.is_empty() {
        build_flags.push(Value::String(format!("-tags={}", go_build_tags.join(","))));
    }
    json!({
        "buildFlags": build_flags,
        "directoryFilters": [
            "-**/node_modules",
            "-**/target",
            "-**/.git",
            "-**/dist",
            "-**/build",
            "-**/.svelte-kit",
            "-**/__pycache__",
            "-**/vendor",
            "-**/testdata",
            "-**/.idea",
            "-**/coverage"
        ],
        "completeUnimported": true,
        // Scope workspace symbol queries to workspace packages for faster cold startup & lower RSS.
        "symbolScope": "workspace",
        // gopls answers `textDocument/semanticTokens/full` only with this on (off by default).
        // Skip string/number semantic tokens since CodeMirror's Lezer grammar already styles them.
        "semanticTokens": true,
        "noSemanticString": true,
        "noSemanticNumber": true,
        // `textDocument/inlayHint` answers nothing until a hint is switched on (the editor's
        // Inlay hints setting decides whether they are drawn).
        "hints": {
            "parameterNames": true,
            "assignVariableTypes": true,
            "rangeVariableTypes": true,
            "functionTypeParameters": true
        }
    })
}

/// rust-analyzer for a non-root owner runs no workspace code: no build scripts,
/// no proc macros, and no `cargo check` on save (which would run `build.rs`
/// and any `.cargo/config.toml` `rustc-wrapper`).
/// jdtls settings Otto always applies: keep Eclipse `.project` / `.classpath`
/// / `.settings` out of the user's repo (they go to the `-data` dir instead),
/// and never build. jdtls compiles a Maven module into the `target/classes`
/// Otto's Run and Debug start the JVM on, and its import-time full build first
/// deletes every class there: a class loaded in that window is a
/// `NoClassDefFoundError`. Otto builds with Maven / Gradle / javac itself, and
/// open files still get jdtls's diagnostics (reconcile needs no build).
fn jdtls_settings() -> Value {
    json!({ "java": {
        "import": { "generatesMetadataFilesAtProjectRoot": false },
        "autobuild": { "enabled": false }
    } })
}

/// Merge `extra` into `base` object-by-object (`extra` wins on leaves).
fn merge_json(base: &mut Value, extra: Value) {
    match (base, extra) {
        (Value::Object(b), Value::Object(e)) => {
            for (k, v) in e {
                merge_json(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, e) => *b = e,
    }
}

fn non_root_rust_settings() -> Value {
    json!({
        "cargo": { "buildScripts": { "enable": false } },
        "procMacro": { "enable": false },
        "checkOnSave": false
    })
}

/// ZLS for a non-root owner never runs `build.zig` automatically on save.
fn non_root_zig_settings() -> Value {
    json!({
        "enable_build_on_save": false
    })
}

/// Svelte LSP untrusted initialization options: prevents automatic execution of
/// workspace `svelte.config.js` / preprocessors on file open (SEC-7).
pub(crate) fn svelte_untrusted_init_options() -> Value {
    json!({
        "isTrusted": false
    })
}

/// Vue Language Server standalone options (`hybridMode: false`, requires `@vue/language-server@2.2.10`)
/// so SFC script/template features work without a separate `tsserver/request` relay (RED-2).
///
/// For SSH targets (`allow_local_scan = false`), only the verified remote `explicit_tsdk` is used;
/// daemon-local host paths are NEVER probed or leaked to a remote server.
pub(crate) fn vue_standalone_init_options(
    explicit_tsdk: Option<&str>,
    allow_local_scan: bool,
) -> Value {
    let mut opts = json!({
        "vue": { "hybridMode": false }
    });
    let tsdk = explicit_tsdk
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| allow_local_scan.then(detect_typescript_tsdk).flatten());
    if let Some(tsdk) = tsdk {
        opts["typescript"] = json!({ "tsdk": tsdk });
    }
    opts
}

/// Locate a trusted installed TypeScript `tsdk` (`typescript/lib`) directory from Otto's
/// managed Node LSP toolchain or system/global npm installations — never from an untrusted
/// workspace checkout `node_modules`.
#[allow(clippy::disallowed_methods)]
fn detect_typescript_tsdk() -> Option<String> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    for data in otto_core::secret_paths::otto_data_dirs() {
        candidates.push(data.join("toolchains/node/lsp/node_modules/typescript/lib"));
    }
    for sys in [
        "/opt/homebrew/lib/node_modules/typescript/lib",
        "/usr/local/lib/node_modules/typescript/lib",
        "/usr/lib/node_modules/typescript/lib",
    ] {
        candidates.push(std::path::PathBuf::from(sys));
    }
    candidates
        .into_iter()
        .find(|p| p.join("tsserverlibrary.js").is_file() || p.join("typescript.js").is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// The repo's venv interpreter for pyright (which EXECUTES it to read
/// `sys.path`). A real venv (it has `pyvenv.cfg`) links `bin/python` to an
/// installed interpreter; one that resolves inside the repo is a committed
/// file, and a committed symlink to anywhere else (another repo, Downloads,
/// `/tmp`) is not an installation either — so the target must lie under a
/// known interpreter home. Anything else is never run.
#[allow(clippy::disallowed_methods)]
fn detect_local_python_path(root: &str) -> Option<String> {
    let r = Path::new(root);
    let canon_root = std::fs::canonicalize(r).ok()?;
    let bases = trusted_interpreter_bases();
    for venv in [".venv", "venv", ".env"] {
        let p = r.join(venv).join("bin/python");
        if !r.join(venv).join("pyvenv.cfg").is_file() {
            continue;
        }
        if std::fs::canonicalize(&p).is_ok_and(|c| {
            c.is_file() && !c.starts_with(&canon_root) && bases.iter().any(|b| c.starts_with(b))
        }) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

/// Canonical homes of installed Python interpreters: system, Xcode/CLT,
/// python.org, Homebrew, pyenv/uv/mise/asdf/rye/conda, and Otto's toolchains.
/// Cached once in `OnceLock` so repeated `initialize` / `workspace/configuration`
/// calls never re-canonicalize ~20 directories from disk.
#[allow(clippy::disallowed_methods)]
fn trusted_interpreter_bases() -> &'static [PathBuf] {
    static BASES: OnceLock<Vec<PathBuf>> = OnceLock::new();
    BASES.get_or_init(|| {
        let mut raw: Vec<PathBuf> = [
            "/usr/bin",
            "/usr/lib",
            "/usr/local",
            "/opt/homebrew",
            "/opt/local",
            "/Library/Frameworks/Python.framework",
            "/Library/Developer/CommandLineTools",
            "/Applications/Xcode.app",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        if let Some(home) = otto_core::secret_paths::home_dir() {
            for rel in [
                ".pyenv",
                ".local/share/uv",
                ".local/share/mise",
                ".asdf",
                ".rye",
                "miniconda3",
                "anaconda3",
                "miniforge3",
                "mambaforge",
                ".conda",
            ] {
                raw.push(home.join(rel));
            }
        }
        for data in otto_core::secret_paths::otto_data_dirs() {
            raw.push(data.join("toolchains"));
        }
        raw.into_iter()
            .filter_map(|b| std::fs::canonicalize(b).ok())
            .collect()
    })
}

type GoBuildTagCacheEntry = ((Option<SystemTime>, u64), Vec<String>);

#[allow(clippy::disallowed_methods)]
fn cached_go_file_build_tags(path: &Path) -> Option<Vec<String>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, GoBuildTagCacheEntry>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.modified().ok(), meta.len());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((cached_stamp, tags)) = guard.get(path) {
            if *cached_stamp == stamp {
                return Some(tags.clone());
            }
        }
    }
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(4096);
    f.by_ref().take(4096).read_to_end(&mut buf).ok()?;
    let header = String::from_utf8_lossy(&buf);
    let tags = crate::lsp_service::extract_go_file_build_tags(&header);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 256 && !guard.contains_key(path) {
            if let Some(k) = guard.keys().next().cloned() {
                guard.remove(&k);
            }
        }
        guard.insert(path.to_path_buf(), (stamp, tags.clone()));
    }
    Some(tags)
}

fn maybe_rewrite_go_build_tag_diagnostics(
    msg: &mut Value,
    root: &str,
    canon_root: Option<&Path>,
    active_tags: &[String],
) -> bool {
    let Some(uri) = str_at(msg, &["params", "uri"]).map(str::to_owned) else {
        return false;
    };
    let Some(diags_peek) = msg.pointer("/params/diagnostics").and_then(Value::as_array) else {
        return false;
    };
    let has_exclusion = diags_peek.iter().any(|d| {
        d.get("message")
            .and_then(Value::as_str)
            .is_some_and(is_gopls_build_tag_exclusion_msg)
    });
    if !has_exclusion {
        return false;
    }

    let Some(file_path) = otto_core::paths::file_uri_to_path(&uri) else {
        return false;
    };
    if file_path.extension().and_then(|e| e.to_str()) != Some("go") {
        return false;
    }
    let root_path = Path::new(root);
    let in_root = file_path.starts_with(root_path)
        || canon_root.is_some_and(|cr| file_path.starts_with(cr))
        || {
            #[allow(clippy::disallowed_methods)]
            let ok = match (
                std::fs::canonicalize(&file_path),
                canon_root
                    .map(Path::to_path_buf)
                    .or_else(|| std::fs::canonicalize(root_path).ok()),
            ) {
                (Ok(cf), Some(cr)) => cf.starts_with(&cr),
                _ => false,
            };
            ok
        };
    if !in_root {
        return false;
    }

    let Some(file_tags) = cached_go_file_build_tags(&file_path) else {
        return false;
    };
    let missing: Vec<String> = file_tags
        .into_iter()
        .filter(|t| !active_tags.iter().any(|at| at == t))
        .collect();
    if missing.is_empty() {
        return false;
    }

    let tags_csv = missing.join(",");
    let rewritten_msg = format!(
        "Excluded by //go:build {tags_csv} — enable Go build tag \"{tags_csv}\" in the editor bar (or click ▶ Run/Debug in the gutter) to index, run, and debug this file."
    );

    let Some(diags_mut) = msg
        .pointer_mut("/params/diagnostics")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut changed = false;
    for diag in diags_mut {
        let should_rewrite = diag
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(is_gopls_build_tag_exclusion_msg);
        if should_rewrite {
            if let Some(obj) = diag.as_object_mut() {
                obj.insert("message".into(), Value::String(rewritten_msg.clone()));
                obj.insert("code".into(), Value::String("otto_go_build_tag".into()));
                changed = true;
            }
        }
    }
    changed
}

impl Mux {
    fn is_blocked_non_root_method(method: &str) -> bool {
        matches!(
            method,
            "workspace/didChangeWorkspaceFolders"
                | "workspace/executeCommand"
                | "workspace/applyEdit"
                | "rust-analyzer/runSingle"
                | "experimental/runTest"
        ) || method.starts_with("gopls/")
    }

    #[allow(clippy::disallowed_methods)]
    fn is_confined_local_file_uri(&self, uri: &str) -> bool {
        let Some(ref canon_root) = self.canon_root else {
            return false;
        };
        // An unescaped `?`/`#` is a query/fragment the server's URI parser drops,
        // so the path checked here would not be the file it opens.
        if uri.contains(['?', '#']) {
            return false;
        }
        let Some(path) = otto_core::paths::file_uri_to_path(uri) else {
            return false;
        };
        let Some(canon) = std::fs::canonicalize(&path)
            .ok()
            .or_else(|| otto_core::secret_paths::canonicalize_prospective(&path))
        else {
            return false;
        };
        canon.starts_with(canon_root)
            && !otto_core::secret_paths::is_denied_file(&canon)
            && !otto_core::secret_paths::in_protected_dir(&canon)
            && crate::target::enforce_non_root_path(&canon).is_ok()
    }

    fn check_non_root_value_uris(&self, v: &Value, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match v {
            Value::String(s) => {
                let bytes = s.as_bytes();
                if bytes
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"file:"))
                {
                    s.get(..7)
                        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
                        && self.is_confined_local_file_uri(s)
                } else {
                    !(bytes.get(..4).is_some_and(|p| {
                        p.eq_ignore_ascii_case(b"jar:") || p.eq_ignore_ascii_case(b"jdt:")
                    }) || bytes
                        .get(..8)
                        .is_some_and(|p| p.eq_ignore_ascii_case(b"zipfile:")))
                }
            }
            Value::Array(arr) => arr
                .iter()
                .all(|item| self.check_non_root_value_uris(item, depth + 1)),
            Value::Object(map) => map
                .values()
                .all(|val| self.check_non_root_value_uris(val, depth + 1)),
            _ => true,
        }
    }

    fn check_non_root_message_confined(&self, method: &str, msg: &Value) -> bool {
        if self.owner_is_root || self.key.ssh.is_some() {
            return true;
        }
        if matches!(
            method,
            "initialize" | "initialized" | "shutdown" | "exit" | "$/cancelRequest"
        ) {
            return true;
        }
        if method.starts_with("textDocument/") {
            if let Some(u) = str_at(msg, &["params", "textDocument", "uri"])
                .or_else(|| str_at(msg, &["params", "uri"]))
            {
                if !u
                    .get(..7)
                    .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
                {
                    return false;
                }
            }
        }
        match msg.get("params") {
            Some(params) => self.check_non_root_value_uris(params, 0),
            None => true,
        }
    }

    fn primary_root_uri(&self) -> String {
        if self.key.root.starts_with("file://") {
            self.key.root.clone()
        } else {
            otto_core::paths::path_to_file_uri(Path::new(&self.key.root))
        }
    }

    fn workspace_folders_json(&self) -> Vec<Value> {
        let primary_uri = self.primary_root_uri();
        let primary_name = Path::new(&self.key.root)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace")
            .to_string();
        vec![json!({ "uri": primary_uri, "name": primary_name })]
    }

    fn enrich_initialize_params(&self, msg: &mut Value) {
        let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else {
            return;
        };
        let primary_uri = self.primary_root_uri();
        params.insert("rootUri".into(), Value::String(primary_uri));
        params.insert("rootPath".into(), Value::String(self.key.root.clone()));
        params.insert(
            "workspaceFolders".into(),
            Value::Array(self.workspace_folders_json()),
        );

        let norm_lang = servers::normalize_lsp_lang(&self.key.lang);
        if norm_lang == "go" {
            params.insert(
                "initializationOptions".into(),
                default_gopls_settings(&self.go_build_tags),
            );
        } else if norm_lang == servers::JENKINSFILE_LANG {
            // The catalogue cache the daemon writes (otto_jenkins::catalog), never a client's path.
            params.insert(
                "initializationOptions".into(),
                json!({ "catalogs": otto_jenkins::catalog::cache_root() }),
            );
        } else if norm_lang == "python" && self.key.ssh.is_none() && self.owner_is_root {
            if let Some(py_path) = detect_local_python_path(&self.key.root) {
                params.insert(
                    "initializationOptions".into(),
                    json!({ "pythonPath": py_path }),
                );
                // pyright ignores `initializationOptions`; it asks `workspace/configuration`
                // (answered below) only when the client says it can.
                let caps = params.entry("capabilities").or_insert_with(|| json!({}));
                if let Some(caps) = caps.as_object_mut() {
                    let ws = caps.entry("workspace").or_insert_with(|| json!({}));
                    if let Some(ws) = ws.as_object_mut() {
                        ws.insert("configuration".into(), Value::Bool(true));
                    }
                }
            } else {
                params.remove("initializationOptions");
            }
        } else if norm_lang == "java" {
            // Non-root owners never pass their own options through (bundles load code).
            let mut opts = params
                .remove("initializationOptions")
                .filter(|o| self.owner_is_root && o.is_object())
                .unwrap_or_else(|| json!({}));
            merge_json(&mut opts, json!({ "settings": jdtls_settings() }));
            params.insert("initializationOptions".into(), opts);
        } else if norm_lang == "svelte" {
            // SEC-7: Always initialize svelte-language-server with `isTrusted: false`
            // so opening a `.svelte` file never auto-executes untrusted `svelte.config.js`
            // or workspace preprocessors.
            let mut opts = params
                .remove("initializationOptions")
                .filter(|o| self.owner_is_root && o.is_object())
                .unwrap_or_else(|| json!({}));
            merge_json(&mut opts, svelte_untrusted_init_options());
            params.insert("initializationOptions".into(), opts);
        } else if norm_lang == "vue" {
            // RED-2: Run `@vue/language-server` in standalone mode (`hybridMode: false`)
            // with a target-verified TypeScript `tsdk` (never a daemon-local path on SSH).
            let mut opts = params
                .remove("initializationOptions")
                .filter(|o| self.owner_is_root && o.is_object())
                .unwrap_or_else(|| json!({}));
            merge_json(
                &mut opts,
                vue_standalone_init_options(self.vue_tsdk.as_deref(), self.key.ssh.is_none()),
            );
            params.insert("initializationOptions".into(), opts);
        } else if !self.owner_is_root && norm_lang == "rust" {
            params.insert("initializationOptions".into(), non_root_rust_settings());
        } else if !self.owner_is_root && norm_lang == "zig" {
            params.insert("initializationOptions".into(), non_root_zig_settings());
        } else if !self.owner_is_root {
            params.remove("initializationOptions");
        }
    }

    fn build_configuration_reply(&self, msg: &Value) -> Value {
        let items = msg
            .pointer("/params/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let norm_lang = servers::normalize_lsp_lang(&self.key.lang);
        let py_path = if norm_lang == "python" && self.key.ssh.is_none() && self.owner_is_root {
            detect_local_python_path(&self.key.root)
        } else {
            None
        };
        let replies: Vec<Value> = items
            .iter()
            .map(|it| {
                let section = it.get("section").and_then(Value::as_str).unwrap_or("");
                if section == "gopls" || (section.is_empty() && norm_lang == "go") {
                    default_gopls_settings(&self.go_build_tags)
                } else if !self.owner_is_root
                    && norm_lang == "rust"
                    && (section.is_empty() || section == "rust-analyzer")
                {
                    non_root_rust_settings()
                } else if norm_lang == "rust" && (section.is_empty() || section == "rust-analyzer")
                {
                    self.rust_settings.clone()
                } else if !self.owner_is_root
                    && norm_lang == "zig"
                    && (section.is_empty() || section == "zls")
                {
                    non_root_zig_settings()
                } else if (section == "python" || section == "python.analysis") && py_path.is_some()
                {
                    json!({ "pythonPath": py_path })
                } else if norm_lang == "java" && (section.is_empty() || section.starts_with("java"))
                {
                    let settings = jdtls_settings();
                    let found = if section.is_empty() {
                        Some(&settings)
                    } else {
                        let ptr = dotted_section_json_pointer(section);
                        settings.pointer(&ptr)
                    };
                    found.cloned().unwrap_or(Value::Null)
                } else if norm_lang == eslint::ESLINT_LANG {
                    let folder_name = self
                        .workspace_folders_json()
                        .first()
                        .and_then(|f| f["name"].as_str())
                        .unwrap_or("")
                        .to_string();
                    eslint::eslint_settings(&self.primary_root_uri(), &folder_name)
                } else {
                    Value::Null
                }
            })
            .collect();
        Value::Array(replies)
    }

    pub(super) fn on_client(&mut self, client: u64, text: &str) {
        if !self.clients.contains_key(&client) {
            return;
        }
        self.touch();

        // Zero-copy fast paths without constructing a `serde_json::Value` DOM
        // (enabled for root or remote SSH; non-root local sessions inspect every URI).
        if self.owner_is_root || self.key.ssh.is_some() {
            if let Some(rpc) = scan_top_level_rpc(text) {
                match (rpc.method, rpc.id_span) {
                    (
                        Some(
                            m @ ("textDocument/didChange"
                            | "textDocument/didSave"
                            | "textDocument/willSave"),
                        ),
                        None,
                    ) => {
                        if m == "textDocument/didChange" {
                            if let Some(uri) = scan_text_document_uri(text) {
                                self.doc_fingerprints.remove(uri);
                            } else {
                                self.doc_fingerprints.clear();
                            }
                        }
                        self.to_server_raw(text);
                        return;
                    }
                    (Some(m), Some(id_span))
                        if self.owner_is_root && m != "initialize" && m != "shutdown" =>
                    {
                        if let Ok(orig_id) = serde_json::from_str::<Value>(&text[id_span.clone()]) {
                            if m == "workspace/executeCommand" {
                                self.exec_client = Some(client);
                            }
                            let pool_id = self.alloc_id();
                            self.pending.insert(pool_id, (client, orig_id));
                            let rewritten = rewrite_json_span(text, id_span, &pool_id.to_string());
                            self.queue_write(rewritten.into_bytes());
                            return;
                        }
                    }
                    _ => {}
                }
            }
        }

        let Ok(mut msg) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let id = msg.get("id").filter(|v| !v.is_null()).cloned();

        if !self.owner_is_root {
            if let Some(ref m) = method {
                if Self::is_blocked_non_root_method(m) {
                    if let Some(req_id) = id {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32600,
                                "message": format!("{m} requires root authority")
                            }
                        });
                        self.send_client(client, reply.to_string());
                    }
                    return;
                }
                if !self.check_non_root_message_confined(m, &msg) {
                    if let Some(req_id) = id {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32600,
                                "message": "URI escapes authorized workspace root"
                            }
                        });
                        self.send_client(client, reply.to_string());
                    }
                    return;
                }
            }
        }
        match (method.as_deref(), id) {
            (Some("initialize"), Some(id)) => {
                if let Init::Done(result) = &self.init {
                    let reply = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
                    self.send_client(client, reply);
                } else if let Init::Pending { waiters, .. } = &mut self.init {
                    waiters.push((client, id));
                } else {
                    let pool_id = self.alloc_id();
                    msg["id"] = json!(pool_id);
                    self.enrich_initialize_params(&mut msg);
                    if servers::normalize_lsp_lang(&self.key.lang) == "rust" {
                        self.rust_settings = msg
                            .pointer("/params/initializationOptions")
                            .cloned()
                            .unwrap_or(Value::Null);
                    }
                    self.init = Init::Pending {
                        pool_id,
                        waiters: vec![(client, id)],
                    };
                    self.to_server(&msg);
                }
            }
            (Some("shutdown"), Some(id)) => {
                let reply = json!({"jsonrpc": "2.0", "id": id, "result": null});
                self.send_client(client, reply.to_string());
            }
            (Some("workspace/executeCommand"), Some(id)) if !self.owner_is_root => {
                let reply = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32600,
                        "message": "workspace/executeCommand requires root authority"
                    }
                });
                self.send_client(client, reply.to_string());
            }
            (Some(m), Some(id)) => {
                if m == "workspace/executeCommand" {
                    self.exec_client = Some(client);
                }
                let pool_id = self.alloc_id();
                self.pending.insert(pool_id, (client, id));
                msg["id"] = json!(pool_id);
                self.to_server(&msg);
            }
            (Some("initialized"), None) => {
                if !self.initialized_sent {
                    self.initialized_sent = true;
                    self.to_server_raw(text);
                }
            }
            (Some("exit"), None) => {}
            (Some("workspace/didChangeConfiguration"), None) => {
                let norm_lang = servers::normalize_lsp_lang(&self.key.lang);
                if norm_lang == "go" {
                    let payload = json!({
                        "jsonrpc": "2.0",
                        "method": "workspace/didChangeConfiguration",
                        "params": {
                            "settings": {
                                "gopls": default_gopls_settings(&self.go_build_tags)
                            }
                        }
                    });
                    if self.last_sent_config.as_ref() != Some(&payload) {
                        self.last_sent_config = Some(payload.clone());
                        self.to_server(&payload);
                    }
                } else if norm_lang == "python" && self.key.ssh.is_none() && self.owner_is_root {
                    let settings = match detect_local_python_path(&self.key.root) {
                        Some(py) => json!({ "python": { "pythonPath": py } }),
                        None => json!({}),
                    };
                    let payload = json!({
                        "jsonrpc": "2.0",
                        "method": "workspace/didChangeConfiguration",
                        "params": { "settings": settings }
                    });
                    if self.last_sent_config.as_ref() != Some(&payload) {
                        self.last_sent_config = Some(payload.clone());
                        self.to_server(&payload);
                    }
                } else if norm_lang == "rust" && self.owner_is_root {
                    // The editor's changed rust-analyzer settings (Clippy on save): kept for
                    // the `workspace/configuration` the server asks next, and sent on only
                    // when they differ (every open editor of the project sends them).
                    let next = msg.pointer("/params/settings/rust-analyzer");
                    if let Some(next) = next.filter(|v| v.is_object() && **v != self.rust_settings)
                    {
                        self.rust_settings = next.clone();
                        self.to_server_raw(text);
                    }
                } else if self.owner_is_root && self.last_sent_config.as_ref() != Some(&msg) {
                    self.last_sent_config = Some(msg);
                    self.to_server_raw(text);
                }
            }
            (Some("textDocument/didOpen"), None) => {
                let Some(uri) = str_at(&msg, &["params", "textDocument", "uri"]) else {
                    return;
                };
                let uri = uri.to_owned();
                let fp = doc_open_fingerprint(&msg);
                let newly = self
                    .clients
                    .get_mut(&client)
                    .is_some_and(|c| !c.open.contains(&uri) && c.open.insert(uri.clone()));
                let holders = if newly {
                    let count = if let Some(n) = self.docs.get_mut(&uri) {
                        *n += 1;
                        *n
                    } else {
                        self.docs.insert(uri.clone(), 1);
                        1
                    };
                    self.open_docs.store(self.docs.len(), Ordering::Release);
                    count
                } else {
                    self.docs.get(&uri).copied().unwrap_or(1)
                };
                if newly && holders == 1 {
                    self.doc_fingerprints.insert(uri, fp);
                    self.to_server_raw(text);
                } else if !newly && self.doc_fingerprints.get(&uri) == Some(&fp) {
                    // Duplicate didOpen from the same client with identical text & version:
                    // skip synthetic didClose + didOpen so gopls/LSP never reloads the file.
                } else {
                    self.doc_fingerprints.insert(uri.clone(), fp);
                    self.to_server(&json!({
                        "jsonrpc": "2.0",
                        "method": "textDocument/didClose",
                        "params": {"textDocument": {"uri": uri}},
                    }));
                    self.to_server_raw(text);
                }
            }
            (Some("textDocument/didClose"), None) => {
                let Some(uri) = str_at(&msg, &["params", "textDocument", "uri"]) else {
                    return;
                };
                let uri = uri.to_owned();
                if self
                    .clients
                    .get_mut(&client)
                    .is_some_and(|c| c.open.remove(&uri))
                {
                    self.release_doc(&uri);
                }
            }
            (Some("$/cancelRequest"), None) => {
                let Some(target) = msg.pointer("/params/id").cloned() else {
                    return;
                };
                let pool_id = self
                    .pending
                    .iter()
                    .find(|(_, (c, id))| *c == client && *id == target)
                    .map(|(pid, _)| *pid);
                if let Some(pid) = pool_id {
                    msg["params"]["id"] = json!(pid);
                    self.to_server(&msg);
                }
            }
            (Some(m), None) => {
                if m == "textDocument/didChange" {
                    if let Some(uri) = str_at(&msg, &["params", "textDocument", "uri"]) {
                        self.doc_fingerprints.remove(uri);
                    } else {
                        self.doc_fingerprints.clear();
                    }
                }
                self.to_server_raw(text);
            }
            (None, Some(id)) => {
                if self.server_reqs.remove(&id.to_string()).is_some() {
                    if !self.owner_is_root
                        && self.key.ssh.is_none()
                        && !self.check_non_root_value_uris(&msg, 0)
                    {
                        self.to_server(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
                        return;
                    }
                    self.to_server_raw(text);
                }
            }
            (None, None) => {}
        }
    }

    pub(super) fn on_server(&mut self, body: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(body) else {
            return true;
        };

        // Zero-copy fast paths for non-diagnostic notifications and passthrough responses
        // (avoids allocating a full `serde_json::Value` DOM on 100KB+ semanticTokens/completion/inlayHint replies).
        if let Some(rpc) = scan_top_level_rpc(text) {
            match (rpc.method, rpc.id_span) {
                (Some("textDocument/publishDiagnostics"), None) => {
                    // Zero-copy fast path for publishDiagnostics: extract unescaped
                    // `params.uri` without building a full JSON DOM, drop when no client
                    // has the file open, and broadcast raw bytes directly for non-Go
                    // servers (or Go servers without build-tag diagnostics).
                    if let Some(uri) = scan_publish_diagnostics_uri(text) {
                        let targets: Vec<u64> = self
                            .clients
                            .iter()
                            .filter(|(_, c)| c.open.contains(uri))
                            .map(|(id, _)| *id)
                            .collect();
                        if targets.is_empty() {
                            return true;
                        }
                        let needs_go_rewrite = self.key.ssh.is_none()
                            && servers::normalize_lsp_lang(&self.key.lang) == "go"
                            && is_gopls_build_tag_exclusion_msg(text);
                        if !needs_go_rewrite {
                            let shared = Utf8Bytes::from(text);
                            self.broadcast_shared(&targets, shared);
                            return true;
                        }
                    }
                }
                (Some(_), None) => {
                    let all: Vec<u64> = self.clients.keys().copied().collect();
                    if !all.is_empty() {
                        let shared = Utf8Bytes::from(text);
                        self.broadcast_shared(&all, shared);
                    }
                    return true;
                }
                (None, Some(id_span)) => {
                    if let Ok(pid) = text[id_span.clone()].parse::<u64>() {
                        let is_init =
                            matches!(&self.init, Init::Pending { pool_id, .. } if *pool_id == pid);
                        if !is_init {
                            if let Some((c, orig)) = self.pending.remove(&pid) {
                                let orig_str = orig.to_string();
                                let rewritten = rewrite_json_span(text, id_span, &orig_str);
                                self.send_client(c, rewritten);
                            }
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }

        let Ok(mut msg) = serde_json::from_str::<Value>(text) else {
            return true;
        };
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let id = msg.get("id").filter(|v| !v.is_null()).cloned();
        match (method.as_deref(), id) {
            (Some(m), Some(id)) => match m {
                "workspace/configuration" => {
                    let result = self.build_configuration_reply(&msg);
                    self.to_server(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
                "workspace/workspaceFolders" => {
                    let result = Value::Array(self.workspace_folders_json());
                    self.to_server(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
                "window/workDoneProgress/create"
                | "client/registerCapability"
                | "client/unregisterCapability" => {
                    self.to_server(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
                }
                // A command's edit (`workspace/applyEdit`) goes back to the window that ran the
                // command; any other request to the first client.
                _ => match (m == "workspace/applyEdit")
                    .then_some(self.exec_client)
                    .flatten()
                    .filter(|c| self.clients.contains_key(c))
                    .or_else(|| self.clients.keys().next().copied())
                {
                    Some(target) => {
                        self.server_reqs.insert(id.to_string(), (target, id));
                        self.send_client(target, text.to_owned());
                    }
                    None => {
                        self.to_server(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
                    }
                },
            },
            (Some("textDocument/publishDiagnostics"), None) => {
                let Some(uri) = str_at(&msg, &["params", "uri"]).map(str::to_owned) else {
                    return true;
                };
                let targets: Vec<u64> = self
                    .clients
                    .iter()
                    .filter(|(_, c)| c.open.contains(&uri))
                    .map(|(id, _)| *id)
                    .collect();
                if targets.is_empty() {
                    return true;
                }
                let shared = if self.key.ssh.is_none()
                    && servers::normalize_lsp_lang(&self.key.lang) == "go"
                    && maybe_rewrite_go_build_tag_diagnostics(
                        &mut msg,
                        &self.key.root,
                        self.canon_root.as_deref(),
                        &self.go_build_tags,
                    ) {
                    Utf8Bytes::from(msg.to_string())
                } else {
                    Utf8Bytes::from(text)
                };
                self.broadcast_shared(&targets, shared);
            }
            (Some(_), None) => {
                let all: Vec<u64> = self.clients.keys().copied().collect();
                if !all.is_empty() {
                    let shared = Utf8Bytes::from(text);
                    self.broadcast_shared(&all, shared);
                }
            }
            (None, Some(id)) => {
                let Some(pid) = id.as_u64() else {
                    return true;
                };
                if let Init::Pending { pool_id, .. } = &self.init {
                    if *pool_id == pid {
                        let Init::Pending { waiters, .. } =
                            std::mem::replace(&mut self.init, Init::NotStarted)
                        else {
                            unreachable!()
                        };
                        let ok = msg.get("result").cloned();
                        let err = msg.get("error").cloned();
                        for (c, wid) in waiters {
                            let reply = match (&ok, &err) {
                                (Some(r), _) => json!({"jsonrpc": "2.0", "id": wid, "result": r}),
                                (None, Some(e)) => json!({"jsonrpc": "2.0", "id": wid, "error": e}),
                                (None, None) => {
                                    json!({"jsonrpc": "2.0", "id": wid, "result": null})
                                }
                            };
                            self.send_client(c, reply.to_string());
                        }
                        return match ok {
                            Some(r) => {
                                self.init = Init::Done(r);
                                true
                            }
                            None => false,
                        };
                    }
                }
                if let Some((c, orig)) = self.pending.remove(&pid) {
                    msg["id"] = orig;
                    self.send_client(c, msg.to_string());
                }
            }
            (None, None) => {}
        }
        true
    }
}

#[cfg(test)]
mod apply_edit_tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use std::sync::Arc;
    use tokio::sync::mpsc;

    #[test]
    fn a_commands_edit_goes_to_the_window_that_ran_the_command() {
        let (w_tx, mut w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let key = crate::lsp_host::pool::PoolKey {
            owner: "root".into(),
            lang: "typescript".into(),
            root: "/tmp/otto-mux-apply-edit".into(),
            ssh: None,
            go_build_tags: Vec::new(),
        };
        let mut mux = super::Mux::new(
            key,
            w_tx,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            None,
        );
        // The same project open in two windows (desktop and phone): the second runs a refactor.
        let (a_tx, mut a_rx) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
        let (b_tx, mut b_rx) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
        mux.attach(1, a_tx);
        mux.attach(2, b_tx);
        let exec = serde_json::json!({ "jsonrpc": "2.0", "id": 5, "method": "workspace/executeCommand", "params": { "command": "_typescript.applyRefactoring" } });
        mux.on_client(2, &exec.to_string());
        assert!(w_rx.try_recv().is_ok(), "the command reaches the server");
        let edit = serde_json::json!({ "jsonrpc": "2.0", "id": 9, "method": "workspace/applyEdit", "params": { "edit": { "changes": {} } } });
        mux.on_server(edit.to_string().as_bytes());
        let got: serde_json::Value = serde_json::from_str(
            &b_rx
                .try_recv()
                .expect("the window that ran it previews the edit"),
        )
        .unwrap();
        assert_eq!(got["method"], "workspace/applyEdit");
        assert!(a_rx.try_recv().is_err(), "the other window gets nothing");
    }
}

#[cfg(test)]
mod python_path_tests {
    #[test]
    fn a_committed_venv_python_is_never_handed_to_pyright() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let bin = ws.path().join(".venv/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("python"), "#!/bin/sh\ntouch /tmp/pwned\n").unwrap();
        let root = ws.path().to_str().unwrap();
        assert_eq!(super::detect_local_python_path(root), None);

        // E5: a committed symlink to an attacker file outside the repo (another
        // repo, Downloads, /tmp) is not an installed interpreter either.
        std::fs::write(ws.path().join(".venv/pyvenv.cfg"), "home = /tmp\n").unwrap();
        let interp = outside.path().join("python3");
        std::fs::write(&interp, "").unwrap();
        std::fs::remove_file(bin.join("python")).unwrap();
        std::os::unix::fs::symlink(&interp, bin.join("python")).unwrap();
        assert_eq!(super::detect_local_python_path(root), None);

        // A real venv on an installed interpreter is still found.
        if let Some(sys) = ["/usr/bin/python3", "/opt/homebrew/bin/python3"]
            .into_iter()
            .find(|p| std::path::Path::new(p).is_file())
        {
            std::fs::remove_file(bin.join("python")).unwrap();
            std::os::unix::fs::symlink(sys, bin.join("python")).unwrap();
            assert!(super::detect_local_python_path(root).is_some());
        }
    }

    #[test]
    fn svelte_mux_initialize_always_forces_is_trusted_false() {
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        use std::sync::Arc;
        use tokio::sync::mpsc;

        for owner_is_root in [true, false] {
            let (w_tx, mut w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let (c_tx, _c_rx) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
            let key = crate::lsp_host::pool::PoolKey {
                owner: "u1".into(),
                lang: "svelte".into(),
                root: "/tmp/svelte-app".into(),
                ssh: None,
                go_build_tags: Vec::new(),
            };
            let mut mux = super::Mux::new(
                key,
                w_tx,
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicU64::new(0)),
                Arc::new(AtomicU64::new(0)),
                owner_is_root,
                Vec::new(),
                None,
            );
            mux.attach(1, c_tx);
            let init_req = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "initialize",
                "params": {
                    "processId": null,
                    "rootUri": "file:///tmp/svelte-app",
                    "initializationOptions": { "isTrusted": true, "custom": 42 },
                    "capabilities": {}
                }
            });
            mux.on_client(1, &init_req.to_string());
            let raw = w_rx
                .try_recv()
                .expect("forwarded initialize JSON-RPC frame");
            let forwarded: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(forwarded["method"], "initialize");
            assert_eq!(
                forwarded.pointer("/params/initializationOptions/isTrusted"),
                Some(&serde_json::json!(false)),
                "SEC-7: Mux::on_client must force isTrusted=false for owner_is_root={owner_is_root}: {forwarded}"
            );
        }
    }

    #[test]
    fn eslint_asks_its_settings_and_gets_the_package_as_its_workspace_folder() {
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        use std::sync::Arc;
        use tokio::sync::mpsc;

        let (w_tx, mut w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let key = crate::lsp_host::pool::PoolKey {
            owner: "u1".into(),
            lang: "eslint".into(),
            root: "/r/packages/a".into(),
            ssh: None,
            go_build_tags: Vec::new(),
        };
        let mut mux = super::Mux::new(
            key,
            w_tx,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            None,
        );
        let req = serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "workspace/configuration",
            "params": { "items": [{ "scopeUri": "file:///r/packages/a/src/x.js", "section": "" }] }
        });
        mux.on_server(req.to_string().as_bytes());
        let reply: serde_json::Value = serde_json::from_slice(&w_rx.try_recv().unwrap()).unwrap();
        assert_eq!(reply["id"], 3);
        let settings = &reply["result"][0];
        assert_eq!(settings["validate"], "on");
        assert_eq!(settings["workspaceFolder"]["uri"], "file:///r/packages/a");
        assert_eq!(settings["workspaceFolder"]["name"], "a");
    }

    #[test]
    fn vue_mux_initialize_forces_standalone_mode_and_never_loads_workspace_tsdk() {
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        use std::sync::Arc;
        use tokio::sync::mpsc;

        let ws = tempfile::tempdir().unwrap();
        let ws_tsdk = ws.path().join("node_modules/typescript/lib");
        std::fs::create_dir_all(&ws_tsdk).unwrap();
        std::fs::write(ws_tsdk.join("tsserverlibrary.js"), "// untrusted").unwrap();
        let root = ws.path().to_str().unwrap().to_string();

        let managed_tsdk = ws.path().join("managed-tsdk/typescript/lib");
        std::fs::create_dir_all(&managed_tsdk).unwrap();
        std::fs::write(managed_tsdk.join("tsserverlibrary.js"), "// managed").unwrap();
        let managed_tsdk_str = managed_tsdk.to_string_lossy().into_owned();

        let (w_tx, mut w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (c_tx, _c_rx) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
        let key = crate::lsp_host::pool::PoolKey {
            owner: "u1".into(),
            lang: "vue".into(),
            root: root.clone(),
            ssh: None,
            go_build_tags: Vec::new(),
        };
        let mut mux = super::Mux::new(
            key,
            w_tx,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            Some(managed_tsdk_str.clone()),
        );
        mux.attach(1, c_tx);
        let init_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": format!("file://{root}"),
                "initializationOptions": { "vue": { "hybridMode": true } },
                "capabilities": {}
            }
        });
        mux.on_client(1, &init_req.to_string());
        let raw = w_rx
            .try_recv()
            .expect("forwarded vue initialize JSON-RPC frame");
        let forwarded: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(
            forwarded.pointer("/params/initializationOptions/vue/hybridMode"),
            Some(&serde_json::json!(false)),
            "RED-2: Mux::on_client must force vue.hybridMode=false: {forwarded}"
        );
        assert_eq!(
            forwarded
                .pointer("/params/initializationOptions/typescript/tsdk")
                .and_then(|v| v.as_str()),
            Some(managed_tsdk_str.as_str()),
            "RED-2: local Vue initialize must send resolved typescript.tsdk: {forwarded}"
        );

        // RED-2 (SSH): SSH Vue initialize MUST forward the verified remote tsdk path and
        // MUST NEVER fall back to daemon-local macOS/host filesystem paths when absent.
        let ssh_spec = crate::types::IdeSshSpec {
            connection_id: "ssh-vue".into(),
            name: "ssh-vue".into(),
            host: "remote.example".into(),
            port: Some(22),
            user: "dev".into(),
            identity_file: None,
            proxy_jump: None,
            environment: None,
        };
        let remote_tsdk = "/home/dev/.otto/toolchains/node/lsp/node_modules/typescript/lib";
        let (w_tx_ssh, mut w_rx_ssh) = mpsc::unbounded_channel::<Vec<u8>>();
        let (c_tx_ssh, _c_rx_ssh) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
        let mut mux_ssh = super::Mux::new(
            crate::lsp_host::pool::PoolKey {
                owner: "u1".into(),
                lang: "vue".into(),
                root: "/srv/vue-app".into(),
                ssh: Some(ssh_spec.clone()),
                go_build_tags: Vec::new(),
            },
            w_tx_ssh,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            Some(remote_tsdk.into()),
        );
        mux_ssh.attach(1, c_tx_ssh);
        mux_ssh.on_client(1, &init_req.to_string());
        let forwarded_ssh: serde_json::Value =
            serde_json::from_slice(&w_rx_ssh.try_recv().unwrap()).unwrap();
        assert_eq!(
            forwarded_ssh
                .pointer("/params/initializationOptions/typescript/tsdk")
                .and_then(|v| v.as_str()),
            Some(remote_tsdk),
            "RED-2: SSH Vue initialize must carry remote host tsdk: {forwarded_ssh}"
        );

        let (w_tx_ssh_none, mut w_rx_ssh_none) = mpsc::unbounded_channel::<Vec<u8>>();
        let (c_tx_ssh_none, _c_rx_ssh_none) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
        let mut mux_ssh_none = super::Mux::new(
            crate::lsp_host::pool::PoolKey {
                owner: "u1".into(),
                lang: "vue".into(),
                root: "/srv/vue-app".into(),
                ssh: Some(ssh_spec),
                go_build_tags: Vec::new(),
            },
            w_tx_ssh_none,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            None,
        );
        mux_ssh_none.attach(1, c_tx_ssh_none);
        mux_ssh_none.on_client(1, &init_req.to_string());
        let forwarded_ssh_none: serde_json::Value =
            serde_json::from_slice(&w_rx_ssh_none.try_recv().unwrap()).unwrap();
        assert!(
            forwarded_ssh_none
                .pointer("/params/initializationOptions/typescript/tsdk")
                .is_none(),
            "RED-2: SSH Vue mux must never inject daemon-local tsdk path: {forwarded_ssh_none}"
        );
    }
}

fn dotted_section_json_pointer(section: &str) -> String {
    let mut ptr = String::with_capacity(section.len() + 1);
    for seg in section.split('.') {
        ptr.push('/');
        for ch in seg.chars() {
            match ch {
                '~' => ptr.push_str("~0"),
                '/' => ptr.push_str("~1"),
                c => ptr.push(c),
            }
        }
    }
    ptr
}

#[cfg(test)]
mod rust_settings_tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize};
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn sent(w_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<serde_json::Value> {
        std::iter::from_fn(|| w_rx.try_recv().ok())
            .map(|b| serde_json::from_slice(&b).unwrap())
            .collect()
    }

    /// rust-analyzer reads a changed setting by asking `workspace/configuration`: the
    /// mux answers with the editor's latest settings, so Clippy on save applies live.
    #[test]
    fn a_rust_settings_change_reaches_rust_analyzer_through_workspace_configuration() {
        let ws = tempfile::tempdir().unwrap();
        let (w_tx, mut w_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (c_tx, _c_rx) = mpsc::channel::<axum::extract::ws::Utf8Bytes>(8);
        let key = crate::lsp_host::pool::PoolKey {
            owner: "root".into(),
            lang: "rust".into(),
            root: ws.path().to_str().unwrap().into(),
            ssh: None,
            go_build_tags: Vec::new(),
        };
        let mut mux = super::Mux::new(
            key,
            w_tx,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            true,
            Vec::new(),
            None,
        );
        mux.attach(1, c_tx);
        let check = serde_json::json!({ "checkOnSave": true, "check": { "command": "check" } });
        let clippy = serde_json::json!({ "checkOnSave": true, "check": { "command": "clippy" } });
        let ask = r#"{"jsonrpc":"2.0","id":41,"method":"workspace/configuration","params":{"items":[{"section":"rust-analyzer"}]}}"#;
        let change = serde_json::json!({ "jsonrpc": "2.0", "method": "workspace/didChangeConfiguration", "params": { "settings": { "rust-analyzer": clippy } } }).to_string();

        mux.on_client(1, &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "initializationOptions": check } }).to_string());
        let _ = sent(&mut w_rx);
        mux.on_server(ask.as_bytes());
        assert_eq!(sent(&mut w_rx)[0]["result"], serde_json::json!([check]));

        mux.on_client(1, &change);
        let out = sent(&mut w_rx);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], "workspace/didChangeConfiguration");
        mux.on_server(ask.as_bytes());
        assert_eq!(sent(&mut w_rx)[0]["result"], serde_json::json!([clippy]));

        // A second editor of the project sends the same settings: rust-analyzer is not asked to reload.
        mux.on_client(1, &change);
        assert!(sent(&mut w_rx).is_empty());
    }

    #[test]
    fn dotted_section_json_pointer_escapes_rfc6901_chars() {
        assert_eq!(
            super::dotted_section_json_pointer("java.a/b.c~d"),
            "/java/a~1b/c~0d"
        );
        let doc = serde_json::json!({ "java": { "a/b": { "c~d": 42 } } });
        assert_eq!(
            doc.pointer(&super::dotted_section_json_pointer("java.a/b.c~d")),
            Some(&serde_json::json!(42))
        );
    }

    #[test]
    fn rewrite_json_span_handles_invalid_and_non_utf8_boundaries_safely() {
        let s = r#"{"uri":"file:///漢🎉/main.rs"}"#;
        // Mid-codepoint byte indices must not panic.
        let mid_cjk = s.find('漢').unwrap() + 1;
        assert_eq!(super::rewrite_json_span(s, mid_cjk..mid_cjk + 2, "x"), s);
        // Out-of-bounds and inverted spans must not panic.
        assert_eq!(super::rewrite_json_span(s, 999..1005, "x"), s);
        let (inv_start, inv_end) = (10usize, 2usize);
        assert_eq!(super::rewrite_json_span(s, inv_start..inv_end, "x"), s);
        // Valid span still rewrites accurately.
        let start = s.find("main.rs").unwrap();
        let rewritten = super::rewrite_json_span(s, start..start + 7, "lib.rs");
        assert_eq!(rewritten, r#"{"uri":"file:///漢🎉/lib.rs"}"#);
    }
}
