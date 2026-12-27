//! Low-level lockfile/manifest tokenizers, version extractors, and upgrade-guidance formatters
//! shared by `sca_graph`.

use std::collections::{HashMap, HashSet};

use super::{DependencyPath, MAX_FIX_LEN};
use crate::report::text;

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

pub(super) fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

pub(super) fn unquote_toml_str(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        Some(&t[1..t.len() - 1])
    } else {
        None
    }
}

pub(super) fn extract_quoted_strings(line: &str, out: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            i = start;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() && i > start {
                out.push(line[start..i].to_owned());
            }
        }
        i += 1;
    }
}

pub(super) fn unquote_yaml(raw: &str) -> &str {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

pub(super) fn split_yaml_key_val(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_quote: Option<u8> = None;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            in_quote = Some(b);
        } else if b == b':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            return Some((line[..i].trim(), line[i + 1..].trim()));
        }
    }
    None
}

pub(super) fn index_package_lock_lines(content: &str) -> HashMap<&str, u64> {
    let mut map = HashMap::new();
    let mut in_packages = false;
    let mut packages_indent: Option<usize> = None;
    for (idx, line) in content.lines().enumerate() {
        let line_no = idx as u64 + 1;
        let trimmed = line.trim();
        if !in_packages {
            if trimmed.starts_with("\"packages\"") && trimmed.contains('{') {
                in_packages = true;
                packages_indent = Some(leading_spaces(line));
            }
            continue;
        }
        let indent = leading_spaces(line);
        if let Some(pi) = packages_indent {
            if indent <= pi && trimmed.starts_with('}') {
                in_packages = false;
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_prefix('"') {
            if let Some(end_q) = rest.find("\":") {
                let key = &rest[..end_q];
                if key.is_empty()
                    || key.starts_with("node_modules/")
                    || key.contains("/node_modules/")
                    || (packages_indent.is_some_and(|pi| indent == pi + 2)
                        && rest[end_q + 2..].trim_start().starts_with('{'))
                {
                    map.entry(key).or_insert(line_no);
                }
            }
        }
    }
    map
}

pub(super) fn extract_npm_pkg_name_from_key(pkg_key: &str) -> String {
    if let Some(pos) = pkg_key.rfind("node_modules/") {
        pkg_key[pos + "node_modules/".len()..].to_owned()
    } else {
        pkg_key.to_owned()
    }
}

pub(super) fn split_npm_spec_name(spec: &str) -> &str {
    if let Some(rest) = spec.strip_prefix('@') {
        if let Some(slash) = rest.find('/') {
            let after_slash = &rest[slash + 1..];
            if let Some(at) = after_slash.find('@') {
                return &spec[..1 + slash + 1 + at];
            }
        }
        spec
    } else {
        spec.split('@').next().unwrap_or(spec)
    }
}

/// Resolve an npm dependency `dep_name` from `pkg_key` using Node's nested/hoisted lookup.
pub(super) fn resolve_npm_dep_key(
    pkg_key: &str,
    dep_name: &str,
    key_to_id: &HashMap<String, usize>,
) -> Option<usize> {
    if !pkg_key.is_empty() {
        let nested = format!("{pkg_key}/node_modules/{dep_name}");
        if let Some(&id) = key_to_id.get(&nested) {
            return Some(id);
        }
        // Walk up ancestor `node_modules/` scopes.
        let mut cursor = pkg_key;
        while let Some(pos) = cursor.rfind("/node_modules/") {
            let parent = &cursor[..pos];
            let candidate = format!("{parent}/node_modules/{dep_name}");
            if let Some(&id) = key_to_id.get(&candidate) {
                return Some(id);
            }
            cursor = parent;
        }
    }
    let hoisted = format!("node_modules/{dep_name}");
    key_to_id.get(&hoisted).copied()
}

pub(super) fn strip_pnpm_peer_suffix(raw: &str) -> &str {
    raw.split('(').next().unwrap_or(raw).trim()
}

pub(super) fn parse_pnpm_pkg_key(raw: &str) -> (String, String) {
    let trimmed = strip_pnpm_peer_suffix(raw).trim_start_matches('/');
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    // pnpm v6/v9: `@scope/pkg@1.2.3` or `pkg@1.2.3` or `@scope/pkg/1.2.3`
    let search_start = if trimmed.starts_with('@') { 1 } else { 0 };
    if let Some(rel_at) = trimmed[search_start..].find('@') {
        let idx = search_start + rel_at;
        return (trimmed[..idx].to_owned(), trimmed[idx + 1..].to_owned());
    }
    if let Some(slash) = trimmed.rfind('/') {
        let ver_candidate = &trimmed[slash + 1..];
        if ver_candidate
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            return (trimmed[..slash].to_owned(), ver_candidate.to_owned());
        }
    }
    (trimmed.to_owned(), String::new())
}

pub(super) fn split_yarn_header_specs(header: &str) -> Vec<String> {
    let mut specs = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    for ch in header.chars() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch == ',' {
            let s = cur.trim();
            if !s.is_empty() {
                specs.push(s.to_owned());
            }
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    let s = cur.trim();
    if !s.is_empty() {
        specs.push(s.to_owned());
    }
    specs
}

pub(super) fn extract_yarn_pkg_name(spec: &str) -> String {
    let t = spec.trim();
    let search_start = if t.starts_with('@') { 1 } else { 0 };
    if let Some(rel_at) = t[search_start..].find('@') {
        t[..search_start + rel_at].to_owned()
    } else {
        t.to_owned()
    }
}

pub(super) fn normalize_yarn_spec(spec: &str) -> String {
    let t = spec.trim();
    let search_start = if t.starts_with('@') { 1 } else { 0 };
    if let Some(rel_at) = t[search_start..].find('@') {
        let idx = search_start + rel_at;
        let name = &t[..idx];
        let range = &t[idx + 1..];
        let clean_range = range.strip_prefix("npm:").unwrap_or(range);
        format!("{name}@{clean_range}")
    } else {
        t.to_owned()
    }
}

pub(super) fn parse_yarn_dep_line(trimmed: &str) -> Option<(String, String)> {
    // Berry: `foo: "npm:^1.0.0"` or `"@scope/foo": ^1.0.0`
    if let Some((k, v)) = split_yaml_key_val(trimmed) {
        let name = unquote_yaml(k).to_owned();
        let range = unquote_yaml(v).to_owned();
        if !name.is_empty() && !range.is_empty() {
            return Some((name, range));
        }
    }
    // Classic: `"@scope/foo" "^1.0.0"` or `foo "^1.0.0"`
    let (name_raw, rest) = if let Some(after_q) = trimmed.strip_prefix('"') {
        let end_q = after_q.find('"')?;
        (&after_q[..end_q], after_q[end_q + 1..].trim())
    } else {
        let ws = trimmed.find(char::is_whitespace)?;
        (&trimmed[..ws], trimmed[ws..].trim())
    };
    let name = unquote_yaml(name_raw).to_owned();
    let range = unquote_yaml(rest).to_owned();
    (!name.is_empty() && !range.is_empty()).then_some((name, range))
}

pub(crate) fn normalize_pep503(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if matches!(ch, '-' | '_' | '.') {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub(super) fn parse_python_requirement_spec(spec: &str) -> (String, String) {
    // Strip extras: `requests[security]==2.31.0` -> `requests`, `2.31.0`
    let op_pos = spec
        .find("===")
        .or_else(|| spec.find("=="))
        .or_else(|| spec.find("~="))
        .or_else(|| spec.find(">="))
        .or_else(|| spec.find("<="))
        .or_else(|| spec.find("!="));
    let (name_part, ver_part) = match op_pos {
        Some(pos) => {
            let rest = spec[pos..]
                .trim_start_matches(['=', '>', '<', '~', '!'])
                .trim();
            let ver = rest
                .split([',', ' '])
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
            (&spec[..pos], ver)
        }
        None => (spec, String::new()),
    };
    let base_name = name_part.split('[').next().unwrap_or("").trim().to_owned();
    (base_name, ver_part)
}

/// Detailed requirement pin classification for staged Trivy scanning:
/// returns `(name, version, is_exact_eq, is_bounded_range)`.
pub(crate) fn parse_python_requirement_detailed(spec: &str) -> (String, String, bool, bool) {
    let is_exact_eq = spec.contains("==")
        && !spec.contains("===")
        && !spec.contains("<=")
        && !spec.contains(">=")
        && !spec.contains("~=");
    let is_triple_eq = spec.contains("===");
    let is_tilde = spec.contains("~=");
    let has_upper = spec.contains("<=") || spec.contains('<');
    let has_lower = spec.contains(">=");
    let (name, ver) = parse_python_requirement_spec(spec);
    let is_bounded = is_exact_eq
        || is_triple_eq
        || is_tilde
        || (has_lower && has_upper)
        || (has_upper && !has_lower);
    (name, ver, is_exact_eq, is_bounded)
}

/// Extract a concrete semver version from a manifest range like `"^4.17.15"`, `"~1.2.3"`,
/// `"=1.2.3"`, `">=1.2.3 <2.0.0"`, `"1.2.x"`, rejecting wildcards/URLs/workspace refs.
pub(crate) fn extract_manifest_semver(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "*"
        || trimmed.eq_ignore_ascii_case("latest")
        || trimmed.eq_ignore_ascii_case("next")
        || trimmed.starts_with("workspace:")
        || trimmed.starts_with("catalog:")
        || trimmed.starts_with("file:")
        || trimmed.starts_with("link:")
        || trimmed.starts_with("portal:")
        || trimmed.starts_with("patch:")
        || trimmed.starts_with("git+")
        || trimmed.starts_with("github:")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return None;
    }
    // For OR unions (`^1.2.0 || ^2.0.0`), pick the first branch (conservative lower bound).
    let first_branch = trimmed.split("||").next()?.trim();
    let first_clause = first_branch
        .split([',', ' '])
        .find(|s| !s.is_empty())?
        .trim();
    if first_clause.starts_with('<')
        || first_clause.starts_with('!')
        || first_clause.starts_with("> ")
        || ((first_clause.starts_with(">=") || first_clause.starts_with('>'))
            && !first_branch.contains('<'))
    {
        return None;
    }
    let cleaned = first_clause
        .trim_start_matches("===")
        .trim_start_matches("==")
        .trim_start_matches(">=")
        .trim_start_matches("~=")
        .trim_start_matches(['^', '~', '=', 'v', 'V'])
        .trim();
    if cleaned.is_empty() || !cleaned.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    // Normalize `4.17.x` / `4.17.*` / `4.17` to concrete semver `4.17.0`.
    let cleaned = cleaned
        .trim_end_matches(".x")
        .trim_end_matches(".X")
        .trim_end_matches(".*");
    let dot_count = cleaned.bytes().filter(|&b| b == b'.').count();
    if dot_count == 0 {
        cleaned.parse::<u64>().ok()?;
        return Some(format!("{cleaned}.0.0"));
    }
    if dot_count == 1 && !cleaned.contains('-') {
        let mut parts = cleaned.split('.');
        parts.next()?.parse::<u64>().ok()?;
        parts.next()?.parse::<u64>().ok()?;
        return Some(format!("{cleaned}.0"));
    }
    Some(cleaned.to_owned())
}

pub(super) fn parse_cargo_toml_dep_sections(content: &str) -> (HashSet<String>, HashSet<String>) {
    let mut prod = HashSet::new();
    let mut dev = HashSet::new();
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        None,
        Prod,
        Dev,
    }
    let mut mode = Mode::None;
    for raw_line in content.lines() {
        let trimmed = strip_toml_inline_comment(raw_line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') {
            let header = trimmed
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_ascii_lowercase();
            if header == "dev-dependencies" || header.ends_with(".dev-dependencies") {
                mode = Mode::Dev;
            } else if header == "dependencies"
                || header == "build-dependencies"
                || header == "workspace.dependencies"
                || header.ends_with(".dependencies")
                || header.ends_with(".build-dependencies")
            {
                mode = Mode::Prod;
            } else {
                mode = Mode::None;
            }
            continue;
        }
        if mode == Mode::None {
            continue;
        }
        if let Some((lhs, rhs)) = trimmed.split_once('=') {
            let key = lhs.trim().trim_matches(['"', '\'']);
            if key.is_empty() {
                continue;
            }
            // Handle renamed crate `{ package = "real-name", ... }`.
            let pkg = extract_inline_toml_field(rhs, "package").unwrap_or_else(|| key.to_owned());
            let norm = pkg.to_ascii_lowercase().replace('_', "-");
            match mode {
                Mode::Prod => {
                    prod.insert(norm);
                }
                Mode::Dev => {
                    dev.insert(norm);
                }
                Mode::None => {}
            }
        }
    }
    (prod, dev)
}

pub(super) fn strip_toml_inline_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_quote = Some(b);
        } else if b == b'#' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

pub(super) fn extract_single_quoted_strings(line: &str, out: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            let start = i + 1;
            i = start;
            while i < bytes.len() && bytes[i] != b'\'' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() && i > start {
                out.push(line[start..i].to_owned());
            }
        }
        i += 1;
    }
}

pub(super) fn extract_inline_toml_field(rhs: &str, field: &str) -> Option<String> {
    let mut cursor = rhs;
    while let Some(pos) = cursor.find(field) {
        let before_ok = pos == 0
            || !cursor.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && cursor.as_bytes()[pos - 1] != b'_';
        let after = &cursor[pos + field.len()..];
        if before_ok {
            if let Some(val_part) = after.trim_start().strip_prefix('=') {
                let v = val_part.trim_start();
                if let Some(&q) = v.as_bytes().first().filter(|&&b| b == b'"' || b == b'\'') {
                    let inner = &v[1..];
                    if let Some(end) = inner.find(q as char) {
                        return Some(inner[..end].to_owned());
                    }
                }
            }
        }
        cursor = after;
    }
    None
}

pub(super) fn index_json_key_lines(content: &str) -> HashMap<&str, u64> {
    let mut map = HashMap::new();
    for (idx, line) in content.lines().enumerate() {
        let line_no = idx as u64 + 1;
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('"') {
            if let Some(end_q) = rest.find("\":") {
                let key = &rest[..end_q];
                map.entry(key).or_insert(line_no);
            }
        }
    }
    map
}

pub(super) fn index_composer_lock_lines(content: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for (idx, line) in content.lines().enumerate() {
        let line_no = idx as u64 + 1;
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"name\"") {
            if let Some(after_colon) = rest.trim_start().strip_prefix(':') {
                if let Some(start_q) = after_colon.find('"') {
                    let after_q = &after_colon[start_q + 1..];
                    if let Some(end_q) = after_q.find('"') {
                        let name = &after_q[..end_q];
                        if !name.is_empty() {
                            map.entry(name.to_owned()).or_insert(line_no);
                        }
                    }
                }
            }
        }
    }
    map
}

/// Strip `//` and `/* ... */` comments and trailing commas before `]` / `}` from JSONC (`bun.lock`).
pub(super) fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            no_comments.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                no_comments.push(bytes[i]);
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    // Remove trailing commas before `}` or `]` outside strings.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_str = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_str {
            out.push(b);
            if b == b'\\' && j + 1 < no_comments.len() {
                j += 1;
                out.push(no_comments[j]);
            } else if b == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

pub(super) fn strip_xml_comments_preserving_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("<!--") {
        let start = cursor + rel;
        out.push_str(&input[cursor..start]);
        if let Some(end_rel) = input[start + 4..].find("-->") {
            let comment_end = start + 4 + end_rel + 3;
            for b in input[start..comment_end].bytes() {
                if b == b'\n' {
                    out.push('\n');
                }
            }
            cursor = comment_end;
        } else {
            break;
        }
    }
    out.push_str(&input[cursor..]);
    out
}

pub(super) fn resolve_maven_props(raw: &str, props: &HashMap<String, String>) -> String {
    let mut cur = raw.trim().to_owned();
    for _ in 0..4 {
        if !cur.contains("${") {
            break;
        }
        let mut next = String::with_capacity(cur.len());
        let mut cursor = 0usize;
        let mut changed = false;
        while let Some(open_rel) = cur[cursor..].find("${") {
            let open = cursor + open_rel;
            next.push_str(&cur[cursor..open]);
            if let Some(close_rel) = cur[open + 2..].find('}') {
                let key = cur[open + 2..open + 2 + close_rel].trim();
                if let Some(val) = props.get(key) {
                    next.push_str(val);
                    changed = true;
                } else {
                    next.push_str(&cur[open..open + 2 + close_rel + 1]);
                }
                cursor = open + 2 + close_rel + 1;
            } else {
                next.push_str(&cur[open..]);
                cursor = cur.len();
                break;
            }
        }
        next.push_str(&cur[cursor..]);
        cur = next;
        if !changed {
            break;
        }
    }
    cur
}

pub(super) fn resolve_gradle_vars(raw: &str, vars: &HashMap<String, String>) -> String {
    let mut s = resolve_maven_props(raw, vars);
    // Also substitute Groovy/Kotlin `$varName` (without braces).
    if s.contains('$') {
        let mut keys: Vec<&String> = vars.keys().collect();
        keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
        for k in keys {
            let needle = format!("${k}");
            if s.contains(&needle) {
                s = s.replace(&needle, &vars[k]);
            }
        }
    }
    s
}

pub(super) fn extract_gradle_map_field(rest: &str, key: &str) -> Option<String> {
    for sep in [':', '='] {
        let mut cursor = rest;
        while let Some(pos) = cursor.find(key) {
            let before_ok = pos == 0
                || !cursor.as_bytes()[pos - 1].is_ascii_alphanumeric()
                    && cursor.as_bytes()[pos - 1] != b'_';
            let after = &cursor[pos + key.len()..];
            if before_ok {
                if let Some(val_part) = after.trim_start().strip_prefix(sep) {
                    let v = val_part.trim_start();
                    if let Some(&q) = v.as_bytes().first().filter(|&&b| b == b'"' || b == b'\'') {
                        let inner = &v[1..];
                        if let Some(end) = inner.find(q as char) {
                            return Some(inner[..end].to_owned());
                        }
                    }
                }
            }
            cursor = after;
        }
    }
    None
}

pub(super) fn extract_xml_attr(line: &str, attr: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let needle = format!("{}=", attr.to_ascii_lowercase());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(&needle) {
        let pos = cursor + rel;
        let before_ok = pos == 0 || line.as_bytes()[pos - 1].is_ascii_whitespace();
        if before_ok {
            let after = line[pos + needle.len()..].trim_start();
            if let Some(&q) = after
                .as_bytes()
                .first()
                .filter(|&&b| b == b'"' || b == b'\'')
            {
                let inner = &after[1..];
                if let Some(end) = inner.find(q as char) {
                    return Some(inner[..end].trim().to_owned());
                }
            }
        }
        cursor = pos + needle.len();
    }
    None
}

pub(super) fn extract_xml_tag_text(line: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = line.find(&open)?;
    let after = &line[start + open.len()..];
    let end = after.find(&close)?;
    Some(after[..end].trim().to_owned())
}

pub(super) fn parse_gemfile_dev_gems(content: &str) -> HashSet<String> {
    let mut dev = HashSet::new();
    let mut in_dev_group = false;
    for raw_line in content.lines() {
        let code = raw_line.split('#').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        if code.starts_with("group ") && code.ends_with(" do") {
            let lower = code.to_ascii_lowercase();
            let has_dev = lower.contains(":development") || lower.contains(":test");
            let has_prod = lower.contains(":production") || lower.contains(":default");
            in_dev_group = has_dev && !has_prod;
            continue;
        }
        if code == "end" {
            in_dev_group = false;
            continue;
        }
        if let Some(rest) = code.strip_prefix("gem ") {
            let mut quoted = Vec::new();
            extract_quoted_strings(rest, &mut quoted);
            extract_single_quoted_strings(rest, &mut quoted);
            if let Some(name) = quoted.first() {
                let inline_dev = rest.contains(":development") || rest.contains(":test");
                if in_dev_group || inline_dev {
                    dev.insert(name.to_ascii_lowercase());
                }
            }
        }
    }
    dev
}

pub(super) fn extract_uv_dep_names(text: &str, out: &mut Vec<String>) {
    let mut cursor = text;
    while let Some(pos) = cursor.find("name = ") {
        let after = &cursor[pos + "name = ".len()..];
        let trimmed = after.trim_start();
        if let Some(quote) = trimmed
            .as_bytes()
            .first()
            .copied()
            .filter(|b| *b == b'"' || *b == b'\'')
        {
            let rest = &trimmed[1..];
            if let Some(end_q) = rest.find(quote as char) {
                let dep = rest[..end_q].trim();
                if !dep.is_empty() {
                    out.push(dep.to_owned());
                }
                cursor = &rest[end_q + 1..];
                continue;
            }
        }
        break;
    }
}

// ---------------------------------------------------------------------------
// Finding enrichment
// ---------------------------------------------------------------------------

/// Format Snyk-style direct-parent upgrade guidance from a resolved [`DependencyPath`].
pub fn format_upgrade_guidance(
    dep_path: &DependencyPath,
    pkg_name: &str,
    installed: Option<&str>,
    fixed: Option<&str>,
) -> String {
    let installed_suffix = installed
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|v| format!("@{v}"))
        .unwrap_or_default();
    let fixed_clean = fixed.map(str::trim).filter(|s| !s.is_empty());

    let raw = if let Some(parent) = &dep_path.direct_parent {
        match fixed_clean {
            Some(fix_v) => format!(
                "Upgrade direct dependency {} (brings in {}{} via {}; fixed in {}).",
                parent.label(),
                pkg_name,
                installed_suffix,
                dep_path.chain_label,
                fix_v
            ),
            None => format!(
                "Review direct dependency {} (brings in {}{} via {}; no fixed version published yet).",
                parent.label(),
                pkg_name,
                installed_suffix,
                dep_path.chain_label
            ),
        }
    } else if !dep_path.is_direct {
        match (installed.map(str::trim).filter(|s| !s.is_empty()), fixed_clean) {
            (Some(inst), Some(fix_v)) => format!(
                "Indirect dependency: upgrade {pkg_name} from {inst} to {fix_v} (via {}).",
                dep_path.chain_label
            ),
            (None, Some(fix_v)) => format!(
                "Indirect dependency: upgrade {pkg_name} to {fix_v} (via {}).",
                dep_path.chain_label
            ),
            (_, None) => format!(
                "Indirect dependency: review {pkg_name}{installed_suffix} (via {}; check for a patched release or replacement).",
                dep_path.chain_label
            ),
        }
    } else {
        match (installed.map(str::trim).filter(|s| !s.is_empty()), fixed_clean) {
            (Some(inst), Some(fix_v)) => {
                format!("Direct dependency: upgrade {pkg_name} from {inst} to {fix_v}.")
            }
            (None, Some(fix_v)) => format!("Direct dependency: upgrade {pkg_name} to {fix_v}."),
            (_, None) => format!(
                "Direct dependency: {pkg_name}{installed_suffix} has no fixed version published yet; check for a mitigation or replacement."
            ),
        }
    };
    text(&raw, MAX_FIX_LEN)
}
