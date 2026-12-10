//! Escape analysis: `go build -o /dev/null -gcflags=-m <packages>` and a parser
//! for the compiler's `file:line:col: message` diagnostics (cmd/compile's
//! `-m` notes: "escapes to heap", "moved to heap: x", "leaking param: p",
//! "does not escape", "can inline f", "inlining call to f").

use std::collections::BTreeMap;
use std::path::Path;

use otto_core::{Error, Result};
use serde::Serialize;

use super::{run_go, tail, ModulePlan, GO_OPT_OUTPUT_CAP, GO_OPT_TIMEOUT};

/// Most diagnostics one run returns.
pub const MAX_ESCAPE_ITEMS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoEscapeKind {
    /// "x escapes to heap"
    Escape,
    /// "moved to heap: x"
    Moved,
    /// "leaking param: p" / "leaking param content: p" / "leaking closure reference x"
    Leak,
    /// "x does not escape"
    Stack,
    /// "can inline f" / "inlining call to f" / "cannot inline f: …"
    Inline,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoEscapeItem {
    /// Absolute path.
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub kind: GoEscapeKind,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GoEscapeResp {
    pub items: Vec<GoEscapeItem>,
    /// More diagnostics than [`MAX_ESCAPE_ITEMS`] (or the output cap).
    pub truncated: bool,
    /// The build failed for part of the scope: the end of its output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn classify(message: &str) -> GoEscapeKind {
    if message.starts_with("moved to heap:") {
        GoEscapeKind::Moved
    } else if message.ends_with("escapes to heap") || message.contains("escapes to heap:") {
        GoEscapeKind::Escape
    } else if message.starts_with("leaking ") {
        GoEscapeKind::Leak
    } else if message.ends_with("does not escape") {
        GoEscapeKind::Stack
    } else if message.starts_with("can inline ")
        || message.starts_with("inlining call to ")
        || message.starts_with("cannot inline ")
    {
        GoEscapeKind::Inline
    } else {
        GoEscapeKind::Other
    }
}

/// Parse `-gcflags=-m` output. Paths the compiler printed relative to `cwd`
/// (the module folder `go build` ran in) come back absolute; package headers
/// (`# pkg`) and lines without a position are skipped.
pub fn parse_gcflags_m(output: &str, cwd: &Path) -> Vec<GoEscapeItem> {
    output.lines().filter_map(|l| parse_line(l, cwd)).collect()
}

fn parse_line(line: &str, cwd: &Path) -> Option<GoEscapeItem> {
    if line.starts_with(['#', ' ', '\t']) {
        return None;
    }
    // `path:line:col: message`; the path itself may hold ':' (rare), so take the
    // first ':' followed by `<digits>:<digits>: `.
    line.match_indices(':').find_map(|(at, _)| {
        let (ln, col, rest) = position_after(&line[at + 1..])?;
        let file = Path::new(&line[..at]);
        if file.as_os_str().is_empty() {
            return None;
        }
        let abs = if file.is_absolute() {
            file.to_path_buf()
        } else {
            cwd.join(file)
        };
        let message = rest.trim().to_string();
        Some(GoEscapeItem {
            path: normalize(&abs),
            line: ln,
            col,
            kind: classify(&message),
            message,
        })
    })
}

/// `<digits>:<digits>: rest` → (line, col, rest).
fn position_after(s: &str) -> Option<(u32, u32, &str)> {
    let (ln, rest) = s.split_once(':')?;
    let (col, rest) = rest.split_once(": ")?;
    Some((ln.parse().ok()?, col.parse().ok()?, rest))
}

/// `/a/b/../c` → `/a/c` without touching the disk.
fn normalize(p: &Path) -> String {
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out.to_string_lossy().into_owned()
}

/// Run escape analysis for every plan and keep the in-scope diagnostics.
pub async fn run_escape(
    go: &Path,
    plans: &[ModulePlan],
    env: &BTreeMap<String, String>,
) -> Result<GoEscapeResp> {
    let mut items = Vec::new();
    let mut truncated = false;
    let mut errors = Vec::new();
    for plan in plans {
        let mut args: Vec<String> = ["build", "-o", "/dev/null", "-gcflags=-m"]
            .map(String::from)
            .to_vec();
        args.extend(plan.patterns.iter().cloned());
        let out = run_go(go, &args, &plan.dir, env, GO_OPT_TIMEOUT).await?;
        truncated |= out.stderr.len() >= GO_OPT_OUTPUT_CAP;
        let parsed = parse_gcflags_m(&out.stderr, &plan.dir);
        let notes = parsed
            .iter()
            .filter(|i| i.kind != GoEscapeKind::Other)
            .count();
        // Code inlined from GOROOT or the module cache is noted at its own file: not this module's.
        items.extend(parsed.into_iter().filter(|it| {
            let p = Path::new(&it.path);
            p.starts_with(&plan.dir) && plan.keeps(p)
        }));
        if !out.success() {
            let msg = tail(&format!("{}\n{}", out.stdout, out.stderr), 4000);
            if notes == 0 && plans.len() == 1 {
                return Err(Error::Invalid(format!("go build failed:\n{msg}")));
            }
            errors.push(msg);
        }
    }
    // One diagnostic per position and message (packages built twice repeat them).
    items.sort_by(|a, b| {
        (&a.path, a.line, a.col, &a.message).cmp(&(&b.path, b.line, b.col, &b.message))
    });
    items.dedup();
    if items.len() > MAX_ESCAPE_ITEMS {
        items.truncate(MAX_ESCAPE_ITEMS);
        truncated = true;
    }
    Ok(GoEscapeResp {
        items,
        truncated,
        error: (!errors.is_empty()).then(|| errors.join("\n")),
    })
}
