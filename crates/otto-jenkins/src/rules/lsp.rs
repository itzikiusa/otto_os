//! The rules over LSP: `publishDiagnostics` entries and `textDocument/codeAction`
//! quick fixes for `ottod lsp jenkinsfile` ([`crate::lsp`]).

use serde_json::{json, Value};

use super::{check, doc_url, suppress_edit, Edit, Finding, Fix, Severity};
use crate::dsl::Parsed;
use crate::lsp::{range, SOURCE};

/// The command of the JX005 fix: the editor asks the daemon for the digest
/// (`GET /jenkins/image-digest`) and replaces `range` with the pinned image.
pub const PIN_IMAGE_COMMAND: &str = "otto.jenkins.pinImageDigest";

/// The rule findings of `p` as LSP diagnostics (code = rule ID, "why" link).
pub fn diagnostics(p: &Parsed) -> Vec<Value> {
    check(p).iter().map(|f| diagnostic(p, f)).collect()
}

fn diagnostic(p: &Parsed, f: &Finding) -> Value {
    json!({
        "range": range(p, f.span),
        "severity": match f.severity { Severity::Warning => 2, Severity::Info => 3 },
        "source": SOURCE,
        "code": f.rule,
        "codeDescription": { "href": doc_url(f.rule) },
        "message": f.message,
    })
}

/// Quick fixes (and "Suppress …") for the findings on the lines of the request's
/// `range`; only those of its `context.diagnostics` when it names rules (the
/// editor's lint tooltip asks per diagnostic).
pub fn code_actions(p: &Parsed, uri: &str, params: &Value) -> Vec<Value> {
    let asked: Vec<&str> = params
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
    let edit = |edits: &[Edit]| {
        let edits: Vec<Value> = edits
            .iter()
            .map(|e| json!({ "range": range(p, e.span), "newText": e.text }))
            .collect();
        json!({ "changes": { uri: edits } })
    };
    let mut out: Vec<Value> = Vec::new();
    let mut seen_titles: std::collections::HashSet<String> = std::collections::HashSet::new();
    for f in check(p) {
        let (start, end) = (p.lsp_position(f.span.start).0, p.lsp_position(f.span.end).0);
        if end < first || start > last || !(asked.is_empty() || asked.contains(&f.rule)) {
            continue;
        }
        let diags = json!([diagnostic(p, &f)]);
        let action = match &f.fix {
            Some(Fix::Edits { title, edits }) => Some(json!({
                "title": title, "kind": "quickfix", "isPreferred": true, "diagnostics": diags, "edit": edit(edits),
            })),
            Some(Fix::PinImage {
                title,
                image,
                registry,
                span,
            }) => Some(json!({
                "title": title, "kind": "quickfix", "isPreferred": true, "diagnostics": diags,
                "command": { "title": title, "command": PIN_IMAGE_COMMAND, "arguments": [{ "uri": uri, "range": range(p, *span), "image": image, "registry": registry }] },
            })),
            None => None,
        };
        let suppress = json!({
            "title": format!("Suppress {} here (write the reason after the colon)", f.rule),
            "kind": "quickfix", "diagnostics": diags, "edit": edit(&[suppress_edit(p, &f)]),
        });
        for a in action.into_iter().chain([suppress]) {
            let title_key = a["title"].as_str().unwrap_or_default();
            if seen_titles.insert(title_key.to_string()) {
                out.push(a);
            }
        }
    }
    out
}
