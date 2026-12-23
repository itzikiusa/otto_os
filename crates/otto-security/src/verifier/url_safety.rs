//! URL and allowlist checks shared by the Java, Python and polyglot evaluators: which text pins a
//! URL to one host, which conditions prove a value was checked, and format-string evaluation.

use super::eval::{
    eval_binary, AbstractValue, Env, CWE_MASK_ALL_INJECTION, CWE_MASK_REDIRECT, CWE_MASK_SSRF,
};
use super::polyglot_detectors::is_plain_ident;
use std::collections::HashMap;
use tree_sitter::Node;

/// Set on a value that already starts with a scheme and host (or an absolute path), so text
/// appended to it cannot change where it points.
pub(super) const FIXED_ORIGIN: u32 = 1 << 13;
/// Set on text checked to hold no `../`, which stays below any folder put in front of it.
pub(super) const NO_PARENT_STEP: u32 = 1 << 14;
/// Set on text escaped for an LDAP name, which protects names but not search filters.
pub(crate) const LDAP_NAME: u32 = 1 << 15;
/// Set on text without path separators. It can still be `..`, so it is only safe as the last part
/// of a path, where `..` names a folder and not a file.
pub(crate) const ONE_SEGMENT: u32 = 1 << 16;
/// Set on text that starts with `/`, `?` or `#`, which ends the host written in front of it.
pub(super) const AFTER_HOST: u32 = 1 << 20;
/// Set on text whose fixed part already reached the query, so the path is complete.
const INSIDE_QUERY: u32 = 1 << 21;
/// Set on text that ends in `:` or `:/`, where a following `/` does not end the host.
const OPEN_HOST: u32 = 1 << 22;
pub(super) const URL_CHECKED: u32 = CWE_MASK_SSRF | CWE_MASK_REDIRECT;
pub(super) const FULLY_CHECKED: u32 = CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF;

/// `https://host/…`, `https://host?…` or `/path…` (not `/` alone or `//…`, which leave the host
/// open). Any other scheme fixes the host as well, and `../page` and `mailto:` never name one.
pub(super) fn literal_fixes_origin(text: &str) -> bool {
    let is_scheme = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    };
    if let Some((_, rest)) = text
        .split_once("://")
        .filter(|(scheme, _)| is_scheme(scheme))
    {
        return rest.find(['/', '?', '#']).is_some_and(|end| {
            let host = &rest[..end];
            !host.is_empty() && !host.contains(['@', '{', '}', '$', '%', '\\', ' '])
        });
    }
    let hostless = ["./", "../", "mailto:", "tel:", "sms:"];
    let b = text.as_bytes();
    (b.len() > 1 && b[0] == b'/' && !matches!(b[1], b'/' | b'\\'))
        || hostless.iter().any(|start| text.starts_with(start))
        || is_relative_with_query(text)
}

/// `?next=`, `list.aspx?id=`: a page of the same site, whatever follows.
fn is_relative_with_query(text: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-~/%=&".contains(c);
    text.split_once(['?', '#']).is_some_and(|(page, query)| {
        !page.starts_with('/') && page.chars().all(plain) && query.chars().all(plain)
    })
}

/// Text following an untainted host that ends the host part: `host + "/api/"`, `base + "?q="`.
pub(super) fn literal_ends_host(text: &str) -> bool {
    let rest = text.rsplit("//").next().unwrap_or(text);
    let after_host = if text.contains("//") {
        rest.find(['/', '?', '#']).is_some_and(|at| at > 0)
    } else {
        // `scheme + ":/"` still leaves the host open.
        rest.find(['/', '?', '#'])
            .is_some_and(|at| !rest[..at].ends_with(':'))
    };
    after_host && !rest.contains('@')
}

/// Adds the URL guarantees of `left + right` to `joined`, the plain join of the two.
pub(super) fn concat_origin(
    left: &AbstractValue,
    right: &AbstractValue,
    joined: AbstractValue,
) -> AbstractValue {
    // `"." + "./x"` would put the parent step back together.
    let below_folder = match left {
        AbstractValue::ConstStr(s) => !s.is_empty() && !s.ends_with('.'),
        other => !other.is_any_tainted(),
    };
    let joined = match right {
        AbstractValue::Sanitized(m) if m & NO_PARENT_STEP != 0 && below_folder => {
            joined.with_sanitized(super::eval::CWE_MASK_PATH)
        }
        _ => joined,
    };
    let marks = |v: &AbstractValue| match v {
        AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) => *m,
        _ => 0,
    };
    let left_text = left.as_const_str();
    let starts = left_text
        .as_deref()
        .map_or(marks(left) & AFTER_HOST != 0, |s| {
            s.starts_with(['/', '?', '#'])
        });
    let in_query = left_text
        .as_deref()
        .map_or(marks(left) & INSIDE_QUERY != 0, |s| {
            literal_fixes_origin(s) && s.contains(['?', '#'])
        });
    let mut joined = joined;
    for (on, mark) in [(starts, AFTER_HOST), (in_query, INSIDE_QUERY)] {
        if on {
            joined = joined.with_sanitized(mark);
        }
    }
    // `host + ("/" + x)`
    if marks(right) & AFTER_HOST != 0 {
        let has_host = match &left_text {
            Some(s) => constant_host(s).is_some_and(|h| s.ends_with(&h)),
            None => !left.is_any_tainted() && marks(left) & OPEN_HOST == 0,
        };
        if has_host {
            return joined.with_sanitized(URL_CHECKED | FIXED_ORIGIN);
        }
    }
    if let (AbstractValue::Unknown, Some(s)) = (left, right.as_const_str()) {
        if s.ends_with(':') || s.ends_with(":/") {
            joined = joined.with_sanitized(OPEN_HOST);
        }
    }
    match (left, right) {
        (AbstractValue::ConstStr(s), _) if literal_fixes_origin(s) => {
            joined.with_sanitized(URL_CHECKED | FIXED_ORIGIN)
        }
        (AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m), _) if m & FIXED_ORIGIN != 0 => {
            // An address known to be fine for redirects only stays that.
            let checked = match m & URL_CHECKED {
                0 => URL_CHECKED,
                checked => checked,
            };
            joined.with_sanitized(checked | FIXED_ORIGIN)
        }
        (AbstractValue::Unknown | AbstractValue::SafeFor(_), AbstractValue::ConstStr(s))
            if literal_ends_host(s) =>
        {
            joined.with_sanitized(FIXED_ORIGIN)
        }
        // `checked + "?a=" + x`: what follows can't change the host that was checked.
        (AbstractValue::Sanitized(m), AbstractValue::ConstStr(s))
            if m & CWE_MASK_REDIRECT != 0
                && s.starts_with(['?', '#'])
                && !super::eval::is_guess(left) =>
        {
            joined.with_sanitized(FIXED_ORIGIN)
        }
        _ => joined,
    }
}

/// `location.pathname`: the browser is already on this site, and the text starts with `/`.
pub(super) fn path_of_this_page() -> AbstractValue {
    AbstractValue::Sanitized(URL_CHECKED | FIXED_ORIGIN)
}

/// `value` after cutting text out of it, which can drop the scheme and host it started with.
pub(super) fn without_origin(value: AbstractValue) -> AbstractValue {
    const START: u32 = URL_CHECKED | FIXED_ORIGIN | AFTER_HOST | INSIDE_QUERY;
    match value {
        AbstractValue::Sanitized(m) if m & !START == 0 => AbstractValue::Tainted,
        AbstractValue::Sanitized(m) => AbstractValue::Sanitized(m & !START),
        AbstractValue::SafeFor(m) => AbstractValue::SafeFor(m & !START),
        other => other,
    }
}

/// Text appended to `value` lands in the query of a fixed path: `"/login?" + x`.
pub(super) fn is_inside_query(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) if m & INSIDE_QUERY != 0)
}

/// A folder that input can't move: no `..` in it, also not as its last part.
fn is_kept_folder(part: &AbstractValue) -> bool {
    match part {
        AbstractValue::Tainted => false,
        AbstractValue::Sanitized(m) => {
            m & super::eval::CWE_MASK_PATH != 0 && (m & ONE_SEGMENT == 0 || m & NO_PARENT_STEP != 0)
        }
        _ => true,
    }
}

/// `join("/srv/up", basename(name))`: a file directly inside the folder.
pub(super) fn joined_path(parts: &[AbstractValue]) -> Option<AbstractValue> {
    let (last, folder) = parts.split_last()?;
    let (AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m)) = last else {
        return None;
    };
    if m & ONE_SEGMENT == 0 || folder.is_empty() || !folder.iter().all(is_kept_folder) {
        return None;
    }
    // Input in the folder is still input for everything but the path.
    let parts = folder.iter().filter(|p| p.is_any_tainted());
    let all = parts.fold(last.clone(), |all, part| all.join(part));
    // Still marked as one segment: see `whole_folder_args`.
    Some(all.with_sanitized(super::eval::CWE_MASK_PATH | ONE_SEGMENT))
}

/// Deleting or listing `folder/..` works on the parent folder, unlike opening it as a file.
pub(super) fn whole_folder_args(method: &str, args: &mut [AbstractValue]) {
    let whole_folder = matches!(
        method,
        "rmtree"
            | "copytree"
            | "listdir"
            | "scandir"
            | "walk"
            | "Walk"
            | "WalkDir"
            | "RemoveAll"
            | "ReadDir"
            | "rm"
            | "rmSync"
            | "rmdir"
            | "rmdirSync"
            | "rimraf"
            | "readdir"
            | "readdirSync"
            | "deleteDirectory"
            | "cleanDirectory"
            | "forceDelete"
            | "extractall"
            | "unpack_archive"
            | "Delete"
            | "GetFiles"
            | "chdir"
    );
    if !whole_folder {
        return;
    }
    for arg in args {
        if let AbstractValue::Sanitized(m) = arg {
            if *m & ONE_SEGMENT != 0 && *m & NO_PARENT_STEP == 0 {
                *m &= !super::eval::CWE_MASK_PATH;
            }
        }
    }
}

/// JS `x.replace(/[\/\\]/g, "")` and `x.replace(/\.\./g, "")`.
pub(super) fn js_replaced(value: &AbstractValue, args: &[&str]) -> Option<AbstractValue> {
    let (true, [pattern, with]) = (value.is_any_tainted(), args) else {
        return None;
    };
    let body = pattern.trim().strip_prefix('/')?;
    let (body, flags) = body.rsplit_once('/')?;
    let with = with.trim().trim_matches(['"', '\'', '`']);
    let plain = with
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if !flags.contains('g') || !plain {
        return None;
    }
    let before = match value {
        AbstractValue::Sanitized(m) => *m,
        _ => 0,
    };
    let class = body
        .strip_prefix('[')
        .and_then(|b| b.trim_end_matches('+').strip_suffix(']'));
    if let Some(class) = class.filter(|c| !c.starts_with('^')) {
        // `\\` is a backslash, `\/` and `/` are a slash.
        let backslash = class.contains(r"\\");
        let slash = class.replace(r"\\", "").contains('/');
        return (slash && backslash).then(|| AbstractValue::Tainted.with_sanitized(ONE_SEGMENT));
    }
    if body == r"\.\." && with.is_empty() {
        let both = before & ONE_SEGMENT != 0;
        let path = if both { super::eval::CWE_MASK_PATH } else { 0 };
        return Some(
            AbstractValue::Tainted.with_sanitized(before & ONE_SEGMENT | NO_PARENT_STEP | path),
        );
    }
    None
}

/// `name, … := x.call(…)` appears in `body`.
pub(super) fn bound_from_call(body: &str, name: &str, call: &str) -> bool {
    body.lines().any(|line| {
        line.split_once('=').is_some_and(|(left, right)| {
            right.contains(call)
                && left
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .any(|word| word == name)
        })
    })
}

/// The host in `https://host:1/path`.
pub(super) fn constant_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    (!host.is_empty() && host.chars().all(plain)).then(|| host.to_ascii_lowercase())
}

/// What is known about the text of a URL. Together they prove that a redirect to it stays on this
/// site, or goes to one of the hosts it was compared with.
pub(super) mod url_facts {
    /// Browsers read `\` as `/`, URL parsers don't.
    pub const NO_BACKSLASH: u8 = 1;
    /// Browsers skip leading spaces, URL parsers may not.
    pub const TRIMMED: u8 = 2;
    /// No tabs or line breaks, which browsers drop from the middle of a URL.
    pub const PRINTABLE: u8 = 4;
    /// `///host` has no host for URL parsers, but browsers go there.
    pub const NO_EXTRA_SLASH: u8 = 8;
    pub const NO_SCHEME: u8 = 16;
    pub const HOST_CHECKED: u8 = 32;
    pub const ALL: u8 = 63;
    /// A file path that isn't absolute.
    pub const RELATIVE: u8 = 64;
    /// A file path that doesn't start with `..`.
    pub const NO_PARENT_START: u8 = 128;
}

/// The value of `new URL(text)`: only the URL guarantees of `text` survive parsing.
pub(super) fn parsed_url(text: &AbstractValue) -> AbstractValue {
    match text {
        AbstractValue::Sanitized(m) if m & (URL_CHECKED | FIXED_ORIGIN) != 0 => {
            AbstractValue::Sanitized(m & (URL_CHECKED | FIXED_ORIGIN))
        }
        _ => AbstractValue::Tainted,
    }
}

/// Evaluates `%s` / `{}` format strings piece by piece, so a fixed URL prefix is kept.
pub(super) fn eval_format(fmt: &AbstractValue, args: &[AbstractValue]) -> AbstractValue {
    let all = args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
    let AbstractValue::ConstStr(text) = fmt else {
        return fmt.join(&all);
    };
    let mut out = AbstractValue::ConstStr(String::new());
    // `%s` of known text gives exactly that text; widths and other conversions don't.
    let mut exact = true;
    let mut rest = text.as_str();
    let mut next = 0usize;
    while let Some(at) = rest.find(['%', '{']) {
        let (literal, tail) = rest.split_at(at);
        let (index, len) = if tail.starts_with('{') {
            let Some(end) = tail.find('}') else { break };
            (tail[1..end].parse::<usize>().ok(), end + 1)
        } else {
            let end = tail[1..]
                .find(|c: char| c.is_ascii_alphabetic() || c == '%')
                .map_or(tail.len(), |e| e + 2);
            (None, end)
        };
        out = eval_binary("+", &out, &AbstractValue::ConstStr(literal.to_owned()));
        if &tail[..len] != "%%" {
            let value = args.get(index.unwrap_or(next)).unwrap_or(&all);
            exact &= &tail[..len] == "%s" && matches!(value, AbstractValue::ConstStr(_));
            next += 1;
            // `%d` only prints numbers.
            let number = len > 1 && tail[..len].starts_with('%') && tail[..len].ends_with('d');
            let value = if number { &AbstractValue::Clean } else { value };
            // `Sprintf("%s/%s", folder, filepath.Base(name))`
            let is_file = literal.ends_with('/') && len == tail.len() && is_kept_folder(&out);
            out = eval_binary("+", &out, value);
            if let AbstractValue::Sanitized(m) = value {
                if is_file && m & ONE_SEGMENT != 0 {
                    out = out.with_sanitized(super::eval::CWE_MASK_PATH | ONE_SEGMENT);
                }
            }
        }
        rest = &tail[len..];
    }
    if next == 0 {
        return all;
    }
    match eval_binary("+", &out, &AbstractValue::ConstStr(rest.to_owned())) {
        AbstractValue::ConstStr(_) if !exact => AbstractValue::Clean,
        value => value,
    }
}

const HOST_READS: &[&str] = &[
    ".getHost()",
    ".getAuthority()",
    ".Hostname()",
    ".Host",
    ".hostname",
    ".host",
    ".origin",
    ".netloc",
];
const URL_READS: &[&str] = &[
    ".toString()",
    ".String()",
    ".ToString()",
    ".toURL()",
    ".href",
    ".lower()",
    ".toLowerCase()",
    ".toUpperCase()",
    ".upper()",
    ".strip()",
];
const URL_PARSERS: &[&str] = &[
    "new URI(",
    "new URL(",
    "new Uri(",
    "URI.create(",
    "url.Parse(",
    "urlparse(",
    "urlsplit(",
    "urllib.parse.urlparse(",
    "urllib.parse.urlsplit(",
    "parse.urlparse(",
    "(String)",
    "&",
];

/// The variable whose URL or host `expr` reads: `uri.getHost()` and `urlparse(uri).netloc` give
/// `uri`. The flag is true when only the host is read.
fn url_origin_var(expr: &str) -> Option<(&str, bool)> {
    let mut e = expr.trim();
    let mut host_only = false;
    for _ in 0..8 {
        if is_plain_ident(e) {
            return Some((e, host_only));
        }
        if let Some(base) = HOST_READS.iter().find_map(|s| e.strip_suffix(s)) {
            host_only = true;
            e = base.trim();
        } else if let Some(base) = URL_READS.iter().find_map(|s| e.strip_suffix(s)) {
            e = base.trim();
        } else if let Some((p, inner)) = URL_PARSERS
            .iter()
            .find_map(|p| e.strip_prefix(p).map(|r| (p, r)))
        {
            e = if p.ends_with("(") {
                let first = inner.strip_suffix(')')?.split(',').next()?.trim();
                first.strip_prefix("url=").unwrap_or(first)
            } else {
                inner.trim()
            };
        } else {
            return None;
        }
    }
    None
}

fn is_request_name(name: &str) -> bool {
    matches!(
        name,
        "req" | "request" | "r" | "ctx" | "c" | "self" | "this"
    )
}

impl Env {
    /// Remembers that `name` now holds (part of) the URL in another variable.
    pub(super) fn note_url_alias(&mut self, name: &str, rhs: &str) {
        self.forget_checks(name);
        self.note_response_alias(name, rhs);
        let page = page_address(rhs, &self.page_text);
        self.page_text.remove(name);
        if let Some(page) = page {
            self.page_text.insert(name.to_owned(), page);
        }
        let facts = self.cleaned_url_facts(rhs, 0);
        self.url_facts.remove(name);
        if facts != 0 {
            self.url_facts.insert(name.to_owned(), facts);
        }
        self.url_aliases.remove(name);
        self.url_aliases.retain(|_, (source, _)| source != name);
        if let Some((source, host_only)) = url_origin_var(rhs) {
            if source != name && !is_request_name(source) {
                self.url_aliases
                    .insert(name.to_owned(), (source.to_owned(), host_only));
            }
        }
    }

    /// Facts that `x.replace("\\", "/").strip()` establishes about its result.
    fn cleaned_url_facts(&self, rhs: &str, depth: u8) -> u8 {
        use url_facts::{NO_BACKSLASH, TRIMMED};
        let rhs = rhs.trim();
        if depth > 4 {
            return 0;
        }
        for trim in [".strip()", ".lstrip()"] {
            if let Some(inner) = rhs.strip_suffix(trim) {
                return self.cleaned_url_facts(inner, depth + 1) & NO_BACKSLASH | TRIMMED;
            }
        }
        if let Some((inner, args)) = rhs.rsplit_once(".replace(") {
            let args = args.replace('\'', "\"");
            let Some((old, new)) = args.trim_end().trim_end_matches(')').split_once(',') else {
                return 0;
            };
            return match (old.trim(), new.trim()) {
                (r#""\\""#, r#""/""#) => {
                    self.cleaned_url_facts(inner, depth + 1) & TRIMMED | NO_BACKSLASH
                }
                // Removing it can uncover a space.
                (r#""\\""#, r#""""#) => NO_BACKSLASH,
                _ => 0,
            };
        }
        self.url_facts.get(rhs).copied().unwrap_or(0) & (NO_BACKSLASH | TRIMMED)
    }

    /// Records a check on the URL that `expr` holds; once nothing is left open, it is a safe
    /// redirect target.
    pub(super) fn note_url_fact(&mut self, expr: &str, fact: u8) {
        let Some((name, _)) = url_origin_var(expr) else {
            return;
        };
        if is_request_name(name) {
            return;
        }
        let (root, _) = self.url_root(name);
        let facts = self.url_facts.entry(root.clone()).or_insert(0);
        *facts |= fact;
        if *facts & url_facts::ALL == url_facts::ALL {
            self.mark_url(&root, CWE_MASK_REDIRECT);
        }
    }

    /// `expr` is empty here: `not p.scheme`, `p.netloc == ""`.
    pub(super) fn note_empty_url_part(&mut self, expr: &str) {
        if let Some(url) = expr.trim().strip_suffix(".scheme") {
            self.note_url_fact(url, url_facts::NO_SCHEME);
        } else if let Some(url) = expr.trim().strip_suffix(".netloc") {
            self.note_url_fact(url, url_facts::HOST_CHECKED);
        }
    }

    fn url_root(&self, name: &str) -> (String, bool) {
        let mut root = name;
        let mut host_only = false;
        for _ in 0..8 {
            let Some((source, host)) = self.url_aliases.get(root) else {
                break;
            };
            host_only |= host;
            root = source;
        }
        (root.to_owned(), host_only)
    }

    /// `expr` was compared with fixed values. Reading only the host clears every variable holding
    /// that URL for SSRF and redirects; comparing a whole value clears it for all injections.
    pub(super) fn mark_allowlisted(&mut self, expr: &str) {
        let Some((name, read_host)) = url_origin_var(expr) else {
            return;
        };
        if is_request_name(name) {
            return;
        }
        let (root, alias_host) = self.url_root(name);
        if is_plain_ident(expr.trim()) {
            self.mark_checked(name, FULLY_CHECKED);
        }
        if read_host || alias_host || root != name {
            self.mark_url(&root, URL_CHECKED);
        }
    }

    /// `expr` is one of a list of values that are not all known: safe for everything but the choice
    /// of host.
    pub(super) fn mark_listed_value(&mut self, expr: &str) {
        let name = expr.trim();
        if is_plain_ident(name) && !self.url_aliases.contains_key(name) {
            self.mark_checked(name, FULLY_CHECKED & !URL_CHECKED);
        }
    }

    /// A function named like `isValidRedirect` accepted `expr`.
    pub(super) fn mark_validated_url(&mut self, expr: &str) {
        if let Some((name, _)) = url_origin_var(expr) {
            if !is_request_name(name) {
                let (root, _) = self.url_root(name);
                self.mark_url(&root, URL_CHECKED);
            }
        }
    }

    /// `expr` matches `pattern` in full.
    pub(super) fn mark_pattern_match(&mut self, expr: &str, pattern: &str, whole_match: bool) {
        let mask = charset_mask(pattern, whole_match) | super::go_safety::fixed_name_mask(pattern);
        self.mark_passed_check(expr, mask);
    }

    /// `m.matches()` held for a Java `Matcher m`.
    pub(super) fn mark_matched(&mut self, matcher: &str) {
        if let Some((text, pattern)) = self.pattern_results.get(matcher.trim()).cloned() {
            self.mark_pattern_match(&text, &pattern, true);
        }
    }

    /// `m.group(1)`: part of the text the pattern of `m` matched.
    pub(super) fn matched_text(&self, matcher: &str) -> Option<AbstractValue> {
        let (text, pattern) = self.pattern_results.get(matcher.trim())?;
        let mask = charset_mask(pattern, true);
        (mask != 0).then(|| self.get_var(text).with_sanitized(mask))
    }

    /// `expr` passed a check that makes it safe for `mask`.
    pub(super) fn mark_passed_check(&mut self, expr: &str, mask: u32) {
        let name = expr.trim();
        if is_plain_ident(name) {
            self.mark_checked(name, mask);
        } else if mask != 0 && name.split('.').all(is_plain_ident) {
            *self.field_checks.entry(name.to_owned()).or_insert(0) |= mask;
        }
    }

    /// The input read from the field `path`, with the checks it passed.
    pub(super) fn checked_field(&self, path: &str) -> AbstractValue {
        match self.field_checks.get(path.trim()) {
            Some(mask) => AbstractValue::Tainted.with_sanitized(*mask),
            None => AbstractValue::Tainted,
        }
    }

    /// `name` may hold something else now.
    pub(super) fn forget_checks(&mut self, name: &str) {
        self.field_checks
            .retain(|path, _| path.split('.').next() != Some(name));
        self.pattern_results
            .retain(|result, (text, _)| result != name && text.split('.').next() != Some(name));
    }

    /// `pattern` was not found in `expr`. `[^\w-]` leaves only word characters and dashes;
    /// `["'<>]` leaves nothing that could start markup or end an attribute.
    pub(super) fn mark_pattern_absent(&mut self, expr: &str, pattern: &str) {
        if pattern == r"\.\." {
            self.mark_no_parent_steps(expr);
            return;
        }
        let Some(class) = pattern
            .strip_prefix('[')
            .and_then(|p| p.trim_end_matches(['+', '*']).strip_suffix(']'))
            .filter(|_| !pattern.ends_with('*'))
        else {
            return;
        };
        if class.contains('[') || class.replace("\\]", "").contains(']') {
            return;
        }
        if let Some(allowed) = class.strip_prefix('^') {
            self.mark_pattern_match(expr, &format!("^[{allowed}]+$"), true);
        } else if ['<', '"', '\''].iter().all(|c| class.contains(*c)) && is_plain_ident(expr.trim())
        {
            self.mark_checked(expr.trim(), super::eval::CWE_MASK_XSS);
        }
    }

    /// `expr` starts with `prefix`; `https://host/` pins the host, `https://host` does not.
    pub(super) fn mark_url_prefix(&mut self, expr: &str, prefix: &AbstractValue) {
        let AbstractValue::ConstStr(prefix) = prefix else {
            return;
        };
        if !prefix.starts_with("http") || !literal_fixes_origin(prefix) {
            return;
        }
        if let Some((name, false)) = url_origin_var(expr) {
            if !is_request_name(name) {
                let (root, host_only) = self.url_root(name);
                if !host_only {
                    self.mark_url(&root, URL_CHECKED);
                }
            }
        }
    }

    /// `expr` was proven to stay below its base directory.
    pub(super) fn mark_local_path(&mut self, expr: &str) {
        let name = expr.trim();
        if is_plain_ident(name) {
            self.mark_checked(name, super::eval::CWE_MASK_PATH);
        }
    }

    pub(super) fn mark_alphanumeric(&mut self, expr: &str) {
        self.mark_pattern_match(expr, "\\w+", true);
    }

    fn mark_url(&mut self, root: &str, mask: u32) {
        let mut names = vec![root.to_owned()];
        for name in self.url_aliases.keys() {
            if self.url_root(name).0 == root {
                names.push(name.clone());
            }
        }
        for name in names {
            self.mark_checked(&name, mask);
        }
    }

    pub(super) fn mark_no_parent_steps(&mut self, expr: &str) {
        self.mark_path_part(expr, NO_PARENT_STEP);
    }

    /// `expr` holds no path separator.
    pub(super) fn mark_no_separators(&mut self, expr: &str) {
        self.mark_path_part(expr, ONE_SEGMENT);
    }

    /// A name with neither separators nor `..` can't leave the folder it is used in.
    fn mark_path_part(&mut self, expr: &str, part: u32) {
        let name = expr.trim();
        if !is_plain_ident(name) {
            return;
        }
        self.mark_checked(name, part);
        if let AbstractValue::Sanitized(m) = self.get_var(name) {
            if m & NO_PARENT_STEP != 0 && m & ONE_SEGMENT != 0 {
                self.mark_checked(name, super::eval::CWE_MASK_PATH);
            }
        }
    }

    pub(super) fn has_no_parent_step(&self, name: &str) -> bool {
        matches!(self.get_var(name), AbstractValue::Sanitized(m) if m & NO_PARENT_STEP != 0)
    }

    /// A normalized path that is relative and doesn't start with `..` stays below its folder.
    pub(super) fn note_path_fact(&mut self, expr: &str, fact: u8) {
        let name = expr.trim();
        if !is_plain_ident(name) {
            return;
        }
        let facts = self.url_facts.entry(name.to_owned()).or_insert(0);
        *facts |= fact;
        let both = url_facts::RELATIVE | url_facts::NO_PARENT_START;
        if *facts & both == both && self.normalized_vars.contains(name) {
            self.mark_checked(name, super::eval::CWE_MASK_PATH);
        }
    }

    pub(super) fn mark_checked(&mut self, name: &str, mask: u32) {
        let value = self.get_var(name);
        if mask != 0 && !value.is_always_safe() {
            self.vars
                .insert(name.to_owned(), value.with_sanitized(mask));
        }
    }
}

/// `text` without spaces, with a variable at its start replaced by the page address it holds.
/// `None` when it doesn't start with the page address.
fn page_address(text: &str, known: &HashMap<String, String>) -> Option<String> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let end = compact
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
        .unwrap_or(compact.len());
    let (first, rest) = compact.split_at(end);
    let full = match known.get(first) {
        Some(page) => format!("{page}{rest}"),
        None => compact,
    };
    let path = ["window.", "self.", "top."]
        .iter()
        .find_map(|p| full.strip_prefix(p))
        .unwrap_or(&full);
    let path = path.strip_prefix("document.").unwrap_or(path);
    (full.len() <= 512
        && (path.starts_with("location.href") || path.starts_with("location.toString()")))
    .then_some(full)
}

/// `location.href.split("?")[0] + …`: the text starts with the address of the current page.
pub(super) fn starts_with_own_page(text: &str, env: &Env) -> bool {
    let Some(compact) = page_address(text, &env.page_text) else {
        return false;
    };
    let rest = ["window.", "self.", "top."]
        .iter()
        .find_map(|p| compact.strip_prefix(p))
        .unwrap_or(&compact);
    let rest = rest.strip_prefix("document.").unwrap_or(rest);
    let Some(rest) = rest
        .strip_prefix("location.href")
        .or_else(|| rest.strip_prefix("location.toString()"))
    else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('+') {
        return true;
    }
    if ["substring(0,", "slice(0,", "substr(0,"].iter().any(|cut| {
        let Some(args) = rest.strip_prefix('.').and_then(|r| r.strip_prefix(cut)) else {
            return false;
        };
        let mut open = 1usize;
        let end = args.find(|c| {
            match c {
                '(' => open += 1,
                ')' => open -= 1,
                _ => {}
            }
            open == 0
        });
        // Cutting once more can drop the scheme and host.
        end.is_some_and(|end| matches!(args[end + 1..].chars().next(), None | Some('+')))
    }) {
        return true;
    }
    // Cutting at `?` or `#` keeps the scheme and host.
    ["?", "#"].iter().any(|mark| {
        ["'", "\""].iter().any(|q| {
            rest.strip_prefix(&format!(".split({q}{mark}{q})[0]"))
                .is_some_and(|after| after.is_empty() || after.starts_with('+'))
        })
    })
}

/// The pattern of a JS regex literal. `m` lets `^` and `$` match inside the text, so it is refused.
pub(super) fn regex_literal(text: &str) -> Option<&str> {
    let body = text.trim().strip_prefix('/')?;
    let end = body.rfind('/')?;
    (end > 0 && !body[end + 1..].contains('m')).then(|| &body[..end])
}

/// Variables bound to one compiled pattern in this file: `re := regexp.MustCompile("…")`,
/// `SAFE = re.compile(r'…')`, `Pattern P = Pattern.compile("…")`, `const re = /…/`. A name bound to
/// two different patterns is left out.
pub(super) fn compiled_patterns(source: &str) -> HashMap<String, String> {
    let mut found: HashMap<String, Option<String>> = HashMap::new();
    let mut add = |before: &str, pattern: Option<String>| {
        let Some(left) = before.trim_end().strip_suffix('=') else {
            return;
        };
        let left = left.trim_end().trim_end_matches(':').trim_end();
        let name = left
            .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .next()
            .unwrap_or("");
        if !name.is_empty() {
            found
                .entry(name.to_owned())
                .and_modify(|old| {
                    if *old != pattern {
                        *old = None;
                    }
                })
                .or_insert(pattern);
        }
    };
    for call in ["regexp.MustCompile(", "re.compile(", "Pattern.compile("] {
        for (at, _) in source.match_indices(call) {
            let arg = source[at + call.len()..].trim_start();
            let raw = arg.starts_with(['r', '`']);
            let arg = arg.strip_prefix('r').unwrap_or(arg);
            let pattern = arg.chars().next().and_then(|q| {
                let body = matches!(q, '"' | '\'' | '`').then(|| &arg[1..])?;
                let end = body.find(q)?;
                // Flags such as MULTILINE change what the anchors mean.
                body[end + 1..].trim_start().starts_with(')').then(|| {
                    if raw {
                        body[..end].to_owned()
                    } else {
                        body[..end].replace("\\\\", "\\")
                    }
                })
            });
            add(&source[..at], pattern);
        }
    }
    for (at, _) in source.match_indices("= /") {
        let line = source[at + 2..].lines().next().unwrap_or("");
        let literal = line.trim_end().trim_end_matches([';', ',']);
        add(
            &source[..at + 1],
            regex_literal(literal)
                .filter(|p| !p.contains(' '))
                .map(str::to_owned),
        );
    }
    found
        .into_iter()
        .filter_map(|(name, pattern)| Some((name, pattern?)))
        .collect()
}

/// What text is safe for after `replaceAll("[^a-z0-9]", "_")`: only the listed characters stay.
pub(super) fn kept_only_mask(pattern: &str, with: &str) -> u32 {
    let class = pattern
        .strip_prefix("[^")
        .map(|p| p.strip_suffix('+').unwrap_or(p))
        .and_then(|p| p.strip_suffix(']'));
    let plain = with
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    match class.map(|class| charset_mask(&format!("[{class}]+"), true)) {
        Some(mask) if mask != 0 && plain => mask | ONE_SEGMENT,
        _ => 0,
    }
}

/// What a value is safe for once it matches `pattern`: a single repeated character class of
/// letters, digits, `_` and `-` is safe everywhere; adding `.` leaves hosts and `..` open.
pub(super) fn charset_mask(pattern: &str, whole_match: bool) -> u32 {
    let mut p = pattern;
    let start = p.strip_prefix('^');
    let end = ["\\z", "\\Z", "$"].iter().find_map(|a| p.strip_suffix(a));
    if !whole_match && (start.is_none() || end.is_none()) {
        return 0;
    }
    p = start.unwrap_or(p);
    p = ["\\z", "\\Z", "$"]
        .iter()
        .find_map(|a| p.strip_suffix(a))
        .unwrap_or(p);
    p = p
        .strip_prefix('(')
        .and_then(|i| i.strip_suffix(')'))
        .unwrap_or(p);
    let (class, repeat) = if let Some(rest) = p.strip_prefix('[') {
        let Some(end) = rest.find(']') else { return 0 };
        (&rest[..end], &rest[end + 1..])
    } else if p.starts_with("\\w") || p.starts_with("\\d") {
        p.split_at(2)
    } else {
        return 0;
    };
    let repeat_ok = matches!(repeat, "" | "+" | "*")
        || (repeat.starts_with('{')
            && repeat.ends_with('}')
            && repeat[1..repeat.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit() || c == ','));
    if !repeat_ok || class.is_empty() || class.starts_with('^') {
        return 0;
    }
    let plain = class
        .replace("a-z", "")
        .replace("A-Z", "")
        .replace("a-f", "")
        .replace("A-F", "")
        .replace("0-9", "")
        .replace("\\w", "")
        .replace("\\d", "")
        .replace("\\-", "")
        .replace("\\.", ".");
    let inner_dash = plain
        .strip_suffix('-')
        .unwrap_or(&plain)
        .strip_prefix('-')
        .unwrap_or(plain.strip_suffix('-').unwrap_or(&plain));
    if !inner_dash
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
    {
        return 0;
    }
    if plain.contains('.') {
        FULLY_CHECKED & !(URL_CHECKED | super::eval::CWE_MASK_PATH)
    } else {
        FULLY_CHECKED
    }
}

/// `const isId = v => /^\w+$/.test(v)`, `function isNum(v) { return validator.isInt(v) }`: the name,
/// and what the argument is safe for when the function returns true.
pub(super) fn check_function(
    node: Node<'_>,
    source: &str,
    patterns: &HashMap<String, String>,
) -> Option<(String, u32)> {
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    let function = match node.kind() {
        "variable_declarator" => node.child_by_field_name("value")?,
        _ => node,
    };
    // The promise an async function returns is always true.
    if text(function).starts_with("async") {
        return None;
    }
    let param = match function.child_by_field_name("parameter") {
        Some(only) => only,
        None => {
            let params = function.child_by_field_name("parameters")?;
            let first = params.named_child(0)?;
            first
                .child_by_field_name("pattern")
                .or_else(|| first.child_by_field_name("name"))
                .unwrap_or(first)
        }
    };
    let mut body = function.child_by_field_name("body")?;
    if body.kind().ends_with("block") && body.named_child_count() == 1 {
        body = body.named_child(0)?;
        // Newer Go grammars put the statements in a list.
        if body.kind() == "statement_list" && body.named_child_count() == 1 {
            body = body.named_child(0)?;
        }
        if body.kind() != "return_statement" {
            return None;
        }
        body = body.named_child(0)?;
        if body.kind() == "expression_list" && body.named_child_count() == 1 {
            body = body.named_child(0)?;
        }
    }
    let param = text(param);
    let name = text(node.child_by_field_name("name")?);
    (is_plain_ident(param) && is_plain_ident(name)).then(|| {
        (
            name.to_owned(),
            check_mask(body, param, source, patterns, 0),
        )
    })
}

/// What `value` is safe for when the condition `node` is true.
fn check_mask(
    node: Node<'_>,
    value: &str,
    source: &str,
    patterns: &HashMap<String, String>,
    depth: u8,
) -> u32 {
    if depth > 8 {
        return 0;
    }
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    match node.kind() {
        "parenthesized_expression" => node.named_child(0).map_or(0, |inner| {
            check_mask(inner, value, source, patterns, depth + 1)
        }),
        "binary_expression" => {
            let side = |field| {
                node.child_by_field_name(field)
                    .map_or(0, |n| check_mask(n, value, source, patterns, depth + 1))
            };
            match node.child_by_field_name("operator").map_or("", text) {
                "&&" => side("left") | side("right"),
                "||" => side("left") & side("right"),
                _ => 0,
            }
        }
        "call_expression" => {
            let func = node.child_by_field_name("function").map_or("", text);
            let args: Vec<&str> = node
                .child_by_field_name("arguments")
                .map(|al| al.named_children(&mut al.walk()).map(text).collect())
                .unwrap_or_default();
            let ([arg], Some((left, method))) = (args.as_slice(), func.rsplit_once('.')) else {
                return 0;
            };
            let known = |p| regex_literal(p).or_else(|| patterns.get(p).map(String::as_str));
            let pattern = match method {
                "test" | "MatchString" if *arg == value => known(left),
                "match" if left == value => known(arg),
                _ if *arg == value => return library_check_mask(func),
                _ => None,
            };
            pattern.map_or(0, |p| charset_mask(p, false))
        }
        _ => 0,
    }
}

/// Checks in the `validator` package that leave only letters, digits and number punctuation.
pub(super) fn library_check_mask(func: &str) -> u32 {
    match func.strip_prefix("validator.") {
        Some(
            "isAlpha" | "isAlphanumeric" | "isNumeric" | "isInt" | "isFloat" | "isDecimal"
            | "isHexadecimal" | "isHexColor" | "isOctal" | "isUUID" | "isMongoId",
        ) => FULLY_CHECKED,
        _ => 0,
    }
}

/// `IsPathWithinDirectory`, `isPathInside`, `is_subpath`: a yes/no check that one path is below
/// another. The order of the two differs between libraries.
pub(super) fn is_inside_check(name: &str) -> bool {
    let n = name
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase()
        .replace('_', "");
    // The npm package `path-is-inside` compares text and lets `..` through.
    n.starts_with("is")
        && [
            "within",
            "inside",
            "subpath",
            "subdir",
            "childof",
            "descendantof",
        ]
        .iter()
        .any(|w| n.contains(w))
        && !["not", "outside", "without"].iter().any(|w| n.contains(w))
}

/// `isValidRedirect`, `checkAllowedHost`, `IsLocalUrl`: a yes/no check of the value passed in.
pub(super) fn is_validator_name(name: &str) -> bool {
    let n = name
        .rsplit(['.', ':'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase()
        .replace('_', "");
    ["is", "has", "valid", "check", "verify", "ensure", "allow"]
        .iter()
        .any(|p| n.starts_with(p))
        && [
            "valid",
            "safe",
            "allowed",
            "trusted",
            "permitted",
            "whitelist",
            "allowlist",
            "islocal",
            "localtohost",
        ]
        .iter()
        .any(|w| n.contains(w))
        && !["invalid", "unsafe", "untrusted", "isnot", "disallow"]
            .iter()
            .any(|w| n.contains(w))
}

/// A collection named like a constant or an allowlist: `ALLOWED_HOSTS`, `cfg.trustedDomains`.
pub(super) fn is_allowlist_name(expr: &str) -> bool {
    let name = expr.trim().rsplit('.').next().unwrap_or("");
    if !is_plain_ident(name) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    (name.len() > 1 && !name.contains(|c: char| c.is_ascii_lowercase()))
        || [
            "allow",
            "whitelist",
            "trusted",
            "permitted",
            "valid",
            "safe",
        ]
        .iter()
        .any(|w| lower.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_that_pin_the_host() {
        for ok in [
            "https://a.com/",
            "https://a.com?",
            "http://a.com:80/x",
            "/home",
            "/a?b=",
            "../a",
            "mailto:",
        ] {
            assert!(literal_fixes_origin(ok), "{ok}");
        }
        for open in [
            "https://a.com",
            "https://",
            "https://u@a.com/",
            "https://{h}/",
            "/",
            "//a/",
            "..",
            "javascript:",
            "",
        ] {
            assert!(!literal_fixes_origin(open), "{open}");
        }
        assert!(literal_ends_host("?t=") && literal_ends_host("://a.com/"));
        assert!(!literal_ends_host(":/") && !literal_ends_host("://") && !literal_ends_host("abc"));
    }

    #[test]
    fn only_closed_character_sets_clear_a_value() {
        assert_eq!(charset_mask("^[a-zA-Z0-9_-]+$", false), FULLY_CHECKED);
        assert_eq!(charset_mask("[a-z]{1,8}", true), FULLY_CHECKED);
        for open in [
            "[a-z]+",
            "^[a-z]+",
            "^.+$",
            "^[^a]+$",
            "^[a-z/]+$",
            "^[a-z]+|x$",
            "",
        ] {
            assert_eq!(charset_mask(open, false), 0, "{open}");
        }
        let dotted = charset_mask("^[\\w.-]+$", false);
        assert_eq!(dotted & URL_CHECKED, 0);
        assert_eq!(dotted & super::super::eval::CWE_MASK_PATH, 0);
        assert_ne!(dotted, 0);
    }

    #[test]
    fn compiled_patterns_are_found_by_name() {
        let src = "var a = regexp.MustCompile(`^\\w+$`)\nB = re.compile(r'^x$')\nPattern C = Pattern.compile(\"\\\\d+\");\nconst d = /^[a-z]+$/i;\nconst e = /^a$/m;\nF = re.compile('a', re.M)\ng = re.compile('a')\ng = re.compile('b')\n";
        let mut got: Vec<_> = compiled_patterns(src).into_iter().collect();
        got.sort();
        let want = [
            ("B", "^x$"),
            ("C", "\\d+"),
            ("a", "^\\w+$"),
            ("d", "^[a-z]+$"),
        ];
        assert_eq!(got, want.map(|(n, p)| (n.to_owned(), p.to_owned())));
    }

    #[test]
    fn validator_and_allowlist_names() {
        assert!(is_validator_name("isValidRedirect") && is_validator_name("Url.IsLocalUrl"));
        assert!(!is_validator_name("isInvalid") && !is_validator_name("send"));
        assert!(is_inside_check("fs.IsPathWithinDirectory") && is_inside_check("is_subpath"));
        assert!(!is_inside_check("isNotInside") && !is_inside_check("moveInside"));
        assert!(is_allowlist_name("ALLOWED") && is_allowlist_name("cfg.trustedHosts"));
        assert!(!is_allowlist_name("users") && !is_allowlist_name("host"));
    }
}
