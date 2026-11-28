//! Shared-library navigation (design §4 "Layer 1": ⌘B on a library step
//! jumps to `vars/<name>.groovy`'s `call`, on `com.acme.Utils` to
//! `src/com/acme/Utils.groovy`; hover shows `vars/<name>.txt`).
//!
//! The libraries are the project's own: each workspace folder that has a
//! `vars/` or `src/` folder, and each of its direct subfolders that has one
//! (a library kept beside the pipelines in one repository). The language
//! server runs in its own process, so these small reads are synchronous.

use std::path::{Path, PathBuf};

use crate::dsl::{self, Stmt};

/// Folders searched under `src/` for a class by its simple name.
const MAX_WALK: usize = 5_000;

/// The library folders of the given workspace roots.
#[allow(clippy::disallowed_methods)] // a sync language-server process, one small listing per root
pub fn library_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let is_lib = |d: &Path| d.join("vars").is_dir() || d.join("src").is_dir();
    let mut out = Vec::new();
    for root in roots {
        if is_lib(root) {
            out.push(root.clone());
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut kids: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && !p
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                    && is_lib(p)
            })
            .collect();
        kids.sort();
        out.extend(kids);
    }
    out
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// `vars/<name>.groovy` of the first library that has it.
pub fn var_file(libs: &[PathBuf], name: &str) -> Option<PathBuf> {
    if !is_name(name) {
        return None;
    }
    libs.iter()
        .map(|l| l.join("vars").join(format!("{name}.groovy")))
        .find(|p| p.is_file())
}

/// Every `vars/*.groovy` global variable of the libraries (name, file).
#[allow(clippy::disallowed_methods)] // a sync language-server process, one listing per library
pub fn var_files(libs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for lib in libs {
        let Ok(entries) = std::fs::read_dir(lib.join("vars")) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let Some(name) = p
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".groovy"))
                .filter(|n| is_name(n))
            else {
                continue;
            };
            if !out.iter().any(|(n, _)| n == name) {
                out.push((name.to_string(), p));
            }
        }
    }
    out.sort();
    out
}

/// `src/a/b/C.groovy` for `a.b.C`.
pub fn class_file(libs: &[PathBuf], qualified: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = qualified.split('.').collect();
    if parts.iter().any(|p| !is_name(p)) {
        return None;
    }
    let rel = format!("{}.groovy", parts.join("/"));
    libs.iter()
        .map(|l| l.join("src").join(&rel))
        .find(|p| p.is_file())
}

/// A class named `simple` anywhere under a library's `src/`.
#[allow(clippy::disallowed_methods)] // a sync language-server process, bounded walk
pub fn find_class(libs: &[PathBuf], simple: &str) -> Option<PathBuf> {
    if !is_name(simple) {
        return None;
    }
    let file = format!("{simple}.groovy");
    let mut seen = 0;
    for lib in libs {
        let mut stack = vec![lib.join("src")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                seen += 1;
                if seen > MAX_WALK {
                    return None;
                }
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.file_name().is_some_and(|n| n == file.as_str()) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Where a definition sits in a file: 0-based LSP line and character.
pub struct Target {
    pub path: PathBuf,
    pub line: u32,
    pub character: u32,
}

/// `def <name>` (a vars file's `call`, a helper) or `class <name>` in `path`;
/// the top of the file when it has neither.
pub fn target_in(path: PathBuf, name: Option<&str>) -> Target {
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let p = dsl::parse(&text);
    let found = name.and_then(|name| {
        p.body.iter().find_map(|s| match s {
            Stmt::Def {
                name: n, name_span, ..
            }
            | Stmt::Class {
                name: n, name_span, ..
            } if n == name => Some(*name_span),
            Stmt::Class { body, .. } => body.body.iter().find_map(|s| match s {
                Stmt::Def {
                    name: n, name_span, ..
                } if n == name => Some(*name_span),
                _ => None,
            }),
            _ => None,
        })
    });
    let (line, character) = found.map_or((0, 0), |s| p.lsp_position(s.start));
    Target {
        path,
        line,
        character,
    }
}

/// The help a library step documents beside itself (`vars/<name>.txt`).
pub fn var_help(var_file: &Path) -> Option<String> {
    let help = std::fs::read_to_string(var_file.with_extension("txt")).ok()?;
    let help = help.trim();
    (!help.is_empty()).then(|| help.to_string())
}

/// `call`'s parameter list in a vars file (`(Map args)`), for details.
pub fn call_signature(var_file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(var_file).ok()?;
    let p = dsl::parse(&text);
    p.body.iter().find_map(|s| match s {
        Stmt::Def { name, params, .. } if name == "call" => Some(p.slice(*params).to_string()),
        _ => None,
    })
}

/// `file:///a%20b/c` → `/a b/c`.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

/// `/a b/c` → `file:///a%20b/c`.
pub fn path_to_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
