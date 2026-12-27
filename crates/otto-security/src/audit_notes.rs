//! Separates notes ("someone should look here") from findings.
//!
//! Some rules fire on a shape, such as any `unsafe` block or any file path held in a variable,
//! and know nothing about the data. Those findings stay in the report as low confidence, with the
//! reason, and return to the normal list when an engine that did follow the data agrees
//! (see `consensus`). Nothing is dropped here.

use std::collections::{HashMap, HashSet};
use std::path::Path;

mod actions;
mod csharp;
mod go;
mod java;
mod js;
mod python;
pub(crate) mod record;
mod svelte_html;

use serde_json::Value;

use crate::{Finding, FindingRelevance, ReachState};

const TEST_FILE: &str =
    "This file is only used by tests, so nothing in it runs in the finished program.";
const REVIEW_ONLY: &str = "This rule marks a place to review. It does not show a weakness.";
const CODE_QUALITY: &str =
    "This rule looks for ordinary bugs, not for something an attacker can use.";
const EMPTY_COOKIE: &str = "This is an empty cookie. Its flags are set where it is filled in.";
const NO_INPUT_SEEN: &str =
    "The rule treats every parameter as hostile. Otto read this function and saw no outside input reach the line.";
const NOT_READ: &str =
    "The value comes from a function Otto did not read, so nothing shows that outside input is still in it.";
const NO_DATA_FLOW: &str =
    "The rule only sees that a value is not constant. No scanner followed outside input to this line.";
const IMPORT_ONLY: &str = "An import is not a use. The calls are reported on their own lines.";
const CHECKSUM: &str =
    "Nothing around this line names a password, key, token or signature, so it looks like a checksum.";
const PLAIN_RANDOM: &str =
    "None of the uses in this file is near a password, key, token or other secret value.";
const ORDINARY_MODE: &str =
    "Other users can read this file but not change it, and nothing around it names a secret.";
const GO_TLS_DEFAULT: &str =
    "Otto's code check: this module's Go version already refuses TLS below 1.2 by default.";
const REQUEST_COOKIE: &str =
    "Otto's code check: this cookie is sent with an outgoing request, where these flags do not exist.";
const NOT_THE_SECRET: &str =
    "The message mentions a password or token, but the value it logs is something else.";
const SHOWN_ONLY: &str =
    "The rule marks an object that is shown on a page. Nothing on this line stores it.";
const PATH_ONLY: &str =
    "This line only builds a path. Otto follows it and reports the file access when input gets there unchecked.";
const REMOVED_COOKIE: &str =
    "Otto's code check: this removes the cookie, so there is no value to protect.";
const FLAG_IS_SET: &str = "Otto's code check: the cookie sets this flag from a value.";
const STRONG_KEY: &str = "Otto's code check: RSA keys of 2048 bits or more are not weak.";
const OWN_INPUT: &str =
    "Nothing in this package talks to a network. The value comes from the person who runs the program.";
const PLAIN_VALUES: &str =
    "Otto's code check: Go's JSON decoder fills an `interface{}` with plain maps, lists and values, never with other types.";
const FIXED_MESSAGE: &str = "Otto's code check: the message is a fixed text with no data in it.";
const LOW_TRUST_AUDIT: &str =
    "The rule's own author marks it as a place to review, with low confidence.";
const NO_SHELL: &str =
    "Otto's code check: the program gets its arguments as a list, so no shell reads them.";
const NOTHING_LOADED: &str =
    "Otto's code check: this line writes data or loads plain values only, so no object is created from it.";
const ESCAPED_MARKUP: &str =
    "Every value put into the markup on this line goes through an escaping function.";
const ONE_CLASS: &str =
    "The rule sees one class. A login required for the whole application, or by a base class, is not visible to it.";
const OWN_PROCESS: &str =
    "Otto's code check: `Process` is a class of this project here, not a program started on the server.";
const ORIGIN_CHECKED: &str =
    "Otto's code check: without a `CheckOrigin` function, gorilla/websocket refuses other origins by itself.";
const READ_ONLY_WALK: &str =
    "Otto's code check: the loop only reads through the object, it never writes to it.";

/// gosec rules that fire on any value that is not constant. gosec's own taint rules (G701 to
/// G706) and Otto's verifier follow the data for the same weaknesses.
const GOSEC_SHAPE_RULES: &[&str] = &["G107", "G201", "G202", "G203", "G204", "G304"];
const GOSEC_IMPORT_RULES: &[&str] = &["G501", "G502", "G503", "G504", "G505", "G506", "G507"];
const GOSEC_MODE_RULES: &[&str] = &["G301", "G302", "G306"];
/// gosec's taint rules for commands, paths and requests. They also start at `os.Args` and
/// `os.Getenv`.
const GOSEC_TAINT_RULES: &[&str] = &["G702", "G703", "G704"];
/// Imports that can bring in somebody else's data.
const OUTSIDE_IMPORTS: &[&str] = &[
    "\"net\"",
    "net/http",
    "net/rpc",
    "net/smtp",
    "archive/",
    "grpc",
    "gin-gonic",
    "/echo",
    "fiber",
    "fasthttp",
    "websocket",
    "/chi",
    "/mux",
    "/mcp",
    "lambda",
    "nats",
    "kafka",
    "amqp",
    "connectrpc",
];

const SECRET_WORDS: &[&str] = &[
    "passw",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "credential",
    "signature",
    "signed",
    "signing",
    "sign(",
    "hmac",
    "session",
    "apikey",
    "api_key",
    "privatekey",
    "private_key",
    "certificate",
];
const RANDOM_WORDS: &[&str] = &[
    "nonce",
    "otp",
    "salt",
    "csrf",
    "captcha",
    "invite",
    "key",
    "randstr",
    "randomstr",
    "cookie",
];
const FILE_WORDS: &[&str] = &[
    "config", "key", "shadow", "cert", "pem", "backup", "database", "dump",
];

/// Source files read once each.
struct Sources<'a> {
    root: &'a Path,
    files: HashMap<String, Vec<String>>,
    /// Whether the settings of the project give its Flask app one fixed host. `None`: not looked up.
    fixed_host: Option<bool>,
    /// Whether the Java code logs users in with a cookie and has no CSRF protection.
    cookie_login: Option<bool>,
    /// The JavaScript file whose data flow was looked at last.
    js_file: Option<crate::verifier::js_proof::ParsedFile>,
    /// Memoized cross-file HTML-sanitizer checks for `(rel_path, symbol_name)`.
    html_sanitizer_cache: HashMap<(String, String), bool>,
}

impl<'a> Sources<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: HashMap::new(),
            fixed_host: None,
            cookie_login: None,
            js_file: None,
            html_sanitizer_cache: HashMap::new(),
        }
    }

    fn lines(&mut self, path: &str) -> &[String] {
        let root = self.root;
        self.files.entry(path.to_owned()).or_insert_with(|| {
            std::fs::read_to_string(root.join(path))
                .map(|text| text.lines().map(str::to_owned).collect())
                .unwrap_or_default()
        })
    }

    fn line(&mut self, path: &str, line: u64) -> String {
        self.lines(path)
            .get((line as usize).saturating_sub(1))
            .cloned()
            .unwrap_or_default()
    }

    /// The text from `line` until its parentheses are closed.
    fn call(&mut self, path: &str, line: u64) -> String {
        let mut text = String::new();
        for l in line..line + 12 {
            text += &self.line(path, l);
            let count = |c: char| text.matches(c).count();
            if count('(') <= count(')') {
                break;
            }
        }
        text
    }

    /// A Go `exec.Command` that starts a program directly. A shell (`sh -c`) reads the whole
    /// string as code, so a value there stays a finding.
    fn runs_plain_command(&mut self, path: &str, line: u64) -> bool {
        let call = self.call(path, line);
        let shell = ["\"-c\"", "\"/c\"", "\"/C\"", "\"-Command\"", "\"-lc\""];
        ["exec.Command", "syscall.Exec("]
            .iter()
            .any(|c| call.contains(c))
            && !shell.iter().any(|s| call.contains(s))
    }

    /// No Go file next to `path` imports a server, client or archive package.
    #[allow(clippy::disallowed_methods)] // `mark_gosec` runs in spawn_blocking
    fn is_local_program(&mut self, path: &str) -> bool {
        let folder = self.root.join(path);
        let Some(files) = folder.parent().and_then(|d| std::fs::read_dir(d).ok()) else {
            return false;
        };
        files.flatten().all(|file| {
            let file = file.path();
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if !name.ends_with(".go") || name.ends_with("_test.go") {
                return true;
            }
            std::fs::read_to_string(&file).is_ok_and(|text| {
                !text
                    .lines()
                    .take_while(|l| !l.starts_with("func "))
                    .any(|l| l.contains('"') && OUTSIDE_IMPORTS.iter().any(|i| l.contains(i)))
            })
        })
    }

    /// The lines around `line`, cut at the start and end of a top-level item.
    fn around(&mut self, path: &str, line: u64, reach: usize) -> String {
        let lines = self.lines(path);
        let at = (line as usize).saturating_sub(1);
        if at >= lines.len() {
            return String::new();
        }
        let top = |l: &String| l.starts_with(|c: char| !c.is_whitespace() && c != '}' && c != ')');
        let mut from = at;
        while from > 0 && at - from < reach && !top(&lines[from]) {
            from -= 1;
        }
        let mut to = at;
        while to + 1 < lines.len() && to - at < reach && !lines[to].starts_with('}') {
            to += 1;
        }
        lines[from..=to].join("\n")
    }
}

fn names_any(text: &str, words: &[&[&str]]) -> bool {
    let text = text.to_ascii_lowercase();
    words.iter().copied().flatten().any(|w| text.contains(w))
}

fn demote(finding: &mut Finding, reason: &str) {
    finding.relevance = Some(FindingRelevance::LowConfidence);
    finding.mitigation_reason = Some(reason.into());
}

/// Marks notes among gosec's findings.
pub(crate) fn mark_gosec(root: &Path, findings: &mut [Finding]) {
    let mut src = Sources::new(root);
    for f in findings.iter_mut().filter(|f| f.engine == "gosec") {
        let Some(line) = f.line else { continue };
        let rule = f.rule.as_str();
        let reason = if GOSEC_IMPORT_RULES.contains(&rule) {
            Some(IMPORT_ONLY)
        } else if GOSEC_SHAPE_RULES.contains(&rule) {
            (rule != "G204" || src.runs_plain_command(&f.path, line)).then_some(NO_DATA_FLOW)
        } else if GOSEC_MODE_RULES.contains(&rule) {
            let ordinary = file_mode(&src.line(&f.path, line)).is_some_and(|m| m & 0o022 == 0);
            // A folder's mode shows file names, not what is in the files.
            (ordinary
                && (rule == "G301"
                    || !names_any(&src.around(&f.path, line, 15), &[SECRET_WORDS, FILE_WORDS])))
            .then_some(ORDINARY_MODE)
        } else if GOSEC_TAINT_RULES.contains(&rule) {
            src.is_local_program(&f.path).then_some(OWN_INPUT)
        } else if rule == "G124" {
            let text = src.line(&f.path, line);
            is_request_cookie(&mut src, &f.path, &text).then_some(REQUEST_COOKIE)
        } else if rule == "G401" {
            checksum(&mut src, f, line)
        } else {
            None
        };
        if let Some(reason) = reason.or_else(|| go::note(&mut src, f, line)) {
            demote(f, reason);
        }
    }
}

/// Marks notes among Opengrep's and the verifier's findings. `rules` is the rule pack and
/// `quiet` holds the `(path, line)` pairs of findings in functions the verifier read to the end
/// without seeing outside input reach that line. In `guessed` the value there is what a function
/// it could not read returned.
pub(crate) fn mark_sast(
    root: &Path,
    findings: &mut [Finding],
    rules: &Value,
    quiet: &HashSet<(String, u64)>,
    guessed: &HashSet<(String, u64)>,
) {
    let meta: HashMap<&str, &Value> = rules["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((r["id"].as_str()?, r)))
        .collect();
    let mut src = Sources::new(root);
    for f in findings.iter_mut() {
        if f.relevance == Some(FindingRelevance::LowConfidence) {
            // Without a reason, another note on the same line would bring it back.
            if f.mitigation_reason.is_none() && f.path.ends_with(".go") {
                f.mitigation_reason = Some(LOW_TRUST_AUDIT.into());
            }
            continue;
        }
        // Cross-file proven taint flows from Otto's verifier carry explicit FlowReported
        // provenance and must never be demoted by single-file dataflow heuristics.
        // Still evaluate test-file status and CWE-328 checksum context (weak-hash is not taint).
        if f.engine == "otto-verifier"
            && f.reachability
                .as_ref()
                .is_some_and(|r| r.state == ReachState::FlowReported)
        {
            if let Some(line) = f.line {
                let reason = if is_test_file(&f.path)
                    || (f.path.ends_with(".py") && python::is_test_file_in(&mut src, &f.path))
                {
                    Some(TEST_FILE)
                } else if f.cwe_ids.iter().any(|c| c == "CWE-328") {
                    checksum(&mut src, f, line)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    demote(f, reason);
                }
            }
            continue;
        }
        go::name_weakness(&mut src, f);
        js::name_weakness(&mut src, f);
        let Some(line) = f.line else { continue };
        if f.engine == "opengrep" && python::is_worth_showing(&mut src, f, line) {
            continue;
        }
        if f.engine == "opengrep" && java::is_weakness(&mut src, f, line) {
            continue;
        }
        if js::is_typed_pattern(&mut src, f, line) {
            continue;
        }
        let has_cwe = |cwe: &str| f.cwe_ids.iter().any(|c| c == cwe);
        let reason = match meta.get(f.rule.as_str()) {
            Some(rule) if f.engine == "opengrep" => {
                // A shell command built from a parameter is a weakness in the function itself.
                let quiet = !has_cwe("CWE-78") && quiet.contains(&(f.path.clone(), line));
                rule_note(rule, quiet, &f.path)
                    .or_else(|| {
                        let taint = rule["mode"].as_str() == Some("taint");
                        (taint && guessed.contains(&(f.path.clone(), line))).then_some(NOT_READ)
                    })
                    .or_else(|| {
                        (quiet && src.runs_plain_command(&f.path, line)).then_some(NO_DATA_FLOW)
                    })
                    .or_else(|| {
                        let joins = f.rule.ends_with("path-join-resolve-traversal");
                        let opens = src.line(&f.path, line).contains("File");
                        (quiet && joins && !opens).then_some(PATH_ONLY)
                    })
                    .or_else(|| code_note(&mut src, f, line))
            }
            _ => None,
        }
        .or_else(|| has_cwe("CWE-328").then(|| checksum(&mut src, f, line))?)
        .or_else(|| f.rule.ends_with(".rust.sql-format").then_some(NO_DATA_FLOW))
        .or_else(|| language_note(&mut src, f, line));
        if let Some(reason) = reason {
            demote(f, reason);
        }
    }
    actions::mark(&mut src, findings);
}

/// Marks uses of GitHub Actions by tag, see `actions`.
pub(crate) fn mark_actions(root: &Path, findings: &mut [Finding]) {
    actions::mark(&mut Sources::new(root), findings);
}

/// Folders the Go tool never builds, and the file names the JavaScript test runners look for.
pub(crate) fn is_test_file(path: &str) -> bool {
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or("");
    let script = [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts"]
        .iter()
        .any(|end| name.ends_with(end));
    let folders = parts;
    // `login.integration-test.ts`, `login.test-utils.ts`
    let mut marks = name.split('.').skip(1);
    let marked =
        marks.any(|mark| mark == "e2e" || mark.starts_with("test-") || mark.ends_with("-test"));
    let is_rust = name.ends_with(".rs");
    let mut prev_dir = "";
    let mut in_e2e_fixtures = false;
    let mut in_test_dir = false;
    for dir in folders {
        if dir == "testdata"
            || (script && matches!(dir, "__tests__" | "__mocks__" | "testing"))
            || (is_rust && dir == "tests")
        {
            in_test_dir = true;
            break;
        }
        if prev_dir == "fixtures" && matches!(dir, "e2e" | "test" | "tests") {
            in_e2e_fixtures = true;
            break;
        }
        prev_dir = dir;
    }
    (script
        && (marked
            || [".test.", ".spec.", "-spec."]
                .iter()
                .any(|mark| name.contains(mark))))
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name == "tests.rs"
        || in_test_dir
        || in_e2e_fixtures
}

/// True when 1-based `line` sits inside a `#[cfg(test)]` `mod` or `#[test]` / `#[tokio::test]`
/// item in a Rust source file. Tracks brace depth so code after a closed `#[cfg(test)]` block
/// is never affected.
pub(crate) fn rust_in_cfg_test(lines: &[String], line: u64) -> bool {
    let target = line as usize;
    if target == 0 || target > lines.len() {
        return false;
    }
    let mut pending_test_attr = false;
    let mut in_test_brace_depth: Option<i32> = None;
    let mut depth: i32 = 0;
    for (idx, raw) in lines.iter().enumerate() {
        let ln = idx + 1;
        let trimmed = raw.trim();
        let stripped = trimmed.split("//").next().unwrap_or("").trim();
        if in_test_brace_depth.is_none() {
            if stripped.starts_with("#[") {
                let compact: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();
                if compact.starts_with("#[cfg(test)]")
                    || compact.starts_with("#[test]")
                    || compact.contains("::test]")
                    || compact.contains("::test(")
                    || compact.starts_with("#[rstest")
                {
                    pending_test_attr = true;
                }
            } else if pending_test_attr && !stripped.is_empty() {
                if stripped.contains('{') {
                    in_test_brace_depth = Some(depth);
                    pending_test_attr = false;
                } else if stripped.ends_with(';') {
                    // External module declaration `#[cfg(test)] mod foo;`
                    pending_test_attr = false;
                }
            }
        }
        if ln == target {
            return in_test_brace_depth.is_some();
        }
        for b in stripped.bytes() {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if let Some(start_d) = in_test_brace_depth {
                        if depth <= start_d {
                            in_test_brace_depth = None;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    false
}

fn language_note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    if is_test_file(&f.path) {
        return Some(TEST_FILE);
    }
    match f.path.rsplit('.').next()? {
        "go" => go::note(src, f, line),
        "py" => python::note(src, f, line),
        "java" | "kt" => java::note(src, f, line),
        "cs" | "cshtml" | "razor" => csharp::note(src, f, line),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" => {
            js::note(src, f, line)
        }
        "rs" if rust_in_cfg_test(src.lines(&f.path), line) => Some(TEST_FILE),
        // Scripts often have no file extension.
        _ if f.rule.starts_with("python.") => python::note(src, f, line),
        _ => None,
    }
}

/// What the rule's own description says about it.
fn rule_note(rule: &Value, quiet: bool, path: &str) -> Option<&'static str> {
    let meta = &rule["metadata"];
    let is = |key: &str, want: &str| match &meta[key] {
        Value::String(s) => s.eq_ignore_ascii_case(want),
        Value::Array(all) => all
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.eq_ignore_ascii_case(want)),
        _ => false,
    };
    if is("subcategory", "audit")
        && is("impact", "low")
        && rule["severity"].as_str() == Some("INFO")
    {
        return Some(REVIEW_ONLY);
    }
    // CWE-665: a value used after a failed call. A bug if real, but no attacker is involved.
    let cwes = meta["cwe"].to_string();
    if is("subcategory", "audit") && cwes.contains("CWE-665:") {
        return Some(CODE_QUALITY);
    }
    if cwes.contains("CWE-862:") && rule["severity"].as_str() == Some("INFO") {
        return Some(ONE_CLASS);
    }
    // High-signal security CWEs (code/command execution, XXE, deserialization, JWT, TLS,
    // weak crypto/random, cookies, hardcoded secrets, LDAP/XPath, ReDoS, CORS) are NOT
    // blanket-demoted on low confidence; dataflow-heavy pattern-only audit guesses (e.g.
    // CWE-22/79/89 search rules) still step back in favor of taint/verifier findings.
    let keep_low_audit = [
        "CWE-78:",
        "CWE-90:",
        "CWE-94:",
        "CWE-95:",
        "CWE-295:",
        "CWE-297:",
        "CWE-321:",
        "CWE-326:",
        "CWE-327:",
        "CWE-328:",
        "CWE-330:",
        "CWE-338:",
        "CWE-347:",
        "CWE-502:",
        "CWE-611:",
        "CWE-614:",
        "CWE-643:",
        "CWE-798:",
        "CWE-942:",
        "CWE-1004:",
        "CWE-1333:",
        "CWE-1336:",
    ]
    .iter()
    .any(|c| cwes.contains(c));
    if is("subcategory", "audit") && is("confidence", "low") && !keep_low_audit {
        return Some(LOW_TRUST_AUDIT);
    }
    // The verifier follows these itself in these languages, so its silence says something.
    let followed = (path.ends_with(".java") || path.ends_with(".py"))
        && ["CWE-22:", "CWE-79:", "CWE-89:", "CWE-601:"]
            .iter()
            .any(|c| cwes.contains(c));
    let guesses = is("confidence", "low") || is("subcategory", "audit") || followed;
    (quiet && rule["mode"].as_str() == Some("taint") && guesses).then_some(NO_INPUT_SEEN)
}

/// What the code at the finding says about it.
fn code_note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    let has_cwe = |cwe: &str| f.cwe_ids.iter().any(|c| c == cwe);
    let is_go = f.path.ends_with(".go");
    let text = src.line(&f.path, line);
    if f.rule.ends_with("mass-assignment") && text.contains("View(") {
        return Some(SHOWN_ONLY);
    }
    if has_cwe("CWE-1321") || has_cwe("CWE-915") {
        return only_reads(&text, &src.around(&f.path, line, 40)).then_some(READ_ONLY_WALK);
    }
    if has_cwe("CWE-345") || has_cwe("CWE-346") {
        let (_, sent) = text.split_once(".postMessage(")?;
        let quote = sent.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let (_, rest) = sent[1..].split_once(quote)?;
        return rest.trim_start().starts_with(',').then_some(FIXED_MESSAGE);
    }
    if f.path.ends_with(".java") && has_cwe("CWE-78") {
        let lines = src.lines(&f.path);
        let own = lines.iter().any(|l| {
            l.strip_prefix("import ").is_some_and(|i| {
                i.trim_end().ends_with(".Process;") && !i.starts_with("java.lang.")
            })
        });
        let starts = |l: &String| l.contains("Runtime") || l.contains("ProcessBuilder");
        return (own && !lines.iter().any(starts)).then_some(OWN_PROCESS);
    }
    if is_go && f.rule.ends_with("websocket-missing-origin-check") {
        let lines = src.lines(&f.path);
        let has = |word: &str| lines.iter().any(|l| l.contains(word));
        return (has("websocket.Upgrader") && !has("CheckOrigin")).then_some(ORIGIN_CHECKED);
    }
    if f.path.ends_with(".py") || f.rule.starts_with("python.") {
        return python_note(src, f, line, &text);
    }
    let is_js = [".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx"]
        .iter()
        .any(|e| f.path.ends_with(e));
    if is_js && has_cwe("CWE-79") {
        return only_escaped_values(&text).then_some(ESCAPED_MARKUP);
    }
    if !is_go {
        return None;
    }
    if has_cwe("CWE-502") {
        let near = src.around(&f.path, line, 12);
        let json = ["json.Unmarshal(", "json.NewDecoder("]
            .iter()
            .any(|d| near.contains(d));
        let other = ["gob.", "yaml.", "xml.", "msgpack."]
            .iter()
            .any(|d| near.contains(d));
        return (json && !other).then_some(PLAIN_VALUES);
    }
    if has_cwe("CWE-338") {
        return plain_random(src, &f.path, &text).then_some(PLAIN_RANDOM);
    }
    if has_cwe("CWE-614") || has_cwe("CWE-1004") {
        let end = f.end_line.unwrap_or(line).max(line);
        let literal: String = (line..=end).map(|l| src.line(&f.path, l) + "\n").collect();
        if is_request_cookie(src, &f.path, &text) {
            return Some(REQUEST_COOKIE);
        }
        if text.contains("http.Cookie{}") || text.contains("new(http.Cookie)") {
            return Some(EMPTY_COOKIE);
        }
        let packed: String = literal.chars().filter(|c| !c.is_whitespace()).collect();
        let gone = packed.contains("Value:\"\"")
            && (packed.contains("MaxAge:-1") || packed.contains("time.Unix(0,0)"));
        if gone {
            return Some(REMOVED_COOKIE);
        }
        let flag = if has_cwe("CWE-614") {
            "Secure:"
        } else {
            "HttpOnly:"
        };
        let value = literal.split_once(flag)?.1.trim_start();
        return (!value.starts_with("false")).then_some(FLAG_IS_SET);
    }
    if has_cwe("CWE-327") && f.rule.contains("minversion") {
        return go_version(src, &f.path)
            .is_some_and(|v| v >= (1, 22))
            .then_some(GO_TLS_DEFAULT);
    }
    if has_cwe("CWE-326") {
        let (_, args) = text.split_once("rsa.GenerateKey(")?;
        let bits = args.split_once(')')?.0.rsplit(',').next()?.trim();
        return bits
            .parse::<u32>()
            .is_ok_and(|b| b >= 2048)
            .then_some(STRONG_KEY);
    }
    None
}

/// The cookie goes out with a request this program makes, not to a browser.
fn is_request_cookie(src: &mut Sources<'_>, path: &str, text: &str) -> bool {
    if text.contains(".AddCookie(") || text.contains("Jar.SetCookies(") {
        return true;
    }
    let lines = src.lines(path);
    let mentions = |words: &[&str]| lines.iter().any(|l| words.iter().any(|w| l.contains(w)));
    let asks = [
        "http.NewRequest",
        "http.Client",
        ".AddCookie(",
        "Jar.",
        "resty",
        "Resty",
    ];
    let answers = [
        "ResponseWriter",
        "http.SetCookie(",
        "gin-gonic",
        "/echo",
        "fiber",
        "/iris",
        "beego",
    ];
    mentions(&asks) && !mentions(&answers)
}

fn python_note(src: &mut Sources<'_>, f: &Finding, line: u64, text: &str) -> Option<&'static str> {
    let has_cwe = |cwe: &str| f.cwe_ids.iter().any(|c| c == cwe);
    if f.rule.ends_with("logger-credential-disclosure") {
        return python::log_note(src, &f.path, line);
    }
    if has_cwe("CWE-78") {
        let call = src.call(&f.path, line);
        let (_, args) = ["Popen(", "run(", "call(", "check_output("]
            .iter()
            .filter(|_| call.contains("subprocess.") || call.contains("Popen("))
            .find_map(|c| call.split_once(c))?;
        let shell_true = args.contains("shell=True")
            || args.contains("shell = True")
            || (args.contains("shell=")
                && !args.contains("shell=False")
                && !args.contains("shell = False"))
            || ["\"-c\"", "'-c'", "\"/c\"", "'/c'"]
                .iter()
                .any(|s| args.contains(s));
        let list = args.trim_start().strip_prefix('[')?.trim_start();
        // `[tool, name]`: whoever sets `tool` chooses the program.
        let fixed = list.starts_with(['"', '\'']) || list.starts_with("sys.executable");
        return (fixed && !shell_true).then_some(NO_SHELL);
    }
    if has_cwe("CWE-502") {
        let loads = text.replace("weights_only=True", "");
        let plain = loads != text;
        let writes = [".dump(", ".dumps(", "torch.save("]
            .iter()
            .any(|w| text.contains(w));
        return (plain || (writes && !text.contains(".load"))).then_some(NOTHING_LOADED);
    }
    None
}

/// `<a href="${escapeHtml(url)}">`: a template with values, all of them escaped.
fn only_escaped_values(line: &str) -> bool {
    let mut values = line.split("${").skip(1).peekable();
    values.peek().is_some()
        && values.all(|value| {
            let Some((value, _)) = value.split_once('}') else {
                return false;
            };
            let Some((name, rest)) = value.split_once('(') else {
                return false;
            };
            let name = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
            // One call around the whole value.
            let mut depth = 1;
            let end = rest.find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                depth == 0
            });
            name.starts_with("escape") && end == Some(rest.len() - 1)
        })
}

fn checksum(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    if f.path.ends_with(".go") {
        return go::hash_note(src, &f.path, line);
    }
    if f.path.ends_with(".py") {
        return python::hash_note(src, &f.path, line);
    }
    let around = src.around(&f.path, line, 15);
    if f.path.ends_with(".rs") {
        // Explicit Rust MD5/SHA1 verifier alerts are only demoted when nearby code clearly uses
        // the digest for a non-security checksum/cache/ETag/fingerprint purpose.
        const CHECKSUM_WORDS: &[&str] = &[
            "etag",
            "checksum",
            "cache",
            "fingerprint",
            "content_md5",
            "content-md5",
            "dedup",
            "shard",
            "bucket",
        ];
        return (!around.is_empty()
            && names_any(&around, &[CHECKSUM_WORDS])
            && !names_any(&around, &[SECRET_WORDS]))
        .then_some(CHECKSUM);
    }
    const CRYPTO_FILE_STEMS: &[&str] = &[
        "encrypt",
        "crypto",
        "cipher",
        "security",
        "password",
        "passwd",
        "credential",
        "signature",
        "signing",
    ];
    const NON_SECURITY_FILE_STEMS: &[&str] = &["cache", "checksum", "etag", "uuid"];
    let fname = f
        .path
        .rsplit('/')
        .next()
        .unwrap_or(&f.path)
        .to_ascii_lowercase();
    let is_crypto_utility_file = CRYPTO_FILE_STEMS.iter().any(|s| fname.contains(s))
        && !NON_SECURITY_FILE_STEMS.iter().any(|s| fname.contains(s));
    const CRYPTO_BODY_WORDS: &[&str] = &["encrypt", "decrypt", "hmac", "salt"];
    if is_crypto_utility_file || names_any(&around, &[CRYPTO_BODY_WORDS]) {
        return None;
    }
    (!around.is_empty() && !names_any(&around, &[SECRET_WORDS])).then_some(CHECKSUM)
}

/// The last file mode written on the line, as in `0o755`, `0644` or `os.ModePerm`.
fn file_mode(line: &str) -> Option<u32> {
    if line.contains("ModePerm") {
        return Some(0o777);
    }
    line.split(|c: char| !c.is_ascii_alphanumeric())
        .rev()
        .find_map(|word| {
            let digits = word.strip_prefix("0o").or_else(|| word.strip_prefix('0'))?;
            (digits.len() == 3).then(|| u32::from_str_radix(digits, 8).ok())?
        })
}

/// `import "math/rand"` where no use of the package is near a word for a secret value.
fn plain_random(src: &mut Sources<'_>, path: &str, import: &str) -> bool {
    let Some((before, _)) = import.split_once("\"math/rand") else {
        return false;
    };
    let alias = before.trim().trim_start_matches("import").trim();
    let call = match alias {
        "." => return false,
        "" => "rand.".to_owned(),
        alias => format!("{alias}."),
    };
    let uses: Vec<u64> = src
        .lines(path)
        .iter()
        .zip(1u64..)
        .filter(|(l, _)| l.contains(&call) && !l.trim_start().starts_with("//"))
        .map(|(_, n)| n)
        .collect();
    uses.iter()
        .all(|&n| !names_any(&src.around(path, n, 8), &[SECRET_WORDS, RANDOM_WORDS]))
}

/// `node = node[key]` where nothing nearby writes `node[..] = ..`, so the walk cannot change a
/// shared prototype.
fn only_reads(line: &str, around: &str) -> bool {
    let Some((name, _)) = line.trim().split_once('=') else {
        return false;
    };
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return false;
    }
    // A write by key, by a merge helper, or through another name for the same object.
    let writes = around.match_indices(name).any(|(at, _)| {
        let rest = &around[at + name.len()..];
        let Some(inner) = rest.strip_prefix('[') else {
            return rest.starts_with('.')
                && rest.split('\n').next().is_some_and(|l| l.contains(" = "));
        };
        let mut depth = 1;
        inner
            .char_indices()
            .find(|(_, c)| {
                depth += i32::from(*c == '[') - i32::from(*c == ']');
                depth == 0
            })
            .is_some_and(|(end, _)| {
                let after = inner[end + 1..].trim_start();
                after.starts_with('=') && !after.starts_with("==")
            })
    });
    let handed_on = ["assign(", "merge(", "extend(", "defineProperty("]
        .iter()
        .any(|call| around.contains(call))
        || around.lines().any(|l| {
            l.trim_end_matches([';', ' '])
                .split_once('=')
                .is_some_and(|(left, right)| right.trim() == name && left.trim() != name)
        });
    !writes && !handed_on
}

/// The `go 1.x` line of the nearest `go.mod` at or above the file, unless the module asks for
/// the old TLS defaults back.
fn go_version(src: &mut Sources<'_>, path: &str) -> Option<(u32, u32)> {
    let mut dir = Path::new(path).parent();
    while let Some(at) = dir {
        let file = at.join("go.mod");
        let lines = src.lines(&file.to_string_lossy());
        if !lines.is_empty() {
            if lines
                .iter()
                .any(|l| l.contains("tls10server=1") || l.contains("default=go1."))
            {
                return None;
            }
            let version = lines.iter().find_map(|l| l.trim().strip_prefix("go "))?;
            let mut parts = version.trim().split('.').map(|n| n.parse().ok());
            return Some((parts.next()??, parts.next()??));
        }
        dir = at.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, Severity};
    use serde_json::json;

    pub(super) fn finding(engine: &str, path: &str, line: u64, rule: &str, cwe: &str) -> Finding {
        Finding {
            fingerprint: format!("{engine}{path}{line}{rule}"),
            engine: engine.into(),
            check: Check::Sast,
            severity: Severity::Medium,
            root: String::new(),
            path: path.into(),
            line: Some(line),
            end_line: Some(line),
            sarif_source: None,
            rule: rule.into(),
            title: String::new(),
            description: String::new(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: vec![cwe.into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    #[test]
    fn code_of_tests_is_a_note() {
        let tests = [
            "src/jwt.test.ts",
            "web/a.spec.js",
            "src/__tests__/a.ts",
            "pkg/testdata/nginx.conf",
            "src/login.integration-test.ts",
            "src/login.test-utils.ts",
            "src/login.e2e.js",
            "src/conn_import/tests.rs",
            "src/skill_eval_recovery_tests.rs",
            "src/foo_test.rs",
        ];
        assert!(tests.iter().all(|path| is_test_file(path)));
        let shipped = [
            "src/latest.ts",
            "src/latest.store.ts",
            "src/spec.ts",
            "src/test.spec.yml",
            "a/testing/b.go",
            "src/attester.rs",
        ];
        assert!(!shipped.iter().any(|path| is_test_file(path)));

        let rs_lines: Vec<String> = r#"
fn prod() {
    let _ = std::env::temp_dir();
}

#[cfg(test)]
mod tests {
    #[test]
    fn helper() {
        let _ = std::env::temp_dir();
    }
}

fn after_test_mod() {
    let _ = std::env::temp_dir();
}
"#
        .lines()
        .map(str::to_owned)
        .collect();
        assert!(!rust_in_cfg_test(&rs_lines, 3));
        assert!(rust_in_cfg_test(&rs_lines, 10));
        assert!(!rust_in_cfg_test(&rs_lines, 15));
    }

    /// Lines still shown after marking.
    pub(super) fn shown(findings: &[Finding]) -> Vec<u64> {
        findings
            .iter()
            .filter(|f| f.relevance != Some(FindingRelevance::LowConfidence))
            .filter_map(|f| f.line)
            .collect()
    }

    fn gosec(src: &str, rule: &str, lines: &[u64]) -> Vec<u64> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.go"), src).unwrap();
        let mut all: Vec<_> = lines
            .iter()
            .map(|l| finding("gosec", "a.go", *l, rule, "CWE-22"))
            .collect();
        mark_gosec(dir.path(), &mut all);
        shown(&all)
    }

    fn sast(
        files: &[(&str, &str)],
        rule: Value,
        cwe: &str,
        lines: &[u64],
        quiet: &[u64],
    ) -> Vec<u64> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let path = files[0].0;
        let id = rule["id"].as_str().unwrap().to_owned();
        let mut all: Vec<_> = lines
            .iter()
            .map(|l| finding("opengrep", path, *l, &id, cwe))
            .collect();
        let quiet = quiet.iter().map(|l| (path.to_owned(), *l)).collect();
        let rules = json!({"rules": [rule]});
        mark_sast(dir.path(), &mut all, &rules, &quiet, &HashSet::new());
        shown(&all)
    }

    #[test]
    fn gosec_shape_rules_are_notes_unless_a_shell_reads_the_value() {
        let src = "package a\nfunc run(name, text string) {\n\texec.Command(name, text)\n}\nfunc sh(text string) {\n\texec.Command(\"bash\", \"-c\", text)\n}\n";
        assert_eq!(gosec(src, "G204", &[3, 6]), [6]);
        assert_eq!(gosec(src, "G304", &[3]), [0u64; 0]);
    }

    #[test]
    fn gosec_input_of_a_local_program_is_its_users_own() {
        let local =
            "package a\nimport (\n\t\"os\"\n)\nfunc run() {\n\texec.Command(os.Args[1])\n}\n";
        assert_eq!(gosec(local, "G702", &[6]), [0u64; 0]);
        for import in ["net/http", "net", "github.com/gin-gonic/gin", "archive/zip"] {
            let server = local.replace("\"os\"", &format!("\"{import}\""));
            assert_eq!(gosec(&server, "G702", &[6]), [6], "{import}");
        }
        assert_eq!(gosec(local, "G705", &[6]), [6]);
    }

    #[test]
    fn go_json_into_an_interface_creates_no_types() {
        let src = "package a\nfunc a(b []byte) {\n\tvar v interface{}\n\tjson.Unmarshal(b, &v)\n}\nfunc c(r io.Reader) {\n\tvar v interface{}\n\tgob.NewDecoder(r).Decode(&v)\n}\n";
        let rule = json!({"id": "r", "severity": "WARNING", "metadata": {}});
        assert_eq!(sast(&[("a.go", src)], rule, "CWE-502", &[3, 7], &[]), [7]);
    }

    #[test]
    fn js_messages_with_fixed_text_tell_nothing() {
        let src = "parent.postMessage('ready', '*');\nparent.postMessage(token, '*');\nparent.postMessage('t=' + token, '*');\nparent.postMessage({token}, '*');\n";
        let rule = json!({"id": "r", "severity": "WARNING", "metadata": {}});
        assert_eq!(
            sast(&[("a.js", src)], rule, "CWE-345", &[1, 2, 3, 4], &[]),
            [2, 3, 4]
        );
    }

    #[test]
    fn gosec_modes_count_when_others_can_write_or_the_file_is_private() {
        let src = "package a\nfunc a() {\n\tos.WriteFile(p, page, 0o644)\n}\nfunc b() {\n\tos.WriteFile(p, page, 0666)\n}\nfunc c() {\n\tos.WriteFile(p, []byte(password), 0644)\n}\nfunc d() {\n\tos.MkdirAll(p, os.ModePerm)\n}\nfunc e() {\n\tos.MkdirAll(p, mode)\n}\n";
        assert_eq!(gosec(src, "G306", &[3, 6, 9, 12, 15]), [6, 9, 12, 15]);
    }

    #[test]
    fn hashes_without_a_secret_nearby_are_checksums() {
        let src = "package a\nfunc etag(b []byte) string {\n\treturn hex(md5.Sum(b))\n}\nfunc login(password string) string {\n\treturn hex(md5.Sum([]byte(password)))\n}\n";
        assert_eq!(gosec(src, "G401", &[3, 6]), [6]);
        let rule = json!({"id": "md5", "severity": "WARNING", "metadata": {}});
        assert_eq!(sast(&[("a.go", src)], rule, "CWE-328", &[3, 6], &[]), [6]);
    }

    #[test]
    fn review_rules_and_guessed_sources_are_notes() {
        let src = "a\nb\nc\n";
        let rule = |severity: &str, sub: &str, conf: &str, mode: &str| json!({"id": "r", "severity": severity, "mode": mode, "metadata": {"subcategory": [sub], "confidence": conf, "impact": "LOW"}});
        let run = |r: Value, quiet: &[u64]| sast(&[("a.rs", src)], r, "CWE-22", &[1, 2], quiet);
        assert_eq!(run(rule("INFO", "audit", "HIGH", "search"), &[]), [0u64; 0]);
        assert_eq!(run(rule("INFO", "vuln", "HIGH", "search"), &[]), [1, 2]);
        assert_eq!(run(rule("WARNING", "audit", "HIGH", "search"), &[]), [1, 2]);
        // Its own author calls it a place to review and does not trust it.
        assert_eq!(
            run(rule("WARNING", "audit", "LOW", "search"), &[]),
            [0u64; 0]
        );
        assert_eq!(run(rule("WARNING", "vuln", "LOW", "search"), &[]), [1, 2]);
        // Building a command or code from a parameter is a weakness in the function itself.
        for cwe in ["CWE-78: OS Command", "CWE-94: Code", "CWE-95: Eval"] {
            let mut runs_code = rule("WARNING", "audit", "LOW", "search");
            runs_code["metadata"]["cwe"] = json!([cwe]);
            assert_eq!(run(runs_code, &[]), [1, 2], "{cwe}");
        }
        assert_eq!(run(rule("ERROR", "audit", "MEDIUM", "taint"), &[1]), [2]);
        // Only where the verifier read the whole function, and only for guessed sources.
        assert_eq!(run(rule("WARNING", "vuln", "LOW", "taint"), &[1]), [2]);
        assert_eq!(run(rule("WARNING", "vuln", "HIGH", "taint"), &[1]), [1, 2]);
        assert_eq!(run(rule("WARNING", "vuln", "LOW", "search"), &[1]), [1, 2]);
        // The verifier follows these itself in Java and Python, so its silence says something.
        let followed = |name: &str, cwe: &str| {
            let mut r = rule("WARNING", "vuln", "HIGH", "taint");
            r["metadata"]["cwe"] = json!([cwe]);
            sast(&[(name, src)], r, "CWE-22", &[1, 2], &[1])
        };
        for cwe in ["CWE-22: P", "CWE-79: X", "CWE-89: S", "CWE-601: R"] {
            assert_eq!(followed("a.java", cwe), [2], "{cwe}");
            assert_eq!(followed("a.py", cwe), [2], "{cwe}");
            assert_eq!(followed("a.js", cwe), [1, 2], "{cwe}");
        }
        assert_eq!(followed("a.java", "CWE-918: F"), [1, 2]);
    }

    #[test]
    fn a_missing_login_on_one_class_is_a_note() {
        let rule = |cwe: &str, severity: &str| json!({"id": "r", "severity": severity, "metadata": {"subcategory": ["vuln"], "confidence": "MEDIUM", "likelihood": "LOW", "cwe": [cwe]}});
        let run = |r: Value| sast(&[("a.cs", "a\n")], r, "CWE-862", &[1], &[]);
        assert_eq!(
            run(rule("CWE-862: Missing Authorization", "INFO")),
            [0u64; 0]
        );
        assert_eq!(run(rule("CWE-862: Missing Authorization", "ERROR")), [1]);
        assert_eq!(run(rule("CWE-863: Incorrect Authorization", "INFO")), [1]);
    }

    #[test]
    fn a_java_process_of_the_projects_own_starts_no_program() {
        let rule = || json!({"id": "r", "severity": "ERROR", "mode": "taint", "metadata": {}});
        let run = |head: &str| {
            let src = format!(
                "package a;\n{head}\nclass B {{ void f() {{ Process p = op.make(x); }} }}\n"
            );
            sast(&[("B.java", &src)], rule(), "CWE-78", &[3], &[])
        };
        assert_eq!(run("import com.x.process.Process;"), [0u64; 0]);
        assert_eq!(run("import java.lang.Process;"), [3]);
        assert_eq!(run("import com.x.Other;"), [3]);
        assert_eq!(
            run("import com.x.process.Process; // Runtime.getRuntime()"),
            [3]
        );
    }

    #[test]
    fn go_websockets_check_the_origin_unless_told_not_to() {
        let rule = || json!({"id": "go.gorilla.websocket-missing-origin-check", "severity": "WARNING", "metadata": {}});
        let run = |src: &str| sast(&[("a.go", src)], rule(), "CWE-352", &[3], &[]);
        assert_eq!(run("package a\nvar u = websocket.Upgrader{ReadBufferSize: 9}\nc, _ := u.Upgrade(w, r, nil)\n"), [0u64; 0]);
        assert_eq!(run("package a\nvar u = websocket.Upgrader{CheckOrigin: all}\nc, _ := u.Upgrade(w, r, nil)\n"), [3]);
        assert_eq!(
            run("package a\nvar u = other.Upgrader{}\nc, _ := u.Upgrade(w, r, nil)\n"),
            [3]
        );
    }

    #[test]
    fn code_quality_rules_and_plain_commands_are_notes() {
        let src = "package a\nfunc a() {\n\texec.Command(tool, \"-version\")\n\texec.Command(\"sh\", \"-c\", tool)\n\trun(tool)\n}\n";
        let rule = |cwe: &str| json!({"id": "r", "severity": "ERROR", "metadata": {"subcategory": ["audit"], "cwe": [cwe]}});
        let run = |cwe: &str, quiet: &[u64]| {
            sast(&[("a.go", src)], rule(cwe), "CWE-94", &[3, 4, 5], quiet)
        };
        assert_eq!(run("CWE-94: Code Injection", &[3, 4, 5]), [4, 5]);
        assert_eq!(run("CWE-94: Code Injection", &[]), [3, 4, 5]);
        assert_eq!(run("CWE-665: Improper Initialization", &[]), [0u64; 0]);
    }

    #[test]
    fn go_tls_default_depends_on_the_module_version() {
        let src = "package a\nvar c = &tls.Config{ServerName: n}\n";
        let rule =
            || json!({"id": "missing-ssl-minversion", "severity": "WARNING", "metadata": {}});
        let run = |module: &str| {
            sast(
                &[("a.go", src), ("go.mod", module)],
                rule(),
                "CWE-327",
                &[2],
                &[],
            )
        };
        assert_eq!(run("module a\n\ngo 1.22.1\n"), [0u64; 0]);
        assert_eq!(run("module a\n\ngo 1.17\n"), [2]);
        assert_eq!(run("module a\n\ngo 1.24\n\ngodebug tls10server=1\n"), [2]);
        assert_eq!(sast(&[("a.go", src)], rule(), "CWE-327", &[2], &[]), [2]);
    }

    #[test]
    fn go_cookie_flags_matter_only_in_responses() {
        let src = "package a\nfunc a() {\n\treq.AddCookie(&http.Cookie{Name: n})\n\thttp.SetCookie(w, &http.Cookie{Name: n})\n\thttp.SetCookie(w, &http.Cookie{Name: n, Secure: cfg.TLS})\n\thttp.SetCookie(w, &http.Cookie{Name: n, Secure: false})\n}\n";
        let rule = json!({"id": "cookie", "severity": "WARNING", "metadata": {}});
        assert_eq!(
            sast(&[("a.go", src)], rule, "CWE-614", &[3, 4, 5, 6], &[]),
            [4, 6]
        );
        let gone = "package a\nvar c = &http.Cookie{Name: n, Value:   \"\", Expires: time.Unix(0, 0)}\nvar d = &http.Cookie{Name: n, Value: \"\"}\nvar e = &http.Cookie{Name: n, Value: \"\", MaxAge: -1}\nvar f = &http.Cookie{Name: n, Value: v, MaxAge: -1}\n";
        let rule = json!({"id": "cookie", "severity": "WARNING", "metadata": {}});
        assert_eq!(
            sast(&[("a.go", gone)], rule, "CWE-614", &[2, 3, 4, 5], &[]),
            [3, 5]
        );
    }

    #[test]
    fn go_cookies_of_a_client_are_notes_for_every_scanner() {
        let rule = || json!({"id": "cookie", "severity": "WARNING", "metadata": {}});
        let src = "package a\nfunc a() {\n\treq.SetCookie(&http.Cookie{Name: n})\n\tq.client.Jar.SetCookies(u, []*http.Cookie{{Name: n}})\n\tx := []*http.Cookie{\n\t\t{Name: n},\n\t}\n}\n";
        let all = [3, 4, 6];
        assert_eq!(gosec(src, "G124", &all), [0u64; 0]);
        assert_eq!(
            sast(&[("a.go", src)], rule(), "CWE-614", &all, &[]),
            [0u64; 0]
        );
        // The same file also answers requests, so a list of cookies may go either way.
        let both = format!("{src}func b(w http.ResponseWriter) {{ }}\n");
        assert_eq!(gosec(&both, "G124", &all), [3, 6]);
        // Echo's `SetCookie` answers a request.
        let echo = format!("import \"github.com/labstack/echo/v4\"\n{src}");
        assert_eq!(gosec(&echo, "G124", &[4]), [4]);
        let server = "package a\nfunc a(w http.ResponseWriter) {\n\thttp.SetCookie(w, &http.Cookie{Name: n, Value: v})\n\tc := &http.Cookie{Name: n}\n}\nfunc b() *http.Cookie {\n\treturn &http.Cookie{Name: n}\n}\n";
        assert_eq!(gosec(server, "G124", &[3, 4, 7]), [3, 4, 7]);
        let alone = "package a\nfunc b() *http.Cookie {\n\treturn &http.Cookie{Name: n}\n}\n";
        assert_eq!(gosec(alone, "G124", &[3]), [3]);
    }

    #[test]
    fn a_log_line_about_a_password_is_not_the_password() {
        let py = "log.info(\"changing password for %s\", user.username)\nlog.error(\"token exchange failed: %s\", e)\nlog.debug(\"token is valid %s\", valid)\nlog.info(\"token %s\", token)\nlog.info(\"password of %s is %s\", user, pw)\nlog.info(\"token %s\", data)\nlog.info(\"token: %s\" % value)\n";
        let rule = json!({"id": "a.python-logger-credential-disclosure", "severity": "WARNING", "metadata": {}});
        let all = [1, 2, 3, 4, 5, 6, 7];
        assert_eq!(
            sast(&[("a.py", py)], rule, "CWE-532", &all, &[]),
            [4, 5, 6, 7]
        );
    }

    #[test]
    fn showing_an_object_or_joining_a_path_is_not_the_weakness() {
        let cs = "class A {\n return View(model);\n db.Update(model);\n}\n";
        let rule =
            |id: &str| json!({"id": id, "severity": "WARNING", "mode": "taint", "metadata": {}});
        let run = |cwe: &str| {
            sast(
                &[("A.cs", cs)],
                rule("a.mass-assignment"),
                cwe,
                &[2, 3],
                &[],
            )
        };
        assert_eq!(run("CWE-915"), [3]);
        let js = "const p = path.join(root, req.query.name);\nfs.copyFile(path.join(root, req.query.name), p);\n";
        let join = "a.express-path-join-resolve-traversal";
        let run = |quiet: &[u64]| sast(&[("a.js", js)], rule(join), "CWE-22", &[1, 2], quiet);
        assert_eq!(run(&[1]), [2]);
        assert_eq!(run(&[]), [1, 2]);
    }

    #[test]
    fn go_plain_random_and_rsa_size() {
        let jitter = "package a\nimport (\n\tweak \"math/rand/v2\"\n)\nfunc wait() int {\n\treturn weak.IntN(9)\n}\n";
        let secret = "package a\nimport (\n\t\"math/rand\"\n)\nfunc newToken() int {\n\treturn rand.Intn(9)\n}\n";
        let rule = || json!({"id": "math", "severity": "WARNING", "metadata": {}});
        assert_eq!(
            sast(&[("a.go", jitter)], rule(), "CWE-338", &[3], &[]),
            [0u64; 0]
        );
        assert_eq!(sast(&[("a.go", secret)], rule(), "CWE-338", &[3], &[]), [3]);
        let rsa = "k, _ := rsa.GenerateKey(rand.Reader, 2048)\nk, _ := rsa.GenerateKey(rand.Reader, 1024)\nk, _ := rsa.GenerateKey(rand.Reader, bits)\n";
        assert_eq!(
            sast(&[("a.go", rsa)], rule(), "CWE-326", &[1, 2, 3], &[]),
            [2, 3]
        );
    }

    #[test]
    fn js_walks_that_only_read_change_no_prototype() {
        let read = "export function get(o, path) {\n  let cur = o;\n  for (const p of path) {\n    cur = cur[p];\n  }\n  return cur;\n}\n";
        let write = "export function set(o, path, v) {\n  let cur = o;\n  for (const p of path) {\n    cur = cur[p];\n  }\n  cur[last] = v;\n}\n";
        let alias = "export function set(o, path, v) {\n  let cur = o, end;\n  for (const p of path) {\n    cur = cur[p];\n    end = cur;\n  }\n  end.x = v;\n}\n";
        let rule = || json!({"id": "loop", "severity": "WARNING", "metadata": {}});
        for (src, want) in [(read, vec![]), (write, vec![4]), (alias, vec![4])] {
            assert_eq!(sast(&[("a.js", src)], rule(), "CWE-915", &[4], &[]), want);
        }
    }

    #[test]
    fn python_calls_without_a_shell_or_a_load_are_harmless() {
        let rule = || json!({"id": "r", "severity": "ERROR", "metadata": {}});
        let src = "subprocess.Popen(['git', name])\nsubprocess.run(cmd, shell=True)\nsubprocess.run(\n    ['sh', '-c', name],\n)\nos.system(name)\nsubprocess.run(\n    [sys.executable, name],\n)\nsubprocess.Popen([tool, 'x'])\n";
        assert_eq!(
            sast(
                &[("a.py", src)],
                rule(),
                "CWE-78",
                &[1, 2, 3, 6, 7, 10],
                &[]
            ),
            [2, 3, 6, 10]
        );
        let src = "pickle.dump(x, f)\npickle.load(f)\ntorch.save(x, p)\ntorch.load(p)\ntorch.load(p, weights_only=True)\npickle.loads(pickle.dumps(x))\n";
        assert_eq!(
            sast(
                &[("a.py", src)],
                rule(),
                "CWE-502",
                &[1, 2, 3, 4, 5, 6],
                &[]
            ),
            [2, 4, 6]
        );
    }

    #[test]
    fn js_markup_with_only_escaped_values_is_safe() {
        let src = "a = `<a href=\"${escapeHtml(x.url)}\">`;\nb = `<a href=\"${escapeHtml(x)}\">${name}</a>`;\nc = `<p>${x}</p>`;\nd = '<p>' + x;\ne = `<p>${escape(x) + y}</p>`;\nf = `<p>${unescapeHtml(x)}</p>`;\n";
        let rule = json!({"id": "r", "severity": "WARNING", "metadata": {}});
        assert_eq!(
            sast(&[("a.ts", src)], rule, "CWE-79", &[1, 2, 3, 4, 5, 6], &[]),
            [2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn rust_sql_formats_without_input_are_notes() {
        let mut all = vec![
            finding(
                "otto-verifier",
                "a.rs",
                1,
                "otto.verifier.rust.sql-format",
                "CWE-89",
            ),
            finding(
                "otto-verifier",
                "a.rs",
                2,
                "otto.verifier.rust.sql-injection",
                "CWE-89",
            ),
        ];
        mark_sast(
            Path::new("/none"),
            &mut all,
            &json!({"rules": []}),
            &HashSet::new(),
            &HashSet::new(),
        );
        assert_eq!(shown(&all), [2]);
    }

    #[test]
    fn a_certificate_check_switched_off_in_options_is_named_as_that() {
        let dir = tempfile::tempdir().unwrap();
        let src = "const cache = new Redis({\n  host,\n  tls: {\n    rejectUnauthorized: false,\n  },\n});\nhttp.get('http://a.test/');\n";
        std::fs::write(dir.path().join("a.ts"), src).unwrap();
        let rule = "javascript.bypass-tls-verification.bypass-tls-verification";
        let mut options = finding("opengrep", "a.ts", 1, rule, "CWE-319");
        options.end_line = Some(6);
        let plain = finding("opengrep", "a.ts", 7, "javascript.http-get", "CWE-319");
        let mut all = vec![options, plain];
        let none = HashSet::new();
        mark_sast(dir.path(), &mut all, &json!({"rules": []}), &none, &none);
        assert_eq!((all[0].line, all[0].end_line), (Some(4), Some(4)));
        assert_eq!(all[0].cwe_ids, ["CWE-295"]);
        assert_eq!(all[1].cwe_ids, ["CWE-319"]);
        assert_eq!(shown(&all), [4, 7]);
    }

    #[test]
    fn go_notes_carry_a_reason_and_tls_findings_their_line() {
        let dir = tempfile::tempdir().unwrap();
        let src =
            "package a\nvar c = &tls.Config{\n\tMinVersion: v,\n\tInsecureSkipVerify: true,\n}\n";
        std::fs::write(dir.path().join("a.go"), src).unwrap();
        let mut low = finding("opengrep", "a.go", 1, "go.low", "CWE-79");
        low.relevance = Some(FindingRelevance::LowConfidence);
        let rule = "go.bypass-tls-verification.bypass-tls-verification";
        let mut tls = finding("opengrep", "a.go", 2, rule, "CWE-319");
        tls.end_line = Some(5);
        let mut version = finding("opengrep", "a.go", 2, "go.min-version", "CWE-327");
        version.end_line = Some(5);
        let mut all = vec![low, tls, version];
        let none = HashSet::new();
        mark_sast(dir.path(), &mut all, &json!({"rules": []}), &none, &none);
        assert!(all[0].mitigation_reason.is_some());
        assert_eq!((all[1].line, all[1].end_line), (Some(4), Some(4)));
        assert_eq!(all[1].cwe_ids, ["CWE-295"]);
        assert_eq!(shown(&all), [4, 2]);
        assert_eq!(all[2].cwe_ids, ["CWE-327"]);
    }
}
