//! `ottod lsp jenkinsfile` — Otto's Jenkinsfile / Groovy language server
//! (design `jenkins-devops.md` §0 decision 3, §4 "Layer 1").
//!
//! LSP over stdio, spawned by the IDE's language-server pool like any other
//! server (`otto-ide` `lsp_host`, registry entry `jenkinsfile`). It holds no
//! secrets and makes no network calls: it reads only the text the editor sends.
//! Single-threaded and synchronous — one parse per change — so the process
//! stays small (§6: under 60 MiB).
//!
//! Today: full-text sync, `textDocument/documentSymbol` (the [`dsl::outline`])
//! and `publishDiagnostics` for definite syntax errors ([`dsl::SyntaxError`],
//! source `Jenkinsfile`), the advice rules' findings and their quick fixes
//! ([`crate::rules`], `textDocument/codeAction`), and completion, hover and
//! go-to-definition from the step catalogue and the project's shared library
//! ([`crate::assist`]; the catalogue file is chosen by
//! `workspace/didChangeConfiguration` `{ jenkins: { controller } }`). The controller's linter runs from the editor on save
//! (`POST /jenkins/controllers/{id}/lint`), not here.

use std::collections::HashMap;
use std::io::{BufRead, Write};

use serde_json::{json, Value};

use crate::dsl::{self, OutlineNode, Parsed, Span};
use crate::rules::{self, Finding};

struct CachedDoc {
    parsed: Parsed,
    findings: Vec<Finding>,
}

/// The diagnostics' `source`.
pub const SOURCE: &str = "Jenkinsfile";

/// Serve on stdin / stdout until `exit`; the process exit code.
pub fn run_stdio() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(&mut stdin.lock(), &mut stdout.lock())
}

/// Serve one client: 0 after `shutdown` + `exit`, 1 when the input ends first.
pub fn serve(input: &mut impl BufRead, output: &mut impl Write) -> i32 {
    let mut docs: HashMap<String, CachedDoc> = HashMap::new();
    let mut assist = crate::assist::Assist::default();
    let mut shut_down = false;
    while let Some(msg) = read_message(input) {
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            continue; // a response to a request we never send
        };
        let id = msg.get("id").cloned();
        let params = msg.get("params").unwrap_or(&Value::Null);
        let uri = params
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let result = match method {
            "initialize" => {
                assist = crate::assist::Assist::new(params);
                json!({
                "capabilities": {
                    "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": false } },
                    "documentSymbolProvider": true,
                    "completionProvider": { "triggerCharacters": ["."] },
                    "hoverProvider": true,
                    "definitionProvider": true,
                    "codeActionProvider": { "codeActionKinds": ["quickfix"] },
                },
                "serverInfo": { "name": "otto-jenkinsfile", "version": env!("CARGO_PKG_VERSION") },
                })
            }
            "shutdown" => {
                shut_down = true;
                Value::Null
            }
            "exit" => return if shut_down { 0 } else { 1 },
            "textDocument/didOpen" => {
                let text = params
                    .pointer("/textDocument/text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                open(
                    &mut docs,
                    output,
                    &uri,
                    text,
                    params.pointer("/textDocument/version"),
                );
                continue;
            }
            "textDocument/didChange" => {
                let text = docs
                    .get(&uri)
                    .map(|d| d.parsed.text().to_string())
                    .unwrap_or_default();
                let changes = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let next = apply_changes(text, changes);
                open(
                    &mut docs,
                    output,
                    &uri,
                    &next,
                    params.pointer("/textDocument/version"),
                );
                continue;
            }
            "textDocument/didClose" => {
                docs.remove(&uri);
                notify(
                    output,
                    "textDocument/publishDiagnostics",
                    json!({ "uri": uri, "diagnostics": [] }),
                );
                continue;
            }
            "textDocument/codeAction" => match docs.get(&uri) {
                Some(doc) => Value::Array(code_actions_from_findings(
                    &doc.parsed,
                    &doc.findings,
                    &uri,
                    params,
                )),
                None => json!([]),
            },
            "textDocument/completion" | "textDocument/hover" | "textDocument/definition" => {
                match docs.get(&uri) {
                    Some(doc) => assist.answer(method, &doc.parsed, params),
                    None => Value::Null,
                }
            }
            "workspace/didChangeConfiguration" => {
                assist.configure(params);
                continue;
            }
            "textDocument/documentSymbol" => match docs.get(&uri) {
                Some(doc) => Value::Array(
                    dsl::outline(&doc.parsed)
                        .iter()
                        .map(|n| symbol(&doc.parsed, n))
                        .collect(),
                ),
                None => json!([]),
            },
            _ => {
                if let Some(id) = id {
                    write_message(
                        output,
                        &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("{method} is not supported") } }),
                    );
                }
                continue;
            }
        };
        if let Some(id) = id {
            write_message(
                output,
                &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            );
        }
    }
    if shut_down {
        0
    } else {
        1
    }
}

fn finding_diagnostic(p: &Parsed, f: &Finding) -> Value {
    json!({
        "range": range(p, f.span),
        "severity": match f.severity { rules::Severity::Warning => 2, rules::Severity::Info => 3 },
        "source": SOURCE,
        "code": f.rule,
        "codeDescription": { "href": rules::doc_url(f.rule) },
        "message": f.message,
    })
}

fn code_actions_from_findings(
    p: &Parsed,
    findings: &[Finding],
    uri: &str,
    params: &Value,
) -> Vec<Value> {
    let asked: std::collections::HashSet<&str> = params
        .pointer("/context/diagnostics")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    let line = |key: &str| {
        params
            .pointer(&format!("/range/{key}/line"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32
    };
    let (first, last) = (line("start"), line("end"));
    let edit = |edits: &[rules::Edit]| {
        let edits: Vec<Value> = edits
            .iter()
            .map(|e| json!({ "range": range(p, e.span), "newText": e.text }))
            .collect();
        json!({ "changes": { uri: edits } })
    };
    let mut out: Vec<Value> = Vec::new();
    let mut seen_titles: std::collections::HashSet<String> = std::collections::HashSet::new();
    for f in findings {
        let (start, end) = (p.lsp_position(f.span.start).0, p.lsp_position(f.span.end).0);
        if end < first || start > last || !(asked.is_empty() || asked.contains(f.rule)) {
            continue;
        }
        let diags = json!([finding_diagnostic(p, f)]);
        let action = match &f.fix {
            Some(rules::Fix::Edits { title, edits }) => Some(json!({
                "title": title, "kind": "quickfix", "isPreferred": true, "diagnostics": diags, "edit": edit(edits),
            })),
            Some(rules::Fix::PinImage {
                title,
                image,
                registry,
                span,
            }) => Some(json!({
                "title": title, "kind": "quickfix", "isPreferred": true, "diagnostics": diags,
                "command": { "title": title, "command": rules::lsp::PIN_IMAGE_COMMAND, "arguments": [{ "uri": uri, "range": range(p, *span), "image": image, "registry": registry }] },
            })),
            None => None,
        };
        let suppress = json!({
            "title": format!("Suppress {} here (write the reason after the colon)", f.rule),
            "kind": "quickfix", "diagnostics": diags, "edit": edit(&[rules::suppress_edit(p, f)]),
        });
        for a in action.into_iter().chain([suppress]) {
            let title = a["title"].as_str().unwrap_or_default().to_string();
            if seen_titles.insert(title) {
                out.push(a);
            }
        }
    }
    out
}

fn open(
    docs: &mut HashMap<String, CachedDoc>,
    output: &mut impl Write,
    uri: &str,
    text: &str,
    version: Option<&Value>,
) {
    let parsed = dsl::parse(text);
    let findings = rules::check(&parsed);
    let mut diagnostics: Vec<Value> = Vec::with_capacity(parsed.errors.len() + findings.len());
    for e in &parsed.errors {
        diagnostics.push(json!({
            "range": range(&parsed, e.span),
            "severity": 1,
            "source": SOURCE,
            "message": e.message,
        }));
    }
    for f in &findings {
        diagnostics.push(finding_diagnostic(&parsed, f));
    }
    let mut params = json!({ "uri": uri, "diagnostics": diagnostics });
    if let Some(v) = version.filter(|v| v.is_number()) {
        params["version"] = v.clone();
    }
    notify(output, "textDocument/publishDiagnostics", params);
    docs.insert(uri.to_string(), CachedDoc { parsed, findings });
}

/// Compute the byte offset of a 0-based LSP `(line, utf16_character)` via a
/// lightweight newline scan instead of re-parsing the full AST.
fn offset_of_lsp_str(text: &str, line: u32, character: u32) -> usize {
    let mut line_start = 0usize;
    let mut current_line = 0u32;
    if line > 0 {
        let bytes = text.as_bytes();
        let mut found = false;
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                current_line += 1;
                if current_line == line {
                    line_start = i + 1;
                    found = true;
                    break;
                }
            }
        }
        if !found {
            return text.len();
        }
    }
    let mut units = 0u32;
    for (i, ch) in text[line_start..].char_indices() {
        if units >= character || ch == '\n' {
            return line_start + i;
        }
        units += ch.len_utf16() as u32;
    }
    text.len()
}

/// Full-text changes replace the text; ranged ones are applied in order.
fn apply_changes(mut text: String, changes: &[Value]) -> String {
    for c in changes {
        let Some(new) = c.get("text").and_then(Value::as_str) else {
            continue;
        };
        let Some(r) = c.get("range") else {
            text = new.to_string();
            continue;
        };
        let at = |key: &str| {
            let line = r
                .pointer(&format!("/{key}/line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let ch = r
                .pointer(&format!("/{key}/character"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            offset_of_lsp_str(&text, line, ch)
        };
        let (start, end) = (at("start"), at("end"));
        if start <= end {
            text.replace_range(start..end, new);
        }
    }
    text
}

pub(crate) fn range(p: &Parsed, span: Span) -> Value {
    let (sl, sc) = p.lsp_position(span.start);
    let (el, ec) = p.lsp_position(span.end);
    json!({ "start": { "line": sl, "character": sc }, "end": { "line": el, "character": ec } })
}

/// An outline node as an LSP `DocumentSymbol`.
fn symbol(p: &Parsed, n: &OutlineNode) -> Value {
    // LSP SymbolKind: Module 2, Namespace 3, Class 5, Method 6, Property 7, Function 12, Event 24.
    let kind = match n.kind {
        "pipeline" => 2,
        "stage" | "parallel" | "branch" => 3,
        "class" => 5,
        "section" => 7,
        "function" => 12,
        "post" => 24,
        _ => 6,
    };
    let selection = if n.span.start <= n.selection.start && n.selection.end <= n.span.end {
        n.selection
    } else {
        n.span
    };
    let mut v = json!({
        "name": if n.name.is_empty() { n.kind } else { n.name.as_str() },
        "kind": kind,
        "range": range(p, n.span),
        "selectionRange": range(p, selection),
        "children": n.children.iter().map(|c| symbol(p, c)).collect::<Vec<_>>(),
    });
    if let Some(d) = &n.detail {
        v["detail"] = json!(d);
    }
    v
}

fn notify(output: &mut impl Write, method: &str, params: Value) {
    write_message(
        output,
        &json!({ "jsonrpc": "2.0", "method": method, "params": params }),
    );
}

fn write_message(output: &mut impl Write, msg: &Value) {
    let body = msg.to_string();
    // A closed stdout means the client is gone; the next read ends the loop.
    if let Err(e) =
        write!(output, "Content-Length: {}\r\n\r\n{body}", body.len()).and_then(|()| output.flush())
    {
        tracing::debug!(error = %e, "jenkins lsp: write_message failed");
    }
}

/// Maximum LSP JSON-RPC frame body size (32 MiB) to prevent OOM on malformed headers.
const MAX_LSP_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// One `Content-Length`-framed JSON message; `None` at the end of input.
/// A frame whose body is not JSON or exceeds [`MAX_LSP_FRAME_BYTES`] is skipped/rejected.
fn read_message(input: &mut impl BufRead) -> Option<Value> {
    let mut line = String::new();
    loop {
        let mut len: Option<usize> = None;
        loop {
            line.clear();
            if input.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                if len.is_some() {
                    break;
                }
                continue;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().ok();
                }
            }
        }
        let body_len = len?;
        if body_len > MAX_LSP_FRAME_BYTES {
            tracing::warn!(
                body_len,
                max = MAX_LSP_FRAME_BYTES,
                "jenkins lsp: rejecting oversized frame"
            );
            return None;
        }
        let mut body = vec![0u8; body_len];
        input.read_exact(&mut body).ok()?;
        if let Ok(v) = serde_json::from_slice(&body) {
            return Some(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: Value) -> String {
        let s = v.to_string();
        format!("Content-Length: {}\r\n\r\n{s}", s.len())
    }

    fn messages(out: &[u8]) -> Vec<Value> {
        let mut r = std::io::BufReader::new(out);
        std::iter::from_fn(|| read_message(&mut r)).collect()
    }

    #[test]
    fn a_session_opens_edits_lists_symbols_and_exits() {
        let uri = "file:///repo/Jenkinsfile";
        let good = "pipeline {\n  agent any\n  stages {\n    stage('Build') {\n      steps { sh 'make' }\n    }\n  }\n}\n";
        let broken = "pipeline {\n  stages {\n";
        let input = [
            frame(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} } })),
            frame(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} })),
            frame(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri, "languageId": "jenkinsfile", "version": 1, "text": broken } } })),
            frame(json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": { "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": good }] } })),
            // A ranged edit: Build → Test.
            frame(json!({ "jsonrpc": "2.0", "method": "textDocument/didChange", "params": { "textDocument": { "uri": uri, "version": 3 }, "contentChanges": [{ "range": { "start": { "line": 3, "character": 11 }, "end": { "line": 3, "character": 16 } }, "text": "Test" }] } })),
            frame(json!({ "jsonrpc": "2.0", "id": 2, "method": "textDocument/documentSymbol", "params": { "textDocument": { "uri": uri } } })),
            frame(json!({ "jsonrpc": "2.0", "id": 3, "method": "textDocument/formatting", "params": {} })),
            frame(json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" })),
            frame(json!({ "jsonrpc": "2.0", "method": "exit" })),
        ]
        .concat();
        let mut out = Vec::new();
        let code = serve(&mut std::io::BufReader::new(input.as_bytes()), &mut out);
        assert_eq!(code, 0);
        let msgs = messages(&out);
        assert_eq!(msgs[0]["id"], 1);
        assert_eq!(
            msgs[0]["result"]["capabilities"]["documentSymbolProvider"],
            true
        );
        // didOpen of the broken text: two unclosed braces, placed on lines 0 and 1.
        assert_eq!(msgs[1]["method"], "textDocument/publishDiagnostics");
        let diags = msgs[1]["params"]["diagnostics"].as_array().unwrap();
        assert_eq!(diags.len(), 2);
        assert_eq!(
            diags[0]["range"]["start"],
            json!({ "line": 0, "character": 9 })
        );
        assert_eq!(diags[0]["source"], SOURCE);
        assert_eq!(msgs[1]["params"]["version"], 1);
        // The fix clears them; the rules speak once the file parses (no timeout, no buildDiscarder).
        let codes: Vec<&Value> = msgs[2]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| &d["code"])
            .collect();
        assert_eq!(codes, [&json!("JX003"), &json!("JX009")]);
        assert_eq!(msgs[3]["params"]["version"], 3);
        let symbols = &msgs[4]["result"];
        assert_eq!(msgs[4]["id"], 2);
        assert_eq!(symbols[0]["name"], "pipeline");
        assert_eq!(symbols[0]["children"][0]["name"], "agent");
        let stage = &symbols[0]["children"][1];
        assert_eq!(stage["name"], "Test");
        assert_eq!(
            stage["selectionRange"]["start"],
            json!({ "line": 3, "character": 10 })
        );
        assert_eq!(stage["range"]["end"]["line"], 5);
        assert_eq!(stage["children"][0]["name"], "sh");
        assert_eq!(stage["children"][0]["detail"], "make");
        assert_eq!(msgs[5]["error"]["code"], -32601);
        assert_eq!(msgs[6]["id"], 4);
        assert_eq!(msgs[6]["result"], Value::Null);
    }

    #[test]
    fn end_of_input_without_shutdown_is_an_error_exit() {
        let mut out = Vec::new();
        let input = frame(json!({ "jsonrpc": "2.0", "method": "initialized" }))
            + "Content-Length: 3\r\n\r\nnot";
        assert_eq!(
            serve(&mut std::io::BufReader::new(input.as_bytes()), &mut out),
            1
        );
        assert!(out.is_empty());
    }

    #[test]
    fn rejects_oversized_content_length_without_oom() {
        let mut out = Vec::new();
        let huge = format!("Content-Length: {}\r\n\r\n{{}}", MAX_LSP_FRAME_BYTES + 1);
        assert_eq!(
            serve(&mut std::io::BufReader::new(huge.as_bytes()), &mut out),
            1
        );
        assert!(out.is_empty());
    }
}
