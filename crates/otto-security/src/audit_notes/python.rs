//! Notes for Python findings.

use std::path::Path;

use super::{
    names_any, Sources, CHECKSUM, CODE_QUALITY, ESCAPED_MARKUP, FIXED_MESSAGE, NOT_THE_SECRET,
    ORDINARY_MODE, SECRET_WORDS,
};
use crate::Finding;

const RULE_SAMPLE: &str =
    "This file holds samples that test a scanner rule. The app never runs it.";
const NO_BROWSER_LOGIN: &str =
    "This view does not use the visitor's login or session, and those are all that this protection is for.";
const ENTRY_NAME: &str =
    "The digest only names an entry in a cache or a rate limiter. Nothing is checked against it.";
const SAME_PAGE: &str = "The redirect goes to the page that was just asked for.";
const CHECKED_TARGET: &str = "The address goes through a check before this line.";
const LOOPBACK: &str =
    "Otto's code check: the server only listens on this machine. Debug mode is reported on its own.";
const RELATIVE_URL: &str =
    "The address is relative unless a caller asks for a full one, and no call in this file does.";
const PLAIN_RESPONSE: &str =
    "The response gets a content type that browsers do not show as a page.";
const FIXED_HOST: &str =
    "The app has a fixed `SERVER_NAME`. Flask builds this address from it, not from the host the client sends.";
const TEST_CODE: &str = "This file holds tests. The app never runs it.";
const MARKUP_REVIEW: &str =
    "The rule marks every `Markup(…)`. Nothing here says that the text was written by a visitor.";
const OWN_PROOF: &str =
    "The request has to bring a key or a signature of its own, which a forged one from another site lacks.";
const LEAK_LOOKUP: &str = "The digest only looks a password up in a list of leaked ones.";
const FORM_HAS_TOKEN: &str = "The form already sends a token against forged requests.";
const FORM_IS_REFUSED: &str =
    "Django refuses a form without this token. Only a view that is exempt from the check is open, and those are reported on their own.";
const NOT_A_PAGE: &str = "These templates do not make web pages, so there is no markup to escape.";
const PLAIN_AGAIN: &str = "`unescape()` gives back plain text, not markup. Pages escape it again.";
const OPEN_TO_ALL: &str =
    "No change of data is seen in this view, and a forged request cannot read the answer.";
const OWN_ADDRESS: &str = "The address is a page of this site.";
const OWN_RECORD: &str = "The value is the id of a stored record, not text the client sent.";
const CLEANED_TEXT: &str = "The text goes through a function that cleans it before this line.";
const SAFE_PARSER: &str =
    "Python's own XML parser does not load external entities. Otto's code check reports the parsers that do.";
const SAFE_CELLS: &str =
    "The cells are cleaned of formulas first, or hold only fixed text, dates and numbers.";
const ESCAPES_PAGES: &str =
    "Escaping is not switched off here. A setting or the type of the file decides.";
const SAFE_UNPACKING: &str =
    "The `filter` keeps files inside the folder when the archive is unpacked.";
const SET_SERVER: &str =
    "The address starts with a setting of the app. The client only chooses what comes after it.";
const ONLY_WRITTEN: &str = "This file only makes tokens. It accepts none.";
const FROM_LOGIN_SERVER: &str =
    "The token comes straight from the login server, not from the client.";
const FIXED_COMMANDS: &str = "Every call of this function in the file passes a fixed command.";
const OWN_START: &str =
    "The value comes from the command line or environment of whoever starts the program.";
const OWN_SESSION: &str =
    "The value goes into the visitor's own session, under a name that says nothing about who they are or what they may do.";

/// Words for the login or session of a browser, which is what a forged request makes use of.
const BROWSER_LOGIN: &[&str] = &[
    "login_required",
    "LoginRequired",
    "permission_required",
    "PermissionRequired",
    "staff_member_required",
    "user_passes_test",
    "UserPassesTest",
    "SessionAuthentication",
    "is_authenticated",
    "current_user",
    "request.user",
    "request.session",
    "COOKIES",
    "authenticate(",
    "login(",
    "logout(",
];
const LOGIN_WORDS: &[&str] = &["auth", "login", "verify", "cookie", "nonce", "salt", "totp"];
const STORES: &[&str] = &["cache", "limit", "bucket", "throttle", "redis", "counter"];
/// Words of a session entry's name that decide who somebody is or what they may do.
const IDENTITY_WORDS: &[&str] = &[
    "user",
    "users",
    "userid",
    "username",
    "uid",
    "role",
    "roles",
    "admin",
    "superuser",
    "auth",
    "authenticated",
    "authorized",
    "login",
    "logged",
    "account",
    "member",
    "group",
    "groups",
    "perm",
    "perms",
    "permission",
    "permissions",
    "tenant",
    "staff",
    "owner",
    "scope",
    "scopes",
    "verified",
    "sudo",
    "mfa",
    "otp",
    "2fa",
    "customer",
];
/// Names of variables that hold text people wrote.
const WRITTEN_WORDS: &[&str] = &[
    "body",
    "content",
    "comment",
    "comments",
    "description",
    "bio",
    "about",
    "note",
    "notes",
    "signature",
];
/// What a call that writes something is named, for `csrf_note`.
const CHANGES: &[&str] = &[
    "save",
    "delete",
    "create",
    "update",
    "remove",
    "add(",
    "add_",
    "set_",
    "insert",
    "close",
    "send",
    "register",
    "cancel",
    "execute(",
    "login(",
    "logout(",
    "upload",
    "write",
    "purge",
    "subscribe",
    "approve",
    "reject",
    "invite",
    "import_",
    "change",
    "edit",
    "rename",
    "reset",
    "toggle",
    "enable",
    "disable",
    "process",
    "pay",
];
/// Words in a log message that say a secret comes next.
const TOLD_SECRETS: &[&str] = &[
    "passw",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "credential",
    "api key",
    "apikey",
    "api_key",
    "api-key",
    "private key",
    "private_key",
    "session",
    "cookie",
];
/// Names of whole messages and settings, which can hold a secret among other things.
const WHOLE_DATA: &[&str] = &[
    "data", "payload", "header", "body", "json", "config", "setting", "kwarg", "arg", "param",
    "form", "response", "resp", "request", "environ", "env", "content", "text", "result", "value",
    "option",
];
const LOG_CALLS: &[&str] = &[
    ".debug(",
    ".info(",
    ".warning(",
    ".warn(",
    ".error(",
    ".critical(",
    ".exception(",
    ".fatal(",
];

/// Why this finding, of any engine, is a note and not a weakness.
pub(super) fn note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    if f.path.split('/').any(|part| {
        matches!(
            part,
            ".semgrep" | ".opengrep" | "semgrep-rules" | "opengrep-rules"
        )
    }) {
        return Some(RULE_SAMPLE);
    }
    if is_test_file(&f.path, src.lines(&f.path)) {
        return Some(TEST_CODE);
    }
    if f.rule == "otto.verifier.python.trust-boundary-session" {
        return session_note(src, &f.path, line);
    }
    if f.rule == "otto.verifier.python.weak-hash" {
        return hash_note(src, &f.path, line);
    }
    if f.engine != "opengrep" {
        return None;
    }
    let rule = f.rule.rsplit('.').next().unwrap_or("");
    match rule {
        "no-csrf-exempt" => csrf_note(src, &f.path, line),
        "django-no-csrf-token" => Some(form_note(src, &f.path, line)),
        "nan-injection" => Some(CODE_QUALITY),
        "avoid-mark-safe" => mark_safe_note(src, &f.path, line),
        "explicit-unescape-with-markup" => markup_note(src, &f.path, line),
        "insecure-file-permissions" => mode_note(src, &f.path, line),
        "missing-autoescape-disabled" | "incorrect-autoescape-disabled" => {
            autoescape_note(src, &f.path, line)
        }
        "subprocess-shell-true" => shell_note(src, &f.path, line),
        "reflected-data-httpresponse" => cleaned_text_note(src, &f.path, line),
        "use-defused-xml" | "use-defused-xml-parse" => Some(SAFE_PARSER),
        "csv-writer-injection" => csv_note(src, &f.path, line),
        "ssrf-requests" | "ssrf-injection-requests" => set_server_note(&src.call(&f.path, line))
            .or_else(|| ssrf_host_checked_note(src, &f.path, line)),
        "jwt-python-none-alg" => {
            let writes = src.call(&f.path, line).contains(".encode(");
            let reads = src.lines(&f.path).iter().any(|l| l.contains("jwt.decode("));
            (writes && !reads).then_some(ONLY_WRITTEN)
        }
        "unverified-jwt-decode" => {
            // Straight from the answer to the request that asked for it.
            let call = src.call(&f.path, line);
            let given = ["[\"id_token\"]", "['id_token']"];
            (given.iter().any(|w| call.contains(w)) && !call.contains("request"))
                .then_some(FROM_LOGIN_SERVER)
        }
        _ if rule.starts_with("tarfile-extractall") => {
            let call = src.call(&f.path, line).replace('\'', "\"");
            let safe = [
                "filter=\"data\"",
                "filter=\"tar\"",
                "data_filter",
                "tar_filter",
            ];
            safe.iter()
                .any(|w| call.contains(w))
                .then_some(SAFE_UNPACKING)
        }
        "avoid_using_app_run_directly" => app_run_note(&src.call(&f.path, line)),
        "flask-url-for-external-true" => url_for_note(src, &f.path, line),
        "make-response-with-unknown-content" => plain_response_note(src, &f.path, line),
        "open-redirect" if f.rule.contains("django") => redirect_note(src, &f.path, line),
        _ if rule.starts_with("insecure-hash-algorithm") => hash_note(src, &f.path, line),
        _ if rule.ends_with("tainted-env-args") => {
            // A CGI program gets the request in its environment.
            let cgi = src.lines(&f.path).iter().any(|l| {
                l.contains("QUERY_STRING")
                    || l.contains("import cgi")
                    || (l.contains("environ") && l.contains("HTTP_"))
            });
            (!cgi).then_some(OWN_START)
        }
        _ => None,
    }
}

/// Findings that a rule's own description would hide, but whose code shows where the data comes
/// from: `pickle.loads` of what another program sent or keeps in Redis.
pub(super) fn is_worth_showing(src: &mut Sources<'_>, f: &Finding, line: u64) -> bool {
    if !f.path.ends_with(".py") || !f.rule.ends_with("avoid-pickle") {
        return false;
    }
    let text = src.line(&f.path, line);
    if !text.contains("pickle.load") {
        return false;
    }
    let lines = src.lines(&f.path);
    if is_test_file(&f.path, lines) {
        return false;
    }
    let near = definition_text(lines, line).to_lowercase();
    let class = head_above(lines, (line as usize).saturating_sub(1))
        .and_then(|head| head_above(lines, head))
        .map_or_else(String::new, |at| lines[at].to_lowercase());
    let outside = near.contains(".recv(") || near.contains("redis") || class.contains("redis");
    outside && !["hmac", "sign", "verify"].iter().any(|w| near.contains(w))
}

pub(super) fn is_test_file_in(src: &mut Sources<'_>, path: &str) -> bool {
    is_test_file(path, src.lines(path))
}

/// A file that a test runner reads, going by its name and by what is in it.
fn is_test_file(path: &str, lines: &[String]) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let stem = name.strip_suffix(".py").unwrap_or(name);
    // Of the repository, not of an app in it.
    let top = path.split('/').next().unwrap_or("");
    let served = matches!(
        stem,
        "views" | "urls" | "models" | "forms" | "settings" | "app" | "main" | "wsgi" | "asgi"
    );
    if path.contains('/') && matches!(top, "tests" | "test" | "docs" | "doc") && !served {
        return true;
    }
    if path
        .rsplit_once('/')
        .is_some_and(|(dir, _)| dir.split('/').any(|part| part == "e2e"))
        && !served
    {
        return true;
    }
    let named = stem.starts_with("test_")
        || stem.ends_with("_test")
        || matches!(stem, "conftest" | "tests")
        || path.split('/').any(|part| part == "tests");
    named
        && lines.iter().any(|l| {
            let l = l.trim_start();
            [
                "import pytest",
                "from pytest",
                "import unittest",
                "from unittest",
                "from django.test",
                "@pytest.",
                "def test_",
                "async def test_",
            ]
            .iter()
            .any(|start| l.starts_with(start))
                || (l.starts_with("class ") && l.contains("TestCase)"))
        })
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn is_definition(line: &str) -> bool {
    let line = line.trim_start();
    ["def ", "async def ", "class "]
        .iter()
        .any(|k| line.starts_with(k))
}

/// The `def` or `class` line around the line at `at`, both counted from 0.
fn head_above(lines: &[String], at: usize) -> Option<usize> {
    let mut depth = indent(lines.get(at)?);
    for i in (0..at).rev() {
        let line = &lines[i];
        let text = line.trim_start();
        // `) -> str:` ends a header that is spread over several lines.
        if text.is_empty() || text.starts_with(')') || indent(line) >= depth {
            continue;
        }
        if is_definition(line) {
            return Some(i);
        }
        depth = indent(line);
    }
    None
}

/// First and last line, counted from 0, of the function or class that `line` is in or decorates.
fn definition(lines: &[String], line: u64) -> Option<(usize, usize)> {
    let at = (line as usize).checked_sub(1)?;
    let here = lines.get(at)?;
    let decorates = here.trim_start().starts_with('@');
    let head = if decorates || is_definition(here) {
        let same = |l: &String| is_definition(l) && indent(l) == indent(here);
        at + lines[at..].iter().take(40).position(same)?
    } else {
        head_above(lines, at)?
    };
    let depth = indent(&lines[head]);
    let mut from = if decorates { at } else { head };
    while from > 0
        && indent(&lines[from - 1]) == depth
        && lines[from - 1].trim_start().starts_with('@')
    {
        from -= 1;
    }
    let mut to = head;
    while let Some(next) = lines.get(to + 1) {
        let text = next.trim_start();
        if !text.is_empty() && indent(next) <= depth && !text.starts_with([')', '#']) {
            break;
        }
        to += 1;
    }
    Some((from, to))
}

/// The text of `definition`, empty outside of one.
fn definition_text(lines: &[String], line: u64) -> String {
    definition(lines, line).map_or_else(String::new, |(from, to)| lines[from..=to].join("\n"))
}

/// The lines next to `line` that are indented at least as far.
fn block(lines: &[String], line: u64) -> String {
    let at = (line as usize).saturating_sub(1);
    let Some(depth) = lines.get(at).map(|l| indent(l)) else {
        return String::new();
    };
    let inside = |l: &&String| l.trim().is_empty() || indent(l) >= depth;
    let above = lines[..at].iter().rev().take(15).take_while(inside).count();
    let below = lines[at..].iter().take(15).take_while(inside).count();
    lines[at - above..at + below].join("\n")
}

/// Splits `text` at each `at` outside of quotes and brackets, up to a closing bracket that was not
/// opened in it. Also gives the place where it stopped.
fn split_outside(text: &str, at: char) -> (Vec<&str>, usize) {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let mut end = text.len();
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => {
                end = i;
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            _ if c == at && depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..end].trim());
    (parts, end)
}

/// The arguments of the first call in `text`, and what follows the call.
fn split_call(text: &str) -> Option<(Vec<&str>, &str)> {
    let (_, inside) = text.split_once('(')?;
    let (mut args, end) = split_outside(inside, ',');
    args.retain(|a| !a.is_empty());
    Some((args, inside.get(end + 1..)?))
}

/// Where a string that was opened with `quote` ends.
fn literal_end(body: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    body.char_indices()
        .find(|(_, c)| {
            let ends = !escaped && *c == quote;
            escaped = !escaped && *c == '\\';
            ends
        })
        .map(|(at, _)| at)
}

/// One plain string, with nothing before or after it.
fn is_literal(text: &str) -> bool {
    text.chars()
        .next()
        .filter(|c| matches!(c, '"' | '\''))
        .is_some_and(|q| literal_end(&text[1..], q).is_some_and(|end| end + 2 == text.len()))
}

fn csrf_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let lines = src.lines(path);
    let (from, to) = definition(lines, line)?;
    let uses_login = |lines: &[String]| {
        lines.iter().any(|l| {
            let decorator = l.trim_start().starts_with('@').then(|| l.to_lowercase());
            BROWSER_LOGIN.iter().any(|w| l.contains(w))
                || decorator.is_some_and(|d| {
                    ["login", "session", "permission", "staff", "superuser"]
                        .iter()
                        .any(|w| d.contains(w))
                })
        })
    };
    let text = lines[from..=to].join("\n").to_lowercase();
    let proof = [
        "api_key",
        "jwt",
        "hmac",
        "signature",
        "http_authorization",
        "webhook",
    ];
    let browser = [
        "login_required",
        "is_authenticated",
        "request.user",
        "request.session",
        "cookies",
    ];
    let names = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if names(&proof) && !names(&browser) {
        return Some(OWN_PROOF);
    }
    let changes = |lines: &[String]| {
        lines.iter().any(|l| {
            let l = l.trim_start().to_lowercase();
            let sets = l.split_once(" = ").is_some_and(|(name, _)| {
                name.contains('.') && name.chars().all(|c| is_word(c) || c == '.')
            });
            // A comment, a header or a decorator does nothing.
            let code = !l.starts_with(['#', '@']) && !l.starts_with("def ");
            code && (sets || names_any(&l, &[CHANGES]))
        })
    };
    let mut parts = helpers_given_request(lines, (from, to));
    parts.push((from, to));
    if !parts.iter().any(|&(a, b)| uses_login(&lines[a..=b])) {
        return Some(NO_BROWSER_LOGIN);
    }
    let writes = parts.iter().any(|&(a, b)| changes(&lines[a..=b]));
    (!writes).then_some(OPEN_TO_ALL)
}

/// Where the functions of this file start and end that get the request from the given one.
fn helpers_given_request(lines: &[String], (from, to): (usize, usize)) -> Vec<(usize, usize)> {
    let view = lines[from..=to].join("\n");
    let mut out = Vec::new();
    for (l, number) in lines.iter().zip(1u64..) {
        let l = l.trim_start();
        let name = l
            .strip_prefix("async ")
            .unwrap_or(l)
            .strip_prefix("def ")
            .and_then(|d| d.split_once('('));
        let Some((name, _)) = name else { continue };
        if view.contains(&format!("{name}(request")) {
            out.extend(definition(lines, number).filter(|found| *found != (from, to)));
        }
    }
    out
}

/// A form in a template is never the weakness itself: the check runs in the view.
fn form_note(src: &mut Sources<'_>, path: &str, line: u64) -> &'static str {
    let at = (line as usize).saturating_sub(1);
    let mut has_token = false;
    for l in src.lines(path).iter().skip(at).take(400) {
        let l = l.to_lowercase();
        has_token |= ["csrf", "hidden_tag(", "{% crispy "]
            .iter()
            .any(|w| l.contains(w));
        if has_token || l.contains("</form") {
            break;
        }
    }
    if has_token {
        FORM_HAS_TOKEN
    } else {
        FORM_IS_REFUSED
    }
}

pub(super) fn hash_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let lines = src.lines(path);
    let at = (line as usize).checked_sub(1)?;
    let mut scope = definition_text(lines, line);
    if scope.is_empty() {
        scope = block(lines, line);
    }
    let code = without_prose(&scope);
    if scope.to_lowercase().contains("pwned") {
        return Some(LEAK_LOOKUP);
    }
    // `db.session` is the connection to the database.
    let mut named = code.replace("db.session", "db") + path;
    // The class can say what its methods don't.
    if let Some(class) = head_above(lines, at).and_then(|head| head_above(lines, head)) {
        named += &lines[class];
    }
    if !names_any(&named, &[SECRET_WORDS, LOGIN_WORDS]) {
        return Some(CHECKSUM);
    }
    let (name, _) = lines.get(at)?.split_once('=')?;
    let name = name.trim();
    let is_name = !name.is_empty() && name.chars().all(is_word);
    let is_entry = ["cache_key", "cachekey", "etag"]
        .iter()
        .any(|w| name.to_lowercase().ends_with(w));
    (is_name && (is_entry || only_names_an_entry(&scope, name))).then_some(ENTRY_NAME)
}

/// The code without its comments and docstrings: a text can speak of "signed off" as well.
fn without_prose(code: &str) -> String {
    let mut out = String::new();
    let mut open: Option<&str> = None;
    for line in code.lines() {
        let text = line.trim_start();
        if let Some(quote) = open {
            if text.contains(quote) {
                open = None;
            }
            continue;
        }
        let start = text.trim_start_matches(['r', 'R']);
        let quote = ["\"\"\"", "'''"]
            .into_iter()
            .find(|q| start.starts_with(*q));
        if let Some(quote) = quote {
            if start.matches(quote).count() == 1 {
                open = Some(quote);
            }
            continue;
        }
        if !text.starts_with('#') {
            out += line.split("  # ").next().unwrap_or(line);
            out.push('\n');
        }
    }
    out
}

/// Every use of the digest looks like `cache.get(f"user-{digest}")`.
fn only_names_an_entry(scope: &str, name: &str) -> bool {
    let mut used = false;
    for (at, _) in scope.match_indices(name) {
        let (before, after) = (&scope[..at], &scope[at + name.len()..]);
        if before.ends_with(is_word) || after.starts_with(is_word) {
            continue;
        }
        let next = after.trim_start();
        if next.starts_with('=') && !next.starts_with("==") {
            continue;
        }
        let Some(head) = before.strip_suffix('{') else {
            return false;
        };
        let head = head.trim_end_matches(|c: char| is_word(c) || "-:./".contains(c));
        let Some(head) = head
            .strip_suffix("(f\"")
            .or_else(|| head.strip_suffix("(f'"))
        else {
            return false;
        };
        let callee = head
            .rsplit(|c: char| !is_word(c) && c != '.')
            .next()
            .unwrap_or("");
        let whole = after.starts_with("}\"") || after.starts_with("}'");
        if !whole || !names_any(callee, &[STORES]) {
            return false;
        }
        used = true;
    }
    used
}

/// `log.info("changing password for %s", user.username)`: the text speaks of a password, and what
/// is filled in is something else.
pub(super) fn log_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    const FAILURES: &[&str] = &["fail", "error", "invalid", "unable", "could not", "cannot"];
    let call = src.call(path, line);
    let (values, message) = logged_values(&call)?;
    if values.is_empty() {
        return Some(FIXED_MESSAGE);
    }
    let failed = names_any(&message, &[FAILURES]);
    let lines = src.lines(path);
    values
        .iter()
        .all(|(told, v)| is_known_here(lines, line, v) || is_other_value(told, v, failed))
        .then_some(NOT_THE_SECRET)
}

/// What a log call writes besides fixed text, each with the words that announce it, and that text.
/// `None` when the call can't be read.
fn logged_values(call: &str) -> Option<(Vec<(String, &str)>, String)> {
    let at = LOG_CALLS.iter().filter_map(|c| call.find(c)).min()?;
    let (args, _) = split_call(&call[at..])?;
    let (&message, rest) = args.split_first()?;
    let (mut values, text) = message_values(message)?;
    let quiet = ["exc_info=", "stack_info=", "stacklevel="];
    let rest = rest
        .iter()
        .copied()
        .filter(|a| !quiet.iter().any(|q| a.starts_with(q)));
    let (extra, given): (Vec<&str>, Vec<&str>) = rest.partition(|a| a.starts_with("extra="));
    values.extend(told_values(&text, '%', given));
    values.extend(extra.into_iter().map(|a| (String::new(), a)));
    Some((values, text))
}

/// Puts the words that announce a value next to each of `values`.
fn told_values<'t>(text: &str, mark: char, values: Vec<&'t str>) -> Vec<(String, &'t str)> {
    let places = placeholders(text, mark);
    let same = places.len() == values.len();
    values
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let told = match places.get(i).filter(|_| same) {
                Some(&(from, at)) => announced(text, from, at),
                None => text,
            };
            (told.to_owned(), value)
        })
        .collect()
}

/// Where the text in front of each `%s` or `{}` starts and ends.
fn placeholders(text: &str, mark: char) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut at = 0;
    while let Some(found) = text[at..].find(mark) {
        let start = at + found;
        let rest = &text[start + 1..];
        // `%%` and `{{` stand for the character itself.
        if rest.starts_with(mark) {
            at = start + 2;
            continue;
        }
        let end = if mark == '{' {
            rest.find('}')
        } else {
            let named = rest.starts_with('(').then(|| rest.find(')')).flatten();
            let skip = named.unwrap_or(0);
            rest[skip..]
                .find(|c: char| c.is_ascii_alphabetic())
                .map(|e| e + skip)
        };
        let Some(end) = end else { break };
        out.push((from, start));
        at = start + 1 + end + 1;
        from = at;
    }
    out
}

/// The words that say what the value at `at` is: `bad token (` in `bad token (%s)`, and nothing in
/// `password of %s`, which names an owner.
fn announced(text: &str, from: usize, at: usize) -> &str {
    let mut part = &text[from..at];
    let says = part
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| !matches!(w, "" | "is" | "are" | "was" | "to" | "and" | "with" | "as"));
    if !says {
        return &text[..at];
    }
    for cut in [". ", ", ", "; ", " ("] {
        if let Some((_, after)) = part.rsplit_once(cut) {
            if after.contains(char::is_alphanumeric) {
                part = after;
            }
        }
    }
    for owner in [" for ", " of ", " from ", " by ", " in ", " on ", " at "] {
        if let Some((_, after)) = part.rsplit_once(owner) {
            part = after;
        }
    }
    part
}

/// Is a logged value something other than the secret the message speaks of?
fn is_other_value(told: &str, value: &str, failed: bool) -> bool {
    let value = value.trim();
    if is_plain_value(value) || is_hidden_value(value) {
        return true;
    }
    if let Some((yes, rest)) = value.split_once(" if ") {
        if let Some((_, no)) = rest.split_once(" else ") {
            return is_other_value(told, yes, failed) && is_other_value(told, no, failed);
        }
    }
    let lower = value.to_lowercase();
    // A server that refuses a request says why, and does not repeat the secret.
    let answers = ["resp", "res.", "r."].iter().any(|w| lower.starts_with(w));
    let reads = [".text", ".content", ".reason", ".json()"]
        .iter()
        .any(|w| lower.ends_with(w));
    if failed && answers && reads {
        return true;
    }
    if names_any(told, &[TOLD_SECRETS]) || names_any(&lower, &[TOLD_SECRETS]) {
        return false;
    }
    !lower.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(w, "pw" | "key" | "keys" | "auth" | "otp" | "jwt" | "bearer")
            || WHOLE_DATA.contains(&w.strip_suffix('s').unwrap_or(w))
    })
}

/// `mask(token)`: one call around the whole value that leaves nothing to use.
fn is_hidden_value(value: &str) -> bool {
    let name = value.split('(').next().unwrap_or("");
    let last = name.rsplit('.').next().unwrap_or("");
    name.chars().all(|c| is_word(c) || c == '.')
        && split_call(value).is_some_and(|(_, rest)| rest.is_empty())
        && names_any(
            last,
            &[&[
                "mask",
                "redact",
                "obfuscate",
                "censor",
                "hide",
                "sanitize",
                "hash",
            ]],
        )
        && !names_any(last, &[&["unmask", "unhide"]])
}

/// The values put into a message: `f"{a}"`, `"%s" % a`, `"{}".format(a)`.
/// Each comes with the words that announce it. The second result is the fixed text.
fn message_values(mut text: &str) -> Option<(Vec<(String, &str)>, String)> {
    let mut out: Vec<(String, &str)> = Vec::new();
    let mut fixed = String::new();
    loop {
        let at = text.find(['"', '\''])?;
        let prefix = &text[..at];
        if prefix.len() > 2 || !prefix.chars().all(|c| "rRbBuUfF".contains(c)) {
            return None;
        }
        let quote = text[at..].chars().next()?;
        let body = &text[at + 1..];
        // A text in triple quotes.
        if body
            .strip_prefix(quote)
            .is_some_and(|b| b.starts_with(quote))
        {
            return None;
        }
        let end = literal_end(body, quote)?;
        let before = fixed.len();
        fixed += &body[..end];
        if prefix.contains(['f', 'F']) {
            let mut values = Vec::new();
            filled_in(&body[..end], &mut values);
            let places = placeholders(&body[..end], '{');
            let same = places.len() == values.len();
            for (i, value) in values.into_iter().enumerate() {
                let told = match places.get(i).filter(|_| same) {
                    // The words can stand in the literal before this one.
                    Some(&(0, at)) => announced(&fixed, 0, before + at),
                    Some(&(from, at)) => announced(&fixed, before + from, before + at),
                    None => fixed.as_str(),
                };
                out.push((told.to_owned(), value));
            }
        }
        text = body[end + 1..].trim_start();
        if text.is_empty() {
            return Some((out, fixed));
        }
        if let Some(values) = text.strip_prefix('%') {
            let values = values.trim();
            match split_call(values) {
                Some((many, "")) if values.starts_with('(') => {
                    out.extend(told_values(&fixed, '%', many));
                }
                _ => out.extend(told_values(&fixed, '%', vec![values])),
            }
            return Some((out, fixed));
        }
        if text.starts_with(".format(") {
            let (many, rest) = split_call(text)?;
            let many = many
                .into_iter()
                .map(|a| a.split_once('=').map_or(a, |(_, v)| v.trim()))
                .collect();
            out.extend(told_values(&fixed, '{', many));
            return rest.trim().is_empty().then_some((out, fixed));
        }
    }
}

/// The names in the braces of an f-string.
fn filled_in<'t>(text: &'t str, out: &mut Vec<&'t str>) {
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
            continue;
        }
        let Some((value, after)) = rest.split_once('}') else {
            out.push("{");
            return;
        };
        let value = value.split(['!', ':']).next().unwrap_or(value);
        out.push(value.trim_end_matches('=').trim());
        rest = after;
    }
}

/// A name, an address, an error or a number, going by what the value is called.
fn is_plain_value(value: &str) -> bool {
    const PLAIN: &[&str] = &[
        "username",
        "user_name",
        "user",
        "name",
        "__name__",
        "email",
        "id",
        "ip",
        "ip_address",
        "remote_addr",
        "host",
        "hostname",
        "port",
        "e",
        "ex",
        "exc",
        "err",
        "error",
        "error_description",
        "exception",
        "reason",
        "status",
        "status_code",
        "valid",
        "is_valid",
        "count",
        "attempts",
        "provider",
        "method",
        "subdomain",
        "identifier",
        "application",
        "self",
        "ids",
        "pk",
        "uuid",
    ];
    let value = value.trim();
    if is_literal(value) || value.parse::<f64>().is_ok() {
        return true;
    }
    // `event["user_id"]` and `event.get("user_id")` are judged by their key.
    let by_key = value.strip_suffix(']').and_then(|v| v.rsplit_once('['));
    let by_get = value.strip_suffix(')').and_then(|v| v.rsplit_once(".get("));
    let value = match by_key.or(by_get) {
        Some((_, key)) if is_literal(key) => key.trim_matches(['"', '\'']),
        _ => value,
    };
    if !value.chars().all(|c| is_word(c) || "().".contains(c)) {
        return false;
    }
    if value.starts_with("len(") || value.starts_with("type(") {
        return true;
    }
    let value = ["str(", "repr(", "sorted(", "list(", "set("]
        .iter()
        .find_map(|f| value.strip_prefix(f)?.strip_suffix(')'))
        .unwrap_or(value);
    let last = value.trim_end_matches("()").rsplit('.').next();
    let last = last.unwrap_or(value).to_ascii_lowercase();
    let last = last.strip_prefix("get_").unwrap_or(&last);
    let ends = |all: &[&str]| all.iter().any(|end| last.ends_with(end));
    let holds = |all: &[&str]| all.iter().any(|w| last.contains(w));
    PLAIN.contains(&last)
        || (ends(&["_ip", "_name", "_email", "_count"])
            && !holds(&["session", "token", "secret", "key", "access", "pass", "("]))
        // The id of a stored token opens nothing, the id of a session does.
        || (ends(&["_id", "_ids", "_pk", "_uuid"])
            && !holds(&["session", "secret", "access", "pass", "("]))
        || (ends(&["_file", "_path", "_dir"]) && !last.contains('('))
}

/// `if key == "public":` right above: the value is that fixed text.
fn is_known_here(lines: &[String], line: u64, value: &str) -> bool {
    let at = (line as usize).saturating_sub(1);
    let Some(depth) = lines.get(at).map(|l| indent(l)) else {
        return false;
    };
    for above in lines[..at].iter().rev() {
        let text = above.trim();
        if text.starts_with(&format!("{value} =")) {
            return false;
        }
        if text.is_empty() || indent(above) >= depth {
            continue;
        }
        return text
            .strip_prefix("el")
            .unwrap_or(text)
            .strip_prefix("if ")
            .and_then(|t| t.strip_suffix(':')?.split_once("=="))
            .is_some_and(|(name, text)| name.trim() == value && is_literal(text.trim()));
    }
    false
}

fn mark_safe_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let (args, _) = split_call(&call[call.find("mark_safe(")?..])?;
    let [markup] = args.as_slice() else {
        return None;
    };
    let scope = definition_text(src.lines(path), line);
    let escaped = |part: &str| {
        let mut given = scope
            .lines()
            .filter_map(|l| l.trim().split_once(" = "))
            .filter(|(name, _)| *name == part)
            .map(|(_, value)| value)
            .peekable();
        given.peek().is_some()
            && given.all(is_escaping_call)
            && !scope.contains(&format!("{part} +="))
    };
    let (parts, _) = split_outside(markup, '+');
    parts
        .into_iter()
        .all(|part| is_literal(part) || is_escaping_call(part) || escaped(part))
        .then_some(ESCAPED_MARKUP)
}

/// One call around the whole value whose result holds no markup of its own.
fn is_escaping_call(text: &str) -> bool {
    let text = text.trim();
    let name = text.split('(').next().unwrap_or("");
    let plain = name.chars().all(|c| is_word(c) || c == '.');
    plain
        && split_call(text).is_some_and(|(_, rest)| rest.is_empty())
        && matches!(
            name.rsplit('.').next(),
            Some("urlencode" | "quote" | "quote_plus" | "escape" | "conditional_escape")
        )
}

fn redirect_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let at = call.find("redirect(").or_else(|| call.find("Redirect("))?;
    let (args, _) = split_call(&call[at..])?;
    let target = *args.first()?;
    if is_this_page(target) {
        return Some(SAME_PAGE);
    }
    if is_own_address(target) {
        return Some(OWN_ADDRESS);
    }
    let lines = src.lines(path);
    let given = values_above(lines, line, target);
    if !given.is_empty() && given.iter().all(|(_, v)| is_this_page(v)) {
        return Some(SAME_PAGE);
    }
    let own = |v: &str| is_own_address(v) || is_literal(v);
    if !given.is_empty() && given.iter().all(|(_, v)| own(v)) {
        return Some(OWN_ADDRESS);
    }
    // `to = to if is_safe_url(to) else "/"`
    let depth = lines
        .get((line as usize).saturating_sub(1))
        .map_or(0, |l| indent(l));
    let last = given.last().filter(|(deep, _)| *deep <= depth);
    let checked = last.is_some_and(|(_, v)| {
        v.strip_prefix(target)
            .and_then(|v| v.strip_prefix(" if "))
            .and_then(|v| v.split_once(" else "))
            .is_some_and(|(test, _)| {
                !test.starts_with("not ")
                    && !test.contains(" or ")
                    && calls_check(test, &format!("({target}"))
            })
    });
    (checked || is_checked_above(lines, line, target)).then_some(CHECKED_TARGET)
}

fn is_this_page(target: &str) -> bool {
    matches!(target, "request.path" | "request.path_info")
}

/// `request.build_absolute_uri(reverse("home"))`, `f"/jobs/{request.id}"`: nothing the client sent
/// is in it.
fn is_own_address(target: &str) -> bool {
    if let Some(rest) = target.strip_prefix("request.build_absolute_uri(") {
        let Some(inner) = rest.strip_suffix(')') else {
            return false;
        };
        let own = inner.starts_with("reverse(") || is_literal(inner);
        return inner.is_empty() || (own && !inner.contains("request."));
    }
    let Some(text) = target
        .strip_prefix(['f', 'F'])
        .filter(|t| t.starts_with(['"', '\'']))
    else {
        return false;
    };
    let mut values = Vec::new();
    filled_in(text, &mut values);
    let fixed = |v: &&str| {
        matches!(*v, "request.id" | "request.user.id" | "request.user.pk")
            || v.starts_with("settings.")
            || is_literal(v)
    };
    !values.is_empty() && values.iter().all(fixed)
}

/// What `name` is set to in the lines of its function above `line`, one after the other.
/// Each comes with how far its line is indented.
fn values_above<'t>(lines: &'t [String], line: u64, name: &str) -> Vec<(usize, &'t str)> {
    let Some((from, _)) = definition(lines, line) else {
        return Vec::new();
    };
    let at = (line as usize).saturating_sub(1).max(from);
    let above = lines.get(from..at).unwrap_or(&[]);
    // Set in a way that is not read here.
    let other = [
        format!("{name} +="),
        format!("{name}, "),
        format!("{name}: "),
    ];
    let hidden = above
        .iter()
        .any(|l| other.iter().any(|o| l.trim_start().starts_with(o.as_str())));
    if hidden || !name.chars().all(is_word) {
        return Vec::new();
    }
    let given = format!("{name} = ");
    above
        .iter()
        .filter_map(|l| Some((indent(l), l.trim().strip_prefix(given.as_str())?)))
        .collect()
}

/// `is_safe_url(to` in `text`, for `passed` = `(to`.
fn calls_check(text: &str, passed: &str) -> bool {
    const CHECKS: &[&str] = &["allow", "valid", "safe", "local", "trusted", "same_host"];
    text.match_indices(passed).any(|(i, found)| {
        let name = text[..i].rsplit(|c: char| !is_word(c)).next().unwrap_or("");
        let after = &text[i + found.len()..];
        !after.starts_with(|c: char| is_word(c) || c == '.')
            && names_any(name, &[CHECKS])
            && !names_any(name, &[&["unsafe", "invalid", "disallow"]])
    })
}

/// `target` was given to a function named like a check, by the `if` around the line or by one that
/// leaves before it.
fn is_checked_above(lines: &[String], line: u64, target: &str) -> bool {
    let at = (line as usize).saturating_sub(1);
    let Some(mut depth) = lines.get(at).map(|l| indent(l)) else {
        return false;
    };
    let passed = format!("({target}");
    let is_check = |text: &str| calls_check(text, &passed);
    let given = format!("{target} = ");
    for i in (0..at).rev() {
        let text = lines[i].trim();
        if text.is_empty() {
            continue;
        }
        if text.starts_with(&given) {
            return false;
        }
        let leaves = lines.get(i + 1).is_some_and(|next| {
            let next = next.trim();
            ["return", "raise", "abort(", given.as_str()]
                .iter()
                .any(|w| next.starts_with(w))
        });
        if indent(&lines[i]) <= depth
            && text.starts_with("if not ")
            && !text.contains(" and ")
            && leaves
            && is_check(text)
        {
            return true;
        }
        if indent(&lines[i]) >= depth {
            continue;
        }
        if is_definition(&lines[i]) {
            return false;
        }
        depth = indent(&lines[i]);
        if (text.starts_with("if ") || text.starts_with("elif "))
            && !text.contains(" or ")
            && !text.contains("not ")
            && is_check(text)
        {
            return true;
        }
    }
    false
}

fn app_run_note(call: &str) -> Option<&'static str> {
    let (args, _) = split_call(&call[call.find(".run(")?..])?;
    // A host can also come first or from a dict.
    if args.iter().any(|a| a.starts_with("**"))
        || args
            .first()
            .is_some_and(|a| !a.contains('=') && !is_loopback(a))
    {
        return None;
    }
    let host = args
        .iter()
        .find_map(|a| a.strip_prefix("host")?.trim_start().strip_prefix('='));
    host.is_none_or(|h| is_loopback(h.trim()))
        .then_some(LOOPBACK)
}

fn is_loopback(host: &str) -> bool {
    matches!(
        host.trim_matches(['"', '\'']),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// `_external=external`, where `external` is a parameter that is off by default.
fn url_for_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let root = src.root;
    if *src
        .fixed_host
        .get_or_insert_with(|| has_fixed_server_name(root))
    {
        return Some(FIXED_HOST);
    }
    let call = src.call(path, line);
    let (_, value) = call.split_once("_external=")?;
    let name = value.split(|c: char| !is_word(c)).next()?;
    let lines = src.lines(path);
    let (from, to) = definition(lines, line)?;
    let head = lines[from..=to].join("\n");
    let (params, _) = split_call(&head[head.find("def ")?..])?;
    let off = params.iter().any(|p| {
        p.split_once('=').is_some_and(|(left, default)| {
            left.split(':').next().map(str::trim) == Some(name) && default.trim() == "False"
        })
    });
    let asked = format!("{name}=");
    let on = lines.iter().any(|l| {
        l.match_indices(&asked).any(|(at, found)| {
            !l[..at].ends_with(is_word) && !l[at + found.len()..].starts_with("False")
        })
    });
    (off && !on).then_some(RELATIVE_URL)
}

/// `r = make_response(text)` with `r.mimetype = "text/plain"` below it.
fn plain_response_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let lines = src.lines(path);
    let (_, to) = definition(lines, line)?;
    let at = (line as usize).checked_sub(1)?;
    let (name, _) = lines.get(at)?.split_once('=')?;
    let depth = indent(lines.get(at)?);
    let kind = lines[at + 1..=to.max(at)]
        .iter()
        .take_while(|l| indent(l) >= depth || l.trim().is_empty())
        .take_while(|l| !l.trim_start().starts_with("return "))
        .filter(|l| indent(l) == depth)
        .filter_map(|l| l.split_once('='))
        .filter(|(left, _)| crate::verifier::python::is_type_of(left, name.trim()))
        .last()?
        .1
        .trim();
    let plain = is_literal(kind)
        && crate::verifier::python::is_plain_content_type(kind.trim_matches(['"', '\'']));
    plain.then_some(PLAIN_RESPONSE)
}

/// `session["next_url"] = …`: a name that decides nothing about the visitor. A name the client
/// chooses can be any of them.
fn session_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let text = src.line(path, line);
    let (_, rest) = text.split_once("session[")?;
    let (keys, _) = split_outside(rest, ',');
    let key = *keys.first()?;
    let from_client = |text: &str| {
        [
            "request.GET",
            "request.POST",
            "request.COOKIES",
            "request.args",
            "request.form",
            "request.values",
            "request.json",
            "request.get_json",
            "request.data",
            "request.query_params",
            "request.params",
            "request.cookies",
            "request.headers",
        ]
        .iter()
        .any(|w| text.contains(w))
    };
    let names_somebody = key
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| IDENTITY_WORDS.contains(&w));
    // `session["user"] = user.id`: which record it is was decided before.
    let value = rest.split_once("] = ").map_or("", |(_, v)| v.trim());
    let value = value
        .strip_prefix("str(")
        .and_then(|v| v.strip_suffix(')'))
        .unwrap_or(value);
    let id = value
        .strip_suffix(".id")
        .or_else(|| value.strip_suffix(".pk"));
    if id.is_some_and(|of| !of.contains("request") && of.chars().all(|c| is_word(c) || c == '.'))
        && !from_client(key)
    {
        return Some(OWN_RECORD);
    }
    if names_somebody || from_client(key) {
        return None;
    }
    if !is_literal(key) {
        let given = definition_text(src.lines(path), line);
        let chosen = given.lines().any(|l| {
            l.split_once('=').is_some_and(|(name, value)| {
                let name = name.trim();
                !name.is_empty()
                    && name.chars().all(is_word)
                    && key.split(|c: char| !is_word(c)).any(|part| part == name)
                    && from_client(value)
            })
        });
        if chosen {
            return None;
        }
    }
    Some(OWN_SESSION)
}

/// Jinja templates that are no web pages, and escaping that depends on something.
fn autoescape_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    // Files that a page is not made of, also with an ending such as `.j2` behind it.
    const PLAIN_FILES: &[&str] = &[
        "tex",
        "txt",
        "md",
        "rst",
        "py",
        "sql",
        "sh",
        "yml",
        "yaml",
        "json",
        "toml",
        "conf",
        "cfg",
        "ini",
        "env",
        "csv",
        "service",
        "dockerfile",
    ];
    let call = src.call(path, line).replace(' ', "");
    if let Some((_, value)) = call.split_once("autoescape=") {
        if !value.starts_with("False") {
            return Some(ESCAPES_PAGES);
        }
    }
    let text = src.lines(path).join("\n").to_lowercase();
    let other = ["latex", ".tex\"", ".tex'", "prompt"];
    if other.iter().any(|w| text.contains(w)) && !text.contains("html") {
        return Some(NOT_A_PAGE);
    }
    if path.contains("management/commands/") {
        return Some(NOT_A_PAGE);
    }
    let mut names = text
        .match_indices("get_template(")
        .map(|(at, found)| text[at + found.len()..].trim_start())
        .map(|rest| {
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            rest[1..].split_once(quote).map(|(name, _)| name)
        })
        .peekable();
    let plain = |name: Option<&str>| {
        name.is_some_and(|name| {
            let name = [".j2", ".jinja2", ".jinja"]
                .iter()
                .find_map(|end| name.strip_suffix(end))
                .unwrap_or(name);
            name.rsplit(['.', '/'])
                .next()
                .is_some_and(|end| PLAIN_FILES.contains(&end))
        })
    };
    (names.peek().is_some() && names.all(plain)).then_some(NOT_A_PAGE)
}

/// `subprocess.run(cmd, shell=True)` in a function that this file only calls with fixed commands.
fn shell_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let at = ["run(", "Popen(", "call(", "check_output("]
        .iter()
        .filter_map(|c| call.find(c))
        .min()?;
    let (args, _) = split_call(&call[at..])?;
    let command = *args.first()?;
    if command.is_empty() || !command.chars().all(is_word) {
        return None;
    }
    let lines = src.lines(path);
    let (from, to) = definition(lines, line)?;
    let head = lines[from..=to].join("\n");
    let after = &head[head.find("def ")? + 4..];
    let (name, _) = after.split_once('(')?;
    let (params, _) = split_call(after)?;
    let own = matches!(params.first(), Some(&"self" | &"cls"));
    let index = params
        .iter()
        .position(|p| p.split([':', '=']).next().map(str::trim) == Some(command))?;
    let index = index.checked_sub(usize::from(own))?;
    let changed = lines[from..=to].iter().any(|l| {
        l.trim_start()
            .strip_prefix(command)
            .is_some_and(|l| l.trim_start().starts_with(['=', '+']))
    });
    if changed {
        return None;
    }
    let called = format!("{name}(");
    let named = format!("{command}=");
    let mut calls = 0;
    for (i, l) in lines.iter().enumerate() {
        for (at, _) in l.match_indices(&called) {
            let before = &l[..at];
            // `subprocess.run(` is another function than `run(`.
            let other =
                before.ends_with('.') && !["self.", "cls."].iter().any(|own| before.ends_with(own));
            if other || before.ends_with(is_word) || before.trim_end().ends_with("def") {
                continue;
            }
            let end = (i + 12).min(lines.len());
            let text = format!("{}\n{}", &l[at..], lines[i + 1..end].join("\n"));
            let (args, _) = split_call(&text)?;
            let by_name = args
                .iter()
                .find_map(|a| a.replace(' ', "").starts_with(&named).then_some(*a));
            let given = match by_name {
                Some(a) => a.split_once('=')?.1.trim(),
                None => *args.get(index)?,
            };
            if !is_literal(given) {
                return None;
            }
            calls += 1;
        }
    }
    (calls > 0).then_some(FIXED_COMMANDS)
}

/// `HttpResponse(text)` right after `text = sanitize(text)`.
fn cleaned_text_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let (args, _) = split_call(&call[call.find("Response(")?..])?;
    let text = *args.first()?;
    let given = values_above(src.lines(path), line, text);
    let (_, value) = given.last()?;
    let name = value.split('(').next().unwrap_or("");
    let name = name.rsplit('.').next().unwrap_or("");
    let cleans = ["sanitize", "clean", "escape", "strip_tags", "striptags"];
    let other = ["unescape", "cleaned_data", "unclean"];
    (value.contains('(') && names_any(name, &[&cleans]) && !names_any(name, &[&other]))
        .then_some(CLEANED_TEXT)
}

/// Cells of a table that a spreadsheet cannot take for a formula.
fn csv_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let near = definition_text(src.lines(path), line).to_lowercase();
    let cleans = [
        "sanitize_csv",
        "csv_sanitize",
        "escape_csv",
        "csv_escape",
        "safe_csv",
        "csv_safe",
        "sanitize_cell",
        "escape_cell",
        "escape_formula",
        "sanitize_formula",
        "sanitize_row",
    ];
    if cleans.iter().any(|w| near.contains(w)) {
        return Some(SAFE_CELLS);
    }
    let (args, _) = split_call(&call[call.find("writerow")?..])?;
    let row = args.first()?.strip_prefix('[')?.strip_suffix(']')?;
    let (cells, _) = split_outside(row, ',');
    let plain = |cell: &&str| {
        let starts = ["len(", "int(", "float(", "round("];
        let ends = [".isoformat()", ".count()", ".id", ".pk", ".year"];
        is_literal(cell)
            || cell.contains(".strftime(")
            || starts.iter().any(|w| cell.starts_with(w))
            || ends.iter().any(|w| cell.ends_with(w))
    };
    let mut cells = cells.iter().filter(|c| !c.is_empty()).peekable();
    (cells.peek().is_some() && cells.all(plain)).then_some(SAFE_CELLS)
}

/// `requests.get(settings.API_URL + path)`
fn set_server_note(call: &str) -> Option<&'static str> {
    let at = ["requests.", "httpx.", "session."]
        .iter()
        .find_map(|c| call.find(c))?;
    let (args, _) = split_call(&call[at..])?;
    let by_name = args
        .iter()
        .find_map(|a| a.strip_prefix("url")?.trim_start().strip_prefix('='));
    let url = by_name.or_else(|| args.first().copied())?.trim();
    let url = url
        .strip_prefix("f\"{")
        .or_else(|| url.strip_prefix("f'{"))
        .unwrap_or(url);
    [
        "settings.",
        "app.config[",
        "current_app.config[",
        "app.config.get(",
    ]
    .iter()
    .any(|w| url.starts_with(w))
    .then_some(SET_SERVER)
}

/// `Markup(comment)` is a finding when the name says that people wrote the text and nothing in the
/// function escapes it.
fn markup_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    if call.contains(".unescape()") {
        return Some(PLAIN_AGAIN);
    }
    let Some(at) = call.find("Markup(") else {
        return Some(MARKUP_REVIEW);
    };
    let Some((args, after)) = split_call(&call[at..]) else {
        return Some(MARKUP_REVIEW);
    };
    // `Markup(…).format(x)` and `Markup(…) % x` escape `x`.
    if after.starts_with(".format(") || after.trim_start().starts_with('%') {
        return Some(ESCAPED_MARKUP);
    }
    let name = args.first().copied().unwrap_or("");
    let written = name.chars().all(|c| is_word(c) || c == '.')
        && name
            .to_lowercase()
            .rsplit(['.', '_'])
            .next()
            .is_some_and(|w| WRITTEN_WORDS.contains(&w));
    let scope = definition_text(src.lines(path), line).to_lowercase();
    let cleaned = [
        "render",
        "sanitize",
        "clean",
        "escape",
        "markdown",
        "template_module",
    ];
    let given = format!("{} = ", name.to_lowercase());
    let made_safe = scope.lines().any(|l| {
        l.trim_start()
            .strip_prefix(given.as_str())
            .is_some_and(|value| cleaned.iter().any(|w| value.contains(w)))
    });
    (!written || made_safe).then_some(MARKUP_REVIEW)
}

/// `parsed = urlparse(raw); if parsed.hostname not in ALLOWED_HOSTS: return ...` before
/// `requests.get(raw)`: the destination host is validated against an allowlist.
fn ssrf_host_checked_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let scope = definition_text(src.lines(path), line);
    let parses_url = scope.contains("urlparse(") || scope.contains("urlsplit(");
    let checks_host = scope.lines().any(|l| {
        let t = l.trim();
        t.starts_with("if ")
            && (t.contains(".hostname") || t.contains(".netloc"))
            && (t.contains(" not in ")
                || t.contains(" in ")
                || t.contains(" == ")
                || t.contains(" != "))
    });
    let exits_on_fail =
        scope.contains("return ") || scope.contains("raise ") || scope.contains("abort(");
    (parses_url && checks_host && exits_on_fail).then_some(CHECKED_TARGET)
}

/// `os.chmod(path, 0o755)`: others can read the file but not change it.
fn mode_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let (_, mode) = call.rsplit_once("0o")?;
    let end = mode.find(|c: char| !c.is_digit(8)).unwrap_or(mode.len());
    let mode = u32::from_str_radix(&mode[..end], 8).ok()?;
    let near = definition_text(src.lines(path), line) + &call;
    (mode & 0o022 == 0 && !names_any(&near, &[SECRET_WORDS])).then_some(ORDINARY_MODE)
}

/// Does a file of the project, other than its tests, set Flask's `SERVER_NAME`?
fn has_fixed_server_name(root: &Path) -> bool {
    const MAX_FILES: usize = 20_000;
    const MAX_BYTES: u64 = 1024 * 1024;
    ignore::WalkBuilder::new(root)
        .build()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "py"))
        .take(MAX_FILES)
        .any(|entry| {
            let path = entry.path().strip_prefix(root).unwrap_or(entry.path());
            let path = path.to_string_lossy().replace('\\', "/");
            let tests = path.split('/').any(|part| {
                let part = part.strip_suffix(".py").unwrap_or(part);
                matches!(part, "test" | "tests" | "testing" | "conftest" | "docs")
                    || part.starts_with("test_")
                    || part.ends_with("_test")
            });
            if tests || !entry.metadata().is_ok_and(|m| m.len() <= MAX_BYTES) {
                return false;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                return false;
            };
            if !text.contains("SERVER_NAME") {
                return false;
            }
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            (0..lines.len()).any(|at| sets_server_name(&lines, at))
        })
}

/// `app.config["SERVER_NAME"] = host`, unless it may be left empty or is only for developers.
fn sets_server_name(lines: &[String], at: usize) -> bool {
    let line = lines[at].trim();
    let Some((before, after)) = line.split_once("SERVER_NAME") else {
        return false;
    };
    // `environ["SERVER_NAME"]` belongs to one request.
    let per_request = line.contains("environ") || line.contains("META");
    if line.starts_with('#') || per_request || before.ends_with(is_word) {
        return false;
    }
    let after = after.trim_start_matches(['"', '\'', ']', ' ']);
    let value = match after.strip_prefix(':') {
        // `SERVER_NAME: str = "a.example"`
        Some(typed) => typed.split_once('=').map_or(typed, |(_, value)| value),
        None => match after.strip_prefix('=') {
            Some(value) if !value.starts_with('=') => value,
            _ => return false,
        },
    };
    let value = value.split(" #").next().unwrap_or(value);
    let value = value.trim().trim_end_matches([',', ')', '}']).trim();
    let open = [
        "None",
        "localhost",
        "127.",
        "0.0.0.0",
        ".get(",
        "getenv(",
        "False",
    ];
    // `SERVER_NAME: the host to use` in a comment.
    let prose = value.contains(' ') && !value.contains(['"', '\'', '(']);
    if prose
        || matches!(value, "" | "''" | "\"\"" | "str")
        || open.iter().any(|w| value.contains(w))
    {
        return false;
    }
    let class = head_above(lines, at).map_or("", |head| lines[head].trim_start());
    let for_developers = ["Test", "Dev", "Local", "Debug"];
    !(class.starts_with("class ") && for_developers.iter().any(|w| class.contains(w)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use crate::{Check, Finding, FindingRelevance, Severity};

    fn finding(path: &str, engine: &str, rule: &str, line: u64) -> Finding {
        Finding {
            fingerprint: format!("{rule}-{line}"),
            engine: engine.to_owned(),
            check: Check::Sast,
            severity: Severity::Medium,
            root: String::new(),
            path: path.to_owned(),
            line: Some(line),
            end_line: Some(line),
            sarif_source: None,
            rule: rule.to_owned(),
            title: String::new(),
            description: String::new(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: Vec::new(),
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

    /// The lines of `source` on which a finding of `rule` is still shown.
    fn shown_in(path: &str, source: &str, engine: &str, rule: &str, lines: &[u64]) -> Vec<u64> {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        std::fs::write(&file, source).expect("write source");
        let mut all: Vec<Finding> = lines
            .iter()
            .map(|line| finding(path, engine, rule, *line))
            .collect();
        let rules = json!({"rules": [{"id": rule, "severity": "WARNING", "metadata": {}}]});
        super::super::mark_sast(
            dir.path(),
            &mut all,
            &rules,
            &HashSet::new(),
            &HashSet::new(),
        );
        all.iter()
            .filter(|f| f.relevance != Some(FindingRelevance::LowConfidence))
            .filter_map(|f| f.line)
            .collect()
    }

    fn shown(source: &str, rule: &str, lines: &[u64]) -> Vec<u64> {
        shown_in("app/views.py", source, "opengrep", rule, lines)
    }

    #[test]
    fn a_view_without_a_browser_login_needs_no_csrf_token() {
        let src = "@csrf_exempt\ndef hook(request):\n    return save(request.body)\n\n@csrf_exempt\n@login_required\ndef rename(request):\n    return save(request.POST)\n\n@csrf_exempt\ndef close(request):\n    return finish(request)\n\ndef finish(request):\n    request.user.close()\n";
        let rule = "python.django.security.audit.csrf-exempt.no-csrf-exempt";
        assert_eq!(shown(src, rule, &[1, 2, 5, 10]), [5, 10]);
    }

    #[test]
    fn a_digest_that_protects_nothing_is_a_checksum() {
        let src = "def etag(text):\n    return hashlib.sha1(text).hexdigest()\n\ndef check(password, stored):\n    digest = hashlib.sha1(password).hexdigest()\n    return digest == stored\n\ndef allow(email):\n    digest = hashlib.sha1(email + SECRET_KEY).hexdigest()\n    return Bucket.take(f\"mail-{digest}\", 5)\n\ndef sign(email):\n    digest = hashlib.sha1(email + SECRET_KEY).hexdigest()\n    Bucket.take(f\"mail-{digest}\", 5)\n    return digest\n";
        let rule = "python.lang.security.insecure-hash-algorithms.insecure-hash-algorithm-sha1";
        assert_eq!(shown(src, rule, &[2, 5, 9, 13]), [5, 13]);
    }

    #[test]
    fn log_calls_are_read_as_a_whole() {
        let src = "def a(user, ip, token, key):\n    log.info('password link for \"%s\" from %s', user.name, ip)\n    log.error('no reset token for %s',\n              user.name)\n    log.error('missing token, see (help)')\n    log.debug('no API key %s' % e)\n    log.info(f'new password for {user.email}')\n    if key == 'public':\n        log.error('bad api_key (%s)', key)\n    log.error('bad api_key (%s)', key)\n    log.error('token for %s: %s', user.name, token)\n    log.info(f'token {token}')\n    log.info('token {}'.format(token))\n    log.info('password ' + token)\n    log.info('token of session %s', session_id)\n";
        let rule = "python.lang.security.audit.logging.python-logger-credential-disclosure";
        let lines = [2, 3, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15];
        assert_eq!(shown(src, rule, &lines), [10, 11, 12, 13, 14, 15]);
    }

    #[test]
    fn escaped_parts_of_markup_are_no_script() {
        let src = "def a(q):\n    text = q.urlencode()\n    return mark_safe(\"?\" + text)\n\ndef b(q):\n    text = q.get('t')\n    return mark_safe(\"?\" + text)\n";
        let rule = "python.django.security.audit.avoid-mark-safe.avoid-mark-safe";
        assert_eq!(shown(src, rule, &[3, 7]), [7]);
    }

    #[test]
    fn a_checked_redirect_is_not_open() {
        let src = "def a(request):\n    to = request.GET.get('next')\n    if to and is_allowed(to):\n        return redirect(to)\n    return redirect(request.path)\n\ndef b(request):\n    to = request.GET.get('next')\n    if not is_safe_url(to):\n        return home()\n    return redirect(to)\n\ndef c(request):\n    to = request.GET.get('next')\n    if to or is_allowed(to):\n        return redirect(to)\n    if not is_allowed(to):\n        log(to)\n    return redirect(to)\n";
        let rule = "python.django.security.injection.open-redirect.open-redirect";
        assert_eq!(shown(src, rule, &[4, 5, 11, 16, 19]), [16, 19]);
    }

    #[test]
    fn a_server_for_this_machine_only_is_a_note() {
        let src = "app.run(debug=True, port=4000)\napp.run(host=\"127.0.0.1\")\napp.run(host=\"0.0.0.0\")\napp.run(host=HOST)\napp.run(\"0.0.0.0\")\n";
        let rule = "python.flask.security.audit.app-run.avoid_using_app_run_directly";
        assert_eq!(shown(src, rule, &[1, 2, 3, 4, 5]), [3, 4, 5]);
    }

    #[test]
    fn full_addresses_are_only_built_when_asked_for() {
        let src = "def link(full=False):\n    return url_for('a', _external=full)\n\ndef other(full=False):\n    return url_for('a', _external=True)\n";
        let rule = "python.flask.security.audit.flask-url-for-external-true";
        assert_eq!(shown(src, rule, &[2, 5]), [5]);
        let asked = format!("{src}\nlink(full=True)\n");
        assert_eq!(shown(&asked, rule, &[2, 5]), [2, 5]);
    }

    #[test]
    fn a_response_with_its_own_plain_type_is_no_page() {
        let src = "def a(text):\n    r = make_response(text)\n    r.mimetype = \"text/plain\"\n    return r\n\ndef b(text):\n    r = make_response(text)\n    r.mimetype = \"text/html\"\n    return r\n\ndef c(text):\n    r = make_response(text)\n    return r\n";
        let rule = "python.flask.security.audit.xss.make-response-with-unknown-content";
        assert_eq!(shown(src, rule, &[2, 7, 12]), [7, 12]);
    }

    #[test]
    fn a_session_entry_with_a_harmless_name_is_a_note() {
        let src = "session['next_url'] = to\nsession['user_id'] = to\nsession[to] = 1\nsession['is_admin'] = to\nsession['organizer_name'] = to\nsession[f'cart_{event}'] = to\nsession[request.args['k']] = 1\ndef a():\n    key = request.args['k']\n    session[key] = 1\n";
        let rule = "otto.verifier.python.trust-boundary-session";
        let lines = [1, 2, 3, 4, 5, 6, 7, 10];
        let left = shown_in("a.py", src, "otto-verifier", rule, &lines);
        assert_eq!(left, [2, 4, 7, 10]);
    }

    /// Is the host of full addresses open when the file at `path` holds `settings`?
    fn link_next_to(path: &str, settings: &str) -> bool {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        std::fs::write(&file, settings).expect("write settings");
        !super::has_fixed_server_name(dir.path())
    }

    #[test]
    fn a_fixed_server_name_decides_where_full_addresses_lead() {
        for fixed in [
            "app.config['SERVER_NAME'] = base.netloc\n",
            "class Config:\n    SERVER_NAME = 'a.example'\n",
            "app.config.update({'SERVER_NAME': 'a.example'})\n",
            "SERVER_NAME: str = \"a.example\"\n",
        ] {
            assert!(!link_next_to("app/conf.py", fixed), "{fixed}");
            assert!(link_next_to("app/tests/conf.py", fixed), "{fixed}");
        }
        for open in [
            "class TestingConfig(Config):\n    SERVER_NAME = 'a.example'\n",
            "SERVER_NAME = 'localhost'\n",
            "SERVER_NAME = None\n",
            "SERVER_NAME = os.getenv('SERVER_NAME')\n",
            "host = request.META['SERVER_NAME']\n",
            "if app.config['SERVER_NAME'] == host:\n    pass\n",
            "# SERVER_NAME = 'a.example'\n",
        ] {
            assert!(link_next_to("app/conf.py", open), "{open}");
        }
    }

    #[test]
    fn markup_from_people_is_shown() {
        let src = "def a(form, html_body):\n    return Markup(html_body)\n\ndef b(form):\n    body = sanitize_html(form.body)\n    return Markup(body)\n\ndef c(js, url):\n    Markup(js)\n    Markup('<a href=\"{}\">').format(url)\n    Markup(form['body']).unescape()\n    return Markup(render_template('a.html'))\n";
        let rule = "python.flask.security.xss.audit.explicit-unescape-with-markup";
        assert_eq!(shown(src, rule, &[2, 6, 9, 10, 11, 12]), [2]);
    }

    #[test]
    fn unpickling_what_others_can_write_is_shown() {
        let src = "class RedisCache:\n    def get(self, key):\n        return pickle.loads(self.read(key))\n    def put(self, key, value):\n        self.write(key, pickle.dumps(value))\n    def checked(self, key):\n        return pickle.loads(verify(self.read(key)))\n\ndef listen(conn):\n    return pickle.loads(conn.recv(9))\n\ndef own(path):\n    return pickle.loads(path.read_bytes())\n";
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("a.py"), src).expect("write source");
        let mut all = super::Sources::new(dir.path());
        let rule = "python.lang.security.deserialization.avoid-pickle";
        let mut f = finding("a.py", "opengrep", rule, 1);
        let mut seen = Vec::new();
        for line in 1..=13 {
            f.line = Some(line);
            if super::is_worth_showing(&mut all, &f, line) {
                seen.push(line);
            }
        }
        assert_eq!(seen, [3, 10]);
    }

    #[test]
    fn findings_in_tests_are_notes() {
        let rule = "python.lang.security.audit.insecure-transport";
        let src = "import pytest\ndef test_a():\n    call()\n";
        let at = |path: &str, src: &str| shown_in(path, src, "opengrep", rule, &[3]);
        assert!(at("app/test_a.py", src).is_empty());
        assert!(at("app/tests/helpers.py", src).is_empty());
        assert!(at("app/test_b.py", "import app\ndef test_b():\n    call()\n").is_empty());
        assert!(at("tests/tools.py", "import os\n\nos.system(x)\n").is_empty());
        assert_eq!(at("tests/views.py", "import os\n\nos.system(x)\n"), [3]);
        assert_eq!(at("app/a.py", src), [3]);
        assert_eq!(at("app/test_a.py", "import os\n\nos.system(x)\n"), [3]);
    }

    #[test]
    fn a_form_is_a_note_and_the_exempt_view_is_the_finding() {
        let form = "<form method=\"post\">\n{% csrf_token %}\n</form>\n<form method=\"post\">\n</form>\n{% csrf_token %}\n";
        let rule = "python.django.security.django-no-csrf-token.django-no-csrf-token";
        let path = "app/templates/a.html";
        assert!(shown_in(path, form, "opengrep", rule, &[1, 4]).is_empty());
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("a.html"), form).expect("write form");
        let mut src = super::Sources::new(dir.path());
        assert_eq!(
            super::form_note(&mut src, "a.html", 1),
            super::FORM_HAS_TOKEN
        );
        assert_eq!(
            super::form_note(&mut src, "a.html", 4),
            super::FORM_IS_REFUSED
        );
        let view = "@csrf_exempt\ndef a(request):\n    request.user.delete()\n";
        let rule = "python.django.security.audit.csrf-exempt.no-csrf-exempt";
        assert_eq!(shown(view, rule, &[1]), [1]);
    }

    #[test]
    fn requests_with_their_own_key_need_no_csrf_token() {
        let src = "@csrf_exempt\ndef a(request):\n    login(request, find(jwt.decode(request.POST['jwt'])))\n\n@csrf_exempt\ndef b(request):\n    request.user.api_key = new()\n\n@csrf_exempt\ndef c(request):\n    login(request, request.POST['u'])\n";
        let rule = "python.django.security.audit.csrf-exempt.no-csrf-exempt";
        assert_eq!(shown(src, rule, &[1, 5, 9]), [5, 9]);
    }

    #[test]
    fn an_exempt_view_that_only_reads_is_a_note() {
        let src = "@csrf_exempt\n@login_required\ndef a(request):\n    return page(request.user.name)\n\n@csrf_exempt\n@login_required\ndef b(request):\n    request.user.name = request.POST['n']\n    return page()\n";
        let rule = "python.django.security.audit.csrf-exempt.no-csrf-exempt";
        assert_eq!(shown(src, rule, &[1, 6]), [6]);
    }

    #[test]
    fn a_log_message_says_which_value_is_the_secret() {
        let rule = "python.lang.security.audit.logging.python-logger-credential-disclosure";
        let line = |call: &str| shown(&format!("def a(x):\n    {call}\n"), rule, &[2]).len();
        for other in [
            "log.info('token for %s refreshed', connector)",
            "log.info('Token refreshed. plan=%s', plan)",
            "log.info('token %s', token.pk)",
            "log.info('token %s', mask(token))",
            "log.info(f'reading secret from {secret_file}')",
            "log.info('token of %s', event.get('user_id'))",
            "log.info('tokens: %s', sorted(token_ids))",
            "log.error('Failed to fetch token: %s', response.text)",
            "log.info('token of %s', a.name if a else 'nobody')",
        ] {
            assert_eq!(line(other), 0, "{other}");
        }
        for secret in [
            "log.info('token %s', data)",
            "log.info('password of %s is %s', user, x)",
            "log.info('password: %s', x)",
            "log.info('sent to %s', user.password)",
            "log.info('token %s', unmask(token))",
            "log.info(f'secret for {user}: {x}')",
            "log.info('token request from %s', request.json)",
            "log.info('token: %s', response.text)",
            "log.info('login with token %s', id_token)",
            "log.info('token of %s', a.name if a else token)",
        ] {
            assert_eq!(line(secret), 1, "{secret}");
        }
    }

    #[test]
    fn words_in_a_docstring_do_not_make_a_digest_a_secret() {
        let rule = "python.lang.security.insecure-hash-algorithms.insecure-hash-algorithm-sha1";
        let src = "def a(text):\n    \"\"\"Signed off by the team.\n\n    No password here.\"\"\"\n    # a token\n    return hashlib.sha1(text)\n\ndef b(password):\n    \"\"\"Text.\"\"\"\n    return hashlib.sha1(password)\n\ndef c(session):\n    cache_key = hashlib.sha1(session.name).hexdigest()\n    return cache_key\n";
        assert_eq!(shown(src, rule, &[6, 10, 13]), [10]);
    }

    #[test]
    fn a_redirect_to_a_page_of_this_site_is_a_note() {
        let rule = "python.django.security.injection.open-redirect.open-redirect";
        let last = |body: &str| {
            let src = format!("def a(request):\n{body}");
            shown(&src, rule, &[src.lines().count() as u64]).len()
        };
        for own in [
            "    return redirect(request.build_absolute_uri(reverse('a')))\n",
            "    to = request.path\n    return redirect(to)\n",
            "    return redirect(f'/jobs/{request.id}')\n",
            "    to = request.GET['to']\n    to = to if is_safe_url(to) else '/'\n    return redirect(to)\n",
        ] {
            assert_eq!(last(own), 0, "{own}");
        }
        for open in [
            "    return redirect(request.build_absolute_uri(request.GET['to']))\n",
            "    to = request.path\n    to = request.GET['to']\n    return redirect(to)\n",
            "    return redirect(f'{request.GET[0]}/{request.id}')\n",
            "    to = request.GET['to']\n    to = to if to else '/'\n    return redirect(to)\n",
        ] {
            assert_eq!(last(open), 1, "{open}");
        }
    }

    #[test]
    fn a_shell_command_that_every_call_fixes_is_a_note() {
        let rule = "python.lang.security.audit.subprocess-shell-true.subprocess-shell-true";
        let src = "def run(cmd, cwd=None):\n    return subprocess.run(cmd, shell=True, cwd=cwd)\n\nrun('make all')\nrun(cmd='ls', cwd=here)\n";
        assert!(shown(src, rule, &[2]).is_empty());
        let open = format!("{src}run('ls ' + name)\n");
        assert_eq!(shown(&open, rule, &[2]), [2]);
        let unused = "def run(cmd):\n    return subprocess.run(cmd, shell=True)\n";
        assert_eq!(shown(unused, rule, &[2]), [2]);
    }

    #[test]
    fn cleaned_text_in_a_response_is_a_note() {
        let rule = "python.django.security.injection.reflected-data-httpresponse.reflected-data-httpresponse";
        let src = "def a(request):\n    t = request.GET['t']\n    t = sanitize_html(t)\n    return HttpResponse(t)\n\ndef b(request):\n    t = request.GET['t']\n    return HttpResponse(t)\n";
        assert_eq!(shown(src, rule, &[4, 8]), [8]);
    }

    #[test]
    fn cells_without_formulas_are_a_note() {
        let rule = "python.django.security.injection.csv-writer-injection.csv-writer-injection";
        let src = "def a(w, rows):\n    w.writerow(sanitize_csv_row(rows))\n\ndef b(w, row):\n    w.writerow([row.at.isoformat(), len(row.items)])\n\ndef c(w, row):\n    w.writerow([row.id, row.name])\n";
        assert_eq!(shown(src, rule, &[2, 5, 8]), [8]);
    }

    #[test]
    fn a_request_to_a_server_from_the_settings_is_a_note() {
        let rule = "python.flask.security.injection.ssrf-requests.ssrf-requests";
        let src = "requests.get(app.config['API'] + request.args['p'])\nrequests.get(f\"{settings.API}/{request.args['p']}\")\nrequests.get(request.args['p'] + app.config['API'])\n";
        assert_eq!(shown(src, rule, &[1, 2, 3]), [3]);
    }

    #[test]
    fn small_rules_look_at_their_own_call() {
        let tar = "trailofbits.python.tarfile-extractall-traversal.tarfile-extractall-traversal";
        let src = "t.extractall(to, filter='data')\nt.extractall(to)\n";
        assert_eq!(shown(src, tar, &[1, 2]), [2]);
        let none = "python.jwt.security.jwt-none-alg.jwt-python-none-alg";
        let writes = "jwt.encode(a, None, algorithm='none')\n";
        assert!(shown(writes, none, &[1]).is_empty());
        let both = format!("{writes}jwt.decode(t, algorithms=['none'])\n");
        assert_eq!(shown(&both, none, &[1, 2]), [1, 2]);
        let decode = "python.jwt.security.unverified-jwt-decode.unverified-jwt-decode";
        let src = "jwt.decode(answer['id_token'], options={'verify_signature': False})\njwt.decode(token, options={'verify_signature': False})\n";
        assert_eq!(shown(src, decode, &[1, 2]), [2]);
        let escape =
            "python.jinja2.security.audit.autoescape-disabled.incorrect-autoescape-disabled";
        let src = "Environment(autoescape=select_autoescape())\nEnvironment(autoescape=False)\n";
        assert_eq!(shown(src, escape, &[1, 2]), [2]);
    }

    #[test]
    fn the_id_of_a_record_may_go_into_the_session() {
        let src = "session['user_id'] = user.id\nsession['user_id'] = request.args['id']\nsession['user_id'] = form.user.data\n";
        let rule = "otto.verifier.python.trust-boundary-session";
        assert_eq!(
            shown_in("a.py", src, "otto-verifier", rule, &[1, 2, 3]),
            [2, 3]
        );
    }

    #[test]
    fn a_mode_that_lets_nobody_else_write_is_ordinary() {
        let src = "def a(script):\n    os.chmod(script, 0o755)\n\ndef b(script):\n    os.chmod(script, 0o777)\n\ndef c(token_file):\n    os.chmod(token_file, 0o644)\n";
        let rule = "python.lang.security.audit.insecure-file-permissions";
        assert_eq!(shown(src, rule, &[2, 5, 8]), [5, 8]);
    }

    #[test]
    fn templates_that_make_no_pages_need_no_escaping() {
        let rule = "python.jinja2.security.audit.missing-autoescape-disabled";
        let latex = "env = Environment(loader=folder)\nenv.get_template('letter.tex')\n";
        assert!(shown(latex, rule, &[1]).is_empty());
        let config = "env = Environment(loader=folder)\nenv.get_template('site.conf.j2')\n";
        assert!(shown(config, rule, &[1]).is_empty());
        let page = "env = Environment(loader=folder)\nenv.get_template('letter.html')\n";
        assert_eq!(shown(page, rule, &[1]), [1]);
    }

    #[test]
    fn scripts_without_a_file_extension_are_read_too() {
        let rule = "python.lang.security.audit.dangerous-os-exec-tainted-env-args";
        let at = |src: &str| shown_in("tools/run", src, "opengrep", rule, &[1]);
        assert!(at("os.execv(sys.argv[0], sys.argv)\n").is_empty());
        assert_eq!(at("os.system(os.environ['QUERY_STRING'])\n"), [1]);
    }

    #[test]
    fn samples_of_scanner_rules_are_not_the_app() {
        let rule = "python.jinja2.security.audit.missing-autoescape-disabled";
        let src = "Environment(loader=None)\n";
        let at = |path: &str| shown_in(path, src, "opengrep", rule, &[1]);
        assert!(at(".semgrep/rules/a.py").is_empty());
        assert_eq!(at("app/semgrep.py"), [1]);
    }

    #[test]
    fn a_program_started_by_its_user_reads_its_own_settings() {
        let rule = "python.lang.security.audit.dangerous-os-exec-tainted-env-args";
        assert!(shown("os.execv(sys.argv[0], sys.argv)\n", rule, &[1]).is_empty());
        let named = "HTTP_PORT = 80\nos.execv(sys.argv[0], sys.argv)\n";
        assert!(shown(named, rule, &[2]).is_empty());
        let cgi = "os.system(os.environ['QUERY_STRING'])\n";
        assert_eq!(shown(cgi, rule, &[1]), [1]);
    }

    #[test]
    fn verifier_weak_hash_checksum_and_e2e_harness_are_notes() {
        let digest = "def show(kind, v):\n    if kind == 'digest':\n        return hashlib.md5(v).hexdigest()\n\ndef hash_password(pw):\n    return hashlib.md5(pw.encode()).hexdigest()\n";
        assert_eq!(
            shown_in(
                "clients/base.py",
                digest,
                "otto-verifier",
                "otto.verifier.python.weak-hash",
                &[3, 6]
            ),
            [6]
        );
        // Cross-file FlowReported weak-hash on a plain content digest is still a checksum note.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("clients/base.py");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, digest).unwrap();
        let mut f = crate::Finding {
            fingerprint: "fp-weak-hash".into(),
            engine: "otto-verifier".into(),
            check: crate::Check::Sast,
            severity: crate::Severity::Medium,
            root: dir.path().to_string_lossy().into_owned(),
            path: "clients/base.py".into(),
            line: Some(3),
            end_line: Some(3),
            rule: "otto.verifier.python.weak-hash".into(),
            title: String::new(),
            description: String::new(),
            fix: String::new(),
            cwe_ids: vec!["CWE-328".into()],
            cve_ids: Vec::new(),
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            suppressions: Vec::new(),
            relevance: None,
            reachability: Some(crate::Reachability {
                state: crate::ReachState::FlowReported,
                steps: vec![
                    crate::ReachStep {
                        root_index: None,
                        symbol: Some("entry".into()),
                        path: Some("clients/run.py".into()),
                        line: Some(10),
                    },
                    crate::ReachStep {
                        root_index: None,
                        symbol: Some("sink".into()),
                        path: Some("clients/base.py".into()),
                        line: Some(3),
                    },
                ],
                truncated: false,
            }),
            mitigation_reason: None,
            original_severity: None,
            sarif_source: None,
        };
        let mut findings = vec![f.clone()];
        f.line = Some(6);
        f.end_line = Some(6);
        f.fingerprint = "fp-weak-hash-pw".into();
        findings.push(f);
        super::super::mark_sast(
            dir.path(),
            &mut findings,
            &serde_json::json!({"rules": []}),
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
        );
        assert_eq!(
            findings[0].relevance,
            Some(crate::FindingRelevance::LowConfidence)
        );
        assert_ne!(
            findings[1].relevance,
            Some(crate::FindingRelevance::LowConfidence)
        );

        // E2E harness files under `.../e2e/` are test harnesses (not served app code).
        let pwd_rule = "python.lang.security.audit.hardcoded-password-default-argument";
        let harness = "def connect(password='test'):\n    return password\n";
        assert!(shown_in(
            "pkg/server/e2e/mongo.py",
            harness,
            "opengrep",
            pwd_rule,
            &[1]
        )
        .is_empty());
        assert_eq!(
            shown_in(
                "pkg/server/e2e/views.py",
                harness,
                "opengrep",
                pwd_rule,
                &[1]
            ),
            [1]
        );
    }
}
