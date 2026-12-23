//! Redirects whose target the maker of a link can't choose.

use super::super::{Sources, NOT_READ};
use super::markup::{closing, is_text, split_top, whole_call};
use super::{
    arguments, assigned, names, names_any, origin, origin_with, proof, Function, REQUEST_READS,
};

const OWN_HOST: &str =
    "The target is built from the host this request came to. Another site cannot choose it for a visitor.";
const OWN_ADDRESS: &str =
    "The target starts with an address from the server's own code or settings, so a visitor stays on that host.";
const OWN_HEADERS: &str =
    "The target is built from request headers. The maker of a link cannot set those for a visitor.";
const CHECKED_TARGET: &str =
    "A function that is named as a check, or looks at the host, gets the target before the redirect.";
/// Packages and conversions whose result is made of the arguments.
pub(super) const KNOWN_CALLS: &[&str] = &[
    "strings", "bytes", "fmt", "path", "filepath", "url", "net", "strconv", "html", "template",
    "string", "byte", "append", "make", "len",
];
/// Reads of one part of the path.
const PATH_PARTS: &[&str] = &[".PathValue(", ".Param(", "Vars(", "URLParam"];
/// Names of functions that hand back a target from the request.
const TARGET_NAMES: &[&str] = &[
    "next", "return", "referer", "referrer", "back", "continue", "goto", "previous",
];
/// Names of the program's settings.
const SETTINGS: &[&str] = &["conf", "cfg", "setting", "option", "opts"];
const ADDRESS_NAMES: &[&str] = &["url", "host", "base", "origin", "addr", "domain"];
/// Words of a function that checks its argument.
const CHECKS: &[&str] = &["check", "verif", "clean", "local"];
/// Words that promise a checked result.
const PROMISES: &[&str] = &["safe", "valid", "sanitiz", "allow", "trusted"];
/// Words that hold one of these by chance or say the opposite.
const NO_CHECKS: &[&str] = &[
    "unsafe",
    "invalid",
    "untrusted",
    "locale",
    "localiz",
    "checkout",
];
const REDIRECTS: &[&str] = &["redirect", "url", "uri", "link", "target"];
/// What stands before the path of an address.
const HOST_PARTS: &[&str] = &["host", "scheme", "proto", "domain"];

/// The target of `http.Redirect` starts with a configured address, or comes from the request's own
/// host, or from a function nobody read that got at most the request's path.
pub(super) fn note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let function = Function::around(src, path, line)?;
    let call = function.statement(function.at);
    let args = arguments(&call, "http.Redirect(")?;
    let (request, target) = (*args.get(1)?, *args.get(2)?);
    if starts_at_own_address(&function, target, request) {
        return Some(OWN_ADDRESS);
    }
    let raw = function.raw(src, path, line).join("\n");
    let code = &function.code[..=function.at];
    // `u.Host = host` decides where `u.String()` leads.
    let root = target.split('.').next().unwrap_or(target);
    let mut parts = assigned(code, &format!("{root}.Host"));
    parts.push(target.to_owned());
    let mut checked = false;
    let all_reads = origin_with(code, &parts.join("\n"), |value| {
        let kept = without_checked(src, path, value);
        checked |= kept != value;
        kept
    });
    let from = without_headers(&raw, &all_reads, request);
    let mut reads = REQUEST_READS
        .iter()
        .filter(|read| from.contains(**read))
        .peekable();
    if reads.peek().is_some()
        && !(reads.all(|read| PATH_PARTS.contains(read)) && is_looked_up(code, target))
    {
        return None;
    }
    let head = function.signature();
    let receiver = function.receiver();
    let all = code.join("\n");
    for (at, name) in names(&from) {
        let rest = &from[at + name.len()..];
        if name == request {
            // The whole request went to another function.
            let whole = !rest.starts_with('.');
            if whole && !enclosing_call(&from[..at]).is_some_and(|f| reads_no_target(src, path, f))
            {
                return None;
            }
            continue;
        }
        let is_package = KNOWN_CALLS.contains(&name) || name == "http";
        if Some(name) == receiver || name == args[0] || (is_package && rest.starts_with(['.', '(']))
        {
            continue;
        }
        let ty = function.parameter_type(name).unwrap_or_default();
        let is_helper = is_object(&ty) || (checked && names_any(name, &[HOST_PARTS]));
        let from_caller = super::uses(&head, name) && assigned(code, name).is_empty();
        // `decoder.Decode(&form)`
        let filled = [',', ')']
            .iter()
            .any(|end| all.contains(&format!("&{name}{end}")));
        if filled || (from_caller && !is_helper && ty != "context.Context") {
            return None;
        }
    }
    if checked && !from.contains(".URL.Path") {
        return Some(CHECKED_TARGET);
    }
    if from.contains(&format!("{request}.Host")) {
        return Some(OWN_HOST);
    }
    if from != all_reads {
        return Some(OWN_HEADERS);
    }
    let unread = names(&from).iter().any(|(at, name)| {
        let rest = &from[*at..];
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
            .unwrap_or(rest.len());
        rest[end..].starts_with('(') && *name != request && !KNOWN_CALLS.contains(name)
    });
    unread.then_some(NOT_READ)
}

/// Where the redirect at the finding leads: `http.Redirect`, `c.Redirect` or a `Location` header.
fn target_of(src: &mut Sources<'_>, path: &str, line: u64, function: &Function) -> Option<String> {
    let call = function.statement(function.at);
    let (args, place) = if let Some(args) = arguments(&call, "http.Redirect(") {
        (args, 2)
    } else if src.line(path, line).contains("\"Location\"") {
        (arguments(&call, ".Set(")?, 1)
    } else {
        (arguments(&call, ".Redirect(")?, 1)
    };
    args.get(place).map(|target| (*target).to_owned())
}

/// `r` in `r.URL.Path`: the path this request asked for.
pub(super) fn own_path<'e>(function: &Function, expr: &'e str) -> Option<&'e str> {
    const READS: &[&str] = &[
        ".URL.String()",
        ".URL.Path",
        ".URL.RequestURI()",
        ".URL.EscapedPath()",
        ".RequestURI",
    ];
    let request = READS.iter().find_map(|read| expr.strip_suffix(*read))?;
    let given = format!("{request} *http.Request");
    let is_request =
        request.ends_with(".Request") || function.code.iter().any(|l| l.contains(&given));
    let is_chain = request
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
    (is_chain && is_request).then_some(request)
}

/// The target is the path of this request, maybe with more behind it: `r.URL.Path + "/"`. Or that
/// path only follows an address the request has no part in: `base + r.RequestURI`.
pub(super) fn keeps_own_path(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let Some(target) = target_of(src, path, line, &function) else {
        return false;
    };
    let code = &function.code[..=function.at];
    let mut values = base_values(code, &target);
    if values.is_empty() {
        values.push(target);
    }
    values.iter().all(|value| {
        let parts = split_top(value.trim(), '+');
        if own_path(&function, parts[0]).is_some() {
            return true;
        }
        let next = parts.get(1).and_then(|next| own_path(&function, next));
        next.is_some_and(|request| {
            let root = request.split('.').next().unwrap_or(request);
            !is_text(parts[0]) && !super::uses(&origin(code, parts[0]), root)
        })
    })
}

/// The target starts with a value that whoever makes a link can set, and that value goes straight
/// into the redirect.
pub(super) fn follows_link(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(function) = Function::around(src, path, line).map(Function::without_other_handlers)
    else {
        return false;
    };
    let Some(target) = target_of(src, path, line, &function) else {
        return false;
    };
    starts_with_input(&function.code[..=function.at], &target, 0)
        && proof::shows_input(src, path, line)
}

fn starts_with_input(code: &[String], expr: &str, depth: u8) -> bool {
    const LINK_READS: &[&str] = &[".Query()", ".FormValue(", ".Form.Get(", ".Form["];
    let first = split_top(expr.trim(), '+')[0];
    if LINK_READS.iter().any(|read| first.contains(read)) {
        // `url.QueryEscape(next)` is no address, and the others may put a fixed text in front.
        return !names_any(first, &[&["escape(", "sprint", "join("]]);
    }
    let root = first.split(['.', '(', '[']).next().unwrap_or("");
    if is_text(first) || root.is_empty() || depth > 3 {
        return false;
    }
    let mut values = base_values(code, root);
    // `u.Host = host` decides where `u.String()` leads.
    if first.ends_with(".String()") {
        values.extend(assigned(code, &format!("{root}.Host")));
    }
    values
        .iter()
        .any(|value| starts_with_input(code, value, depth + 1))
}

/// A parameter that does work for the function, such as `store *Store`: no text and no request.
pub(super) fn is_object(ty: &str) -> bool {
    let holds_input = [
        "string",
        "byte",
        "interface",
        "map[",
        "URL",
        "Request",
        "Context",
        "Form",
        "Values",
        "Input",
        "Param",
        "Query",
    ];
    !ty.is_empty() && !holds_input.iter().any(|word| ty.contains(word))
}

/// `code` without the request headers it reads. Of those, a link only decides the Referer.
fn without_headers(raw: &str, code: &str, request: &str) -> String {
    if names_any(raw, &[&["referer"]]) {
        return code.to_owned();
    }
    code.replace(&format!("{request}.Header."), "header.")
}

/// `expr` without the calls that check what they get.
fn without_checked(src: &mut Sources<'_>, path: &str, expr: &str) -> String {
    let mut text = expr.to_owned();
    for _ in 0..4 {
        let call = callees(&text)
            .into_iter()
            .find(|(_, callee)| checks_target(src, path, callee, 0))
            .and_then(|(at, _)| Some(at..=at + closing(&text[at..])?));
        let Some(call) = call else { break };
        text.replace_range(call, "\"\"");
    }
    text
}

/// The names in front of every `(`, with their place.
pub(super) fn callees(code: &str) -> Vec<(usize, &str)> {
    code.match_indices('(')
        .filter_map(|(at, _)| {
            let head = &code[..at];
            let from = head
                .trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'))
                .len();
            (from < at).then(|| (from, &head[from..]))
        })
        .collect()
}

/// `safeRedirect(next)`: when the function is in this file, it has to compare the host, look for
/// `//` or call another such check. A function nobody read has to promise a safe address.
fn checks_target(src: &mut Sources<'_>, path: &str, callee: &str, depth: u8) -> bool {
    let package = callee.split('.').next().unwrap_or(callee);
    let name = callee.rsplit('.').next().unwrap_or(callee);
    if KNOWN_CALLS.contains(&package)
        || !names_any(name, &[CHECKS, PROMISES])
        || names_any(name, &[NO_CHECKS])
    {
        return false;
    }
    let Some(line) = place_of(src, path, name) else {
        return names_any(name, &[PROMISES]) && names_any(name, &[REDIRECTS, TARGET_NAMES]);
    };
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let compares = |l: &String| {
        let l = l.replace(".Host == \"\"", "");
        let checks = [" == ", " != ", "EqualFold(", "Contains("];
        l.contains(".Host") && checks.iter().any(|check| l.contains(check))
    };
    let raw = function.raw(src, path, line);
    if raw.iter().any(|l| l.contains("\"//\"") || compares(l)) {
        return true;
    }
    let body = function.code[1..].join("\n");
    depth < 2
        && callees(&body)
            .into_iter()
            .any(|(_, callee)| checks_target(src, path, callee, depth + 1))
}

/// The line that starts the function `name` in this file.
pub(super) fn place_of(src: &mut Sources<'_>, path: &str, name: &str) -> Option<u64> {
    let head = format!(" {name}(");
    let lines = src.lines(path);
    let place = lines
        .iter()
        .position(|l| l.starts_with("func ") && l.contains(&head))?;
    Some(place as u64 + 1)
}

/// The values of `name`, without what is added to it later.
fn base_values(code: &[String], name: &str) -> Vec<String> {
    let added = format!("{name} += ");
    let kept: Vec<String> = code
        .iter()
        .map(|l| {
            if l.contains(&added) {
                String::new()
            } else {
                l.clone()
            }
        })
        .collect();
    assigned(&kept, name)
}

/// `cfg.BaseURL + "/login"`, `h.baseURL + r.URL.Path`, `loginPath` or a setting alone.
fn starts_at_own_address(function: &Function, target: &str, request: &str) -> bool {
    let code = &function.code[..=function.at];
    let mut values = base_values(code, target);
    if values.is_empty() {
        values.push(target.to_owned());
    }
    let own_path = [
        ".URL.Path",
        ".URL.RequestURI()",
        ".URL.EscapedPath()",
        ".RequestURI",
    ]
    .map(|field| format!("{request}{field}"));
    let is_path = |c: char| matches!(c, '/' | '?' | '#');
    let stays = |next: &str| {
        next.strip_prefix(['"', '`'])
            .is_some_and(|text| text.starts_with(is_path))
            || own_path.iter().any(|path| next == path.as_str())
    };
    // `form.Decode(&target)`
    let filled = [',', ')'].map(|end| format!("&{target}{end}"));
    if code.iter().any(|l| filled.iter().any(|f| l.contains(f))) {
        return false;
    }
    // `target += "?next=" + next`
    let added = format!("{target} += ");
    let is_added_to = code.iter().any(|l| l.contains(&added));
    let mut additions = code.iter().filter_map(|l| l.split_once(&added));
    if !additions.all(|(_, value)| stays(split_top(value.trim(), '+')[0])) {
        return false;
    }
    values.iter().all(|value| {
        // `path.Join(sharesPath, id)` starts with one slash and never with two.
        if let Some(("path.Join", args)) = whole_call(value.trim()) {
            return args.len() > 1 && is_setting(function, args[0], request, 0);
        }
        let mut parts = split_top(value.trim(), '+');
        if parts.len() == 1 && is_text(parts[0]) && !is_added_to {
            return true;
        }
        // `"https://" + host`: the text says nothing about the host.
        if parts.len() > 1 && is_text(parts[0]) && parts[0].len() == 2 {
            parts.remove(0);
        }
        let keeps_host = parts.get(1).is_none_or(|next| stays(next));
        keeps_host && is_setting(function, parts[0], request, 0)
    })
}

/// An address that comes from the program's settings and not from a request.
fn is_setting(function: &Function, expr: &str, request: &str, depth: u8) -> bool {
    let trims = [
        "strings.TrimSuffix(",
        "strings.TrimRight(",
        "strings.TrimSpace(",
    ];
    if let Some(trim) = trims.iter().find(|trim| expr.starts_with(**trim)) {
        let args = arguments(expr, trim);
        return args.is_some_and(|args| is_setting(function, args[0], request, depth));
    }
    let is_chain = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
    };
    let getter = expr.strip_suffix("()");
    let chain = getter.unwrap_or(expr);
    if !is_chain(chain) {
        return false;
    }
    let code = &function.code[..=function.at];
    let Some((owner, field)) = chain.rsplit_once('.') else {
        // A parameter of the function that makes the handler.
        if function.parameter_type(chain).as_deref() == Some("string") {
            let head = function.signature();
            let root = request.split('.').next().unwrap_or("");
            return !names_any(&head, &[&["http.request", "context"]])
                && function.parameter_type(root).is_none();
        }
        let values = base_values(code, chain);
        if values.is_empty() {
            return getter.is_none() && function.is_package_name(chain);
        }
        return getter.is_none()
            && depth < 3
            && values
                .iter()
                .all(|value| is_setting(function, value.trim(), request, depth + 1));
    };
    let root = owner.split('.').next().unwrap_or(owner);
    if REQUEST_READS
        .iter()
        .any(|read| origin(code, root).contains(read))
    {
        return false;
    }
    names_any(owner, &[SETTINGS])
        || (getter.is_none() && function.is_package_value(chain))
        || (function.receiver() == Some(owner) && names_any(field, &[ADDRESS_NAMES]))
}

/// `to, err := store.Link(r.PathValue("id"))`: the part of the path only finds the target.
fn is_looked_up(code: &[String], target: &str) -> bool {
    let values = base_values(code, target);
    !values.is_empty()
        && values.iter().all(|value| {
            let Some((callee, _)) = value.trim().split_once('(') else {
                return false;
            };
            let package = callee.split('.').next().unwrap_or("");
            let name = callee.rsplit('.').next().unwrap_or("");
            let reads = PATH_PARTS
                .iter()
                .any(|read| format!(".{name}(").contains(*read));
            !reads
                && !KNOWN_CALLS.contains(&package)
                && !names_any(name, &[&["decode", "unescape", "parse"], TARGET_NAMES])
        })
}

/// The function whose parentheses are still open at the end of `before`.
fn enclosing_call(before: &str) -> Option<&str> {
    let mut depth = 0;
    for (at, c) in before.char_indices().rev() {
        match c {
            ')' | '}' | ']' => depth += 1,
            '(' | '{' | '[' if depth > 0 => depth -= 1,
            '(' => {
                let head = &before[..at];
                let name =
                    head.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'));
                if name.len() < head.len() {
                    return Some(&head[name.len()..]);
                }
            }
            _ => {}
        }
    }
    None
}

/// `callee` gets the whole request. Its name does not promise a target from it, and when it is in
/// this file it reads nothing a link can set.
fn reads_no_target(src: &mut Sources<'_>, path: &str, callee: &str) -> bool {
    let name = callee.rsplit('.').next().unwrap_or(callee);
    if names_any(name, &[TARGET_NAMES]) {
        return false;
    }
    let Some(line) = place_of(src, path, name) else {
        return true;
    };
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let raw = function.raw(src, path, line).join("\n");
    let mut body = function.code.join("\n");
    for (_, name) in names(&function.signature()) {
        let ty = function.parameter_type(name).unwrap_or_default();
        if ty.contains("http.Request") {
            body = without_headers(&raw, &body, name);
        }
    }
    !REQUEST_READS.iter().any(|read| body.contains(read))
}
