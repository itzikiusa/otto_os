//! Small text helpers shared by the line-based route finders and by callers
//! that only need a method and a path.

use std::collections::HashMap;

/// Longest path accepted as a route.
const MAX_PATH: usize = 240;

pub fn merge_auth_hints(a: Option<&str>, b: Option<&str>) -> Option<String> {
    fn rank(hint: &str) -> u8 {
        match hint {
            "openapi_security" | "auth_middleware_or_annotation" => 3,
            "optional_auth" => 2,
            "explicitly_public" => 1,
            _ => 1,
        }
    }
    match (a, b) {
        (Some(x), Some(y)) => {
            if rank(y) > rank(x) {
                Some(y.to_owned())
            } else {
                Some(x.to_owned())
            }
        }
        (Some(x), None) => Some(x.to_owned()),
        (None, Some(y)) => Some(y.to_owned()),
        (None, None) => None,
    }
}

pub fn normalize_path(prefix: &str, segment: &str) -> Option<String> {
    let seg = segment.trim();
    if seg.is_empty() && prefix.is_empty() {
        return None;
    }
    let combined = if prefix.is_empty() {
        seg.to_owned()
    } else if seg.is_empty() || seg == "/" {
        prefix.to_owned()
    } else {
        format!(
            "{}/{}",
            prefix.trim_end_matches('/'),
            seg.trim_start_matches('/')
        )
    };
    let mut path = if combined.starts_with('/') {
        combined
    } else {
        format!("/{combined}")
    };
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    if path.len() > 1 {
        path = path.trim_end_matches('/').to_owned();
    }
    if path.len() > MAX_PATH || path.contains('\n') || path.contains('\r') || path.contains(' ') {
        return None;
    }
    Some(path)
}

/// A login hint from the text around a route: names such as `requireAuth` or
/// `TokenFilter` say that something checks who is calling.
pub fn detect_auth_hint_from_text(text: &str) -> Option<String> {
    const REQUIRED: &[&str] = &[
        "jwtvalidation",
        "jwtauth",
        "require_auth",
        "requireauth",
        "authenticated",
        "preauthorize",
        "rolesallowed",
        "authmiddleware",
        "auth_middleware",
        "bearerauth",
        "oauth",
        "rbac",
        "verifyjwt",
        "verifytoken",
        "checkauth",
        "withauth",
        "protected",
        "authguard",
        "useguards",
    ];
    let lower = text.to_ascii_lowercase();
    let checks = |name: &&str| {
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        // `authors.Extract` is not about logging in.
        let subject = has(&["token", "jwt", "permission"])
            || (name.contains("auth") && (!name.contains("author") || name.contains("authoriz")));
        let person = has(&["player", "user", "account", "customer", "member", "caller"]);
        (subject && has(&["filter", "middleware", "guard", "extract", "optional"]))
            || (person && name.contains("extract"))
    };
    let names: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
        .filter(checks)
        .collect();
    if lower.contains("optionalauth") || names.iter().any(|n| n.contains("optional")) {
        return Some("optional_auth".to_owned());
    }
    if !names.is_empty() || REQUIRED.iter().any(|m| lower.contains(m)) {
        return Some("auth_middleware_or_annotation".to_owned());
    }
    None
}

pub fn detect_auth_hint(lines: &[&str], idx: usize, extra_context: Option<&str>) -> Option<String> {
    let start = idx.saturating_sub(3);
    let end = (idx + 2).min(lines.len());
    let mut combined = lines[start..end]
        .iter()
        .map(|l| strip_line_comment(l).trim())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(ctx) = extra_context {
        combined.push(' ');
        combined.push_str(ctx);
    }
    detect_auth_hint_from_text(&combined)
}

/// Extract the first quoted string literal (`"..."`, `'...'`, or `` `...` ``) from `input`.
pub fn first_quoted_literal(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' || quote == b'`' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == b'\\' && quote != b'`' {
                    j += 2;
                    continue;
                }
                if bytes[j] == quote {
                    return input.get(start..j);
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

/// Parse an exact quoted string literal (the whole trimmed expression is a single string literal).
pub fn exact_quoted_literal(expr: &str) -> Option<String> {
    let s = expr.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if quote != b'"' && quote != b'\'' && quote != b'`' {
        return None;
    }
    let mut j = 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' && quote != b'`' {
            j += 2;
            continue;
        }
        if bytes[j] == quote {
            if j == bytes.len() - 1 {
                return Some(s[1..j].to_owned());
            }
            return None;
        }
        j += 1;
    }
    None
}

/// Split a `+`-concatenated expression outside of quotes/parens.
pub fn split_top_level(input: &str, sep: u8) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth_paren = 0i32;
    let mut depth_brack = 0i32;
    let mut depth_brace = 0i32;
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'(' => depth_paren += 1,
                b')' => depth_paren -= 1,
                b'[' => depth_brack += 1,
                b']' => depth_brack -= 1,
                b'{' => depth_brace += 1,
                b'}' => depth_brace -= 1,
                _ if b == sep && depth_paren == 0 && depth_brack == 0 && depth_brace == 0 => {
                    parts.push(input[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(input[start..].trim());
    parts
}

/// Extract balanced call arguments from the slice starting right AFTER `(`.
pub fn extract_call_args(after_open_paren: &str) -> Vec<String> {
    let bytes = after_open_paren.as_bytes();
    let mut depth = 1i32;
    let mut in_quote: Option<u8> = None;
    let mut end = bytes.len();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    let inside = &after_open_paren[..end];
    split_top_level(inside, b',')
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// Evaluate a string literal, identifier lookup, or `+`-concatenation against
/// known local and package-level string bindings.
pub fn resolve_string_expr(
    expr: &str,
    local: &HashMap<String, String>,
    pkg: &HashMap<String, String>,
) -> Option<String> {
    string_expr(expr, local, pkg, 0)
}

fn string_expr(
    expr: &str,
    local: &HashMap<String, String>,
    pkg: &HashMap<String, String>,
    depth: u8,
) -> Option<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() || depth > 20 {
        return None;
    }
    if let Some(lit) = exact_quoted_literal(trimmed) {
        return Some(lit);
    }
    // Simple identifier or qualified constant (`pkg.ConstName`)
    if is_identifier(trimmed) {
        if let Some(val) = local.get(trimmed).or_else(|| pkg.get(trimmed)) {
            return Some(val.clone());
        }
        if let Some((_, short)) = trimmed.rsplit_once('.') {
            if let Some(val) = local.get(short).or_else(|| pkg.get(short)) {
                return Some(val.clone());
            }
        }
        return None;
    }
    // String concatenation (`basePath + "/:id/select"`)
    let parts = split_top_level(trimmed, b'+');
    if parts.len() > 1 {
        let mut combined = String::new();
        for part in parts {
            let resolved = string_expr(part, local, pkg, depth + 1)?;
            combined.push_str(&resolved);
        }
        return Some(combined);
    }
    // `fmt.Sprintf("%s/sub", basePath)`
    if let Some(rest) = trimmed.strip_prefix("fmt.Sprintf(") {
        let args = extract_call_args(rest);
        if args.len() >= 2 {
            let fmt_str = string_expr(&args[0], local, pkg, depth + 1)?;
            let mut result = fmt_str;
            for arg in &args[1..] {
                let replacement = string_expr(arg, local, pkg, depth + 1)?;
                let pos = result.find("%s")?;
                result.replace_range(pos..pos + 2, &replacement);
            }
            return Some(result);
        }
    }
    None
}

pub fn strip_line_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'`' && !in_single && !in_double {
            in_backtick = !in_backtick;
        } else if b == b'\'' && !in_double && !in_backtick {
            in_single = !in_single;
        } else if b == b'"' && !in_single && !in_backtick {
            in_double = !in_double;
        } else if !in_single && !in_double && !in_backtick && b == b'/' && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

/// Whether a string can be the path of a route. A leading slash is optional:
/// several frameworks add it themselves.
pub fn looks_like_route_path(raw: &str) -> bool {
    let path = raw.trim();
    !path.is_empty()
        && path.len() <= 200
        && !path.starts_with("//")
        && !path.contains("://")
        && path.chars().all(|c| !c.is_control())
        && !has_space_outside_braces(path)
}

/// Spaces are only right in the rules of a parameter: `{n:int min(1)}`.
fn has_space_outside_braces(path: &str) -> bool {
    let mut depth = 0i32;
    path.chars().any(|c| {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        depth <= 0 && c.is_whitespace()
    })
}

/// The arguments of a call that may continue on the lines after `line`:
/// everything from `from` (just past the opening parenthesis) to the closing one.
pub fn call_text(lines: &[&str], idx: usize, line: &str, from: usize) -> String {
    let mut text = line.get(from..).unwrap_or("").to_owned();
    for next in lines.iter().skip(idx + 1).take(60) {
        if closes_call(&text) {
            break;
        }
        text.push(' ');
        text.push_str(strip_line_comment(next).trim());
    }
    text
}

fn closes_call(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut depth = 1i32;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return true;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Turn a framework path (`:id`, `:id<int>`, `*`, `{id:[0-9]+}`) into an OpenAPI
/// path template and the names of its parameters. A colon that is text is
/// written `::` or `\:`.
pub fn to_openapi_path(raw_path: &str) -> (String, Vec<String>) {
    let (path, params) = template_and_patterns(raw_path);
    (path, params.into_iter().map(|(name, _)| name).collect())
}

/// Like [`to_openapi_path`], with what the router demands of each parameter:
/// `[0-9]+` for `{id:[0-9]+}`, `*` for one that takes any number of segments
/// and nothing for `{id}`.
pub fn template_and_patterns(raw_path: &str) -> (String, Vec<(String, String)>) {
    let mut names: Vec<(String, String)> = Vec::new();
    let mut out = String::with_capacity(raw_path.len() + 8);
    let chars: Vec<char> = raw_path.chars().collect();
    let mut i = 0;
    let mut wild = 0;
    let mut add = |name: String, pattern: &str, out: &mut String| {
        let mut unique = name.clone();
        let mut n = 2;
        while names.iter().any(|(known, _)| *known == unique) {
            unique = format!("{name}_{n}");
            n += 1;
        }
        out.push('{');
        out.push_str(&unique);
        out.push('}');
        names.push((unique, plain_pattern(pattern)));
    };
    while i < chars.len() {
        match chars[i] {
            ':' if chars.get(i + 1) == Some(&':') => {
                out.push(':');
                i += 2;
            }
            '\\' if matches!(chars.get(i + 1), Some(':' | '*' | '+')) => {
                out.push(chars[i + 1]);
                i += 2;
            }
            // `{name}:cancel` ends in a verb, not in a second parameter.
            ':' if i > 0 && chars[i - 1] == '}' => {
                out.push(':');
                i += 1;
            }
            ':' => {
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
                    end += 1;
                }
                if end == start {
                    out.push(':');
                    i += 1;
                    continue;
                }
                i = skip_constraint(&chars, end);
                let pattern: String = chars[end..i].iter().collect();
                let pattern = pattern.trim_end_matches('?');
                add(chars[start..end].iter().collect(), pattern, &mut out);
            }
            '*' | '+' if i == 0 || chars[i - 1] == '/' => {
                let mut end = i;
                while end < chars.len() && (chars[end] == '*' || chars[end] == '+') {
                    end += 1;
                }
                let start = end;
                while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
                    end += 1;
                }
                let name: String = chars[start..end].iter().collect();
                wild += 1;
                if !name.is_empty() {
                    add(name, "*", &mut out);
                } else if wild == 1 {
                    add("wildcard".to_owned(), "*", &mut out);
                } else {
                    add(format!("wildcard_{wild}"), "*", &mut out);
                }
                i = end;
            }
            '{' => {
                let mut depth = 0;
                let mut end = i;
                while end < chars.len() {
                    match chars[end] {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    end += 1;
                }
                let inner: String = chars[(i + 1).min(end)..end.min(chars.len())]
                    .iter()
                    .collect();
                let (given, pattern) = inner.split_once(':').unwrap_or((&inner, ""));
                let given = given.trim();
                let open = given.starts_with('*') || given.ends_with("...");
                let pattern = if open { "*" } else { pattern };
                let name = given
                    .trim_start_matches('*')
                    .trim_end_matches("...")
                    .trim_end_matches('$')
                    .to_owned();
                if name.is_empty() {
                    // Go's `/{$}` only marks the end of the path.
                    if inner != "$" {
                        add("wildcard".to_owned(), pattern, &mut out);
                    }
                } else {
                    add(name, pattern, &mut out);
                }
                i = end + 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    (out, names)
}

/// A path of a framework that writes parameters in braces only, in the form
/// `to_openapi_path` reads: there a colon outside of braces is text.
pub fn literal_colons(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 1);
    let mut depth = 0i32;
    for c in path.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ':' if depth <= 0 => out.push(':'),
            _ => {}
        }
        out.push(c);
    }
    out
}

/// A pattern without what only encloses it, so that two ways to write one
/// compare as equal.
pub fn plain_pattern(raw: &str) -> String {
    let mut text = raw.trim();
    for (open, close) in [('<', '>'), ('(', ')')] {
        // `(a)|(b)` starts and ends with parentheses that are no pair.
        let inner = text.strip_prefix(open).and_then(|t| t.strip_suffix(close));
        if let Some(inner) = inner.filter(|t| !t.contains([open, close])) {
            text = inner;
        }
    }
    let text = text.strip_prefix('^').unwrap_or(text);
    let text = match text.strip_suffix('$') {
        Some(rest) if !rest.ends_with('\\') => rest,
        _ => text,
    };
    match text {
        ".*" | ".+" => "*".to_owned(),
        text => text.to_owned(),
    }
}

/// Skip `<int>`, `(regex)` and `?` after a parameter name.
fn skip_constraint(chars: &[char], mut i: usize) -> usize {
    for (open, close) in [('<', '>'), ('(', ')')] {
        if chars.get(i) == Some(&open) {
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == open {
                    depth += 1;
                } else if chars[i] == close {
                    depth -= 1;
                }
                i += 1;
                if depth == 0 {
                    break;
                }
            }
        }
    }
    if chars.get(i) == Some(&'?') {
        i += 1;
    }
    i
}

/// A path template with every parameter written `{}`, for comparing two paths
/// that name their parameters differently.
pub fn path_shape(template: &str) -> String {
    let mut out = String::with_capacity(template.len());
    let mut inside = false;
    for c in template.chars() {
        match c {
            '{' => {
                inside = true;
                out.push_str("{}");
            }
            '}' => inside = false,
            _ if inside => {}
            c => out.push(c),
        }
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

/// The paths a path with optional segments stands for: `/a/:id?` serves both
/// `/a` and `/a/{id}`, and OpenAPI has no optional path parameter.
pub fn optional_paths(path: &str) -> Vec<String> {
    let mut whole = String::new();
    let mut without: Vec<String> = Vec::new();
    for (i, segment) in path.split('/').enumerate() {
        let optional = segment.ends_with('?') && segment.starts_with([':', '{'])
            || segment.starts_with("?:")
            || (segment.starts_with('{') && segment.ends_with("?}"));
        if optional {
            without.push(if whole.is_empty() {
                "/".to_owned()
            } else {
                whole.clone()
            });
        }
        // `{name}.{format?}`: the dot goes with the part that is left out.
        let last = segment.rfind('{').filter(|at| {
            let head = &segment[..*at];
            optional && *at > 0 && head.matches('{').count() == head.matches('}').count()
        });
        if let Some(at) = last {
            let slash = if i > 0 { "/" } else { "" };
            let head = segment[..at].trim_end_matches('.');
            without.pop();
            without.push(format!("{whole}{slash}{head}"));
        }
        if i > 0 {
            whole.push('/');
        }
        if optional {
            let name = segment
                .trim_start_matches('?')
                .trim_end_matches('?')
                .replace("?}", "}");
            whole.push_str(&name);
        } else {
            whole.push_str(segment);
        }
    }
    without.push(whole);
    without
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template(raw: &str) -> (String, String) {
        let (path, names) = to_openapi_path(raw);
        (path, names.join(","))
    }

    #[test]
    fn what_a_router_demands_of_a_parameter_is_kept() {
        for (raw, wanted) in [
            ("/seeds/{id:[0-9]+}", "[0-9]+"),
            ("/seeds/:id([0-9]+)", "[0-9]+"),
            ("/seeds/{id: ^[0-9]+$}", "[0-9]+"),
            ("/seeds/:id<int>", "int"),
            ("/seeds/{size:(a|b)}", "a|b"),
            ("/seeds/{size:(a)|(b)}", "(a)|(b)"),
            ("/seeds/{id:[a-z]{2,3}}", "[a-z]{2,3}"),
            ("/seeds/:id", ""),
            ("/seeds/{id}", ""),
            ("/seeds/*", "*"),
            ("/seeds/*rest", "*"),
            ("/seeds/{rest...}", "*"),
            ("/seeds/{*rest}", "*"),
            ("/seeds/{rest:.*}", "*"),
        ] {
            let (_, params) = template_and_patterns(raw);
            assert_eq!(params.len(), 1, "{raw}");
            assert_eq!(params[0].1, wanted, "{raw}");
        }
    }

    #[test]
    fn colons_that_are_text_are_no_parameters() {
        for (raw, path, names) in [
            ("/items::batch", "/items:batch", ""),
            ("/items\\:batch", "/items:batch", ""),
            ("/items/:id::cancel", "/items/{id}:cancel", "id"),
            ("/items/{id}::cancel", "/items/{id}:cancel", "id"),
            ("/items/{id}:cancel", "/items/{id}:cancel", "id"),
            ("/items/:::id", "/items/:{id}", "id"),
            ("/items/\\*", "/items/*", ""),
            ("/items/:id", "/items/{id}", "id"),
            ("/items/*", "/items/{wildcard}", "wildcard"),
        ] {
            assert_eq!(template(raw), (path.to_owned(), names.to_owned()), "{raw}");
        }
        assert_eq!(
            literal_colons("/items:batch/{id:[0-9]+}:cancel"),
            "/items::batch/{id:[0-9]+}::cancel"
        );
        assert_eq!(optional_paths("/items::batch"), ["/items::batch"]);
        assert_eq!(
            optional_paths("/plans/{id}.{kind?}"),
            ["/plans/{id}", "/plans/{id}.{kind}"]
        );
        assert_eq!(path_shape("/items:batch/{id}"), "/items:batch/{}");
    }
}
