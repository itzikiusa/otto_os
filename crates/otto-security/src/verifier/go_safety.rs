//! Go facts that make a sink call harmless: names of uploaded files, redirects to the host the
//! request came to, and responses that Go itself labels as plain text. Also what identity tokens
//! say about a person, session cookies without the Secure flag, and passwords and keys that are
//! logged or fixed in the source.

use super::eval::{
    carries_input, AbstractValue, Env, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI,
    CWE_MASK_CRLF, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SSRF, CWE_MASK_TRUST, CWE_MASK_XSS,
};
use super::polyglot::{is_function_node, PolyEvaluator, PolyLang};
use super::polyglot_detectors::is_plain_ident;
use super::url_safety::ONE_SEGMENT;
use std::borrow::Cow;
use std::collections::HashMap;
use tree_sitter::Node;

mod checks;
mod questions;

/// Calls that write through their pointer arguments and don't keep them.
pub(super) fn only_writes_pointers(method: &str) -> bool {
    matches!(
        method,
        "Scan"
            | "ScanRow"
            | "StructScan"
            | "Sscanf"
            | "Sscan"
            | "Fscanf"
            | "Fscan"
            | "Decode"
            | "Unmarshal"
            | "UnmarshalStrict"
            | "ReadJSON"
            | "Bind"
            | "BindJSON"
            | "BindQuery"
            | "BindUri"
            | "ShouldBind"
            | "ShouldBindJSON"
            | "ShouldBindQuery"
            | "ShouldBindUri"
            | "BodyParser"
            | "QueryParser"
            | "ParamsParser"
            | "As"
    )
}

/// The argument is the name of an uploaded file or `filepath.Base(x)` and nothing else: one file in
/// the working directory. `..` alone names a folder, which these calls cannot open as a file.
pub(super) fn is_single_file_name(callee: &str, args: &[AbstractValue], raw: &[&str]) -> bool {
    let index = match callee {
        "os.Open" | "os.OpenFile" | "os.ReadFile" | "os.WriteFile" | "os.Create"
        | "os.Truncate" | "ioutil.ReadFile" | "ioutil.WriteFile" => 0,
        "http.ServeFile" => 2,
        _ => return false,
    };
    let (Some(AbstractValue::Sanitized(mask) | AbstractValue::SafeFor(mask)), Some(raw)) =
        (args.get(index), raw.get(index))
    else {
        return false;
    };
    mask & ONE_SEGMENT != 0
        && !raw.contains('+')
        && (raw.ends_with(".Filename")
            || raw.ends_with(".FileName()")
            || raw.starts_with("filepath.Base("))
}

/// `name` was read from an uploaded form's files, directly or through another variable.
pub(super) fn is_uploaded_file(body: &str, expr: &str, depth: u8) -> bool {
    let from_form = |text: &str| text.contains("FormFile(") || text.contains(".File[");
    if from_form(expr) {
        return true;
    }
    let name = expr.split(['[', '.', '(']).next().unwrap_or("").trim();
    if depth > 3 || !is_plain_ident(name) {
        return false;
    }
    let mut found = false;
    for line in body.lines() {
        let Some((left, right)) = line.split_once('=') else {
            continue;
        };
        let words = left
            .trim_end_matches(':')
            .split(|c: char| !(c.is_alphanumeric() || c == '_'));
        if !words.into_iter().any(|word| word == name) {
            continue;
        }
        let right = right.trim().trim_start_matches("range ");
        let right = right.trim_end_matches('{').trim();
        // Every value it gets must be an upload.
        if !from_form(right) && !(is_word_chain(right) && is_uploaded_file(body, right, depth + 1))
        {
            return false;
        }
        found = true;
    }
    found
}

fn is_word_chain(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '[' | ']'))
}

/// Set on an argument list that has `--` before its first input: programs that follow the
/// convention read no options after it.
const OPTIONS_ENDED: u32 = 1 << 28;

fn options_ended(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) if m & OPTIONS_ENDED != 0)
}

/// The value of `append(list, items...)`. It is never known to be safe: what the list held before
/// is not tracked.
pub(super) fn appended(list: &AbstractValue, items: &[AbstractValue]) -> AbstractValue {
    let mut ended = options_ended(list);
    let mut all = if ended && !list.is_any_tainted() {
        AbstractValue::Unknown
    } else {
        list.clone()
    };
    for item in items {
        ended |= !all.is_any_tainted()
            && (options_ended(item) || matches!(item, AbstractValue::ConstStr(s) if s == "--"));
        all = all.join(item).join(&AbstractValue::Unknown);
    }
    if ended {
        all.with_sanitized(OPTIONS_ENDED)
    } else {
        all
    }
}

/// `exec.Command("git", "log", "--", name)`: git takes what follows `--` as plain names.
pub(super) fn end_git_options(callee: &str, args: &mut [AbstractValue]) {
    let args = match callee {
        "exec.Command" => args,
        "exec.CommandContext" => args.get_mut(1..).unwrap_or_default(),
        _ => return,
    };
    let Some((AbstractValue::ConstStr(program), rest)) = args.split_first_mut() else {
        return;
    };
    if program.rsplit('/').next() != Some("git") {
        return;
    }
    let mut ended = false;
    for arg in rest {
        if ended || options_ended(arg) {
            *arg = arg.with_sanitized(CWE_MASK_CMDI);
        }
        ended |= matches!(arg, AbstractValue::ConstStr(s) if s == "--");
    }
}

/// Marks the name of an archive entry: input for paths only.
// Shares its bit with the cookie check, which is only a lookup key and never set on a value.
const ARCHIVE_ENTRY: u32 = super::eval::CWE_MASK_COOKIE;
pub(super) const ARCHIVE_NAME: u32 =
    ARCHIVE_ENTRY | super::eval::CWE_MASK_ALL_INJECTION & !super::eval::CWE_MASK_PATH;

/// An entry's name stays input for paths when it is joined with an unknown folder, and a claim
/// stays input for a page next to unknown text.
pub(super) fn stays_input(mask: u32) -> bool {
    let archive_name = mask & ARCHIVE_ENTRY != 0 && mask & super::eval::CWE_MASK_PATH == 0;
    archive_name || is_claim_mask(mask)
}

/// Marks what an identity token says about a person, who often chose the text. Only input for a
/// page: the service that signed the token does not let through paths or SQL.
const IDENTITY_CLAIM: u32 = (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) & !CWE_MASK_XSS;
/// Marks a token of the request that was parsed here: input for everything but redirects.
const PARSED_TOKEN: u32 = CWE_MASK_REDIRECT | CWE_MASK_TRUST;

fn is_claim_mask(mask: u32) -> bool {
    let checked = mask & (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF);
    checked == IDENTITY_CLAIM || checked == PARSED_TOKEN
}

/// One entry of the claims is a claim, not free input.
pub(super) fn is_identity_claim(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(mask)
        if mask & (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) == IDENTITY_CLAIM)
}

fn is_claim(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(mask) if is_claim_mask(*mask))
}

/// Functions of these packages hand on the text they get.
fn hands_on_claim(package: &str, method: &str) -> bool {
    matches!(
        package,
        "strings" | "bytes" | "base64" | "json" | "gjson" | "jsoniter"
    ) && ![
        "Contains",
        "Has",
        "Index",
        "LastIndex",
        "Count",
        "Equal",
        "Compare",
        "Encode",
    ]
    .iter()
    .any(|other| method.starts_with(other))
}

/// `parseJWT`, `decodePayload`: reads a token and does not check it.
fn is_token_reader(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    has(&["parse", "decode", "claim", "payload"]) && !has(&["valid", "verif", "check", "sanit"])
}

/// The root of the syntax tree.
fn file_of(node: Node<'_>) -> Node<'_> {
    let mut top = node;
    while let Some(parent) = top.parent() {
        top = parent;
    }
    top
}

/// `"text"` and nothing else.
fn is_text_literal(expr: &str) -> bool {
    let mut chars = expr.chars();
    match chars.next() {
        Some(quote @ ('"' | '\'' | '`')) => chars
            .as_str()
            .strip_suffix(quote)
            .is_some_and(|inner| !inner.contains(quote)),
        _ => false,
    }
}

/// `conf.Session.CookieSecure`: an option that says whether cookies are only sent over HTTPS.
pub(super) fn is_secure_option(expr: &str) -> bool {
    expr.contains('.') && expr.split('.').all(is_plain_ident) && names_secure_flag(expr)
}

pub(super) fn names_secure_flag(expr: &str) -> bool {
    let last = expr.rsplit('.').next().unwrap_or(expr);
    words_of(last).iter().any(|word| word == "secure")
}

/// The lower-case words of `sessionCookieName`, `SESSION_ID` or `"auth-token"`.
pub(super) fn words_of(text: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut after_small = false;
    for c in text.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && after_small) {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut().filter(|_| c.is_alphanumeric()) {
            word.extend(c.to_lowercase());
        }
        after_small = c.is_alphanumeric() && !c.is_uppercase();
    }
    words.retain(|word| !word.is_empty());
    words
}

/// The variables, fields and getters an expression reads: `Token` of `hex.EncodeToString(s.Token)`.
/// A general last name such as `session.ID` keeps the name before it.
fn names_read(expr: &str) -> Vec<&str> {
    let mut names = Vec::new();
    // Every second part is the inside of a text.
    for code in expr.split(['"', '\'', '`']).step_by(2) {
        let mut rest = code;
        while let Some(start) = rest.find(|c: char| c.is_alphabetic() || c == '_') {
            rest = &rest[start..];
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
                .unwrap_or(rest.len());
            let (path, after) = rest.split_at(end);
            rest = after;
            if after.starts_with('(') && !after.starts_with("()") {
                continue;
            }
            let last = path.rsplit('.').next().unwrap_or(path);
            let general = matches!(
                last.to_ascii_lowercase().as_str(),
                "id" | "key" | "value" | "string" | "raw" | "hex" | "encode" | "decode"
            );
            let two = path
                .rmatch_indices('.')
                .nth(1)
                .map_or(path, |(at, _)| &path[at + 1..]);
            names.push(if general { two } else { last });
        }
    }
    names
}

/// The word speaks of a form token or a setting, which is no login.
fn is_harmless_word(word: &str) -> bool {
    ["csrf", "xsrf", "forgery"].iter().any(|w| word.contains(w))
        || matches!(
            word,
            "theme"
                | "lang"
                | "language"
                | "locale"
                | "timezone"
                | "consent"
                | "banner"
                | "flash"
                | "state"
                | "nonce"
                | "redirect"
                | "hint"
                | "last"
                | "expiry"
                | "expires"
                | "expiration"
        )
}

fn is_session_word(word: &str) -> bool {
    word.contains("session")
        || word.contains("sessid")
        || word.contains("jwt")
        || word.ends_with("token")
        || word.ends_with("tokens")
        || matches!(
            word,
            "sess" | "sid" | "auth" | "authentication" | "authorization"
        )
}

/// A cookie that keeps someone logged in, judged by its name, the text of the constant that holds
/// the name, and the variable that fills it. A fixed value is no secret.
pub(super) fn is_session_cookie(names: [&str; 2], value: &str) -> bool {
    if value.is_empty() || is_text_literal(value) {
        return false;
    }
    let named = names.map(|name| words_of(name.rsplit('.').next().unwrap_or(name)));
    let read: Vec<String> = names_read(value).into_iter().flat_map(words_of).collect();
    let mut words = named.iter().flatten().chain(&read);
    if words.any(|word| is_harmless_word(word)) {
        return false;
    }
    // A variable called `login` often holds a user's name.
    let mut named = named.iter().flatten();
    named.any(|word| is_session_word(word) || word.starts_with("login"))
        || read.iter().any(|word| is_session_word(word))
}

/// The cookie is told to go away: `MaxAge: -1` or an end in the past.
fn ends_cookie(max_age: Option<&str>, expires: Option<&str>) -> bool {
    let past = |end: &str| {
        let lower = end.to_ascii_lowercase();
        [
            "time.unix(0",
            "time.unix(1,",
            "time.unixmilli(0",
            "time.date(1",
            "time.date(200",
            "add(-",
            "adddate(-",
            "expired",
            "past",
            "epoch",
        ]
        .iter()
        .any(|sign| lower.contains(sign))
            || lower.contains("adddate(") && lower.contains(", -")
    };
    max_age.is_some_and(|age| age.starts_with('-')) || expires.is_some_and(past)
}

/// Calls that change the name and keep its `..` steps.
pub(super) fn keeps_archive_name(callee: &str) -> bool {
    matches!(
        callee,
        "strings.TrimPrefix"
            | "strings.TrimSuffix"
            | "strings.TrimLeft"
            | "strings.TrimSpace"
            | "strings.ToLower"
            | "filepath.Abs"
            | "filepath.Clean"
            | "filepath.Dir"
            | "path.Clean"
            | "path.Dir"
            | "filepath.FromSlash"
            | "filepath.ToSlash"
            | "url.PathUnescape"
            | "url.QueryUnescape"
    )
}

/// `f.Name` in `for _, f := range zipReader.File`, `h.Name` after `h, _ := tarReader.Next()`.
/// `None` for any other field, `Some(true)` when the function checks the name.
pub(super) fn archive_entry(body: &str, field: &str) -> Option<bool> {
    let (name, _) = field.split_once('.')?;
    let bound = |suffix: &str| {
        body.lines().any(|line| {
            let code = line.split(" //").next().unwrap_or("");
            code.split_once('=').is_some_and(|(left, right)| {
                right.trim().trim_end_matches('{').trim().ends_with(suffix)
                    && left
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .any(|word| word == name)
            })
        })
    };
    let zip = body.contains("zip.OpenReader(")
        || body.contains("zip.NewReader(")
        || body.contains("*zip.Reader");
    let tar = body.contains("tar.NewReader(") || body.contains("*tar.Reader");
    let signature = body.split('{').next().unwrap_or("");
    let param = [format!("{name} *tar.Header"), format!("{name} *zip.File")]
        .iter()
        .any(|p| signature.contains(p.as_str()));
    let entry =
        is_plain_ident(name) && (param || (zip && bound(".File")) || (tar && bound(".Next()")));
    let names = vec![format!("{name}.Name"), format!("{name}.Linkname")];
    entry.then(|| is_entry_checked(body, names.clone(), names))
}

/// The target of a link is checked before the link is made, or later entries are not written
/// through links.
fn is_link_checked(body: &str, target: &str) -> bool {
    let follows = ["EvalSymlinks", "ecureJoin", "OpenRoot(", "os.Root"];
    let entry = target.split('.').next().unwrap_or("");
    // `validateEntry(dir, hdr)` may look at the target too.
    let known = vec![target.to_owned(), format!("{entry})"), format!("{entry},")];
    let link = format!("ymlink({target}");
    let before = body.split(&link).next().unwrap_or("");
    follows.iter().any(|word| body.contains(word)) || is_entry_checked(before, known, Vec::new())
}

/// An `if` passes the entry's name, or a value made from it, to a check, or another function that
/// can return an error turns it into the path to use. Without knowing what the check does, the name
/// counts as neither input nor safe. A prefix check of the `raw` name is none: `dir/../../x` passes.
fn is_entry_checked(body: &str, mut known: Vec<String>, mut raw: Vec<String>) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mentions = |text: &str, known: &[String]| {
        known.iter().any(|k| {
            text.match_indices(k.as_str()).any(|(at, _)| {
                !text[..at].ends_with(word) && !text[at + k.len()..].starts_with(word)
            })
        })
    };
    for line in body.lines().map(str::trim) {
        if let Some(condition) = line.strip_prefix("if ") {
            let checks = condition
                .match_indices('(')
                .filter(|(at, _)| mentions(&condition[*at..], &known))
                .any(|(at, _)| {
                    let callee = condition[..at]
                        .rsplit(|c: char| !(word(c) || c == '.'))
                        .next()
                        .unwrap_or("");
                    let package = callee.split('.').next().unwrap_or("");
                    let first = condition[at + 1..].split([',', ')']).next().unwrap_or("");
                    let raw_prefix = matches!(callee, "strings.HasPrefix" | "strings.HasSuffix")
                        && raw.iter().any(|r| r == first.trim());
                    // Joining and cleaning are steps of a check, not the check.
                    let only_step = matches!(package, "os" | "ioutil" | "io" | "len")
                        || matches!(package, "filepath" | "path") && callee != "filepath.IsLocal";
                    !callee.is_empty() && !raw_prefix && !only_step
                });
            if checks {
                return true;
            }
        }
        if let Some((left, right)) = line.split_once("= ") {
            // `rel, err := resolveRelToBase(dir, h.Name)`: the function may refuse the name.
            let callee = right.split('(').next().unwrap_or("").to_ascii_lowercase();
            let package = callee.split('.').next().unwrap_or("");
            let refuses = left.contains("err")
                && !matches!(
                    package,
                    "os" | "io" | "filepath" | "path" | "strings" | "url"
                )
                && [
                    "rel", "safe", "secure", "sanit", "valid", "check", "resolve", "within",
                ]
                .iter()
                .any(|word| callee.contains(word));
            if refuses && mentions(right, &known) {
                return true;
            }
            if mentions(right, &known) {
                let names = left.split(|c: char| !word(c));
                let names = names.filter(|n| !matches!(*n, "" | "_" | "err" | "if"));
                let names: Vec<String> = names.map(str::to_owned).collect();
                if raw.iter().any(|r| r == right.trim()) {
                    raw.extend(names.iter().cloned());
                }
                known.extend(names);
            }
        }
    }
    false
}

/// The function answers with a redirect status, so browsers follow its `Location` header.
fn sends_redirect(body: &str) -> bool {
    [
        "StatusMultipleChoices",
        "StatusMovedPermanently",
        "StatusFound",
        "StatusSeeOther",
        "StatusTemporaryRedirect",
        "StatusPermanentRedirect",
        "WriteHeader(30",
    ]
    .iter()
    .any(|status| body.contains(status))
}

/// `SkipClean(x)` turns off path cleaning unless `x` is `false`.
pub(super) fn mux_skips_cleaning(source: &str) -> bool {
    source
        .match_indices("SkipClean(")
        .any(|(at, call)| !source[at + call.len()..].trim_start().starts_with("false"))
        || source.contains("UseEncodedPath(")
}

/// The first character that shows in a string literal, or `None` when a value may come first.
fn first_visible(literal: &str) -> Option<char> {
    let literal = literal.trim();
    let (escapes, mut body) = match literal.chars().next()? {
        '"' => (true, &literal[1..]),
        '`' => (false, &literal[1..]),
        _ => return None,
    };
    loop {
        body = body.trim_start();
        let blank = ["\\n", "\\t", "\\r"]
            .iter()
            .find_map(|e| body.strip_prefix(e).filter(|_| escapes));
        match blank {
            Some(rest) => body = rest,
            None => return body.chars().next(),
        }
    }
}

/// What text is safe for once it matches a pattern such as `^\d{6}_full\.json$`: only letters,
/// digits, `_` and `-`, and dots that never stand first or next to each other. 0 for others.
pub(super) fn fixed_name_mask(pattern: &str) -> u32 {
    let Some(inner) = pattern
        .strip_prefix('^')
        .and_then(|rest| rest.strip_suffix('$'))
    else {
        return 0;
    };
    let mut chars = inner.chars().peekable();
    let (mut after_dot, mut has_dot) = (true, false);
    while let Some(c) = chars.next() {
        let is_dot = match c {
            '\\' => match chars.next() {
                Some('d' | 'w' | '-') => false,
                Some('.') => true,
                _ => return 0,
            },
            '[' => {
                let class: String = chars.by_ref().take_while(|c| *c != ']').collect();
                if !is_name_class(&class) {
                    return 0;
                }
                false
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') => false,
            _ => return 0,
        };
        let repeat: String = match chars.peek() {
            Some('+' | '*' | '?') => chars.next().into_iter().collect(),
            Some('{') => chars.by_ref().take_while(|c| *c != '}').collect(),
            _ => String::new(),
        };
        if is_dot && (after_dot || !repeat.is_empty()) {
            return 0;
        }
        // What may be missing keeps no two dots apart.
        let optional = ["*", "?", "{0", "{,"].iter().any(|r| repeat.starts_with(r));
        after_dot = is_dot || (after_dot && optional);
        has_dot |= is_dot;
    }
    let all = CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF;
    if has_dot {
        // It may still be the name of a host.
        all & !(CWE_MASK_REDIRECT | CWE_MASK_SSRF)
    } else {
        all
    }
}

/// The inside of `[a-z0-9_-]`: letters, digits, `_` and `-`.
fn is_name_class(class: &str) -> bool {
    let mut rest = class.to_owned();
    for range in ["a-z", "A-Z", "0-9", "a-f", "A-F", "\\w", "\\d", "\\-"] {
        rest = rest.replace(range, "");
    }
    !class.is_empty()
        && rest
            .trim_matches('-')
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `isManagedKeyPath`, `isRegisteredFolder`: says yes only to paths the program knows.
fn permits_path(name: &str) -> bool {
    let words = words_of(name);
    let has = |list: &[&str]| words.iter().any(|word| list.contains(&word.as_str()));
    words.first().is_some_and(|word| word == "is")
        && has(&["path", "file", "filename", "dir", "directory", "folder"])
        && has(&[
            "managed",
            "known",
            "registered",
            "configured",
            "permitted",
            "allowed",
            "trusted",
            "safe",
        ])
        && !has(&["not", "un", "non"])
}

/// `[]byte("…")`, `"…"` or `[]byte{0x1f, …}` with at least 8 bytes.
fn is_key_literal(expr: &str) -> bool {
    let expr = expr.trim();
    if let Some(bytes) = expr
        .strip_prefix("[]byte{")
        .and_then(|e| e.strip_suffix('}'))
    {
        let plain = |c: char| {
            c.is_ascii_hexdigit() || c.is_ascii_whitespace() || matches!(c, 'x' | 'X' | ',')
        };
        return bytes.matches(',').count() >= 7 && bytes.chars().all(plain);
    }
    let text = expr
        .strip_prefix("[]byte(")
        .and_then(|e| e.strip_suffix(')'))
        .unwrap_or(expr)
        .trim();
    is_text_literal(text) && text.len() >= 10
}

/// `password`, `*user.Passwd`, `string(adminPwd)`: a password itself, unlike `passwordHash`.
fn names_password(expr: &str) -> bool {
    let expr = expr
        .strip_prefix("string(")
        .and_then(|e| e.strip_suffix(')'))
        .unwrap_or(expr)
        .trim_start_matches(['*', '&']);
    if !expr.split('.').all(is_plain_ident) {
        return false;
    }
    let words = words_of(expr.rsplit('.').next().unwrap_or(expr));
    let Some((last, before)) = words.split_last() else {
        return false;
    };
    let other_thing = |word: &String| {
        matches!(
            word.as_str(),
            "hash"
                | "hashed"
                | "encrypted"
                | "encoded"
                | "masked"
                | "redacted"
                | "has"
                | "is"
                | "no"
                | "err"
                | "bad"
                | "invalid"
                | "wrong"
                | "missing"
                | "empty"
                | "require"
                | "requires"
                | "need"
                | "needs"
                | "use"
                | "with"
                | "to"
                | "allow"
                | "reset"
                | "change"
                | "forgot"
                | "clip"
                | "limit"
                | "max"
                | "min"
                | "env"
                | "key"
                | "flag"
                | "field"
                | "type"
                | "kind"
                | "method"
                | "mode"
                | "policy"
                | "title"
                | "label"
                | "message"
                | "prompt"
                | "provider"
        )
    };
    matches!(last.as_str(), "password" | "passwd" | "pwd" | "passphrase")
        && !before.iter().any(other_thing)
}

/// `log.Printf`, `s.logger.Infow`, `logrus.WithField`.
fn is_log_call(owner: &str, method: &str) -> bool {
    let logs = |word: &String| {
        matches!(
            word.as_str(),
            "log" | "logs" | "logger" | "logrus" | "slog" | "klog" | "glog" | "zap"
        )
    };
    let levels = [
        "Print",
        "Trace",
        "Debug",
        "Info",
        "Notice",
        "Warn",
        "Error",
        "Fatal",
        "Panic",
        "WithField",
    ];
    levels.iter().any(|level| method.starts_with(level)) && words_of(owner).iter().any(logs)
}

/// `pwd` of `zap.String("password", pwd)`, any other argument as it is.
fn logged_value(arg: &str) -> &str {
    let pair = arg.strip_suffix(')').and_then(|call| call.split_once('('));
    match pair {
        Some(("zap.String" | "zap.Any" | "slog.String" | "slog.Any", args)) => {
            args.split_once(',').map_or(arg, |(_, value)| value.trim())
        }
        _ => arg,
    }
}

/// `AdminPassword: "abc123"`: the password an installation starts with.
fn is_default_password(field: &str, value: &str) -> bool {
    let words = words_of(field);
    let Some((last, before)) = words.split_last() else {
        return false;
    };
    let account = before.iter().any(|word| {
        matches!(
            word.as_str(),
            "admin" | "administrator" | "default" | "root" | "superuser" | "db" | "database"
        )
    });
    account && matches!(last.as_str(), "password" | "passwd" | "pwd") && is_password_text(value)
}

/// A fixed text that is a password, not a hint.
fn is_password_text(value: &str) -> bool {
    if !is_text_literal(value) {
        return false;
    }
    let text = value[1..value.len() - 1].to_ascii_lowercase();
    // The name of a setting, a template or a hint for the reader.
    let other_text = ["pass", "pwd", "secret", "example", "required", "string"]
        .iter()
        .any(|word| text.contains(word));
    text.len() >= 3
        && text.contains(|c: char| c.is_alphanumeric())
        && !text.contains(char::is_whitespace)
        && !text.starts_with(['$', '{', '<', '%'])
        && (text == "password" || text == "secret" || !other_text)
}

/// `symlink = os.Symlink` in a `var` of the package: the name and the function.
pub(super) fn library_function(spec: Node<'_>, source: &str) -> Option<(String, String)> {
    let mut around = spec.parent()?;
    while around.kind().starts_with("var_") {
        around = around.parent()?;
    }
    let text = |field: &str| {
        let node = spec.child_by_field_name(field)?;
        node.utf8_text(source.as_bytes()).ok().map(str::trim)
    };
    let (name, function) = (text("name")?, text("value")?);
    let (package, method) = function.split_once('.')?;
    let is_function = around.kind() == "source_file"
        && is_plain_ident(name)
        && is_plain_ident(package)
        && is_plain_ident(method)
        && method.starts_with(char::is_uppercase);
    is_function.then(|| (name.to_owned(), function.to_owned()))
}

impl<'a> PolyEvaluator<'a> {
    /// `nhooyr.Dial` is `websocket.Dial` when the file imports that package as `nhooyr`.
    pub(super) fn go_real_callee<'t>(&self, callee: &'t str) -> Cow<'t, str> {
        match callee.split_once('.') {
            Some((root, rest)) => match self.file_ctx.go_aliases.get(root.trim()) {
                Some(package) => Cow::Owned(format!("{package}.{rest}")),
                None => Cow::Borrowed(callee),
            },
            None => match self.file_ctx.go_functions.get(callee) {
                Some(function) if !self.has_own_function(callee) => Cow::Owned(function.clone()),
                _ => Cow::Borrowed(callee),
            },
        }
    }

    /// A parameter or variable of this function hides the package's variable of that name.
    fn has_own_function(&self, name: &str) -> bool {
        let made = format!("{name} := ");
        let given = format!("{name} func(");
        self.fn_text.contains(&made) || self.fn_text.contains(&given)
    }

    /// `utils.SanitizeURI(x)` or `util::safe_path_join(a, x)` of another file: what it removes is not known, so its result is
    /// neither input nor safe.
    pub(super) fn is_foreign_sanitizer(&self, callee: &str, method: &str) -> bool {
        if self.file_ctx.defined_fns.contains(method) {
            return false;
        }
        match self.lang {
            super::polyglot::PolyLang::Go => {
                callee != method && method.to_ascii_lowercase().contains("sanitiz")
            }
            super::polyglot::PolyLang::Rust => {
                method.contains("sanitize") || method.starts_with("safe_")
            }
            _ => false,
        }
    }

    /// Sinks that need more than the call: a `Location` header redirects only with a 3xx status,
    /// and `SelectElement(x)` takes an XPath in xmlquery but a tag name in etree.
    /// A `client` built from a type of its own is no HTTP client.
    pub(super) fn is_go_sink_in_context(&self, cwe: &str, callee: &str, method: &str) -> bool {
        match (cwe, method) {
            ("CWE-918", "Get" | "Head" | "Post" | "PostForm") => {
                let built = callee
                    .strip_suffix(method)
                    .and_then(|r| r.strip_suffix('.'));
                let built = built.and_then(|name| {
                    let (_, value) = self.fn_text.split_once(&format!("\t{name} := "))?;
                    let (ty, _) = value.lines().next()?.split_once('{')?;
                    Some(ty.trim_start_matches('&'))
                });
                !built.is_some_and(is_plain_ident)
            }
            ("CWE-601", "Set" | "Add") => sends_redirect(self.fn_text),
            ("CWE-643", "SelectElement" | "SelectElements") => {
                self.source.contains("antchfx/xmlquery")
            }
            _ => true,
        }
    }

    /// A redirect check that only asks for a leading slash also accepts `//evil.com` and
    /// `/\evil.com`, which browsers read as another site. Reported when input that passed it
    /// reaches a redirect, or when the function is a validator of redirect targets.
    pub(super) fn check_go_redirect_guard(&mut self, node: Node<'a>, env: &Env) {
        let text = self.fn_text;
        let name = node
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        let name = name.to_ascii_lowercase();
        let validator = ["valid", "sanit", "safe", "check", "allow", "islocal"]
            .iter()
            .any(|verb| name.contains(verb));
        let params = node.child_by_field_name("parameters");
        let params = params.map_or("", |p| self.text(p));
        let second_slash = ["\"//\"", "[1] != '/'", "[1] == '/'"]
            .iter()
            .any(|check| text.contains(check));
        // A pattern may look for the backslash, and it is not read here.
        let next_slash = text.contains("\\\\") || text.contains(".MatchString(");
        if (second_slash && next_slash)
            || text.contains(".Host")
            || text.contains("path.Clean(")
            || self
                .analysis
                .detected_sinks
                .iter()
                .any(|s| s.cwe == "CWE-601")
        {
            return;
        }
        for (offset, line) in text.lines().enumerate() {
            let line = line.split(" //").next().unwrap_or("");
            let checked = line
                .split_once("strings.HasPrefix(")
                .and_then(|(_, rest)| rest.split_once(", \"/\")"))
                .map(|(value, _)| value)
                .or_else(|| {
                    let (left, _) = line
                        .split_once("[0] == '/'")
                        .or_else(|| line.split_once("[0] != '/'"))?;
                    left.rsplit(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
                        .next()
                });
            let Some(value) = checked.filter(|v| v.split('.').all(is_plain_ident)) else {
                continue;
            };
            let word = |text: &str| {
                text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
                    .any(|w| w == value)
            };
            let validates = validator
                && word(params)
                && (name.contains("redir") || value.to_ascii_lowercase().contains("redir"));
            let redirected = env.get_var(value).is_any_tainted()
                && text.lines().any(|l| {
                    l.split_once("Redirect(")
                        .is_some_and(|(_, args)| word(args))
                });
            if validates || redirected {
                self.analysis.detected_sinks.push(SinkObservation {
                    line: self.line_of(node) + offset as u64,
                    cwe: "CWE-601",
                    rule_id: "otto.verifier.go.bad-redirect-check",
                    message: "Redirect check accepts any value with a leading slash; `//host` and `/\\host` still leave the site.",
                });
                return;
            }
        }
    }

    /// `"https://" + host + r.URL.RequestURI()`: the path starts with a slash, so the host stays
    /// the one the server chose or the request came to.
    pub(super) fn is_same_host_redirect(&self, raw: &str, env: &Env) -> bool {
        let raw = raw.trim();
        // `fmt.Sprintf("https://%s%s", host, r.RequestURI)`
        let formatted = ["https", "http"].iter().find_map(|scheme| {
            raw.strip_prefix("fmt.Sprintf(")?
                .strip_prefix(&format!("\"{scheme}://%s%s\","))?
                .strip_suffix(')')?
                .split_once(',')
        });
        if let Some((host, path)) = formatted {
            let (host, path) = (host.trim(), path.trim());
            let request = path
                .strip_suffix(".RequestURI")
                .or_else(|| path.strip_suffix(".URL.RequestURI()"))
                .or_else(|| path.strip_suffix(".URL.Path"));
            return request.is_some_and(|request| {
                request.split('.').all(is_plain_ident)
                    && (host.strip_suffix(".Host") == Some(request)
                        || (is_plain_ident(host) && self.is_own_host(host, request)))
            });
        }
        let Some(rest) = ["\"https://\"", "\"http://\""]
            .iter()
            .find_map(|scheme| raw.strip_prefix(scheme))
        else {
            return false;
        };
        let parts: Vec<&str> = rest.split('+').map(str::trim).collect();
        let ["", host, path] = parts.as_slice() else {
            return false;
        };
        let Some((request, read)) = path.split_once(".URL.") else {
            return false;
        };
        let own_host = host.strip_suffix(".Host") == Some(request)
            || (host.split('.').all(is_plain_ident)
                && !self.is_member_source(host)
                && !env
                    .get_var(host.split('.').next().unwrap_or(""))
                    .is_any_tainted());
        is_plain_ident(request)
            && matches!(read, "RequestURI()" | "Path" | "EscapedPath()" | "String()")
            && own_host
    }

    /// Every assignment to `name` starts from the request's own `Host` or from `name` itself.
    fn is_own_host(&self, name: &str, request: &str) -> bool {
        let own = format!("{request}.Host");
        let mut from_host = false;
        for line in self.fn_text.lines() {
            let Some((left, right)) = line.split_once('=') else {
                continue;
            };
            let targets = left.trim_end().trim_end_matches([':', '+']);
            if !targets
                .rsplit([',', ' ', '\t', '{', ';'])
                .any(|t| t.trim() == name)
                || right.starts_with('=')
                || left.ends_with(['!', '<', '>'])
            {
                continue;
            }
            let right = right.trim();
            if right == own {
                from_host = true;
            } else if !(right.starts_with(&format!("{name}["))
                || right.starts_with(&format!("fmt.Sprintf(\"%s:%d\", {name}, ")))
            {
                return false;
            }
        }
        from_host
    }

    /// The first write of a handler decides the content type Go sends. Text that starts with a
    /// letter or digit is `text/plain`, whatever follows it.
    pub(super) fn starts_plain_text(&self, call: Node<'a>, callee: &str, raw: &[&str]) -> bool {
        let (writer, text) = match (callee, raw) {
            ("fmt.Fprintf" | "fmt.Fprint" | "fmt.Fprintln" | "io.WriteString", [w, text, ..]) => {
                (*w, *text)
            }
            (_, [text]) => match callee.strip_suffix(".Write") {
                Some(w) => (w, *text),
                None => return false,
            },
            _ => return false,
        };
        let text = text.trim().trim_start_matches("[]byte(");
        let text = text.trim_start_matches("fmt.Sprintf(");
        if !is_plain_ident(writer)
            || !first_visible(text).is_some_and(|c| c.is_ascii_alphanumeric())
        {
            return false;
        }
        let mut node = call;
        let handler = loop {
            let Some(parent) = node.parent() else {
                return false;
            };
            if parent.kind() == "for_statement" {
                return false;
            }
            if is_function_node(parent.kind()) {
                break parent;
            }
            node = parent;
        };
        let (Some(params), Some(body)) = (
            handler.child_by_field_name("parameters"),
            handler.child_by_field_name("body"),
        ) else {
            return false;
        };
        let params = self.text(params);
        if !params.contains(&format!("{writer} http.ResponseWriter"))
            || !params.contains("http.Request")
        {
            return false;
        }
        // Called by other code in this file, which may have started the page already.
        if let Some(name) = handler.child_by_field_name("name").map(|n| self.text(n)) {
            let call = format!("{name}(");
            let calls = self.source.match_indices(&call).filter(|(at, _)| {
                !self.source[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
            });
            if calls.count() > 1 {
                return false;
            }
        }
        if self.source.contains("text/html")
            && (self.source.contains(".ServeHTTP(") || self.source.contains("next("))
        {
            return false;
        }
        let before = &self.source[body.start_byte()..call.start_byte()];
        !before
            .replace(&format!("{writer}.WriteHeader("), "")
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| word == writer)
    }
}

impl<'a> PolyEvaluator<'a> {
    /// The value of a call that reads an identity token or what it says:
    /// `tok.Extra("id_token")`, `idToken.Claims(&claims)`, `jwt.Parse(token, …)` with a token of
    /// the request. `None` for any other call, also when it is not clear that the text comes out
    /// unchanged.
    pub(super) fn go_claim(
        &mut self,
        call: Node<'a>,
        callee: &str,
        method: &str,
        receiver: &AbstractValue,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        if self.lang != PolyLang::Go {
            return None;
        }
        let claim = AbstractValue::Sanitized(IDENTITY_CLAIM);
        let real = self.go_real_callee(callee);
        let owner = real.rsplit_once('.').map_or("", |(owner, _)| owner);
        let raw = self.raw_arg_texts(call.child_by_field_name("arguments"));
        // `q := db.Where(…)` makes `q` a builder too.
        let made = format!("{owner} := ");
        let builder = Some(owner)
            .filter(|name| is_plain_ident(name))
            .and_then(|_| self.fn_text.split_once(&made))
            .and_then(|(_, value)| value.split_once('('))
            .map(|(callee, _)| callee)
            .filter(|callee| {
                callee
                    .rsplit_once('.')
                    .is_some_and(|(o, m)| super::frameworks::go::is_query_clause(o, m))
            });
        let builds = |owner| super::frameworks::go::is_query_clause(owner, method);
        if builds(owner) || builder.is_some_and(|callee| builds(callee)) {
            return Some(AbstractValue::Unknown);
        }
        if method == "Encode" && raw.is_empty() && self.is_url_values(owner) {
            // `name=value&…` with every special character escaped.
            return Some(
                receiver.with_sanitized(
                    CWE_MASK_REDIRECT | CWE_MASK_SSRF | CWE_MASK_XSS | CWE_MASK_CRLF,
                ),
            );
        }
        if real == "path.Clean"
            && raw
                .first()
                .is_some_and(|p| p.ends_with(".URL.EscapedPath()"))
        {
            // It starts with exactly one slash, and a backslash in it is escaped.
            return args
                .first()
                .map(|path| path.with_sanitized(CWE_MASK_REDIRECT));
        }
        if !owner.is_empty()
            && !carries_input(receiver)
            && checks::finds_record(method)
            && !self.file_ctx.defined_fns.contains(method)
            && args.iter().any(carries_input)
        {
            // `files.GetByUUID(ctx, id)`: what comes back was stored earlier.
            self.analysis.incomplete = true;
            return Some(AbstractValue::Unknown);
        }
        if !carries_input(receiver) && args.iter().any(carries_input) {
            let is_defined = self.file_ctx.defined_fns.contains(method);
            // `files.Open(name)`: a file does not hold the name that found it. The name itself is
            // reported where the file is opened.
            let opens = matches!(method, "Open" | "OpenFile" | "ReadFile");
            // `to, ok := returnURL(next)`, which refuses other hosts.
            let checked = is_defined
                && checks::names_address(method)
                && checks::compares_host(self.go_function_text(method));
            if checked || (opens && !is_defined && !owner.is_empty()) {
                self.analysis.incomplete = true;
                return Some(AbstractValue::Unknown);
            }
        }
        let given = args.iter().any(is_claim);
        let parses_token = real.starts_with("jwt.")
            && method.starts_with("Parse")
            && !method.contains("Key")
            && args
                .first()
                .is_some_and(|token| carries_input(token) || is_claim(token));
        // The variable the claims are written to.
        let target = match method {
            "Claims" if is_claim(receiver) || self.source.contains("/go-oidc") => raw.last(),
            "Decode" if is_claim(receiver) => raw.last(),
            "Unmarshal" if given => raw.last(),
            "ParseWithClaims" | "ParseUnverified" if parses_token => raw.get(1),
            _ => None,
        };
        let target = target
            .map(|name| name.trim_start_matches('&'))
            .filter(|name| is_plain_ident(name));
        if let Some(name) = target {
            env.vars.insert(name.to_owned(), claim.clone());
        }
        let is_id_token = method == "Extra" && raw.first() == Some(&"\"id_token\"");
        if parses_token || is_id_token || target.is_some() {
            // Not reported for redirects, but not proven safe there either.
            self.analysis.incomplete = true;
            return Some(if parses_token {
                AbstractValue::Sanitized(PARSED_TOKEN)
            } else if is_id_token {
                claim
            } else {
                AbstractValue::Unknown
            });
        }
        let reads_json = method.starts_with("Get")
            && owner
                .rsplit('.')
                .next()
                .is_some_and(|name| name.to_ascii_lowercase().contains("json"));
        let keeps = if is_claim(receiver) {
            matches!(method, "String" | "ToString" | "Str")
                || method.starts_with("Get") && !method.ends_with("Time")
        } else if !given {
            false
        } else if callee == method {
            self.file_ctx.defined_fns.contains(method)
                && is_token_reader(method)
                && !self.drops_input(callee, method, call)
        } else {
            let package = owner.split('.').next().unwrap_or("");
            reads_json || method.starts_with("Verify") || hands_on_claim(package, method)
        };
        keeps.then_some(claim)
    }

    /// `owner` holds the parameters of an address (`url.Values`).
    fn is_url_values(&self, owner: &str) -> bool {
        let made = |value: &str| {
            let value = value.trim();
            value.starts_with("url.Values{")
                || value.starts_with("make(url.Values")
                || value.starts_with("url.ParseQuery(")
                || value.ends_with(".Query()")
        };
        if !is_plain_ident(owner) {
            return made(owner);
        }
        self.fn_text.contains(&format!("{owner} url.Values"))
            || self.fn_text.lines().any(|line| {
                line.split_once('=').is_some_and(|(left, right)| {
                    let names = left.trim_end_matches([':', ' ']);
                    names.split([',', ' ', '\t']).any(|name| name == owner) && made(right)
                })
            })
    }

    /// `if !isManagedPath(path) { return }`. A check in this file that compares the path with
    /// known ones proves it safe. A check nobody read is trusted by its name, and proves nothing.
    pub(super) fn check_go_path_guard(&mut self, callee: &str, value: &str, env: &mut Env) {
        if self.lang != PolyLang::Go || !is_plain_ident(value) {
            return;
        }
        let method = callee.rsplit('.').next().unwrap_or(callee);
        if self.file_ctx.defined_fns.contains(method) {
            if self.compares_with_known(method) {
                env.mark_checked(value, CWE_MASK_PATH);
            }
        } else if permits_path(method) {
            env.mark_checked(value, CWE_MASK_PATH);
            self.analysis.incomplete = true;
        }
    }

    /// `if !IsSameSite(to) { to = "/" }`: the value is an address of this site. A check in this
    /// file counts when it looks at the host or at `//`. A check nobody read is trusted by its
    /// name, and proves nothing.
    pub(super) fn check_go_site_guard(&mut self, callee: &str, args: &[Node<'a>], env: &mut Env) {
        let method = callee.rsplit('.').next().unwrap_or(callee);
        let own_site = checks::names_own_site(method);
        if self.lang != PolyLang::Go || !(own_site || checks::names_address_check(method)) {
            return;
        }
        if self.file_ctx.defined_fns.contains(method) {
            let body = self.go_function_text(method);
            let looks = body.contains(".Host") || body.contains("\"//\"");
            if !looks && (own_site || !checks::asks_another_check(body)) {
                return;
            }
        }
        for arg in args {
            let name = self.text(*arg);
            if is_plain_ident(name) && env.get_var(name).is_any_tainted() {
                if own_site {
                    env.mark_checked(name, CWE_MASK_REDIRECT);
                } else {
                    env.mark_validated_url(name);
                }
                self.analysis.incomplete = true;
            }
        }
    }

    /// The function `name` of this file, up to its last brace.
    fn go_function_text(&self, name: &str) -> &str {
        let call = format!(" {name}(");
        self.source
            .split("\nfunc")
            .find(|code| code.lines().next().is_some_and(|head| head.contains(&call)))
            .and_then(|code| code.split("\n}").next())
            .unwrap_or("")
    }

    /// `h.Name` of an archive entry, whatever `h` is called. Its checks decide what it is.
    pub(super) fn is_archive_field(&self, field: &str) -> bool {
        self.lang == PolyLang::Go
            && field.ends_with("ame")
            && archive_entry(self.fn_text, field).is_some()
    }

    /// `os.Symlink(h.Linkname, path)` where at most the entry's own name was checked: the next entry
    /// can then be written through the link.
    pub(super) fn makes_unchecked_link(&self, target: Node<'a>, field: &str) -> bool {
        let callee = target
            .parent()
            .filter(|list| list.kind() == "argument_list")
            .and_then(|list| list.parent())
            .and_then(|call| call.child_by_field_name("function"))
            .map_or("", |f| self.text(f));
        field.ends_with(".Linkname")
            && self.go_real_callee(callee) == "os.Symlink"
            && !is_link_checked(self.fn_text, field)
    }

    /// The only answer of the function is `path == settings.A || path == b`.
    fn compares_with_known(&self, function: &str) -> bool {
        let Some((_, code)) = self.source.split_once(&format!("\nfunc {function}(")) else {
            return false;
        };
        let Some((param, body)) = code.split_once(" string) bool {\n") else {
            return false;
        };
        let body = body.split("\n}").next().unwrap_or("");
        let Some((before, answer)) = body.split_once("return ") else {
            return false;
        };
        let known = |side: &str| side.trim() != param && side.trim().split('.').all(is_plain_ident);
        is_plain_ident(param)
            && !before.contains(&format!("{param} = "))
            && !before.contains(&format!("&{param}"))
            && answer.split("||").all(|part| {
                part.split_once("==").is_some_and(|(left, right)| {
                    (left.trim() == param && known(right)) || (right.trim() == param && known(left))
                })
            })
    }

    /// Passwords written to a log, passwords every installation starts with, and encryption keys
    /// that are fixed in the source.
    pub(super) fn check_go_secrets(&mut self, function: Node<'a>) {
        let is_sample = words_of(self.fn_name).iter().any(|word| {
            matches!(
                word.as_str(),
                "test" | "tests" | "testing" | "mock" | "fake" | "example" | "sample" | "demo"
            )
        });
        if !is_sample {
            self.check_go_server_code(function);
        }
        let signs = [
            "assw",
            "ASSW",
            "wd",
            "WD",
            "assphrase",
            "Cipher(",
            "chacha20poly1305.New",
        ];
        if !signs.iter().any(|sign| self.fn_text.contains(sign)) {
            return;
        }
        let mut stack: Vec<Node<'a>> = function.child_by_field_name("body").into_iter().collect();
        while let Some(node) = stack.pop() {
            // Evaluated on its own.
            if is_function_node(node.kind()) {
                continue;
            }
            match node.kind() {
                "call_expression" => {
                    self.check_logged_password(node);
                    if !is_sample {
                        self.check_constant_key(function, node);
                    }
                }
                "keyed_element" if !is_sample => self.check_default_password(node),
                _ => {}
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
    }

    fn report_secret(
        &mut self,
        line: u64,
        cwe: &'static str,
        rule_id: &'static str,
        message: &'static str,
    ) {
        let known = &mut self.analysis.detected_sinks;
        if !known.iter().any(|s| s.line == line && s.rule_id == rule_id) {
            known.push(SinkObservation {
                line,
                cwe,
                rule_id,
                message,
            });
        }
    }

    /// `log.Printf("password: %s", password)`.
    fn check_logged_password(&mut self, call: Node<'a>) {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        if !callee
            .rsplit_once('.')
            .is_some_and(|(owner, method)| is_log_call(owner, method))
        {
            return;
        }
        // `pwd` is also the working directory.
        let folder = self.fn_text.contains("Getwd(") || self.fn_text.contains("PWD");
        let args = self.raw_arg_texts(call.child_by_field_name("arguments"));
        let logged = args.into_iter().map(logged_value).any(|value| {
            names_password(value)
                && !self.file_ctx.constants.contains_key(value)
                && !(folder && value.to_ascii_lowercase().ends_with("pwd"))
        });
        if logged {
            self.report_secret(
                self.line_of(call),
                "CWE-532",
                "otto.verifier.go.password-in-log",
                "A password is written to the log in clear text.",
            );
        }
    }

    fn check_default_password(&mut self, entry: Node<'a>) {
        let (Some(field), Some(value)) = (entry.named_child(0), entry.named_child(1)) else {
            return;
        };
        let (field, value) = (self.text(field), self.text(value));
        if is_plain_ident(field) && is_default_password(field, value) {
            self.report_secret(
                self.line_of(entry),
                "CWE-798",
                "otto.verifier.go.default-password",
                "Every installation starts with the same password, which anyone can read in the source.",
            );
        }
    }

    /// `aes.NewCipher(key)` with a key from the source. When the key is a parameter, the calls
    /// in this file that pass a fixed one are reported.
    fn check_constant_key(&mut self, function: Node<'a>, call: Node<'a>) {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        if !matches!(
            &*self.go_real_callee(callee),
            "aes.NewCipher"
                | "des.NewCipher"
                | "des.NewTripleDESCipher"
                | "chacha20poly1305.New"
                | "chacha20poly1305.NewX"
        ) {
            return;
        }
        let args = self.raw_arg_texts(call.child_by_field_name("arguments"));
        let Some(&key) = args.first() else {
            return;
        };
        let lines = if self.is_constant_key(function, key) {
            vec![self.line_of(call)]
        } else {
            self.constant_key_calls(function, key)
        };
        for line in lines {
            self.report_secret(
                line,
                "CWE-321",
                "otto.verifier.go.constant-encryption-key",
                "The encryption key is fixed in the source, so anyone who has the code can decrypt the data.",
            );
        }
    }

    fn go_parameter_names(&self, function: Node<'a>) -> Vec<&'a str> {
        let mut names = Vec::new();
        let Some(list) = function.child_by_field_name("parameters") else {
            return names;
        };
        for group in list.named_children(&mut list.walk()) {
            for name in group.named_children(&mut group.walk()) {
                if name.kind() == "identifier" {
                    names.push(self.text(name));
                }
            }
        }
        names
    }

    /// The place of the parameter that `expr` reads.
    fn go_parameter(&self, function: Node<'a>, expr: &str) -> Option<usize> {
        let words: Vec<&str> = expr
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .collect();
        self.go_parameter_names(function)
            .iter()
            .position(|name| words.contains(name))
    }

    /// Everything assigned to `name` in `scope`, without the functions inside it.
    fn go_values(&self, scope: Node<'a>, name: &str) -> Vec<&'a str> {
        let mut found = Vec::new();
        let mut stack = vec![scope];
        while let Some(node) = stack.pop() {
            if node != scope && is_function_node(node.kind()) {
                continue;
            }
            let sides = match node.kind() {
                "short_var_declaration" | "assignment_statement" => ("left", "right"),
                "var_spec" | "const_spec" => ("name", "value"),
                _ => {
                    stack.extend(node.named_children(&mut node.walk()));
                    continue;
                }
            };
            let [left, right] = [sides.0, sides.1]
                .map(|side| node.child_by_field_name(side).map_or("", |n| self.text(n)));
            if left.split(',').any(|target| target.trim() == name) {
                found.push(right);
            }
        }
        found
    }

    /// `expr` is a text, or a variable or constant of this file that only ever holds one.
    fn is_constant_key(&self, function: Node<'a>, expr: &str) -> bool {
        if is_key_literal(expr) {
            return true;
        }
        let name = expr
            .strip_prefix("[]byte(")
            .and_then(|e| e.strip_suffix(')'))
            .unwrap_or(expr);
        let name = name.strip_suffix("[:]").unwrap_or(name).trim();
        // Filled by a call.
        let filled = ["copy(", "Read(", "Reader, ", "&"]
            .iter()
            .any(|by| self.source.contains(&format!("{by}{name}")));
        if !is_plain_ident(name) || filled {
            return false;
        }
        match self.go_values(function, name).as_slice() {
            [value] => return is_key_literal(value),
            [] if self.go_parameter(function, name).is_none() => {}
            _ => return false,
        }
        if let Some(text) = self.file_ctx.constants.get(name) {
            return text.len() >= 8;
        }
        let changes = self.source.matches(&format!("{name} = ")).count();
        let values = self.go_values(file_of(function), name);
        changes <= 1 && matches!(values.as_slice(), [value] if is_key_literal(value))
    }

    /// The lines of calls that pass a fixed key to `function`, which encrypts with it.
    fn constant_key_calls(&self, function: Node<'a>, key: &str) -> Vec<u64> {
        let mut lines = Vec::new();
        let (Some(name), Some(index)) = (
            function.child_by_field_name("name").map(|n| self.text(n)),
            self.go_parameter(function, key),
        ) else {
            return lines;
        };
        let file = file_of(function);
        let mut stack = vec![(file, file)];
        while let Some((node, around)) = stack.pop() {
            let around = if is_function_node(node.kind()) {
                node
            } else {
                around
            };
            let callee = node.child_by_field_name("function");
            if node.kind() == "call_expression" && callee.is_some_and(|f| self.text(f) == name) {
                let args = self.raw_arg_texts(node.child_by_field_name("arguments"));
                if args
                    .get(index)
                    .is_some_and(|key| self.is_constant_key(around, key))
                {
                    lines.push(self.line_of(node));
                }
            }
            stack.extend(
                node.named_children(&mut node.walk())
                    .map(|child| (child, around)),
            );
        }
        lines
    }

    /// `http.Cookie{…}` and gin's `c.SetCookie(…)` that send a session cookie without Secure.
    pub(super) fn check_go_cookies(&mut self, function: Node<'a>) {
        if !self.fn_text.contains("Cookie") && !self.fn_text.contains("Options{") {
            return;
        }
        let mut stack: Vec<Node<'a>> = function.child_by_field_name("body").into_iter().collect();
        while let Some(node) = stack.pop() {
            // Evaluated on its own.
            if is_function_node(node.kind()) {
                continue;
            }
            let flag = match node.kind() {
                "composite_literal" => self.session_cookie_flag(function, node),
                "call_expression" => {
                    self.ask_about_cookie_store(node);
                    self.gin_cookie_flag(node)
                }
                _ => None,
            };
            if let Some(value) = flag.filter(|value| !matches!(*value, "" | "false")) {
                self.ask_about_flag(function, node, value);
            } else if flag.is_some() {
                self.analysis.detected_sinks.push(SinkObservation {
                    line: self.line_of(node),
                    cwe: "CWE-614",
                    rule_id: "otto.verifier.go.cookie-without-secure",
                    message: "The session cookie is sent without the Secure flag, so it can travel over plain HTTP.",
                });
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
    }

    fn is_session_name(&self, name: &str, value: &str) -> bool {
        let constants = &self.file_ctx.constants;
        let text = constants.get(name).map_or("", String::as_str);
        !constants.contains_key(value) && is_session_cookie([name, text], value)
    }

    /// The Secure flag of a session cookie: gin's
    /// `c.SetCookie(name, value, maxAge, path, domain, secure, httpOnly)`.
    fn gin_cookie_flag(&self, call: Node<'a>) -> Option<&'a str> {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        if !callee.ends_with(".SetCookie") {
            return None;
        }
        let mut args = self.raw_arg_texts(call.child_by_field_name("arguments"));
        args.retain(|arg| !arg.starts_with("//") && !arg.starts_with("/*"));
        let [name, value, max_age, _, _, secure, _] = args.as_slice() else {
            return None;
        };
        let is_session = !ends_cookie(Some(*max_age), None) && self.is_session_name(name, value);
        is_session.then_some(*secure)
    }

    /// The value of the Secure field of a session cookie for the browser, empty when it is neither
    /// given nor set later. `None` for other cookies and when the field changes later.
    fn session_cookie_flag(&self, function: Node<'a>, literal: Node<'a>) -> Option<&'a str> {
        let ty = literal
            .child_by_field_name("type")
            .map_or("", |t| self.text(t));
        let ty = self.go_real_callee(ty);
        // The cookie of a session library, which holds a login by its nature.
        let is_library = matches!(
            &*ty,
            "sessions.Options" | "session.Options" | "session.CookieOptions"
        );
        if ty != "http.Cookie" && !is_library {
            return None;
        }
        let body = literal.child_by_field_name("body")?;
        let mut fields: HashMap<&str, &str> = HashMap::new();
        for entry in body.named_children(&mut body.walk()) {
            if entry.kind() != "keyed_element" {
                continue;
            }
            if let (Some(key), Some(value)) = (entry.named_child(0), entry.named_child(1)) {
                fields.insert(self.text(key).trim(), self.text(value).trim());
            }
        }
        let given = fields.get("Secure").copied();
        if is_library {
            // What the library does without the field is not known here.
            return given.filter(|value| {
                *value != "false" && !ends_cookie(fields.get("MaxAge").copied(), None)
            });
        }
        // `&http.Cookie{…}`
        let cookie = literal
            .parent()
            .filter(|p| p.kind() == "unary_expression")
            .unwrap_or(literal);
        let variable = self.cookie_variable(cookie);
        let field = |name: &str| {
            let later = variable.and_then(|v| self.field_set_later(v, name));
            later.or_else(|| fields.get(name).copied())
        };
        let changes = variable.is_some_and(|v| self.fn_text.contains(&format!("{v}.Secure")));
        if changes
            || given == Some("false")
            || ends_cookie(field("MaxAge"), field("Expires"))
            || !self.is_session_name(field("Name").unwrap_or(""), field("Value").unwrap_or(""))
        {
            return None;
        }
        let flag = given.unwrap_or("");
        if let Some(variable) = variable {
            return self.is_cookie_sent(function, variable).then_some(flag);
        }
        let parent = cookie.parent()?;
        let is_sent = match (parent.kind(), parent.parent()) {
            ("argument_list", Some(call)) => self.answers_with_cookie(call),
            ("expression_list", Some(statement)) => {
                statement.kind() == "return_statement" && self.returns_browser_cookies()
            }
            _ => false,
        };
        is_sent.then_some(flag)
    }

    /// `c` in `c := &http.Cookie{…}`, `c = …` or `var c = …`.
    fn cookie_variable(&self, cookie: Node<'a>) -> Option<&'a str> {
        let list = cookie.parent().filter(|p| p.kind() == "expression_list")?;
        let statement = list.parent()?;
        let name = match statement.kind() {
            "short_var_declaration" | "assignment_statement" => {
                statement.child_by_field_name("left")?.named_child(0)?
            }
            "var_spec" => statement.child_by_field_name("name")?,
            _ => return None,
        };
        (list.named_child_count() == 1).then(|| self.text(name))
    }

    /// The text assigned by `variable.field = …`.
    fn field_set_later(&self, variable: &str, field: &str) -> Option<&'a str> {
        let text: &'a str = self.fn_text;
        let target = format!("{variable}.{field}");
        for (at, _) in text.match_indices(target.as_str()) {
            let longer_name =
                text[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'));
            let after = text[at + target.len()..].trim_start();
            let value = after
                .strip_prefix('=')
                .filter(|v| !longer_name && !v.starts_with('='));
            if let Some(value) = value {
                return Some(value.lines().next().unwrap_or("").trim());
            }
        }
        None
    }

    /// The function sends the cookie to the browser or returns it. False when another function gets
    /// it too, which may set the flag.
    fn is_cookie_sent(&self, function: Node<'a>, variable: &str) -> bool {
        let named_result = function
            .child_by_field_name("result")
            .is_some_and(|r| self.text(r).contains(&format!("{variable} *http.Cookie")));
        let as_header = self.fn_text.contains("Set-Cookie")
            && self.fn_text.contains(&format!("{variable}.String()"));
        let mut sent = as_header || named_result && self.returns_browser_cookies();
        let holds = |list: Node<'a>| {
            list.named_children(&mut list.walk())
                .any(|n| self.text(n).trim_start_matches('&') == variable)
        };
        let mut stack = vec![function];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "call_expression" if node.child_by_field_name("arguments").is_some_and(holds) => {
                    if !self.answers_with_cookie(node) {
                        return false;
                    }
                    sent = true;
                }
                "return_statement" if node.named_child(0).is_some_and(holds) => {
                    sent |= self.returns_browser_cookies();
                }
                _ => {}
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
        sent
    }

    /// `http.SetCookie(w, …)` or Echo's `c.SetCookie(…)`. HTTP clients have a method of that name.
    fn answers_with_cookie(&self, call: Node<'a>) -> bool {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        self.go_real_callee(callee) == "http.SetCookie"
            || callee
                .strip_suffix(".SetCookie")
                .and_then(|receiver| self.var_types.get(receiver))
                .is_some_and(|ty| ty.ends_with("echo.Context"))
    }

    /// Cookies returned in this file go to a browser as they are: no client adds them to a request
    /// and no caller sets the flag.
    fn returns_browser_cookies(&self) -> bool {
        let has = |text: &str| self.source.contains(text);
        !has(".AddCookie(")
            && !has(".Secure =")
            && (has("http.ResponseWriter") || has(".SetCookie(") || !has("http.NewRequest"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_names_hold_no_path() {
        for safe in [r"^\d{6}_full\.json$", r"^[a-z0-9-]+\.txt$", r"^v\d+\.\d+$"] {
            assert!(fixed_name_mask(safe) & CWE_MASK_PATH != 0, "{safe}");
            assert!(fixed_name_mask(safe) & CWE_MASK_SSRF == 0, "{safe}");
        }
        assert!(fixed_name_mask(r"^id-\d+$") & CWE_MASK_SSRF != 0);
        for open in [
            r"\d+\.json$",
            r"^\d+\.json",
            r"^\w*\.\.$",
            r"^a\.\d*\.$",
            r"^.+\.json$",
            r"^[a-z/]+\.json$",
            r"^(\w+)\.json$",
            r"^a|b$",
        ] {
            assert_eq!(fixed_name_mask(open), 0, "{open}");
        }
    }
}
