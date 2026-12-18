//! Manifest line-span parsers for `package.json`, `Cargo.toml`, and Python
//! `requirements.txt` / `pyproject.toml`.

use std::sync::LazyLock;

use regex::Regex;

use crate::types::IdeDepItem;

/// 1-based line and column of byte offset `off` in `content`.
fn line_col(content: &str, off: usize) -> (u32, u32) {
    let before = &content[..off];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (
        before.matches('\n').count() as u32 + 1,
        before[line_start..].chars().count() as u32 + 1,
    )
}

/// One dependency whose name and version sit at the given byte spans.
fn dep_at(
    content: &str,
    name: &str,
    version: &str,
    range: bool,
    indirect: bool,
    name_span: (usize, usize),
    ver_span: (usize, usize),
) -> IdeDepItem {
    let (line, name_col) = line_col(content, name_span.0);
    let (_, name_end_col) = line_col(content, name_span.1);
    let (version_line, version_col) = line_col(content, ver_span.0);
    let (_, version_end_col) = line_col(content, ver_span.1);
    IdeDepItem {
        name: name.to_string(),
        current_version: version.to_string(),
        latest_version: None,
        latest_patch: None,
        indirect,
        deprecated: None,
        line,
        name_col,
        name_end_col,
        version_line,
        version_col,
        version_end_col,
        block_start_line: line,
        block_end_line: version_line,
        property_name: None,
        managed_in: None,
        vulnerabilities: Vec::new(),
        range,
    }
}

/// Byte offset just past `"key"` followed by `:` at or after `from` (the key's
/// own quotes excluded from the returned start).
fn find_json_key(content: &str, from: usize, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    let mut at = from;
    while let Some(i) = content.get(at..)?.find(&needle) {
        let start = at + i;
        if content[start + needle.len()..]
            .trim_start()
            .starts_with(':')
        {
            return Some(start + 1);
        }
        at = start + needle.len();
    }
    None
}

/// `package.json` `dependencies` / `devDependencies`, parsed as JSON (a
/// minified file has them all on one line), then located in the text.
pub fn parse_package_json(content: &str) -> Vec<IdeDepItem> {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str(content) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for (key, indirect) in [("dependencies", false), ("devDependencies", true)] {
        let (Some(deps), Some(section)) = (
            root.get(key).and_then(|v| v.as_object()),
            find_json_key(content, 0, key),
        ) else {
            continue;
        };
        for (name, raw) in deps {
            let Some(raw_v) = raw.as_str() else { continue };
            if raw_v.starts_with("workspace:") || raw_v.starts_with("file:") {
                continue;
            }
            let Some(n_start) = find_json_key(content, section, name) else {
                continue;
            };
            let n_end = n_start + name.len();
            let quoted = format!("\"{raw_v}\"");
            let Some(v_rel) = content[n_end..].find(&quoted) else {
                continue;
            };
            let v_start = n_end + v_rel + 1;
            let clean = raw_v.trim_start_matches(['^', '~', '>', '=', '<', ' ']);
            // `^1.0.0` is a range: `1.0.0` is its floor, not what is installed.
            let range = clean != raw_v || clean.contains(['x', '*', ' ', '|']);
            items.push(dep_at(
                content,
                name,
                clean,
                range,
                indirect,
                (n_start, n_end),
                (v_start, v_start + raw_v.len()),
            ));
        }
    }
    items.sort_by_key(|i| (i.line, i.name_col));
    items
}

/// `deps` / `dev` for a Cargo dependency table header (without brackets),
/// including `workspace.` and `target.<cfg>.` prefixed tables.
fn cargo_dep_section(header: &str) -> Option<&'static str> {
    if header == "dependencies" || header.ends_with(".dependencies") {
        Some("deps")
    } else if ["dev-dependencies", "build-dependencies"]
        .iter()
        .any(|k| header == *k || header.ends_with(&format!(".{k}")))
    {
        Some("dev")
    } else {
        None
    }
}

pub fn parse_cargo_toml(content: &str) -> Vec<IdeDepItem> {
    static RE_SIMPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*([A-Za-z0-9_-]+)\s*=\s*"([^"]+)""#).expect("valid static regex")
    });
    static RE_TABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*([A-Za-z0-9_-]+)\s*=\s*\{[^}]*?\bversion\s*=\s*"([^"]+)""#)
            .expect("valid static regex")
    });
    static RE_VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^\s*version\s*=\s*"([^"]+)""#).expect("valid static regex"));
    let simple_re = &*RE_SIMPLE;
    let table_re = &*RE_TABLE;
    let version_re = &*RE_VERSION;
    let mut section = "";
    // `[dependencies.<name>]`: (name, header line no, name start/end cols).
    let mut dotted: Option<(String, u32, u32, u32)> = None;
    let mut items = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let t = line.trim();
        let line_no = (idx + 1) as u32;
        if t.starts_with('[') && t.ends_with(']') {
            let header = t.trim_matches(['[', ']']).trim();
            dotted = None;
            section = cargo_dep_section(header).unwrap_or("");
            if section.is_empty() {
                if let Some((prefix, name)) = header.rsplit_once('.') {
                    if let Some(sec) = cargo_dep_section(prefix) {
                        section = sec;
                        let col = line.find(name).unwrap_or(0);
                        let start = (line[..col].chars().count() + 1) as u32;
                        let end = start + name.chars().count() as u32;
                        dotted = Some((name.to_string(), line_no, start, end));
                    }
                }
            }
            continue;
        }
        if section.is_empty() || t.starts_with('#') {
            continue;
        }
        let (name, name_line, name_col, name_end_col, v) = if let Some((n, hl, sc, ec)) = &dotted {
            let Some(cap) = version_re.captures(line) else {
                continue;
            };
            let Some(ver_m) = cap.get(1) else {
                continue;
            };
            (n.clone(), *hl, *sc, *ec, ver_m)
        } else {
            let Some(cap) = simple_re.captures(line).or_else(|| table_re.captures(line)) else {
                continue;
            };
            let (Some(n), Some(ver_m)) = (cap.get(1), cap.get(2)) else {
                continue;
            };
            let start = (line[..n.start()].chars().count() + 1) as u32;
            let end = (line[..n.end()].chars().count() + 1) as u32;
            (n.as_str().to_string(), line_no, start, end, ver_m)
        };
        items.push(IdeDepItem {
            name,
            current_version: v.as_str().trim_start_matches(['^', '~', '=']).to_string(),
            latest_version: None,
            latest_patch: None,
            indirect: section == "dev",
            deprecated: None,
            line: name_line,
            name_col,
            name_end_col,
            version_line: line_no,
            version_col: (line[..v.start()].chars().count() + 1) as u32,
            version_end_col: (line[..v.end()].chars().count() + 1) as u32,
            block_start_line: name_line,
            block_end_line: line_no,
            property_name: None,
            managed_in: None,
            vulnerabilities: Vec::new(),
            range: false,
        });
    }
    items
}

/// Replace each Cargo requirement (`1`, `0.4`) with the version `Cargo.lock`
/// resolved for it: the newest locked version with the same major (and minor
/// for `0.x`). Positions keep pointing at the `Cargo.toml` requirement.
pub fn apply_cargo_lock_versions(items: &mut [IdeDepItem], lock: &str) {
    let mut locked: Vec<(&str, &str)> = Vec::new();
    let mut name = None;
    for line in lock.lines() {
        let t = line.trim();
        if t == "[[package]]" {
            name = None;
        } else if let Some(n) = t.strip_prefix("name = ") {
            name = Some(n.trim_matches('"'));
        } else if let (Some(n), Some(v)) = (name, t.strip_prefix("version = ")) {
            locked.push((n, v.trim_matches('"')));
            name = None;
        }
    }
    use super::enrich::{compare_semver, parse_semver_tuple};
    for item in items.iter_mut() {
        let (maj, min, _) = parse_semver_tuple(&item.current_version);
        let best = locked
            .iter()
            .filter(|(n, v)| {
                let (lm, ln, _) = parse_semver_tuple(v);
                *n == item.name && lm == maj && (maj != 0 || ln == min)
            })
            .map(|(_, v)| *v)
            .max_by(|a, b| compare_semver(a, b));
        if let Some(v) = best {
            item.current_version = v.to_string();
        }
    }
}

/// `<op> <version>` at the start of a requirement's version part; `op` is
/// empty for a bare version (Poetry's exact pin).
fn version_spec_re() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*(===|==|>=|~=|<=|!=|\^|~|>|<)?\s*([0-9][A-Za-z0-9_.*+-]*)"#)
            .expect("valid static regex")
    });
    &RE
}

/// A dependency `name` (at `name_span`) whose version spec `spec` starts at byte `spec_at`.
fn push_spec(
    content: &str,
    name: &str,
    name_span: (usize, usize),
    spec: &str,
    spec_at: usize,
    indirect: bool,
    items: &mut Vec<IdeDepItem>,
) {
    if name.eq_ignore_ascii_case("python") {
        return;
    }
    let Some(cap) = version_spec_re().captures(spec) else {
        return;
    };
    let Some(v) = cap.get(2) else {
        return;
    };
    // Only `==` (or a bare Poetry version) names the installed version.
    let range = !matches!(cap.get(1).map(|m| m.as_str()), None | Some("==" | "==="));
    let ver_span = (spec_at + v.start(), spec_at + v.end());
    items.push(dep_at(
        content,
        name,
        v.as_str(),
        range,
        indirect,
        name_span,
        ver_span,
    ));
}

/// One PEP 508 requirement (`name[extras] <op> <version>; markers`) at byte `at`.
fn push_requirement(
    content: &str,
    at: usize,
    req: &str,
    indirect: bool,
    items: &mut Vec<IdeDepItem>,
) {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*([A-Za-z0-9_.-]+)\s*(?:\[[^\]]*\])?"#).expect("valid static regex")
    });
    let name_re = &*RE;
    let Some(cap) = name_re.captures(req) else {
        return;
    };
    let (Some(n), Some(all)) = (cap.get(1), cap.get(0)) else {
        return;
    };
    let name_span = (at + n.start(), at + n.end());
    push_spec(
        content,
        n.as_str(),
        name_span,
        &req[all.end()..],
        at + all.end(),
        indirect,
        items,
    );
}

/// Every `"…"` string in `line` (byte offset `line_at` in the file), each
/// passed as a requirement.
fn push_quoted_requirements(
    content: &str,
    line_at: usize,
    line: &str,
    indirect: bool,
    items: &mut Vec<IdeDepItem>,
) {
    let mut rest = 0;
    while let Some(open) = line[rest..].find(['"', '\'']) {
        let q = line.as_bytes()[rest + open] as char;
        let s = rest + open + 1;
        let Some(len) = line[s..].find(q) else { break };
        push_requirement(content, line_at + s, &line[s..s + len], indirect, items);
        rest = s + len + 1;
    }
}

/// Whether `line` has a `]` outside a string (`"uvicorn[standard]"` keeps the array open).
fn closes_array(line: &str) -> bool {
    let mut quote = None;
    for c in line.chars() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, ']') => return true,
            _ => {}
        }
    }
    false
}

/// `requirements.txt` lines, or `pyproject.toml`'s PEP 621 arrays
/// (`dependencies` / `optional-dependencies`, one line or many) and Poetry
/// tables (`name = "^1.2"` or `name = { version = "…" }`).
pub fn parse_python_deps(fname: &str, content: &str) -> Vec<IdeDepItem> {
    let mut items = Vec::new();
    let mut offset = 0;
    // pyproject state: the current table, and whether a requirements array is open.
    let mut table = String::new();
    let mut in_array = false;
    for line in content.split_inclusive('\n') {
        let at = offset;
        offset += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if fname != "pyproject.toml" {
            push_requirement(content, at, line, false, &mut items);
            continue;
        }
        if in_array {
            push_quoted_requirements(content, at, line, table != "project", &mut items);
            in_array = !closes_array(line);
            continue;
        }
        if t.starts_with('[') {
            table = t.trim_matches(['[', ']']).trim().to_string();
            continue;
        }
        let (Some((key, _)), Some(eq)) = (t.split_once('='), line.find('=')) else {
            continue;
        };
        let key = key.trim();
        let (value_at, value_line) = (at + eq + 1, &line[eq + 1..]);
        let poetry = table.starts_with("tool.poetry") && table.ends_with("dependencies");
        if (table == "project" && key == "dependencies") || table == "project.optional-dependencies"
        {
            if let Some(open) = value_line.find('[') {
                let after = &value_line[open + 1..];
                push_quoted_requirements(
                    content,
                    value_at + open + 1,
                    after,
                    table != "project",
                    &mut items,
                );
                in_array = !closes_array(after);
            }
        } else if poetry {
            // `django = "^3.2"` or `requests = { version = "2.19.0", … }`.
            let name = key.trim_matches(['"', '\'']);
            let name_at = at + line.find(name).unwrap_or(0);
            let spec_at = value_line
                .find("version")
                .map_or(0, |i| i + "version".len());
            if let Some(q) = value_line[spec_at..].find('"') {
                let s = spec_at + q + 1;
                let len = value_line[s..].find('"').unwrap_or(0);
                push_spec(
                    content,
                    name,
                    (name_at, name_at + name.len()),
                    &value_line[s..s + len],
                    value_at + s,
                    table != "tool.poetry.dependencies",
                    &mut items,
                );
            }
        }
    }
    items
}

/// Parse `build.zig.zon` `.dependencies = .{ .<name> = .{ .url = "...", .hash = "...", .path = "..." } }`.
pub fn parse_build_zig_zon(content: &str) -> Vec<IdeDepItem> {
    static RE_DEP_OPEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*\.(?:@"([^"]+)"|([A-Za-z_][A-Za-z0-9_]*))\s*=\s*\.\{"#)
            .expect("valid static regex")
    });
    static RE_URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\.url\s*=\s*"([^"]+)""#).expect("valid static regex"));
    static RE_HASH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\.hash\s*=\s*"([^"]+)""#).expect("valid static regex"));
    static RE_PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\.path\s*=\s*"([^"]+)""#).expect("valid static regex"));
    let dep_open_re = &*RE_DEP_OPEN;
    let url_re = &*RE_URL;
    let hash_re = &*RE_HASH;
    let path_re = &*RE_PATH;

    let lines: Vec<&str> = content.lines().collect();
    let mut items = Vec::new();
    let mut in_deps = false;
    let mut deps_depth: i32 = 0;

    let mut i = 0usize;
    while i < lines.len() {
        let raw = lines[i];
        let code = raw.split("//").next().unwrap_or("");
        let trimmed = code.trim();

        if !in_deps {
            if trimmed.starts_with(".dependencies") && trimmed.contains(".{") {
                in_deps = true;
                deps_depth = 0;
                for ch in code.chars() {
                    if ch == '{' {
                        deps_depth += 1;
                    } else if ch == '}' {
                        deps_depth -= 1;
                    }
                }
                if deps_depth <= 0 {
                    in_deps = false;
                }
            }
            i += 1;
            continue;
        }

        if deps_depth == 1 {
            if let Some(cap) = dep_open_re.captures(code) {
                let Some(name_m) = cap.get(1).or_else(|| cap.get(2)) else {
                    i += 1;
                    continue;
                };
                let name = name_m.as_str().to_string();
                let start_line = (i + 1) as u32;
                let name_col = (raw[..name_m.start()].chars().count() + 1) as u32;
                let name_end_col = (raw[..name_m.end()].chars().count() + 1) as u32;

                let mut entry_depth: i32 = 0;
                let mut ver_str: Option<String> = None;
                let mut ver_line = start_line;
                let mut ver_col = name_col;
                let mut ver_end_col = name_end_col;
                let mut end_idx = i;

                while end_idx < lines.len() {
                    let eline = lines[end_idx];
                    let ecode = strip_zig_line_comment(eline);
                    if let Some(m) = url_re.captures(ecode).and_then(|c| c.get(1)) {
                        ver_str = Some(extract_zig_zon_dep_label(m.as_str()));
                        ver_line = (end_idx + 1) as u32;
                        ver_col = (eline[..m.start()].chars().count() + 1) as u32;
                        ver_end_col = (eline[..m.end()].chars().count() + 1) as u32;
                    } else if ver_str.is_none() {
                        if let Some(m) = path_re.captures(ecode).and_then(|c| c.get(1)) {
                            ver_str = Some(format!("path:{}", m.as_str()));
                            ver_line = (end_idx + 1) as u32;
                            ver_col = (eline[..m.start()].chars().count() + 1) as u32;
                            ver_end_col = (eline[..m.end()].chars().count() + 1) as u32;
                        } else if let Some(m) = hash_re.captures(ecode).and_then(|c| c.get(1)) {
                            let h = m.as_str();
                            ver_str = Some(h.chars().take(16).collect());
                            ver_line = (end_idx + 1) as u32;
                            ver_col = (eline[..m.start()].chars().count() + 1) as u32;
                            ver_end_col = (eline[..m.end()].chars().count() + 1) as u32;
                        }
                    }
                    for ch in ecode.chars() {
                        if ch == '{' {
                            entry_depth += 1;
                        } else if ch == '}' {
                            entry_depth -= 1;
                        }
                    }
                    if entry_depth <= 0 {
                        break;
                    }
                    end_idx += 1;
                }

                items.push(IdeDepItem {
                    name,
                    current_version: ver_str.unwrap_or_else(|| "pinned".into()),
                    latest_version: None,
                    latest_patch: None,
                    indirect: false,
                    deprecated: None,
                    line: start_line,
                    name_col,
                    name_end_col,
                    version_line: ver_line,
                    version_col: ver_col,
                    version_end_col: ver_end_col,
                    block_start_line: start_line,
                    block_end_line: (end_idx.min(lines.len().saturating_sub(1)) + 1) as u32,
                    property_name: None,
                    managed_in: None,
                    vulnerabilities: Vec::new(),
                    range: false,
                });
                i = end_idx + 1;
                continue;
            }
        }

        for ch in code.chars() {
            if ch == '{' {
                deps_depth += 1;
            } else if ch == '}' {
                deps_depth -= 1;
            }
        }
        if deps_depth <= 0 {
            in_deps = false;
        }
        i += 1;
    }
    items
}

fn strip_zig_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_str = false;
            }
        } else if bytes[i] == b'"' {
            in_str = true;
        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn extract_zig_zon_dep_label(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let tail = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let clean = tail
        .strip_suffix(".tar.gz")
        .or_else(|| tail.strip_suffix(".tar.xz"))
        .or_else(|| tail.strip_suffix(".tar.zst"))
        .or_else(|| tail.strip_suffix(".zip"))
        .or_else(|| tail.strip_suffix(".git"))
        .unwrap_or(tail);
    if clean.len() > 16 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        clean[..12].to_string()
    } else if !clean.is_empty() {
        clean.to_string()
    } else {
        url.to_string()
    }
}

/// Parse `vcpkg.json` `"dependencies": ["fmt", { "name": "spdlog", "version>=": "1.14.0" }]`.
pub fn parse_vcpkg_json(content: &str) -> Vec<IdeDepItem> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(content) else {
        return Vec::new();
    };
    let Some(deps) = root.get("dependencies").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut search_from = find_json_key(content, 0, "dependencies").unwrap_or(0);
    for dep in deps {
        let (name, ver) = if let Some(s) = dep.as_str() {
            (s.to_string(), "baseline".to_string())
        } else if let Some(obj) = dep.as_object() {
            let Some(n) = obj.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let v = obj
                .get("version>=")
                .or_else(|| obj.get("version"))
                .and_then(|v| v.as_str())
                .unwrap_or("baseline");
            (n.to_string(), v.to_string())
        } else {
            continue;
        };
        let quoted = format!("\"{name}\"");
        let n_start = content
            .get(search_from..)
            .and_then(|s| s.find(&quoted))
            .map(|i| search_from + i + 1)
            .unwrap_or(0);
        let n_end = (n_start + name.len()).min(content.len());
        search_from = n_end;
        items.push(dep_at(
            content,
            &name,
            &ver,
            ver != "baseline",
            false,
            (n_start, n_end),
            (n_start, n_end),
        ));
    }
    items
}

/// Parse `conanfile.txt` `[requires]` (`pkg/1.2.3[@user/channel]`).
pub fn parse_conanfile_txt(content: &str) -> Vec<IdeDepItem> {
    let mut items = Vec::new();
    let mut in_requires = false;
    let mut offset = 0usize;
    for raw_line in content.split_inclusive('\n') {
        let at = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\n', '\r']);
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            let sec = t.trim_matches(['[', ']']).trim();
            in_requires = matches!(sec, "requires" | "tool_requires" | "test_requires");
            continue;
        }
        if !in_requires || t.is_empty() || t.starts_with('#') {
            continue;
        }
        let spec = t.split('@').next().unwrap_or(t).trim();
        let Some((name, ver)) = spec.split_once('/') else {
            continue;
        };
        let n_off = at + line.find(name).unwrap_or(0);
        let v_off = at + line.find(ver).unwrap_or(n_off - at);
        items.push(dep_at(
            content,
            name.trim(),
            ver.trim(),
            ver.contains('[') || ver.contains('*'),
            false,
            (n_off, n_off + name.len()),
            (v_off, v_off + ver.len()),
        ));
    }
    items
}

/// Parse `CMakeLists.txt` `find_package(Pkg [ver] ...)` and `FetchContent_Declare(Name ...)`.
pub fn parse_cmake_deps(content: &str) -> Vec<IdeDepItem> {
    static RE_FIND_PKG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\bfind_package\s*\(\s*([A-Za-z_][A-Za-z0-9_.:-]*)(?:\s+([0-9][0-9A-Za-z_.-]*))?",
        )
        .expect("valid static regex")
    });
    static RE_FETCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bFetchContent_Declare\s*\(\s*([A-Za-z_][A-Za-z0-9_.-]*)")
            .expect("valid static regex")
    });
    let re_find = &*RE_FIND_PKG;
    let re_fetch = &*RE_FETCH;
    let mut items = Vec::new();
    let mut offset = 0usize;
    for raw_line in content.split_inclusive('\n') {
        let at = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\n', '\r']);
        let code = line.split('#').next().unwrap_or("");
        if let Some(cap) = re_find.captures(code) {
            let Some(n) = cap.get(1) else {
                continue;
            };
            let (ver, v_span) = match cap.get(2) {
                Some(v) => (v.as_str(), (at + v.start(), at + v.end())),
                None => ("system", (at + n.start(), at + n.end())),
            };
            items.push(dep_at(
                content,
                n.as_str(),
                ver,
                false,
                false,
                (at + n.start(), at + n.end()),
                v_span,
            ));
        } else if let Some(n) = re_fetch.captures(code).and_then(|c| c.get(1)) {
            items.push(dep_at(
                content,
                n.as_str(),
                "FetchContent",
                false,
                false,
                (at + n.start(), at + n.end()),
                (at + n.start(), at + n.end()),
            ));
        }
    }
    items
}

/// Parse Unreal `.uproject` / `.uplugin` `"Plugins": [{ "Name": "...", "Enabled": true }]`.
pub fn parse_unreal_plugins(content: &str) -> Vec<IdeDepItem> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(content) else {
        return Vec::new();
    };
    let Some(plugins) = root.get("Plugins").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut search_from = find_json_key(content, 0, "Plugins").unwrap_or(0);
    for p in plugins {
        let Some(name) = p.get("Name").and_then(|v| v.as_str()) else {
            continue;
        };
        let enabled = p.get("Enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let quoted = format!("\"{name}\"");
        let n_start = content
            .get(search_from..)
            .and_then(|s| s.find(&quoted))
            .map(|i| search_from + i + 1)
            .unwrap_or(0);
        let n_end = (n_start + name.len()).min(content.len());
        search_from = n_end;
        items.push(dep_at(
            content,
            name,
            if enabled { "enabled" } else { "disabled" },
            false,
            !enabled,
            (n_start, n_end),
            (n_start, n_end),
        ));
    }
    items
}

/// Parse .NET NuGet dependencies from `*.csproj`, `*.fsproj`, `*.vbproj`,
/// `Directory.Packages.props`, or legacy `packages.config`.
pub fn parse_dotnet_deps(content: &str) -> Vec<IdeDepItem> {
    static RE_PKG_REF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)<(?:PackageReference|PackageVersion)\b([^>]*?)(/?)>"#)
            .expect("valid static regex")
    });
    static RE_VER_ELEM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)<Version>\s*([^<\s]+)\s*</Version>").expect("valid static regex")
    });
    static RE_PKG_CFG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)<package\b([^>]*?)/?>"#).expect("valid static regex"));
    let pkg_ref_re = &*RE_PKG_REF;
    let ver_elem_re = &*RE_VER_ELEM;
    let pkg_cfg_re = &*RE_PKG_CFG;

    fn extract_attr(attrs: &str, name: &str) -> Option<(String, usize, usize)> {
        let lower_attrs = attrs.to_ascii_lowercase();
        let key = format!("{}=", name.to_ascii_lowercase());
        let mut search_from = 0usize;
        while let Some(rel) = lower_attrs[search_from..].find(&key) {
            let pos = search_from + rel;
            let prev_ok = pos == 0
                || attrs
                    .as_bytes()
                    .get(pos - 1)
                    .is_some_and(|&b| b.is_ascii_whitespace() || b == b'<');
            let val_start = pos + key.len();
            if prev_ok {
                let Some(rest) = attrs.get(val_start..) else {
                    break;
                };
                let ws_len = rest.len() - rest.trim_start().len();
                let trimmed = &rest[ws_len..];
                if let Some(q) = trimmed.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    let after_q = &trimmed[q.len_utf8()..];
                    if let Some(end) = after_q.find(q) {
                        let v = after_q[..end].trim();
                        if !v.is_empty() {
                            let s = val_start + ws_len + q.len_utf8();
                            return Some((v.to_string(), s, s + end));
                        }
                    }
                }
            }
            search_from = val_start;
        }
        None
    }

    let lines: Vec<&str> = content.lines().collect();
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let ln = (i + 1) as u32;
        let trimmed = line.trim();
        if trimmed.starts_with("<!--") {
            i += 1;
            continue;
        }
        if let Some(cap) = pkg_ref_re.captures(line) {
            let attrs_m = cap.get(1);
            let attrs = attrs_m.map(|m| m.as_str()).unwrap_or("");
            let attrs_off = attrs_m.map(|m| m.start()).unwrap_or(0);
            let self_closing = cap.get(2).map(|m| m.as_str()) == Some("/");
            if let Some((name, ns, ne)) =
                extract_attr(attrs, "Include").or_else(|| extract_attr(attrs, "Update"))
            {
                let mut version = String::new();
                let mut version_line = ln;
                let mut ver_col = 0u32;
                let mut ver_end_col = 0u32;
                if let Some((v, vs, ve)) = extract_attr(attrs, "Version")
                    .or_else(|| extract_attr(attrs, "VersionOverride"))
                {
                    version = v;
                    ver_col = (attrs_off + vs + 1) as u32;
                    ver_end_col = (attrs_off + ve + 1) as u32;
                }
                let mut end_ln = ln;
                if version.is_empty()
                    && !self_closing
                    && !crate::scratches::contains_ascii_ci_lower(line, b"</package")
                {
                    let mut j = i + 1;
                    while j < lines.len() && j <= i + 10 {
                        if let Some(vm) = ver_elem_re.captures(lines[j]).and_then(|vc| vc.get(1)) {
                            version = vm.as_str().trim().to_string();
                            version_line = (j + 1) as u32;
                            ver_col = (vm.start() + 1) as u32;
                            ver_end_col = (vm.end() + 1) as u32;
                        }
                        if crate::scratches::contains_ascii_ci_lower(lines[j], b"</package") {
                            end_ln = (j + 1) as u32;
                            break;
                        }
                        j += 1;
                    }
                }
                let is_range =
                    version.contains('*') || version.starts_with('[') || version.starts_with('(');
                items.push(IdeDepItem {
                    name,
                    current_version: if version.is_empty() {
                        "central".into()
                    } else {
                        version
                    },
                    latest_version: None,
                    latest_patch: None,
                    indirect: false,
                    deprecated: None,
                    line: ln,
                    name_col: (attrs_off + ns + 1) as u32,
                    name_end_col: (attrs_off + ne + 1) as u32,
                    version_line,
                    version_col: ver_col,
                    version_end_col: ver_end_col,
                    block_start_line: ln,
                    block_end_line: end_ln,
                    property_name: None,
                    managed_in: None,
                    vulnerabilities: Vec::new(),
                    range: is_range,
                });
            }
            i += 1;
            continue;
        }
        if let Some(cap) = pkg_cfg_re.captures(line) {
            let attrs_m = cap.get(1);
            let attrs = attrs_m.map(|m| m.as_str()).unwrap_or("");
            let attrs_off = attrs_m.map(|m| m.start()).unwrap_or(0);
            if let Some((name, ns, ne)) = extract_attr(attrs, "id") {
                let (version, vc, vec) = extract_attr(attrs, "version")
                    .map(|(v, vs, ve)| {
                        (v, (attrs_off + vs + 1) as u32, (attrs_off + ve + 1) as u32)
                    })
                    .unwrap_or_else(|| (String::new(), 0, 0));
                items.push(IdeDepItem {
                    name,
                    current_version: version,
                    latest_version: None,
                    latest_patch: None,
                    indirect: false,
                    deprecated: None,
                    line: ln,
                    name_col: (attrs_off + ns + 1) as u32,
                    name_end_col: (attrs_off + ne + 1) as u32,
                    version_line: ln,
                    version_col: vc,
                    version_end_col: vec,
                    block_start_line: ln,
                    block_end_line: ln,
                    property_name: None,
                    managed_in: None,
                    vulnerabilities: Vec::new(),
                    range: false,
                });
            }
        }
        i += 1;
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(content: &str, line: u32, col: u32, end: u32) -> String {
        let l = content.lines().nth((line - 1) as usize).unwrap();
        l.chars()
            .skip((col - 1) as usize)
            .take((end - col) as usize)
            .collect()
    }

    #[test]
    fn a_minified_package_json_lists_every_dependency_at_its_position() {
        let pkg = r#"{"name":"x","dependencies":{"lodash":"4.17.15","minimist":"^1.2.0"},"devDependencies":{"vitest":"^1.0.0"}}"#;
        let items = parse_package_json(pkg);
        let got: Vec<_> = items
            .iter()
            .map(|i| {
                (
                    i.name.as_str(),
                    i.current_version.as_str(),
                    i.range,
                    i.indirect,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("lodash", "4.17.15", false, false),
                ("minimist", "1.2.0", true, false),
                ("vitest", "1.0.0", true, true)
            ]
        );
        let m = &items[1];
        assert_eq!(span(pkg, m.line, m.name_col, m.name_end_col), "minimist");
        assert_eq!(
            span(pkg, m.version_line, m.version_col, m.version_end_col),
            "^1.2.0"
        );
    }

    #[test]
    fn pyproject_reads_one_line_pep621_arrays_extras_and_poetry_tables() {
        let toml = r#"[project]
name = "app"
dependencies = ["requests==2.19.0", "flask>=1.0"]

[project.optional-dependencies]
web = [
  "uvicorn[standard]>=0.20",
  "jinja2==3.1.2",
]

[tool.poetry.dependencies]
python = "^3.10"
django = "^3.2.0"
urllib3 = "1.24.1"
celery = { version = "5.2.7", optional = true }
"#;
        let items = parse_python_deps("pyproject.toml", toml);
        let got: Vec<_> = items
            .iter()
            .map(|i| (i.name.as_str(), i.current_version.as_str(), i.range))
            .collect();
        assert_eq!(
            got,
            [
                ("requests", "2.19.0", false),
                ("flask", "1.0", true),
                ("uvicorn", "0.20", true),
                ("jinja2", "3.1.2", false),
                ("django", "3.2.0", true),
                ("urllib3", "1.24.1", false),
                ("celery", "5.2.7", false)
            ]
        );
        for i in &items {
            assert_eq!(
                span(toml, i.line, i.name_col, i.name_end_col),
                i.name,
                "{}",
                i.name
            );
            assert_eq!(
                span(toml, i.version_line, i.version_col, i.version_end_col),
                i.current_version,
                "{}",
                i.name
            );
        }
    }

    #[test]
    fn cargo_parser_reads_target_dotted_tables_and_lock_versions() {
        let toml = r#"[package]
name = "app"

[dependencies]
serde = "1"

[target.'cfg(unix)'.dependencies]
libc = { version = "0.2", default-features = false }

[target.x86_64-pc-windows-msvc.dev-dependencies]
winapi = "0.3"

[dependencies.smallvec]
features = ["union"]
version = "1.6"

[package.metadata.docs]
ignored = "1.0"
"#;
        let mut items = parse_cargo_toml(toml);
        let names: Vec<_> = items
            .iter()
            .map(|i| (i.name.as_str(), i.indirect))
            .collect();
        assert_eq!(
            names,
            [
                ("serde", false),
                ("libc", false),
                ("winapi", true),
                ("smallvec", false)
            ]
        );
        let sv = &items[3];
        assert_eq!(
            (sv.line, sv.version_line, sv.current_version.as_str()),
            (13, 15, "1.6")
        );
        assert_eq!(
            &toml.lines().nth(12).unwrap()
                [(sv.name_col - 1) as usize..(sv.name_end_col - 1) as usize],
            "smallvec"
        );

        let lock = "[[package]]\nname = \"smallvec\"\nversion = \"0.6.14\"\n\n[[package]]\nname = \"smallvec\"\nversion = \"1.6.0\"\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.210\"\nsource = \"registry\"\n";
        apply_cargo_lock_versions(&mut items, lock);
        assert_eq!(items[0].current_version, "1.0.210");
        assert_eq!(items[3].current_version, "1.6.0");
        assert_eq!(
            items[1].current_version, "0.2",
            "not in the lock: keep the requirement"
        );
    }
}
