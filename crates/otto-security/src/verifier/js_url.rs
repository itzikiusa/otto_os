//! JavaScript addresses: which part of a URL a client can choose. Covers `new URL(path, base)`, the
//! address of the page or request itself, paths that Express hands out, the parts of a pattern
//! match, and functions of the same file that build or check an address.

use super::eval::{
    is_guess, AbstractValue, Env, CWE_MASK_REDIRECT, CWE_MASK_SSRF, CWE_MASK_XSS, GUESSED,
};
use super::flows::local_name;
use super::polyglot::{is_function_node, PolyEvaluator};
use super::polyglot_detectors::is_plain_ident;
use super::url_safety::{
    charset_mask, literal_ends_host, literal_fixes_origin, parsed_url, path_of_this_page,
    regex_literal, starts_with_own_page, AFTER_HOST, FIXED_ORIGIN, FULLY_CHECKED, URL_CHECKED,
};
use tree_sitter::Node;

/// Set on the address of this page or request. Its host is fixed, but its path and query are still
/// input for a function that takes it apart.
const OWN_ADDRESS: u32 = 1 << 27;
/// Set on an address that a function nobody read built, once more text follows it. That text can't
/// change the host any more, but nothing proves where the address points.
const BUILT_ADDRESS: u32 = 1 << 28;
/// Set on what another object found by a name: `icons.pathOf(req.params.id)`.
pub(super) const LOOKED_UP: u32 = 1 << 29;

/// `text` without the object a browser keeps its address in.
fn page_part(text: &str) -> &str {
    let text = text.trim();
    ["window.", "document.", "self.", "globalThis."]
        .iter()
        .find_map(|owner| text.strip_prefix(owner))
        .unwrap_or(text)
}

/// What `text` is safe for when it reads the address of this page or of the request being answered.
/// A page of another site can't choose the host in it, a client that calls the server itself can.
fn own_address(text: &str) -> u32 {
    let text = text.trim().trim_end_matches('!');
    let text = text.strip_suffix(".toString()").unwrap_or(text);
    let whole = [".href", ".origin"]
        .iter()
        .find_map(|part| text.strip_suffix(part))
        .unwrap_or(text);
    if matches!(page_part(whole), "location" | "baseURI") || whole.ends_with(".nextUrl") {
        return URL_CHECKED;
    }
    match whole {
        "req.url"
        | "request.url"
        | "ctx.url"
        | "context.url"
        | "c.req.url"
        | "event.url"
        | "event.request.url"
        | "context.request.url"
        | "Astro.url" => CWE_MASK_REDIRECT,
        _ => 0,
    }
}

/// `location.href.split('?')[0]` and `'#' + name`: the browser stays on this site.
pub(super) fn stays_on_this_page(address: &str, env: &Env) -> bool {
    let text = address.trim();
    let part = ['"', '\'', '`'].iter().any(|quote| {
        let inside = text.strip_prefix(*quote).filter(|t| t.starts_with('#'));
        inside
            .and_then(|t| t.split_once(*quote))
            .is_some_and(|(_, rest)| {
                rest.is_empty() || (rest.trim_start().starts_with('+') && !rest.contains('?'))
            })
    });
    part || starts_with_own_page(text, env)
}

/// `location.hash`, also through a variable of this function: the browser stays on this page.
pub(super) fn is_page_fragment(address: &str, function: &str) -> bool {
    let reads_hash = |text: &str| {
        let text = text.trim().trim_end_matches(';').replace("?.", ".");
        page_part(&text) == "location.hash"
    };
    let address = address.trim();
    if reads_hash(address) {
        return true;
    }
    is_plain_ident(address)
        && function
            .split_once(&format!("const {address} = "))
            .and_then(|(_, rest)| rest.lines().next())
            .is_some_and(reads_hash)
}

/// `loginUrl(x) + '&state=' + state`, where `joined` is the value of `left + right` and `text` the
/// code of `right`: only the unread function chose the host.
pub(super) fn after_built_address(
    left: &AbstractValue,
    right: &AbstractValue,
    text: &str,
    joined: AbstractValue,
) -> AbstractValue {
    let marked = matches!(left, AbstractValue::Sanitized(m) if m & BUILT_ADDRESS != 0);
    let follows = text
        .trim_start_matches(['"', '\'', '`', '('])
        .starts_with(['?', '&', '#']);
    if !marked && !(is_guess(left) && follows) {
        return joined;
    }
    if right.is_any_tainted() && !is_guess(right) {
        joined.with_sanitized(CWE_MASK_REDIRECT | BUILT_ADDRESS)
    } else {
        left.with_sanitized(BUILT_ADDRESS)
    }
}

/// Input behind an address that nobody proved to be safe.
pub(super) fn is_unproven_address(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(m) if m & BUILT_ADDRESS != 0)
}

/// `fileName`, `file.path`, `folder`
pub(super) fn names_a_path(expr: &str) -> bool {
    expr.split(|c: char| !c.is_alphanumeric()).any(|word| {
        let word = word.to_ascii_lowercase();
        ["filename", "file", "path", "folder", "dir", "directory"]
            .iter()
            .any(|end| word.ends_with(end))
    })
}

/// True when `value` came from a repository/store lookup by key (not directly from request path).
pub(super) fn is_lookup(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(m) if m & LOOKED_UP != 0 && is_guess(value))
}

/// Abstract value representing a record or validated key returned by a store/repository lookup.
pub(super) fn lookup_value() -> AbstractValue {
    AbstractValue::Sanitized(GUESSED | LOOKED_UP)
}

/// What a call that nobody read gives back for input. Another object may find a file by its name,
/// but it may also build the path from the name of a file.
pub(super) fn unread_answer(callee: &str, raw: &[&str]) -> AbstractValue {
    let looks_up = (callee.contains('.') || callee.contains("::"))
        && !names_a_path(callee)
        && !raw.iter().any(|a| names_a_path(a));
    AbstractValue::Sanitized(if looks_up {
        GUESSED | LOOKED_UP
    } else {
        GUESSED
    })
}

/// Arguments of a file call without the paths another object looked up.
pub(super) fn without_lookups(args: &[AbstractValue]) -> Vec<AbstractValue> {
    args.iter()
        .map(|value| match value {
            AbstractValue::Sanitized(m) if m & LOOKED_UP != 0 && is_guess(value) => {
                AbstractValue::Unknown
            }
            other => other.clone(),
        })
        .collect()
}

/// `res.send(x)` turns an object into JSON, which no browser shows as a page. `x` is one when it is
/// written as one here or in the line that declares it.
pub(super) fn is_object_value(expr: &str, function: &str) -> bool {
    let expr = expr.trim();
    if is_plain_ident(expr) {
        return declared_literal(expr, function).is_some();
    }
    // `cond ? { a } : { b }`
    expr.find("? {")
        .and_then(|at| after_literal(&expr[at + 2..]))
        .and_then(|rest| rest.trim_start().strip_prefix(':'))
        .and_then(|other| after_literal(other.trim_start()))
        .is_some_and(|rest| rest.trim().is_empty())
}

/// `{ a, b }` of `const name: Type = { a, b };`
fn declared_literal<'s>(name: &str, function: &'s str) -> Option<&'s str> {
    let (_, rest) = function.split_once(&format!("const {name}"))?;
    let (ty, value) = rest
        .strip_prefix([' ', ':'])
        .and_then(|rest| rest.split_once("= "))?;
    let after = after_literal(value)?;
    let ends = after.is_empty() || after.starts_with([';', '\n']);
    (ends && !ty.contains(['\n', ';', '='])).then(|| &value[..value.len() - after.len()])
}

/// `const options = { text: 'SELECT $1', values: [id] }`: input is only among the bound values.
pub(super) fn is_bound_query(expr: &str, function: &str) -> bool {
    let expr = expr.trim();
    let Some(options) = is_plain_ident(expr)
        .then(|| declared_literal(expr, function))
        .flatten()
    else {
        return false;
    };
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    let fixed = ["text", "sql", "query", "statement"].iter().all(|key| {
        options.match_indices(key).all(|(at, _)| {
            let after = &options[at + key.len()..];
            options[..at].ends_with(word)
                || after.starts_with(word)
                || after
                    .trim_start()
                    .strip_prefix(':')
                    .is_some_and(|value| value.trim_start().starts_with(['"', '\'', '`']))
        })
    });
    fixed && !["${", "+", "..."].iter().any(|part| options.contains(part))
}

/// What follows the object or list that `text` starts with.
fn after_literal(text: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.checked_sub(1)?,
            _ => {}
        }
        if depth == 0 {
            return (at > 0).then(|| &text[at + 1..]);
        }
    }
    None
}

/// `db.query('plugin::file').findOne({ … })`: `call` names an entity, and what follows it is a
/// method of its repository. The result of a SQL query has none of these.
pub(super) fn is_entity_query(call: &str, function: &str) -> bool {
    let ends = ["", "One", "Many", "Page", "WithCount", "First", "Unique"];
    let of_entity = |after: &str| {
        let method = after.trim_start().strip_prefix('.').unwrap_or("");
        let method = method.split(['(', '<']).next().unwrap_or("");
        ["find", "create", "update", "delete", "count"]
            .iter()
            .filter_map(|word| method.strip_prefix(word))
            .any(|end| ends.contains(&end))
    };
    // `db.query(x)` is also the end of `strapi.db.query(x)`.
    let longer = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    let mut calls = function
        .match_indices(call)
        .filter(|(at, _)| !function[..*at].ends_with(longer))
        .peekable();
    calls.peek().is_some() && calls.all(|(at, _)| of_entity(&function[at + call.len()..]))
}

/// Input whose only guarantees are about where it points.
fn is_address(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(m)
        if m & URL_CHECKED != 0 && m & FULLY_CHECKED & !URL_CHECKED == 0)
}

fn is_host_part(name: &str) -> bool {
    matches!(name, "origin" | "host" | "hostname" | "protocol" | "port")
}

/// Text behind `left` and `literal` can't change the host: `${cond ? '/api' : ''}/list?…` starts
/// with one of a few fixed texts, `${url.origin}/list?…` with the host of this site.
pub(super) fn closes_host(left: &AbstractValue, literal: &str) -> bool {
    match left {
        AbstractValue::Clean => literal_fixes_origin(literal),
        AbstractValue::Sanitized(m) => m & OWN_ADDRESS != 0 && literal_ends_host(literal),
        _ => false,
    }
}

/// `left` once its host is closed, for input that follows.
pub(super) fn with_closed_host(left: AbstractValue) -> AbstractValue {
    match left {
        AbstractValue::Clean => AbstractValue::SafeFor(FULLY_CHECKED | FIXED_ORIGIN),
        AbstractValue::Sanitized(m) => AbstractValue::Sanitized(m | FIXED_ORIGIN),
        other => other,
    }
}

/// The part `name` of an address that is only fine for `checked`. The client picks the host in the
/// `req.url` of a proxy, but nobody can send a visitor there with `origin`.
fn host_of(checked: u32, name: &str) -> AbstractValue {
    match checked & URL_CHECKED {
        URL_CHECKED => AbstractValue::Unknown,
        some if name == "origin" => AbstractValue::Sanitized(some | OWN_ADDRESS),
        _ => AbstractValue::Tainted,
    }
}

/// The page may not run scripts, whatever it holds: `Content-Security-Policy: sandbox`.
pub(super) fn is_sandboxed(function: &str) -> bool {
    let lower = function.to_ascii_lowercase();
    lower
        .match_indices("content-security-policy")
        .any(|(at, name)| {
            let value = lower[at + name.len()..]
                .trim_start_matches(['"', '\'', '`', ',', ':'])
                .trim_start();
            let quote = value.chars().next();
            let Some(quote) = quote.filter(|c| matches!(c, '"' | '\'' | '`')) else {
                return false;
            };
            let policy = value[1..].split(quote).next().unwrap_or("");
            policy
                .split(';')
                .any(|rule| rule.trim().starts_with("sandbox"))
                && !policy.contains("allow-scripts")
        })
}

/// The text inside the capture group with this number.
fn capture_group(pattern: &str, number: usize) -> Option<&str> {
    let bytes = pattern.as_bytes();
    let (mut at, mut seen, mut depth, mut in_class) = (0usize, 0usize, 0usize, false);
    let mut open = None;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'(' if !in_class => {
                depth += 1;
                let rest = &pattern[at + 1..];
                let looks_back = rest.starts_with("?<=") || rest.starts_with("?<!");
                let named = rest.starts_with("?<") && !looks_back;
                if named || !rest.starts_with('?') {
                    seen += 1;
                    if seen == number {
                        let name = if named { rest.find('>')? + 1 } else { 0 };
                        open = Some((at + 1 + name, depth));
                    }
                }
            }
            b')' if !in_class => {
                if let Some((start, _)) = open.filter(|(_, level)| *level == depth) {
                    return pattern.get(start..at);
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// `a|b`: the pattern has more than one form.
fn has_choice(pattern: &str) -> bool {
    let (mut depth, mut escaped, mut in_class) = (0i32, false, false);
    for c in pattern.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            _ if in_class => {}
            '(' => depth += 1,
            ')' => depth -= 1,
            '|' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// No match of `pattern` is a name that leads to a prototype, as with `^pf_` and `\d$`.
pub(super) fn excludes_prototype_keys(pattern: &str) -> bool {
    if has_choice(pattern) {
        return false;
    }
    let start = fixed_start(pattern).unwrap_or_default();
    let start = start.to_ascii_lowercase();
    let other_start = !start.is_empty()
        && !["__proto__", "constructor", "prototype"]
            .iter()
            .any(|key| key.starts_with(&start));
    other_start || pattern.ends_with(r"\d$") || pattern.ends_with(r"\d+$")
}

/// The text every match of `pattern` starts with: `/topic/` for `^\/topic\/(\d+)`.
fn fixed_start(pattern: &str) -> Option<String> {
    if has_choice(pattern) {
        return None;
    }
    let mut rest = pattern.strip_prefix('^')?.chars().peekable();
    let mut text = String::new();
    while let Some(c) = rest.next() {
        let literal = match c {
            '\\' => rest.next().filter(|c| !c.is_ascii_alphanumeric()),
            c if "^$.*+?()[]{}|".contains(c) => None,
            c => Some(c),
        };
        let Some(literal) = literal else { break };
        if matches!(rest.peek(), Some('*' | '?' | '{')) {
            break;
        }
        text.push(literal);
    }
    Some(text)
}

/// What `m[index]` is safe for after `m = x.match(/pattern/)`.
fn matched_part_mask(pattern: &str, index: usize) -> u32 {
    if index > 0 {
        return capture_group(pattern, index).map_or(0, |group| charset_mask(group, true));
    }
    let pinned = fixed_start(pattern).is_some_and(|start| literal_fixes_origin(&start));
    let start = if pinned {
        URL_CHECKED | FIXED_ORIGIN
    } else {
        0
    };
    charset_mask(pattern, false) | start
}

/// `'/x'` and `() => '/x'`.
fn starts_with_slash(replacement: &str) -> bool {
    let text = replacement.rsplit("=>").next().unwrap_or("").trim();
    text.strip_prefix(['"', '\'', '`'])
        .is_some_and(|text| text.starts_with('/') && !text.starts_with("//"))
}

/// `safeCallbackUrl`, `validateRedirect`, `sameSitePath`.
fn names_url_check(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    has(&["safe", "saniti", "valid", "samesite", "sameorigin"])
        && has(&["url", "uri", "redirect", "callback", "href", "link", "path"])
        && !has(&["unsafe", "invalid"])
}

/// `({ url, method, body }: { url: string, … })`: the function sends a request with these options.
/// A framework that calls a handler has its own type for what it passes.
pub(super) fn takes_request_options(param: &str) -> bool {
    param.split_once("}: {").is_some_and(|(names, ty)| {
        let nested = ["params", "query", "req"]
            .iter()
            .any(|key| names.contains(key));
        let own = ["url: string", "url?: string"]
            .iter()
            .any(|url| ty.contains(url));
        names.contains("url") && !nested && own
    })
}

/// `WEBAPP_URL`, a constant with an address from the settings.
fn is_setting(text: &str) -> bool {
    text.len() > 2
        && text.starts_with(|c: char| c.is_ascii_uppercase())
        && text
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// `isSiteUrl`, `isSameOrigin`, `isInternalLink`: a yes/no check that an address is on this site.
pub(super) fn checks_own_site(name: &str) -> bool {
    let name = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    let site = ["issite", "issame", "isown", "isinternal"];
    let address = [
        "url", "uri", "origin", "host", "domain", "link", "redirect", "href",
    ];
    site.iter().any(|start| name.starts_with(start))
        && address.iter().any(|end| name.ends_with(end))
}

/// The path of the request being answered. It starts with a slash, but that can still be `//host`.
fn is_request_path(text: &str) -> bool {
    matches!(
        text,
        "req.url"
            | "req.path"
            | "req.originalUrl"
            | "request.path"
            | "request.originalUrl"
            | "ctx.path"
            | "ctx.originalUrl"
    )
}

/// `/^\/share/` and `/^(\/api)?\/me/`: the start of a route, with a name in it.
fn is_route_start(pattern: &str) -> bool {
    regex_literal(pattern).is_some_and(|body| {
        let rest = body.trim_start_matches(['^', '(', '?', ':']);
        body.starts_with('^') && rest.starts_with(r"\/") && rest.contains(char::is_alphabetic)
    })
}

/// `201 Created` and `202 Accepted` name an object in their `Location` header, and no browser goes
/// there. The status is set close to the call on `line`, in the same function.
pub(super) fn answers_created(source: &str, line: u64, args: &[&str]) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    let at = (line as usize).min(lines.len());
    let starts = |l: &&&str| l.contains("=>") || l.contains("function");
    let before = lines[..at].iter().rev().take(12);
    let own = before.clone().take_while(|l| !starts(l)).count();
    let after = lines[at..].iter().take(6);
    let near: Vec<&str> = before
        .take(own)
        .chain(after.take_while(|l| !l.trim_start().starts_with('}')))
        .copied()
        .collect();
    let has = |words: &[&str]| words.iter().any(|w| near.iter().any(|l| l.contains(w)));
    args.first().is_some_and(|name| {
        name.trim_matches(['"', '\''])
            .eq_ignore_ascii_case("location")
    }) && has(&["(201)", "= 201", "CREATED", "(202)", "= 202", "ACCEPTED"])
        && !has(&["(301", "(302", "(303", "(307", "(308", "redirect"])
}

/// `state.metadata` of `(state.metadata ?? {}) as Metadata`.
fn without_fallback(mut node: Node<'_>) -> Node<'_> {
    for _ in 0..8 {
        let inner = match node.kind() {
            "parenthesized_expression"
            | "await_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => node.named_child(0),
            "binary_expression" => node
                .child_by_field_name("right")
                .filter(|right| right.kind() == "object" && right.named_child_count() == 0)
                .and_then(|_| node.child_by_field_name("left")),
            _ => None,
        };
        let Some(inner) = inner else {
            break;
        };
        node = inner;
    }
    node
}

/// Calls that hand out what the client sent rather than an answer of their own.
fn reads_input(callee: &str) -> bool {
    let name = callee.to_ascii_lowercase();
    [
        "parse", "valid", "schema", "body", "query", "param", "input", "decode", "form", "json",
        "read", "header", "cookie",
    ]
    .iter()
    .any(|word| name.contains(word))
}

impl<'a> PolyEvaluator<'a> {
    /// `new URL(path, base)`: the host comes from `base`, unless `path` brings its own.
    pub(super) fn js_new_url(&self, raw: &[&str], args: &[AbstractValue]) -> Option<AbstractValue> {
        match (args, raw) {
            ([_], [text]) if own_address(text) != 0 => Some(AbstractValue::Sanitized(
                own_address(text) | FIXED_ORIGIN | OWN_ADDRESS,
            )),
            ([only], _) if only.is_any_tainted() => Some(parsed_url(only)),
            ([path, base], [_, base_text]) if path.is_any_tainted() || base.is_any_tainted() => {
                let own = self.own_base(base_text);
                let safe = [CWE_MASK_SSRF, CWE_MASK_REDIRECT]
                    .into_iter()
                    .filter(|kind| {
                        !path.is_tainted_for(*kind)
                            && (own & kind != 0 || !base.is_tainted_for(*kind))
                    })
                    .fold(0, |all, kind| all | kind);
                Some(match safe {
                    0 => AbstractValue::Tainted,
                    _ => AbstractValue::Sanitized(safe | FIXED_ORIGIN | OWN_ADDRESS),
                })
            }
            _ => None,
        }
    }

    /// `service.save(x)` in a file with its own `save`: a method of something from another file,
    /// such as the service behind a handler of the same name.
    pub(super) fn js_calls_elsewhere(&self, callee: &str) -> bool {
        let callee = callee.trim();
        let callee = callee.strip_prefix("this.").unwrap_or(callee);
        let Some((owner, _)) = callee.rsplit_once('.').filter(|_| self.is_js()) else {
            return false;
        };
        let name = owner.trim_end_matches('?').rsplit('.').next().unwrap_or("");
        let own = matches!(name, "exports" | "module" | "self" | "that" | "super");
        if own || !is_plain_ident(name) {
            return false;
        }
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        !self.source.match_indices(name).any(|(at, _)| {
            let (before, after) = (&self.source[..at], &self.source[at + name.len()..]);
            if before.ends_with(word) || after.starts_with(word) {
                return false;
            }
            // `class name`, `name = { … }`, `name: Type = { … }`, `name: { … }`, `name = new Own()`
            let line = after.lines().next().unwrap_or("");
            let value = line.split_once("= ").map_or(line, |(_, value)| value);
            let value = value.trim_start_matches([':', ' ']);
            let made = value.strip_prefix("new ").is_some_and(|class| {
                let class = class.split(|c: char| !word(c)).next().unwrap_or("");
                self.source.contains(&format!("class {class}"))
            });
            before.ends_with("class ") || value.starts_with('{') || made
        })
    }

    /// `request.url` where `request: HttpCall` is a message of this project, declared in this file
    /// as `type HttpCall = …` without the request of a server in it.
    pub(super) fn is_own_message(&self, text: &str) -> bool {
        let Some(name @ ("request" | "req")) = text.strip_suffix(".url") else {
            return false;
        };
        let Some((_, ty)) = self.fn_text.split_once(&format!("{name}: ")) else {
            return false;
        };
        let end = |c: char| !(c.is_alphanumeric() || c == '_');
        let ty = ty.split(end).next().unwrap_or("");
        let declared = self.source.split_once(&format!("type {ty} = "));
        !ty.is_empty()
            && declared.is_some_and(|(_, rest)| {
                let meaning = rest.split(";\n").next().unwrap_or(rest);
                !["Request", "Message", "Context"]
                    .iter()
                    .any(|word| meaning.contains(*word))
            })
    }

    /// `own_address`, also for the `url` that SvelteKit gives a `load` function.
    fn own_base(&self, text: &str) -> u32 {
        let given = matches!(
            text.trim(),
            "url" | "url.origin" | "url.href" | "page.url.origin"
        ) && (self.source.contains("@sveltejs/kit")
            || self.source.contains("./$types"))
            && !self.fn_text.contains(" url = ");
        match own_address(text) {
            0 if given => CWE_MASK_REDIRECT,
            own => own,
        }
    }

    /// The value of `url.origin + '/list?q='`, where the host is closed.
    pub(super) fn js_closed_host(&self, left: Node<'a>, value: AbstractValue) -> AbstractValue {
        let own = matches!(value, AbstractValue::Sanitized(m) if m & OWN_ADDRESS != 0);
        let last = left
            .child_by_field_name("right")
            .filter(|last| self.is_js() && own && last.kind() == "string")
            .map_or("", |last| self.text(last).trim_matches(['"', '\'']));
        if closes_host(&value, last) {
            with_closed_host(value)
        } else {
            value
        }
    }

    /// Parts of an address: `location.origin`, `req.nextUrl`, `req.path`, `url.searchParams`.
    pub(super) fn js_url_member(
        &mut self,
        node: Node<'a>,
        text: &str,
        property: &str,
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let page = page_part(text);
        if page.strip_prefix("location.").is_some_and(is_host_part) {
            return Some(AbstractValue::Unknown);
        }
        if text.ends_with(".nextUrl") {
            return Some(AbstractValue::Sanitized(
                URL_CHECKED | FIXED_ORIGIN | OWN_ADDRESS,
            ));
        }
        // Express only hands out paths that start with a slash. That can still be `//host`.
        if is_request_path(text) {
            let input = self.is_member_source(text);
            return input.then(|| env.checked_field(text).with_sanitized(AFTER_HOST));
        }
        let known = matches!(
            property,
            "href" | "pathname" | "search" | "hash" | "searchParams" | "username" | "password"
        );
        if !known && !is_host_part(property) {
            return None;
        }
        let object = node.child_by_field_name("object")?;
        let built = object.kind() == "new_expression";
        let named = object.kind() == "identifier" || self.text(object).ends_with(".nextUrl");
        if !built && !named {
            return None;
        }
        let value = self.eval_expr(object, env);
        let AbstractValue::Sanitized(marks) = value else {
            return built.then_some(value);
        };
        if !is_address(&value) {
            return built.then_some(value);
        }
        Some(match property {
            "href" => value,
            // `new URL('..', location.href).pathname`
            "pathname" if built && self.is_fixed_path_of_page(object) => path_of_this_page(),
            "pathname" | "search" | "hash" => AbstractValue::Sanitized(AFTER_HOST),
            "searchParams" | "username" | "password" => AbstractValue::Tainted,
            _ if marks & FIXED_ORIGIN != 0 => host_of(marks, property),
            _ => value,
        })
    }

    /// `new URL('..', location.href)`
    fn is_fixed_path_of_page(&self, call: Node<'a>) -> bool {
        let args = self.raw_arg_texts(call.child_by_field_name("arguments"));
        matches!(args.as_slice(), [path, base]
            if path.starts_with(['"', '\'']) && page_part(base).starts_with("location"))
    }

    /// Calls that keep or give a guarantee about an address.
    pub(super) fn js_url_call(
        &self,
        call: Node<'a>,
        callee: &str,
        method: &str,
        receiver: &AbstractValue,
        args: &[AbstractValue],
        raw: &[&str],
    ) -> Option<AbstractValue> {
        if !self.is_js() {
            return None;
        }
        match method {
            "toString" | "toJSON" | "clone" if raw.is_empty() && is_address(receiver) => {
                return Some(receiver.clone());
            }
            "replace" | "replaceAll" => {
                let rooted = matches!(receiver, AbstractValue::Sanitized(m) if m & AFTER_HOST != 0);
                let (true, [pattern, with, ..]) = (rooted, raw) else {
                    return None;
                };
                let own = callee
                    .rsplit_once('.')
                    .is_some_and(|(owner, _)| is_request_path(owner));
                // The route of this handler matched, so the path has the start that is replaced.
                let mask = if own && is_route_start(pattern) {
                    AFTER_HOST | CWE_MASK_REDIRECT | FIXED_ORIGIN
                } else if matches!(*pattern, r"/^\/+/" | r"/^\/\/+/" | r"/^\/{2,}/") {
                    AFTER_HOST | CWE_MASK_REDIRECT
                } else {
                    AFTER_HOST
                };
                return starts_with_slash(with).then_some(AbstractValue::Sanitized(mask));
            }
            // The `rss` package escapes every value it writes.
            "xml" if self.file_ctx.imports.contains("rss") => {
                return Some(receiver.with_sanitized(CWE_MASK_XSS));
            }
            _ => {}
        }
        if callee != method
            || !args.iter().any(AbstractValue::is_any_tainted)
            || self.file_ctx.flows.definitions.get(method) != Some(&1)
        {
            return None;
        }
        let function = self.js_local_function(call, method)?;
        if self.returns_constants(function) {
            return Some(AbstractValue::Unknown);
        }
        if self.returns_fixed_address(function) {
            return Some(AbstractValue::Sanitized(URL_CHECKED | FIXED_ORIGIN));
        }
        let body = self.text(function);
        let checks = [
            ".protocol",
            ".origin",
            ".host",
            "startsWith(",
            ".test(",
            ".has(",
            ".includes(",
        ];
        (names_url_check(method) && checks.iter().any(|check| body.contains(check)))
            .then_some(AbstractValue::Sanitized(CWE_MASK_REDIRECT))
    }

    /// A function that takes the address of this request apart finds input in it.
    pub(super) fn open_js_addresses(
        &self,
        callee: &str,
        args: &mut [AbstractValue],
        mut receiver: AbstractValue,
    ) -> AbstractValue {
        if self.is_js() && callee != "String" {
            for value in args.iter_mut().chain([&mut receiver]) {
                if matches!(value, AbstractValue::Sanitized(m) if *m & OWN_ADDRESS != 0) {
                    *value = AbstractValue::Tainted;
                }
            }
        }
        receiver
    }

    /// The function called `name` at the top level of this file.
    fn js_local_function(&self, call: Node<'a>, name: &str) -> Option<Node<'a>> {
        let mut root = call;
        while let Some(parent) = root.parent() {
            root = parent;
        }
        let mut level: Vec<Node<'a>> = root.named_children(&mut root.walk()).collect();
        // `export const name = () => …` is three levels down.
        for _ in 0..4 {
            let found = level.iter().copied().find(|node| {
                is_function_node(node.kind()) && local_name(*node, self.source) == Some(name)
            });
            if found.is_some() {
                return found;
            }
            let mut next: Vec<Node<'a>> = Vec::new();
            for node in level {
                if matches!(
                    node.kind(),
                    "export_statement"
                        | "lexical_declaration"
                        | "variable_declaration"
                        | "variable_declarator"
                ) {
                    next.extend(node.named_children(&mut node.walk()));
                }
            }
            level = next;
        }
        None
    }

    /// Every `return` of the function gives an address with a fixed host.
    fn returns_fixed_address(&self, function: Node<'a>) -> bool {
        self.returns_only(function, &|value| self.is_fixed_address(value, 0))
    }

    /// `message(input)` answers with one of its own texts, whatever the input is.
    fn returns_constants(&self, function: Node<'a>) -> bool {
        fn is_fixed(value: Node<'_>) -> bool {
            let part = |name: &str| value.child_by_field_name(name).is_some_and(is_fixed);
            match value.kind() {
                "ternary_expression" => part("consequence") && part("alternative"),
                "parenthesized_expression" => value.named_child(0).is_some_and(is_fixed),
                _ => super::js_flow::is_constant(value),
            }
        }
        !function.kind().starts_with("generator") && self.returns_only(function, &|v| is_fixed(v))
    }

    /// The function returns something, and each value it returns `fits`.
    fn returns_only(&self, function: Node<'a>, fits: &dyn Fn(Node<'a>) -> bool) -> bool {
        let Some(body) = function.child_by_field_name("body") else {
            return false;
        };
        if body.kind() != "statement_block" {
            return fits(body);
        }
        let mut found = false;
        let mut stack = vec![body];
        while let Some(node) = stack.pop() {
            if node.kind() == "return_statement" {
                let Some(value) = node.named_child(0) else {
                    continue;
                };
                if !fits(value) {
                    return false;
                }
                found = true;
            } else if !is_function_node(node.kind()) {
                stack.extend(node.named_children(&mut node.walk()));
            }
        }
        found
    }

    /// The function called here is defined once in this file, also when its name is `fetch` or
    /// `readFile`. `{ fetch(req) { return fetch(url) } }` calls the global one.
    pub(super) fn is_own_js_function(&self, callee: &str, method: &str) -> bool {
        if !self.is_js() || self.file_ctx.flows.definitions.get(method) != Some(&1) {
            return false;
        }
        if callee != method {
            return callee.strip_prefix("this.") == Some(method);
        }
        [
            format!("function {method}("),
            format!("function {method}<"),
            format!("const {method} = ("),
            format!("const {method} = async "),
            format!("const {method} = function"),
        ]
        .iter()
        .any(|start| self.source.contains(start))
    }

    /// `'/login?next=' + x`, also as a template, or one that starts with a constant:
    /// `${ROUTES.LOGIN}?…`.
    fn is_fixed_address(&self, node: Node<'a>, depth: u8) -> bool {
        if depth > 8 {
            return false;
        }
        let part = |name: &str| {
            node.child_by_field_name(name)
                .is_some_and(|part| self.is_fixed_address(part, depth + 1))
        };
        let text = self.text(node).trim_matches(['"', '\'', '`']);
        match node.kind() {
            "null" | "undefined" => true,
            "new_expression" => {
                let args = node.child_by_field_name("arguments");
                let arg = |at| args.and_then(|args: Node<'a>| args.named_child(at));
                let fixed = |part: Node<'a>| {
                    is_setting(self.text(part)) || self.is_fixed_address(part, depth + 1)
                };
                text.starts_with("new URL(")
                    && match (arg(0), arg(1)) {
                        (Some(path), Some(base)) => {
                            is_setting(self.text(base)) && self.is_fixed_address(path, depth + 1)
                        }
                        (Some(only), None) => fixed(only),
                        _ => false,
                    }
            }
            "identifier" => self.is_fixed_url_variable(node, text),
            // `url.toString()` and `url.href`
            "call_expression" if text.ends_with(".toString()") => node
                .child_by_field_name("function")
                .and_then(|callee| callee.child_by_field_name("object"))
                .is_some_and(|url| self.is_fixed_address(url, depth + 1)),
            "member_expression" if text.ends_with(".href") => part("object"),
            "parenthesized_expression" => node
                .named_child(0)
                .is_some_and(|inner| self.is_fixed_address(inner, depth + 1)),
            "ternary_expression" => part("consequence") && part("alternative"),
            "binary_expression" => {
                node.child_by_field_name("operator")
                    .is_some_and(|op| self.text(op) == "+")
                    && part("left")
            }
            "string" => literal_fixes_origin(text),
            "template_string" => {
                let (head, rest) = text.split_once("${").unwrap_or((text, ""));
                if !head.is_empty() {
                    return literal_fixes_origin(head);
                }
                let Some((name, rest)) = rest.split_once('}') else {
                    return false;
                };
                name.starts_with(|c: char| c.is_ascii_uppercase())
                    && name.split('.').all(is_plain_ident)
                    && literal_ends_host(rest.split("${").next().unwrap_or(""))
            }
            _ => false,
        }
    }

    /// `url` after `const url = new URL(API_URL)` in a function that leaves its host alone.
    fn is_fixed_url_variable(&self, node: Node<'a>, name: &str) -> bool {
        let before = &self.source[..node.start_byte()];
        let start = format!("const {name} = new URL(");
        let Some((_, rest)) = before.rsplit_once(&start) else {
            return false;
        };
        let Some((args, uses)) = rest.split_once(");") else {
            return false;
        };
        let (path, base) = args.rsplit_once(", ").unwrap_or(("'/x'", args));
        let path = path.trim_matches(['"', '\'', '`']);
        let moves = ["host", "hostname", "href", "protocol"]
            .iter()
            .any(|part| uses.contains(&format!("{name}.{part} =")));
        // The block that declares it is still open.
        let mut depth = 0i32;
        let open = uses.chars().all(|c| {
            depth += i32::from(c == '{') - i32::from(c == '}');
            depth >= 0
        });
        is_setting(base) && literal_fixes_origin(path) && !moves && open
    }

    /// `x.match(/…/)` and `/…/.exec(x)`: the text and the pattern.
    fn js_match(&self, mut node: Node<'a>) -> Option<(String, String)> {
        while matches!(
            node.kind(),
            "parenthesized_expression" | "non_null_expression"
        ) {
            node = node.named_child(0)?;
        }
        if node.kind() != "call_expression" {
            return None;
        }
        let callee = self.text(node.child_by_field_name("function")?);
        let (owner, method) = callee.rsplit_once('.')?;
        let owner = owner.trim_end_matches('?').trim();
        let arg = node.child_by_field_name("arguments")?.named_child(0)?;
        let arg = self.text(arg).trim();
        let (text, pattern) = match method {
            "match" => (owner, arg),
            "exec" => (arg, owner),
            _ => return None,
        };
        // With `g`, `match` lists all matches instead of the groups.
        let all = pattern
            .rsplit('/')
            .next()
            .is_some_and(|flags| flags.contains('g'));
        let pattern = regex_literal(pattern)
            .filter(|_| !(all && method == "match"))
            .or_else(|| self.file_ctx.patterns.get(pattern).map(String::as_str))?;
        Some((text.to_owned(), pattern.to_owned()))
    }

    /// `const m = x.match(/…/)`, for a later `if (m)` or `m[1]`.
    pub(super) fn note_js_match(&self, name: &str, value: Option<Node<'a>>, env: &mut Env) {
        if let Some((text, pattern)) = value.and_then(|value| self.js_match(value)) {
            if text != name {
                env.pattern_results.insert(name.to_owned(), (text, pattern));
            }
        }
    }

    /// `m[1]` holds only what that group of the pattern lets through.
    pub(super) fn js_matched_part(&self, node: Node<'a>, env: &Env) -> Option<AbstractValue> {
        if !self.is_js() {
            return None;
        }
        let object = node.child_by_field_name("object")?;
        let index = node.child_by_field_name("index")?;
        let index: usize = self.text(index).trim().parse().ok()?;
        // The text before a match starts like the path itself.
        let start = page_part(self.text(object)).strip_prefix("location.pathname.split(");
        let whole = start.and_then(|rest| rest.strip_suffix(')'));
        if index == 0 && whole.is_some_and(|inside| !inside.contains(')')) {
            return Some(path_of_this_page());
        }
        let pattern = match env.pattern_results.get(self.text(object)) {
            Some((_, pattern)) => pattern.clone(),
            None => self.js_match(object)?.1,
        };
        let mask = matched_part_mask(&pattern, index);
        (mask != 0).then_some(AbstractValue::Sanitized(mask))
    }

    /// One name of `const { origin } = new URL(…)` or `const { url } = await askProvider(…)`.
    pub(super) fn js_destructured(
        &self,
        pattern: Node<'a>,
        value_node: Option<Node<'a>>,
        value: &AbstractValue,
        name: &str,
    ) -> Option<AbstractValue> {
        let listed = pattern.kind() == "array_pattern";
        if !self.is_js() || !(listed || pattern.kind() == "object_pattern") {
            return None;
        }
        let mut source = value_node?;
        while matches!(
            source.kind(),
            "await_expression" | "parenthesized_expression"
        ) {
            source = source.named_child(0)?;
        }
        if listed {
            let callee = self.js_awaited_call(pattern, source, name)?;
            return (is_guess(value) && !reads_input(callee)).then(|| value.clone());
        }
        if name == "pathname" && page_part(self.text(source)) == "location" {
            return Some(path_of_this_page());
        }
        if is_host_part(name) {
            let checked = match value {
                AbstractValue::Sanitized(m) if m & FIXED_ORIGIN != 0 && is_address(value) => *m,
                _ => own_address(self.text(source)),
            };
            return (checked != 0).then(|| host_of(checked, name));
        }
        if is_address(value) {
            match name {
                "href" => return Some(value.clone()),
                "pathname" | "search" | "hash" => {
                    return Some(AbstractValue::Sanitized(AFTER_HOST));
                }
                _ => {}
            }
        }
        let source = without_fallback(source);
        let callee = match source.child_by_field_name("function") {
            Some(callee) => self.text(callee),
            None => self.js_source_call(self.text(source), 0)?,
        };
        (is_guess(value) && !reads_input(callee)).then(|| value.clone())
    }

    /// The call whose answer is `name` in `const [a, name] = await Promise.all([x(), y()])`.
    fn js_awaited_call(&self, pattern: Node<'a>, source: Node<'a>, name: &str) -> Option<&'a str> {
        let all = source.child_by_field_name("function")?;
        let list = source.child_by_field_name("arguments")?.named_child(0)?;
        let same_length = list.named_child_count() == pattern.named_child_count();
        if self.text(all) != "Promise.all" || list.kind() != "array" || !same_length {
            return None;
        }
        let names: Vec<Node<'a>> = pattern.named_children(&mut pattern.walk()).collect();
        let calls: Vec<Node<'a>> = list.named_children(&mut list.walk()).collect();
        let at = names.iter().position(|part| self.text(*part) == name)?;
        let callee = calls.get(at)?.child_by_field_name("function")?;
        Some(self.text(callee))
    }

    /// The call that gives `name` its value in this function. None of its calls hands out input.
    fn js_source_call(&self, text: &str, depth: u8) -> Option<&'a str> {
        // `state?.metadata` comes from where `state` does.
        let name = text.split(['.', '?']).next().unwrap_or("").trim();
        let member = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '?');
        if depth > 3 || !is_plain_ident(name) || !text.trim().chars().all(member) {
            return None;
        }
        let mut found = None;
        for (at, _) in self.fn_text.match_indices(name) {
            let inside = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
            if self.fn_text[..at].ends_with(inside) {
                continue;
            }
            let rest = self.fn_text[at + name.len()..].trim_start();
            let Some(value) = rest.strip_prefix('=') else {
                continue;
            };
            if value.starts_with(['=', '>']) {
                continue;
            }
            let value = value.trim_start().trim_start_matches("await ").trim_start();
            let end = value.find(|c: char| !member(c)).unwrap_or(value.len());
            let callee = &value[..end];
            if !callee
                .split('.')
                .all(|part| is_plain_ident(part.trim_end_matches('?')))
            {
                return None;
            }
            found = if value[end..].starts_with('(') {
                Some(callee).filter(|callee| !reads_input(callee))
            } else {
                self.js_source_call(callee, depth + 1)
            };
            found?;
        }
        found
    }

    /// Writes to a part of an address. True when the variable still holds what is known of it:
    /// `url.pathname = x` can't change the host, `url.host = x` can.
    pub(super) fn js_keeps_address(
        &self,
        left: Node<'a>,
        value: &AbstractValue,
        env: &mut Env,
    ) -> bool {
        if !self.is_js() || left.kind() != "member_expression" {
            return false;
        }
        let field = |name| left.child_by_field_name(name).map(|n| self.text(n));
        let (Some(object), Some(property)) = (field("object"), field("property")) else {
            return false;
        };
        if !is_plain_ident(object) || !is_address(&env.get_var(object)) {
            return false;
        }
        match property {
            "pathname" | "search" | "hash" | "port" => true,
            "host" | "hostname" | "href" | "protocol"
                if value.is_tainted_for(CWE_MASK_REDIRECT) =>
            {
                env.vars.insert(object.to_owned(), AbstractValue::Tainted);
                true
            }
            _ => false,
        }
    }

    /// `url.origin === location.origin` holds: the address is on this site.
    pub(super) fn note_js_same_origin(&self, left: Node<'a>, right: Node<'a>, env: &mut Env) {
        if !self.is_js() {
            return;
        }
        for (url, own) in [(left, right), (right, left)] {
            let own = page_part(self.text(own));
            let url = self.text(url).trim();
            let same_part = [".origin", ".host", ".hostname"]
                .iter()
                .any(|part| own.ends_with(part) && url.ends_with(part));
            if same_part && own.starts_with("location.") && page_part(url) != own {
                env.mark_validated_url(url);
            }
        }
    }

    /// `x.startsWith('/')` holds, so a host in front of `x` ends there.
    pub(super) fn note_js_leading_slash(&self, text: &str, prefix: &AbstractValue, env: &mut Env) {
        let slash = matches!(prefix, AbstractValue::ConstStr(p) if p.starts_with('/'));
        if self.is_js() && slash && env.get_var(text).is_any_tainted() {
            env.mark_checked(text, AFTER_HOST);
        }
    }

    /// `LIST.includes(x)` holds: `x` is one of the values the server listed.
    pub(super) fn mark_js_listed_value(&mut self, call: Node<'a>, value: &str, env: &mut Env) {
        let list = call
            .child_by_field_name("function")
            .filter(|callee| {
                let name = callee.child_by_field_name("property");
                name.is_some_and(|name| matches!(self.text(name), "includes" | "has"))
            })
            .and_then(|callee| callee.child_by_field_name("object"));
        if list.is_some_and(|list| self.is_server_list(list, env)) {
            env.mark_listed_value(value);
        }
    }

    /// `FIELDS`, `config.hosts`, `['a', 'b']`: a list that isn't input. For a text, `includes`
    /// would only say that `x` is a part of it.
    pub(super) fn is_server_list(&mut self, mut list: Node<'a>, env: &mut Env) -> bool {
        while matches!(list.kind(), "parenthesized_expression" | "as_expression") {
            let Some(inner) = list.named_child(0) else {
                return false;
            };
            list = inner;
        }
        let name = self.text(list).rsplit('.').next().unwrap_or("");
        let lower = name.to_ascii_lowercase();
        let plural = lower.ends_with('s') && !lower.ends_with("ss") && !lower.ends_with("us");
        let named = is_plain_ident(name)
            && (plural
                || ["list", "set", "map", "array"]
                    .iter()
                    .any(|end| lower.ends_with(end)));
        (named || list.kind() == "array") && !self.eval_expr(list, env).is_any_tainted()
    }

    /// `slugPattern.test(x)` holds, with a pattern that another file defines for this check.
    pub(super) fn trust_js_pattern(&self, pattern: &str, value: &str, env: &mut Env) {
        let name = pattern.rsplit('.').next().unwrap_or(pattern);
        let name = name.to_ascii_lowercase();
        let named = ["pattern", "regex", "regexp", "_re"]
            .iter()
            .any(|end| name.ends_with(end));
        // An address or a mail name may hold quotes, slashes and more.
        let loose = [
            "invalid",
            "unsafe",
            "forbidden",
            "blocked",
            "bad",
            "mail",
            "url",
            "uri",
            "html",
        ];
        let loose = loose.iter().any(|word| name.contains(word));
        let here = pattern.starts_with("this.")
            || ["const", "let", "var"].iter().any(|word| {
                let set = format!("{word} {pattern}");
                self.source
                    .split(set.as_str())
                    .skip(1)
                    .any(|rest| rest.starts_with([' ', ':', '=']))
            });
        if self.is_js() && named && !loose && !here {
            env.mark_passed_check(value, FULLY_CHECKED & !URL_CHECKED);
        }
    }

    /// `isPathInside(base, path.resolve(ROOT, name))` holds: `name` can't leave the folder.
    pub(super) fn mark_js_resolved_path(&self, arg: Node<'a>, env: &mut Env) {
        if !self.is_js() || arg.kind() != "call_expression" {
            return;
        }
        let callee = arg
            .child_by_field_name("function")
            .map_or("", |callee| self.text(callee));
        if matches!(callee, "path.resolve" | "path.join" | "resolve" | "join") {
            for part in self.raw_arg_texts(arg.child_by_field_name("arguments")) {
                env.mark_local_path(part);
            }
        }
    }

    /// This file runs in the browser, where a request comes from the visitor's own machine and not
    /// from the server's network.
    pub(super) fn is_browser_code(&self) -> bool {
        let signs = [
            "document.",
            "window.",
            "localStorage.",
            "sessionStorage.",
            "credentials: 'same-origin'",
            "credentials: \"same-origin\"",
        ];
        let page = signs.iter().any(|sign| self.source.contains(sign));
        let server = self.source.contains("getServerSideProps")
            || self.file_ctx.imports.iter().any(|module| {
                module.starts_with("node:")
                    || matches!(
                        module.as_str(),
                        "express"
                            | "fastify"
                            | "hono"
                            | "koa"
                            | "http"
                            | "https"
                            | "fs"
                            | "next"
                            | "next/server"
                            | "next/headers"
                            | "electron"
                            | "puppeteer"
                            | "playwright"
                            | "jsdom"
                    )
            });
        self.is_js() && page && !server
    }
}

#[cfg(test)]
mod tests {
    use super::super::polyglot::{analyze_poly_source, PolyLang};
    use super::*;

    /// Lines with a finding of this kind, for a file with these lines.
    fn hits(cwe: &str, lines: &[&str]) -> Vec<u64> {
        let source = lines.join("\n");
        let mut found: Vec<u64> = analyze_poly_source(PolyLang::TypeScript, &source, None, false)
            .expect("parse")
            .iter()
            .flat_map(|(_, analysis)| &analysis.detected_sinks)
            .filter(|sink| sink.cwe == cwe)
            .map(|sink| sink.line)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn a_function_with_fixed_answers_hands_out_no_input() {
        let app = [
            "function label(kind) {",
            "  if (kind === 'a') return 'First';",
            "  return kind ? 'Other' : null;",
            "}",
            "function echo(kind) {",
            "  if (kind === 'a') return 'First';",
            "  return kind;",
            "}",
            "app.get('/x', (req, res) => {",
            "  if (a) return res.send('<b>' + label(req.query.kind));",
            "  return res.send('<b>' + echo(req.query.kind));",
            "});",
        ];
        assert_eq!(hits("CWE-79", &app), [11]);
    }

    #[test]
    fn a_page_that_loads_itself_again_stays_here() {
        let page = [
            "export function reload() {",
            "  window.location.replace(window.location.href.split('?')[0]);",
            "  window.location.assign(window.location.toString());",
            "  window.location.href = '#' + window.location.hash.slice(2);",
            "  window.location.href = window.location.pathname.split('/ui')[0];",
            "  window.location.replace(window.location.hash.slice(1));",
            "  window.location.href = window.location.hash.slice(1).split('/ui')[0];",
            "}",
        ];
        assert_eq!(hits("CWE-601", &page), [6, 7]);
    }

    #[test]
    fn a_function_of_this_file_can_be_called_like_a_global_one() {
        let own = [
            "function fetch(name) {",
            "  return store.load(name);",
            "}",
            "app.get('/x', (req, res) => {",
            "  return fetch(req.query.name);",
            "});",
        ];
        assert_eq!(hits("CWE-918", &own), [0u64; 0]);
        let follows = [
            "function readFile(name) {",
            "  return fs.readFileSync(name);",
            "}",
            "app.get('/x', (req, res) => {",
            "  return readFile(req.query.name);",
            "});",
        ];
        assert_eq!(hits("CWE-22", &follows), [2]);
        let worker = [
            "export default {",
            "  async fetch(req) {",
            "    return fetch(req.query.name);",
            "  },",
            "};",
        ];
        assert_eq!(hits("CWE-918", &worker), [3]);
    }

    #[test]
    fn a_file_that_keeps_things_in_the_browser_sends_the_visitors_requests() {
        let file = |first: &str| {
            let route = [
                first,
                "app.get('/x', (req, res) => {",
                "  return fetch(req.query.name);",
                "});",
            ];
            hits("CWE-918", &route)
        };
        assert_eq!(file("const t = localStorage.getItem('t');"), [0u64; 0]);
        assert_eq!(file("const t = storage.getItem('t');"), [3]);
    }

    #[test]
    fn a_parsed_url_keeps_the_host_of_its_base() {
        let route = [
            "export async function GET(req) {",
            "  const next = req.nextUrl.searchParams.get('next');",
            "  if (a) return NextResponse.redirect(new URL('/billing', req.nextUrl.origin));",
            "  if (b) return NextResponse.redirect(new URL(`/u/${next}`, req.url));",
            "  if (c) return NextResponse.redirect(new URL(next, req.url));",
            "  if (d) return NextResponse.redirect(new URL('/x', next));",
            "  if (e) return NextResponse.redirect(new URL(next));",
            "  await fetch(req.nextUrl);",
            "  await fetch(new URL(next, req.nextUrl));",
            "  return NextResponse.redirect(new URL(next, base()).toString());",
            "}",
        ];
        assert_eq!(hits("CWE-601", &route), [5, 6, 7, 10]);
        assert_eq!(hits("CWE-918", &route), [9]);
    }

    #[test]
    fn changing_the_path_of_an_address_keeps_its_host() {
        let route = [
            "export function middleware(req) {",
            "  const path = req.nextUrl.clone();",
            "  path.pathname = req.nextUrl.searchParams.get('p');",
            "  if (a) return NextResponse.redirect(path);",
            "  const host = req.nextUrl.clone();",
            "  host.pathname = '/x';",
            "  host.host = req.nextUrl.searchParams.get('h');",
            "  return NextResponse.redirect(host);",
            "}",
        ];
        assert_eq!(hits("CWE-601", &route), [8]);
    }

    #[test]
    fn the_query_of_an_address_is_still_input() {
        let route = [
            "export async function GET(request) {",
            "  const url = new URL(request.url);",
            "  await db.query('SELECT ' + url.searchParams.get('q'));",
            "  await db.query('SELECT ' + url.pathname);",
            "  await db.query('SELECT ' + url.origin);",
            "  return run(url);",
            "}",
            "function run(url) {",
            "  return db.query('SELECT ' + url.search);",
            "}",
        ];
        assert_eq!(hits("CWE-89", &route), [3, 4, 5, 9]);
    }

    #[test]
    fn the_host_of_a_request_is_fixed_for_visitors_only() {
        let route = [
            "export async function GET(request) {",
            "  const url = new URL(request.url);",
            "  const { origin } = new URL(request.url);",
            "  const next = url.searchParams.get('next');",
            "  if (a) return NextResponse.redirect(`${url.origin}/login?next=${next}`);",
            "  if (b) return NextResponse.redirect(`${origin}/login?next=${next}`);",
            "  if (c) return NextResponse.redirect(`${origin}${next}`);",
            "  if (d) return NextResponse.redirect(url.origin + '/login?next=' + next);",
            "  const options = { host: url.hostname };",
            "  return http.request(options);",
            "}",
        ];
        assert_eq!(hits("CWE-601", &route), [7]);
        assert_eq!(hits("CWE-918", &route), [10]);
    }

    #[test]
    fn a_browser_starts_api_flows_on_its_own_origin() {
        let page = [
            "export function connect(id) {",
            "  const url = new URL(`/api/auth/${id}`, window.location.origin);",
            "  url.searchParams.set('back', window.location.pathname);",
            "  window.location.href = url.toString();",
            "  const other = new URL(window.location.hash.slice(1), window.location.origin);",
            "  window.location.href = other.toString();",
            "}",
        ];
        assert_eq!(hits("CWE-601", &page), [6]);
    }

    #[test]
    fn a_request_path_behind_a_prefix_stays_on_the_site() {
        let app = [
            "app.use((req, res) => {",
            "  const lower = req.path.replace('/A', () => `/${req.params.a}`);",
            "  if (a) return res.redirect(`${config.get('prefix')}${lower}`);",
            "  if (b) return res.redirect(req.originalUrl);",
            "  if (c) return res.redirect(prefix + req.query.next);",
            "  const rest = req.originalUrl.replace(prefix, '');",
            "  if (rest.startsWith('//')) {",
            "    return res.redirect(prefix + rest.replace(/^\\/+/, '/'));",
            "  }",
            "  return res.redirect(prefix + rest);",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [4, 5, 10]);
    }

    #[test]
    fn a_match_holds_only_what_its_pattern_allows() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const topic = req.query.p.match(/^\\/topic\\/(\\d+)\\/(.*)/);",
            "  if (a) return res.redirect(prefix + topic[0]);",
            "  if (b) return res.redirect(prefix + topic[2]);",
            "  if (c) return cp.exec('show ' + topic[1]);",
            "  if (d) return cp.exec('show ' + topic[2]);",
            "  return res.redirect(req.query.p.match(/to=(.*)/)[1]);",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [4, 7]);
        assert_eq!(hits("CWE-78", &app), [6]);
    }

    #[test]
    fn capture_groups_and_fixed_starts_are_read_from_the_pattern() {
        let pattern = r"^\/a\-b\/(?:x|y)(?<id>\d+)([(]\w)";
        assert_eq!(capture_group(pattern, 1), Some(r"\d+"));
        assert_eq!(capture_group(pattern, 2), Some(r"[(]\w"));
        assert_eq!(capture_group(pattern, 3), None);
        assert_eq!(fixed_start(pattern).as_deref(), Some("/a-b/"));
        assert_eq!(fixed_start(r"^\/ab?c").as_deref(), Some("/a"));
        assert_eq!(fixed_start(r"^\/a|b"), None);
        assert_eq!(fixed_start(r"\/a"), None);
    }

    #[test]
    fn patterns_that_no_prototype_key_matches() {
        for good in [r"\d+$", r"^pf_", r"^epf\d+$"] {
            assert!(excludes_prototype_keys(good), "{good}");
        }
        for open in [r"^pro", r"^\w+$", r"pf_", r"^pf_|x", r"^_"] {
            assert!(!excludes_prototype_keys(open), "{open}");
        }
    }

    #[test]
    fn a_value_from_a_list_of_the_server_is_no_free_text() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const name = req.query.name;",
            "  if (!drivers.includes(name)) throw new Error('unknown');",
            "  fs.readFileSync(`./drivers/${name}`);",
            "  const other = req.query.other;",
            "  if (!title.includes(other)) throw new Error('unknown');",
            "  fs.readFileSync(`./drivers/${other}`);",
            "});",
        ];
        assert_eq!(hits("CWE-22", &app), [7]);
    }

    #[test]
    fn checks_from_another_file_count_by_their_name() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const theme = req.params.theme;",
            "  if (!themePattern.test(theme)) return next();",
            "  fs.readFileSync(path.join(root, theme));",
            "  const page = req.params.page;",
            "  if (!invalidPattern.test(page)) return next();",
            "  fs.readFileSync(path.join(root, page));",
            "});",
        ];
        assert_eq!(hits("CWE-22", &app), [7]);
    }

    #[test]
    fn a_check_of_the_resolved_path_covers_its_name() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const name = req.params.name;",
            "  if (a) return fs.readFileSync(path.join(ROOT, name));",
            "  if (!isPathInside(path.resolve(ROOT, name), ROOT)) return next();",
            "  fs.readFileSync(path.join(ROOT, name));",
            "});",
        ];
        assert_eq!(hits("CWE-22", &app), [3]);
    }

    #[test]
    fn helpers_of_the_file_that_fix_or_check_an_address() {
        let file = [
            "function listHref({ query }) {",
            "  const params = new URLSearchParams({ q: query });",
            "  return `/contacts?${params}`;",
            "}",
            "const login = (path) => `${ROUTES.LOGIN}?next=${encodeURIComponent(path)}`;",
            "function toHref(path) {",
            "  return `${path}?x=1`;",
            "}",
            "export function safeUrl(to) {",
            "  const parsed = new URL(to, base);",
            "  return parsed.origin === base ? to : null;",
            "}",
            "function safeLink(to) {",
            "  return to.trim();",
            "}",
            "export function handle(req, res) {",
            "  const next = req.query.next;",
            "  if (a) return res.redirect(listHref({ query: next }));",
            "  if (b) return res.redirect(login(next));",
            "  if (c) return res.redirect(toHref(next));",
            "  if (d) return res.redirect(safeUrl(next));",
            "  return res.redirect(safeLink(next));",
            "}",
        ];
        assert_eq!(hits("CWE-601", &file), [20, 22]);
    }

    #[test]
    fn an_answer_taken_apart_is_still_a_guess() {
        let page = [
            "async function connect() {",
            "  const { url } = await askProvider({ back: window.location.hash });",
            "  window.location.assign(url);",
            "  const { to } = parseHash(window.location.hash);",
            "  window.location.assign(to);",
            "}",
        ];
        assert_eq!(hits("CWE-601", &page), [5]);
    }

    #[test]
    fn a_same_origin_check_clears_the_address() {
        let page = [
            "async function load() {",
            "  const to = new URL(window.location.hash.slice(1));",
            "  if (a) return window.location.assign(to.href);",
            "  if (to.origin !== window.location.origin) return null;",
            "  return window.location.assign(to.href);",
            "}",
        ];
        assert_eq!(hits("CWE-601", &page), [3]);
    }

    #[test]
    fn a_request_from_the_browser_is_no_server_side_request() {
        let page = [
            "import { api } from './api';",
            "export function load() {",
            "  return fetch(window.location.hash.slice(1));",
            "}",
        ];
        assert!(hits("CWE-918", &page).is_empty());
        let server = [
            "import express from 'express';",
            "app.get('/x', async (req, res) => {",
            "  const text = await fetch(req.query.url);",
            "  res.json(await run(() => window.title, text));",
            "});",
        ];
        assert_eq!(hits("CWE-918", &server), [3]);
    }

    #[test]
    fn fixed_starts_of_other_shapes() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const q = qs.stringify(req.query);",
            "  if (a) return res.redirect(`${req.api ? '/api' : ''}/world?${q}`);",
            "  if (b) return res.redirect(`../${encodeURIComponent(req.params.pad)}`);",
            "  if (c) return res.redirect(`mailto:?subject=${req.query.s}`);",
            "  return res.redirect(`${req.query.host}/world?${q}`);",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [6]);
        // Still a constant, which settles findings of other scanners.
        let source =
            "function f(res, dev) {\n  return res.redirect(`${dev ? '/a' : '/b'}/list`);\n}\n";
        let found = analyze_poly_source(PolyLang::JavaScript, source, None, false).expect("parse");
        assert!(found
            .iter()
            .flat_map(|(_, analysis)| &analysis.line_sink_args)
            .any(|((line, _), args)| *line == 2 && args.contains(&AbstractValue::Clean)));
    }

    #[test]
    fn a_rewritten_route_stays_on_the_site() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const to = req.path.replace(/^\\/share/, '/s');",
            "  if (a) return res.redirect(to + new URL(req.url, site).search);",
            "  if (b) return res.redirect(req.url.replace(/^(\\/api)?\\/me/, () => `/user/${slug}`));",
            "  if (c) return res.redirect(req.url.replace(/^\\/+/, '/'));",
            "  if (d) return res.redirect(req.url.replace(/share/, '/s'));",
            "  if (e) return res.redirect(req.query.to.replace(/^\\/share/, '/s'));",
            "  return res.redirect(req.url.replace(/^\\/api/, ''));",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [6, 7, 8]);
        let page = [
            "function move(team) {",
            "  const { pathname } = window.location;",
            "  window.location.href = `${team.url}${pathname}`;",
            "  const { hash } = window.location;",
            "  window.location.href = hash;",
            "}",
        ];
        assert_eq!(hits("CWE-601", &page), [5]);
    }

    #[test]
    fn answers_looked_up_with_input_are_no_input() {
        let app = [
            "app.get('/x', async (req, res) => {",
            "  const [seen, path] = await Promise.all([canRead(req.query.id), postPath(req.query.id)]);",
            "  if (a) return res.redirect(path);",
            "  const [query] = await Promise.all([parseQuery(req.query.id)]);",
            "  if (b) return res.redirect(query);",
            "  let token;",
            "  try {",
            "    token = verifyToken(req.cookies.login, secret);",
            "  } catch (e) {",
            "    return res.sendStatus(400);",
            "  }",
            "  const { back } = token;",
            "  if (c) return res.redirect(back);",
            "  const { next } = req.cookies;",
            "  return res.redirect(next);",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [5, 15]);
    }

    #[test]
    fn a_value_replaced_or_the_function_left_is_no_input() {
        let app = |rescue: &str| {
            let lines = [
                "app.post('/x', async (req, res) => {",
                "  let to = req.body.to;",
                "  try {",
                "    to = resolveTarget(to);",
                "  } catch (e) {",
                rescue,
                "  }",
                "  return res.redirect(to);",
                "});",
            ];
            hits("CWE-601", &lines)
        };
        assert!(app("    throw new Error('no');").is_empty());
        assert_eq!(app("    log(e);"), [8]);
    }

    #[test]
    fn a_site_check_and_a_created_object_are_no_open_redirect() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  const to = req.query.to;",
            "  if (isSiteUrl(to)) return res.redirect(to);",
            "  if (isLongUrl(to)) return res.redirect(to);",
            "  return next();",
            "});",
            "app.post('/x', (req, res) => {",
            "  res.status(201);",
            "  res.set('Location', req.body.name);",
            "});",
            "app.post('/y', (req, res) => {",
            "  res.status(302);",
            "  res.set('Location', req.body.name);",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [4, 13]);
        for name in ["utils.isSiteUrl", "isSameOrigin", "isInternalLink"] {
            assert!(checks_own_site(name), "{name}");
        }
        for name in ["isUrl", "isExternalLink", "siteUrl", "isSameUser"] {
            assert!(!checks_own_site(name), "{name}");
        }
    }

    #[test]
    fn a_browser_reads_a_backslash_as_a_slash() {
        let page = |extra: &str| {
            let check = format!("  if (to.startsWith('/') && !to.startsWith('//'){extra}) {{");
            let lines = [
                "function done() {",
                "  const to = new URLSearchParams(window.location.search).get('to');",
                check.as_str(),
                "    window.location.href = to;",
                "  }",
                "}",
            ];
            hits("CWE-601", &lines)
        };
        assert_eq!(page(""), [4]);
        assert!(page(" && !to.includes('\\\\')").is_empty());
    }

    #[test]
    fn only_a_sandbox_without_scripts_counts() {
        assert!(is_sandboxed(
            "res.setHeader('Content-Security-Policy', 'sandbox')"
        ));
        for open in [
            "res.setHeader('Content-Security-Policy', 'sandbox allow-scripts')",
            "res.setHeader('Content-Security-Policy', \"default-src 'self'\")",
            "res.send('sandbox')",
        ] {
            assert!(!is_sandboxed(open), "{open}");
        }
    }

    #[test]
    fn only_text_is_a_page() {
        let app = [
            "app.get('/a', async (req, res) => {",
            "  const { page, name } = req.query;",
            "  const answer = { page, name };",
            "  if (a) return res.send(answer);",
            "  if (b) return res.send(name ? { name } : { page });",
            "  const list: string[] = [name];",
            "  if (c) return res.send(list);",
            "  const text = `<b>${name}`;",
            "  if (d) return res.send(text);",
            "  if (e) return res.send(name ? name : { page });",
            "  res.send(answer.name);",
            "});",
        ];
        assert_eq!(hits("CWE-79", &app), [9, 10, 11]);
    }

    #[test]
    fn a_method_of_another_file_with_the_name_of_one_here() {
        let app = [
            "import * as store from './store';",
            "const own = {",
            "  load(name) { return name; },",
            "};",
            "async function save(req, res) {",
            "  const saved = await store.save(req.body.text);",
            "  res.send(saved);",
            "}",
            "async function load(req, res) {",
            "  const text = await own.load(req.body.text);",
            "  res.send(text);",
            "}",
        ];
        assert_eq!(hits("CWE-79", &app), [11]);
    }

    #[test]
    fn an_entity_name_is_no_sql() {
        let app = [
            "app.get('/a', async (req, res) => {",
            "  const uid = req.params.uid;",
            "  await strapi.db.query(uid).findOne({ where: { id: 1 } });",
            "  await db.query(uid);",
            "  await db.query({ text: 'SELECT 1', values: [uid] });",
            "  const options = { text: 'SELECT $1', values: [uid] };",
            "  await db.query(options);",
            "  await db.query(`SELECT * FROM ${uid}`);",
            "  const built = { text: `SELECT * FROM ${uid}` };",
            "  await db.query(built);",
            "  const text = req.query.text;",
            "  const given = { text };",
            "  await db.query(given);",
            "});",
        ];
        assert_eq!(hits("CWE-89", &app), [4, 8, 10, 13]);
    }

    #[test]
    fn text_after_a_built_address_keeps_its_host() {
        let app = [
            "import { loginUrl } from './sso';",
            "app.get('/a', (req, res) => {",
            "  let to = loginUrl(req.query.team);",
            "  if (a) return res.redirect(to + '&state=' + encodeURIComponent(req.query.state));",
            "  if (b) return res.redirect(to + req.query.state);",
            "  to += `&state=${encodeURIComponent(req.query.state)}`;",
            "  if (c) return res.redirect(to);",
            "  res.redirect(req.query.to + '&a=1');",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [5, 8]);
    }

    #[test]
    fn a_page_address_of_sveltekit_is_a_fixed_base() {
        let page = [
            "import { redirect } from '@sveltejs/kit';",
            "export const load = async ({ url }) => {",
            "  const next = new URL('/login', url.origin);",
            "  next.searchParams.set('back', url.searchParams.get('back'));",
            "  if (a) redirect(302, next.toString());",
            "  const other = new URL(url.searchParams.get('back'), url.origin);",
            "  redirect(302, other.toString());",
            "};",
        ];
        assert_eq!(hits("CWE-601", &page), [7]);
    }

    #[test]
    fn the_fragment_stays_on_the_page() {
        let page = [
            "function open() {",
            "  const mark = window.location.hash;",
            "  if (a) window.location.replace(mark);",
            "  if (b) window.location.replace(location.hash);",
            "  const to = new URLSearchParams(location.search).get('to');",
            "  window.location.replace(to);",
            "}",
        ];
        assert_eq!(hits("CWE-601", &page), [6]);
    }

    #[test]
    fn a_path_that_another_object_looked_up() {
        let app = [
            "import { icons } from './icons';",
            "app.get('/a/:name', async (req, res) => {",
            "  if (a) return res.sendFile(await icons.find(req.params.name));",
            "  if (b) return res.sendFile(await icons.filePath(req.params.name));",
            "  if (c) return res.sendFile(req.params.name);",
            "  if (d) return res.sendFile(await icons.find(req.params.fileName));",
            "});",
        ];
        assert_eq!(hits("CWE-22", &app), [4, 5, 6]);
    }

    #[test]
    fn a_function_that_builds_on_the_configured_address() {
        let app = [
            "import { WEBAPP_URL } from './settings';",
            "const failed = (message) => {",
            "  const url = new URL('/auth/error', WEBAPP_URL);",
            "  url.searchParams.set('message', message);",
            "  return url.toString();",
            "};",
            "const moved = (host) => {",
            "  const url = new URL('/auth/error', WEBAPP_URL);",
            "  url.host = host;",
            "  return url.toString();",
            "};",
            "app.get('/a', (req, res) => {",
            "  if (a) return res.redirect(failed(req.query.message));",
            "  res.redirect(moved(req.query.host));",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [14]);
    }

    #[test]
    fn options_for_a_request_are_not_a_request() {
        let app = [
            "export async function call({ url, cookie, method, body }: { url: string; method: string }) {",
            "  return fetch(url, { method, body });",
            "}",
            "export async function handle({ url, cookie, method, body }: Incoming) {",
            "  return fetch(url, { method, body });",
            "}",
            "export async function pick({ params: { url } }: { params: { url: string } }) {",
            "  return fetch(url);",
            "}",
            "type Call = { url: string; method: string };",
            "async function run(request: Call) {",
            "  return fetch(request.url);",
            "}",
            "async function read(request: Request) {",
            "  return fetch(request.url);",
            "}",
        ];
        assert_eq!(hits("CWE-918", &app), [5, 8, 15]);
    }

    #[test]
    fn one_part_of_an_answer_is_part_of_it() {
        let app = [
            "app.get('/a', async (req, res) => {",
            "  const state = await flows.find(req.query.state);",
            "  const { url } = state.metadata ?? {};",
            "  if (url) return res.redirect(url);",
            "  const sent = await readQuery(req.query);",
            "  const { to } = sent.metadata ?? {};",
            "  res.redirect(to);",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [7]);
    }

    #[test]
    fn a_function_answers_what_its_store_does() {
        let app = [
            "const load = async (id) => {",
            "  const found = await store.find(id);",
            "  return found;",
            "};",
            "const same = (id) => {",
            "  return id;",
            "};",
            "app.get('/a', async (req, res) => {",
            "  if (a) return res.redirect(await load(req.query.id));",
            "  res.redirect(same(req.query.id));",
            "});",
        ];
        assert_eq!(hits("CWE-601", &app), [10]);
    }
}
