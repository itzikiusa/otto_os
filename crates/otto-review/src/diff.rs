//! Unified diff and `DiffResp` parsing for review scale and coverage mapping.
//!
//! Extracts exact per-file added/deleted line ranges, binary and diff-budget
//! omission markers, and deterministic lockfile/generated-file classifications
//! so:
//! - lockfiles and generated files never inflate the large-PR scope-bypass
//!   threshold (`scope::diff_scale`), and
//! - `coverage::build_coverage_map` accounts for every touched file and line
//!   with explicit omission reasons.

use std::collections::BTreeMap;
use std::fmt;

use otto_core::api::{DiffResp, LineOrigin};
use serde::{Deserialize, Serialize};

use crate::engine::DIFF_OMITTED_MARKER;

/// Inclusive 1-based line range `[start, end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

impl LineRange {
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// Number of lines covered by this inclusive range.
    pub const fn len(&self) -> u64 {
        if self.start > 0 && self.end >= self.start {
            (self.end - self.start) as u64 + 1
        } else {
            0
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl fmt::Display for LineRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start == self.end {
            write!(f, "{}", self.start)
        } else {
            write!(f, "{}-{}", self.start, self.end)
        }
    }
}

/// Collapse a list of 1-based line numbers into sorted, disjoint, inclusive
/// [`LineRange`] spans. Zero values are ignored.
pub fn compress_line_ranges(lines: &[u32]) -> Vec<LineRange> {
    let mut sorted: Vec<u32> = lines.iter().copied().filter(|&n| n > 0).collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_unstable();
    sorted.dedup();
    let mut ranges: Vec<LineRange> = Vec::new();
    let mut start = sorted[0];
    let mut end = sorted[0];
    for &n in &sorted[1..] {
        if n == end.saturating_add(1) {
            end = n;
        } else {
            ranges.push(LineRange::new(start, end));
            start = n;
            end = n;
        }
    }
    ranges.push(LineRange::new(start, end));
    ranges
}

/// Merge two sets of [`LineRange`] spans into sorted, disjoint spans.
fn merge_line_ranges(a: &[LineRange], b: &[LineRange]) -> Vec<LineRange> {
    let mut all: Vec<LineRange> = a
        .iter()
        .chain(b.iter())
        .copied()
        .filter(|r| !r.is_empty())
        .collect();
    if all.is_empty() {
        return Vec::new();
    }
    all.sort();
    let mut out: Vec<LineRange> = Vec::with_capacity(all.len());
    let mut cur = all[0];
    for r in all.into_iter().skip(1) {
        if r.start <= cur.end.saturating_add(1) {
            cur.end = cur.end.max(r.end);
        } else {
            out.push(cur);
            cur = r;
        }
    }
    out.push(cur);
    out
}

/// Per-file diff metadata extracted from unified diff text or [`DiffResp`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFileEntry {
    /// Repo-relative normalized path (new path for adds/renames, old path for deletes).
    pub path: String,
    /// Previous repo-relative path when renamed (`old_path != path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// 1-based inclusive line ranges added in the new file (observed in hunks).
    pub added_ranges: Vec<LineRange>,
    /// 1-based inclusive line ranges deleted from the old file (observed in hunks).
    pub deleted_ranges: Vec<LineRange>,
    /// Total added lines in this file (including clipped/omitted lines when known).
    pub added_lines: u64,
    /// Total deleted lines in this file (including clipped/omitted lines when known).
    pub deleted_lines: u64,
    /// Added lines actually present in the diff seen by reviewers.
    pub rendered_added_lines: u64,
    /// Deleted lines actually present in the diff seen by reviewers.
    pub rendered_deleted_lines: u64,
    /// True when the file is binary (`Binary files ... differ`, `GIT binary patch`,
    /// `is_binary`, or `(diff omitted: binary file ...)`).
    pub is_binary: bool,
    /// Non-`None` when classified as a lockfile or generated file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_reason: Option<String>,
    /// True when this file's hunks were omitted or clipped by a diff size/line/byte
    /// cap or provider truncation.
    pub budget_omitted: bool,
    /// Human-readable cause for [`Self::budget_omitted`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_omission_note: Option<String>,
}

impl DiffFileEntry {
    /// Total changed lines (`added_lines + deleted_lines`).
    pub const fn changed_lines(&self) -> u64 {
        self.added_lines.saturating_add(self.deleted_lines)
    }

    /// Changed lines actually rendered in the diff (`rendered_added + rendered_deleted`).
    pub const fn rendered_changed_lines(&self) -> u64 {
        self.rendered_added_lines
            .saturating_add(self.rendered_deleted_lines)
    }

    /// Whether this file was classified as a lockfile or generated file.
    pub const fn is_generated_or_lockfile(&self) -> bool {
        self.generated_reason.is_some()
    }
}

/// Scale breakdown of a diff, separating reviewable code changes from
/// lockfiles/generated artifacts and binaries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffScale {
    /// Total files touched by the diff (including generated/lockfiles and binaries).
    pub total_files: usize,
    /// Non-generated, non-binary files in the diff.
    pub reviewable_files: usize,
    /// Files classified as lockfiles or generated artifacts.
    pub generated_or_lockfile_files: usize,
    /// Binary files in the diff.
    pub binary_files: usize,
    /// Total added + deleted lines across every file in the diff.
    pub total_changed_lines: u64,
    /// Added + deleted lines excluding lockfiles and generated files — the
    /// line count used for PR size tiers (`small` / `medium` / `large`).
    pub reviewable_changed_lines: u64,
    /// Added + deleted lines inside lockfiles and generated files.
    pub generated_or_lockfile_lines: u64,
}

/// Structured representation of a review diff (from unified text or [`DiffResp`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedDiff {
    /// Files touched by the diff, sorted deterministically by [`DiffFileEntry::path`].
    pub files: Vec<DiffFileEntry>,
    /// True when any file was omitted/clipped due to diff budget or when a
    /// global truncation trailer was present.
    pub diff_truncated: bool,
    /// Count of omitted files known only via aggregate trailer (e.g.,
    /// `"42 more untracked files not shown"`).
    pub unlisted_omitted_files: u64,
    /// Global truncation/omission explanations not tied to a single listed file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_omission_notes: Vec<String>,
    /// Added/deleted lines found in headerless synthetic diffs (no file header).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub loose_changed_lines: u64,
}

const fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

impl ParsedDiff {
    /// Compute the [`DiffScale`] breakdown separating reviewable code from
    /// lockfiles, generated files, and binaries.
    pub fn scale(&self) -> DiffScale {
        let mut s = DiffScale {
            total_files: self.files.len(),
            total_changed_lines: self.loose_changed_lines,
            reviewable_changed_lines: self.loose_changed_lines,
            ..Default::default()
        };
        for f in &self.files {
            let lines = f.changed_lines();
            s.total_changed_lines = s.total_changed_lines.saturating_add(lines);
            if f.is_generated_or_lockfile() {
                s.generated_or_lockfile_files += 1;
                s.generated_or_lockfile_lines = s.generated_or_lockfile_lines.saturating_add(lines);
            } else if f.is_binary {
                s.binary_files += 1;
            } else {
                s.reviewable_files += 1;
                s.reviewable_changed_lines = s.reviewable_changed_lines.saturating_add(lines);
            }
        }
        s
    }
}

/// Exact basenames of dependency lockfiles across ecosystems.
const LOCKFILE_BASENAMES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "deno.lock",
    "go.sum",
    "poetry.lock",
    "Pipfile.lock",
    "uv.lock",
    "pdm.lock",
    "Gemfile.lock",
    "composer.lock",
    "Package.resolved",
    "Podfile.lock",
    "Cartfile.resolved",
    "packages.lock.json",
    "gradle.lockfile",
    "flake.lock",
    "pubspec.lock",
    "mix.lock",
    ".terraform.lock.hcl",
    "MODULE.bazel.lock",
];

/// Suffixes that unambiguously identify machine-generated code, minified
/// bundles, source maps, or test snapshot blobs.
const GENERATED_SUFFIXES: &[(&str, &str)] = &[
    (".pb.go", "generated protobuf (.pb.go)"),
    (".pb.rs", "generated protobuf (.pb.rs)"),
    ("_pb2.py", "generated protobuf (_pb2.py)"),
    ("_pb2_grpc.py", "generated gRPC (_pb2_grpc.py)"),
    (".pb.cc", "generated protobuf (.pb.cc)"),
    (".pb.h", "generated protobuf (.pb.h)"),
    (".pb.swift", "generated protobuf (.pb.swift)"),
    (".pb.ts", "generated protobuf (.pb.ts)"),
    (".pb.js", "generated protobuf (.pb.js)"),
    (".gen.go", "generated code (.gen.go)"),
    (".gen.ts", "generated code (.gen.ts)"),
    (".gen.js", "generated code (.gen.js)"),
    (".gen.rs", "generated code (.gen.rs)"),
    (".gen.cs", "generated code (.gen.cs)"),
    (".g.dart", "generated code (.g.dart)"),
    (".freezed.dart", "generated code (.freezed.dart)"),
    (".generated.go", "generated code (.generated.go)"),
    (".generated.ts", "generated code (.generated.ts)"),
    (".generated.js", "generated code (.generated.js)"),
    (".generated.rs", "generated code (.generated.rs)"),
    (".generated.cs", "generated code (.generated.cs)"),
    (".generated.swift", "generated code (.generated.swift)"),
    (".generated.kt", "generated code (.generated.kt)"),
    ("_generated.go", "generated code (_generated.go)"),
    ("_generated.ts", "generated code (_generated.ts)"),
    ("_generated.rs", "generated code (_generated.rs)"),
    (".designer.cs", "generated designer file (.designer.cs)"),
    (".Designer.cs", "generated designer file (.Designer.cs)"),
    (".min.js", "minified bundle (.min.js)"),
    (".min.mjs", "minified bundle (.min.mjs)"),
    (".min.cjs", "minified bundle (.min.cjs)"),
    (".min.css", "minified bundle (.min.css)"),
    (".bundle.js", "bundled asset (.bundle.js)"),
    (".js.map", "source map (.js.map)"),
    (".mjs.map", "source map (.mjs.map)"),
    (".css.map", "source map (.css.map)"),
    (".snap", "test snapshot (.snap)"),
    (".snap.new", "test snapshot (.snap.new)"),
];

/// Classify a path (and optional top-of-file header lines, within the first
/// ~15 lines of the file) as a lockfile or generated artifact.
///
/// Returns `Some(reason)` with a human-readable explanation when the file is
/// unambiguously a lockfile, vendored dependency, or generated artifact; `None`
/// for hand-authored source, config, manifests (`Cargo.toml`, `package.json`,
/// `go.mod`), and documentation.
pub fn classify_generated_or_lockfile(path: &str, header_lines: &[&str]) -> Option<String> {
    let norm = otto_state::review_findings::normalize_finding_path(path);
    if norm.is_empty() {
        return None;
    }

    // 1. Directory-level exclusions (strictly canonical generated/vendored dirs).
    // Note: `vendor/` only matches at repo root so `src/vendor/stripe.rs` is
    // NOT misclassified.
    if norm.starts_with("vendor/") {
        return Some("vendored directory (vendor/)".to_string());
    }
    for seg in norm.split('/') {
        if seg == "node_modules" {
            return Some("vendored directory (node_modules/)".to_string());
        }
        if seg == "__generated__" {
            return Some("generated directory (__generated__/)".to_string());
        }
    }

    // 2. Exact lockfile basenames.
    let basename = norm.rsplit('/').next().unwrap_or(norm);
    if LOCKFILE_BASENAMES.contains(&basename) {
        return Some(format!("lockfile ({basename})"));
    }

    // 3. Unambiguous generated / minified / snapshot suffixes.
    for (suffix, label) in GENERATED_SUFFIXES {
        if basename.ends_with(suffix) {
            return Some((*label).to_string());
        }
    }

    // 4. Canonical top-of-file generated comment headers (e.g. Go's
    // `// Code generated ... DO NOT EDIT.`, Meta's `@generated`, protoc/sqlc).
    for raw in header_lines {
        if let Some(marker) = match_generated_header_line(raw) {
            return Some(format!("generated file header ({marker})"));
        }
    }

    None
}

/// Path-only check for lockfiles and generated files (no content headers).
pub fn is_generated_or_lockfile_path(path: &str) -> bool {
    classify_generated_or_lockfile(path, &[]).is_some()
}

/// Match canonical machine-generated comment headers. Requires a comment
/// prefix so string literals in normal source code never match.
fn match_generated_header_line(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    let comment_body = trimmed
        .strip_prefix("//")
        .or_else(|| trimmed.strip_prefix('#'))
        .or_else(|| trimmed.strip_prefix("/*"))
        .or_else(|| trimmed.strip_prefix('*'))
        .or_else(|| trimmed.strip_prefix("--"))
        .or_else(|| trimmed.strip_prefix("<!--"))
        .or_else(|| trimmed.strip_prefix(';'))?
        .trim();
    let lower = comment_body.to_ascii_lowercase();
    if lower.starts_with("code generated") && lower.contains("do not edit") {
        return Some("Code generated ... DO NOT EDIT");
    }
    // Ignore `@generated` doc comments that explicitly negate it (`not @generated`).
    if (lower.starts_with("@generated") || lower.contains(" @generated"))
        && !lower.contains("not @generated")
    {
        return Some("@generated");
    }
    if lower.starts_with("automatically generated")
        || lower.starts_with("auto-generated")
        || lower.starts_with("autogenerated")
        || lower.starts_with("this file is automatically generated")
        || lower.starts_with("this file was automatically generated")
        || lower.starts_with("this file is generated")
        || lower.starts_with("this file was generated")
    {
        return Some("auto-generated header");
    }
    if lower.contains("do not edit")
        && (lower.contains("generated")
            || lower.contains("autogenerated")
            || lower.contains("auto-generated"))
    {
        return Some("generated ... DO NOT EDIT");
    }
    None
}

/// Compute [`DiffScale`] directly from unified diff text.
pub fn diff_scale(diff: &str) -> DiffScale {
    parse_unified_diff(diff).scale()
}

/// Parse unified diff text (git diff, `engine::render_diff`, or
/// `otto_git::LocalGit::review_diff_text`) into a deterministic [`ParsedDiff`].
pub fn parse_unified_diff(diff: &str) -> ParsedDiff {
    let mut state = ParserState::default();
    let lines: Vec<&str> = diff.lines().collect();
    let mut idx = 0usize;

    while idx < lines.len() {
        let line = lines[idx];

        // 1. Explicit `(diff omitted: ...)` marker (from `render_diff` or
        //    `otto_git::untracked::append_review_untracked_diff`). Always
        //    exits any active hunk or binary payload.
        if let Some(rest) = line.strip_prefix(DIFF_OMITTED_MARKER) {
            state.finish_active_hunk(true);
            state.in_binary_patch = false;
            let detail = rest.trim_end_matches(')').trim();
            state.handle_omission_marker(detail);
            idx += 1;
            continue;
        }

        // 2. `diff --git a/... b/...` always starts a new file block (never
        //    a valid hunk body line because hunk lines begin with `' '`, `'+'`,
        //    `'-'`, or `'\\'`).
        if let Some(rest) = line.strip_prefix("diff --git ") {
            state.flush_current_file();
            let (old_p, new_p) = parse_diff_git_header(rest);
            state.current = Some(RawFile {
                old_path: old_p,
                new_path: new_p,
                ..Default::default()
            });
            idx += 1;
            continue;
        }

        // 3. Inside an active hunk: track exact old/new line numbers and
        //    remaining counts. This keeps deleted `-- ...` lines (`--- ...`)
        //    from being mistaken for file headers.
        if state.in_hunk() {
            if let Some(content) = line.strip_prefix('+') {
                state.record_added(content);
                idx += 1;
                continue;
            }
            if line.starts_with('-') {
                state.record_deleted();
                idx += 1;
                continue;
            }
            if let Some(content) = line.strip_prefix(' ') {
                state.record_context(content);
                idx += 1;
                continue;
            }
            if line.starts_with("\\ ") {
                // `\ No newline at end of file` — does not advance line counters.
                idx += 1;
                continue;
            }
            if line.is_empty() && state.hunk_old_rem > 0 && state.hunk_new_rem > 0 {
                // Stripped trailing space on an empty context line.
                state.record_context("");
                idx += 1;
                continue;
            }
            // Any other prefix ends the hunk (e.g., next `@@` or `--- ` header).
            state.finish_active_hunk(false);
        }

        // 4. Inside a `GIT binary patch` payload: ignore encoded lines until
        //    a new file header (`diff --git` or `--- ` + `+++ `).
        if state.in_binary_patch {
            if line.starts_with("--- ") && lines.get(idx + 1).is_some_and(|n| n.starts_with("+++ "))
            {
                state.in_binary_patch = false;
                // Fall through to header pair handling below.
            } else {
                idx += 1;
                continue;
            }
        }

        // 5. `--- <old>` + `+++ <new>` header pair.
        if let Some(old_raw) = line.strip_prefix("--- ") {
            if let Some(new_raw) = lines.get(idx + 1).and_then(|n| n.strip_prefix("+++ ")) {
                let old_p = clean_header_path(old_raw, true);
                let new_p = clean_header_path(new_raw, true);
                let starts_new_file = match state.current.as_ref() {
                    None => true,
                    Some(cur) => cur.seen_plus_minus_pair || cur.has_hunks_or_omission(),
                };
                if starts_new_file {
                    state.flush_current_file();
                    state.current = Some(RawFile::default());
                }
                if let Some(cur) = state.current.as_mut() {
                    if old_p.is_some() {
                        cur.old_path = old_p;
                    }
                    if new_p.is_some() {
                        cur.new_path = new_p;
                    }
                    cur.seen_plus_minus_pair = true;
                }
                idx += 2;
                continue;
            }
        }

        // 6. Hunk header `@@ -old_start[,old_count] +new_start[,new_count] @@`.
        if let Some(hunk) = parse_hunk_header(line) {
            state.start_hunk(hunk);
            idx += 1;
            continue;
        }

        // 7. Git file metadata lines between `diff --git` and `@@`.
        if let Some(p) = line.strip_prefix("rename from ") {
            if let Some(cur) = state.current.as_mut() {
                cur.old_path = clean_header_path(p, false);
            }
            idx += 1;
            continue;
        }
        if let Some(p) = line.strip_prefix("rename to ") {
            if let Some(cur) = state.current.as_mut() {
                cur.new_path = clean_header_path(p, false);
            }
            idx += 1;
            continue;
        }
        if let Some(p) = line.strip_prefix("copy from ") {
            if let Some(cur) = state.current.as_mut() {
                cur.old_path = clean_header_path(p, false);
            }
            idx += 1;
            continue;
        }
        if let Some(p) = line.strip_prefix("copy to ") {
            if let Some(cur) = state.current.as_mut() {
                cur.new_path = clean_header_path(p, false);
            }
            idx += 1;
            continue;
        }
        if line.starts_with("Binary files ") && line.ends_with(" differ") {
            if let Some(cur) = state.current.as_mut() {
                cur.is_binary = true;
            }
            idx += 1;
            continue;
        }
        if line == "GIT binary patch" {
            if let Some(cur) = state.current.as_mut() {
                cur.is_binary = true;
            }
            state.in_binary_patch = true;
            idx += 1;
            continue;
        }

        // 8. Headerless `+`/`-` lines (e.g., synthetic test snippets that omit
        //    `@@` hunk headers after `---`/`+++` or altogether).
        if let Some(content) = line.strip_prefix('+') {
            if !line.starts_with("+++") {
                state.record_headerless_added(content);
            }
            idx += 1;
            continue;
        }
        if line.starts_with('-') && !line.starts_with("---") {
            state.record_headerless_deleted();
            idx += 1;
            continue;
        }

        idx += 1;
    }

    state.finish()
}

/// Convert a structured [`DiffResp`] into a [`ParsedDiff`], optionally
/// mirroring [`crate::engine::render_diff`]'s byte `cap` while retaining exact
/// omitted line counts from [`otto_core::api::FileDiff::added`] / `deleted`.
pub fn parse_diff_resp(diff: &DiffResp, cap: Option<usize>) -> ParsedDiff {
    let mut by_path: BTreeMap<String, DiffFileEntry> = BTreeMap::new();
    let mut diff_truncated = diff.truncated == Some(true);
    let mut global_omission_notes = Vec::new();
    let mut rendered_bytes = 0usize;
    let mut capped = false;

    for file in &diff.files {
        let path = otto_state::review_findings::normalize_finding_path(&file.path).to_string();
        if path.is_empty() {
            continue;
        }
        let old_path = file
            .old_path
            .as_deref()
            .map(otto_state::review_findings::normalize_finding_path)
            .filter(|o| !o.is_empty() && *o != path)
            .map(str::to_string);

        // Extract observed hunk line numbers and top-of-file header lines.
        let mut added_nums: Vec<u32> = Vec::new();
        let mut deleted_nums: Vec<u32> = Vec::new();
        let mut hunk_added: u64 = 0;
        let mut hunk_deleted: u64 = 0;
        let mut header_samples: Vec<String> = Vec::new();
        let mut rendered_file_len = format!("--- a/{path}\n+++ b/{path}\n").len();

        for hunk in &file.hunks {
            rendered_file_len += hunk.header.len() + 1;
            let parsed_hdr = parse_hunk_header(&hunk.header);
            let mut fallback_old = parsed_hdr.map_or(1, |h| h.old_start);
            let mut fallback_new = parsed_hdr.map_or(1, |h| h.new_start);

            for line in &hunk.lines {
                rendered_file_len +=
                    1 + line.content.len() + usize::from(!line.content.ends_with('\n'));
                match line.origin {
                    LineOrigin::Add => {
                        let ln = line.new_line.unwrap_or(fallback_new);
                        fallback_new = ln.saturating_add(1);
                        if ln > 0 {
                            added_nums.push(ln);
                            if ln <= 15 && header_samples.len() < 15 {
                                header_samples.push(line.content.clone());
                            }
                        }
                        hunk_added += 1;
                    }
                    LineOrigin::Del => {
                        let ln = line.old_line.unwrap_or(fallback_old);
                        fallback_old = ln.saturating_add(1);
                        if ln > 0 {
                            deleted_nums.push(ln);
                        }
                        hunk_deleted += 1;
                    }
                    LineOrigin::Context => {
                        let ln = line.new_line.unwrap_or(fallback_new);
                        fallback_old = line.old_line.unwrap_or(fallback_old).saturating_add(1);
                        fallback_new = ln.saturating_add(1);
                        if ln > 0 && ln <= 15 && header_samples.len() < 15 {
                            header_samples.push(line.content.clone());
                        }
                    }
                }
            }
        }

        let header_refs: Vec<&str> = header_samples.iter().map(String::as_str).collect();
        let generated_reason = classify_generated_or_lockfile(&path, &header_refs);

        let mut budget_omitted = false;
        let mut budget_omission_note = None;

        if !file.is_binary {
            if capped {
                budget_omitted = true;
                budget_omission_note = Some("review size cap reached".to_string());
            } else if file.too_large == Some(true) {
                budget_omitted = true;
                budget_omission_note = Some("file diff too large".to_string());
            } else if file.hunks_omitted == Some(true) && file.hunks.is_empty() {
                budget_omitted = true;
                budget_omission_note = Some("provider diff budget reached".to_string());
            } else if let Some(limit) = cap {
                if rendered_bytes + rendered_file_len > limit {
                    capped = true;
                    budget_omitted = true;
                    budget_omission_note = Some("review size cap reached".to_string());
                } else {
                    rendered_bytes += rendered_file_len;
                }
            }
        }

        if budget_omitted {
            diff_truncated = true;
        }

        let total_added = if file.is_binary {
            0
        } else {
            u64::from(file.added.unwrap_or(0)).max(hunk_added)
        };
        let total_deleted = if file.is_binary {
            0
        } else {
            u64::from(file.deleted.unwrap_or(0)).max(hunk_deleted)
        };
        let (rendered_added_lines, rendered_deleted_lines, added_ranges, deleted_ranges) =
            if file.is_binary || budget_omitted {
                (0, 0, Vec::new(), Vec::new())
            } else {
                (
                    hunk_added,
                    hunk_deleted,
                    compress_line_ranges(&added_nums),
                    compress_line_ranges(&deleted_nums),
                )
            };

        let entry = DiffFileEntry {
            path: path.clone(),
            old_path,
            added_ranges,
            deleted_ranges,
            added_lines: total_added,
            deleted_lines: total_deleted,
            rendered_added_lines,
            rendered_deleted_lines,
            is_binary: file.is_binary,
            generated_reason,
            budget_omitted,
            budget_omission_note,
        };
        merge_entry(&mut by_path, entry);
    }

    if diff.truncated == Some(true) && !by_path.values().any(|f| f.budget_omitted) {
        global_omission_notes
            .push("the provider truncated this diff — some files may be missing".to_string());
    }

    ParsedDiff {
        files: by_path.into_values().collect(),
        diff_truncated,
        unlisted_omitted_files: 0,
        global_omission_notes,
        loose_changed_lines: 0,
    }
}

fn merge_entry(map: &mut BTreeMap<String, DiffFileEntry>, incoming: DiffFileEntry) {
    use std::collections::btree_map::Entry;
    match map.entry(incoming.path.clone()) {
        Entry::Vacant(v) => {
            v.insert(incoming);
        }
        Entry::Occupied(mut o) => {
            let cur = o.get_mut();
            if cur.old_path.is_none() {
                cur.old_path = incoming.old_path;
            }
            cur.added_ranges = merge_line_ranges(&cur.added_ranges, &incoming.added_ranges);
            cur.deleted_ranges = merge_line_ranges(&cur.deleted_ranges, &incoming.deleted_ranges);
            cur.added_lines = cur.added_lines.saturating_add(incoming.added_lines);
            cur.deleted_lines = cur.deleted_lines.saturating_add(incoming.deleted_lines);
            cur.rendered_added_lines = cur
                .rendered_added_lines
                .saturating_add(incoming.rendered_added_lines);
            cur.rendered_deleted_lines = cur
                .rendered_deleted_lines
                .saturating_add(incoming.rendered_deleted_lines);
            cur.is_binary |= incoming.is_binary;
            if cur.generated_reason.is_none() {
                cur.generated_reason = incoming.generated_reason;
            }
            cur.budget_omitted |= incoming.budget_omitted;
            if cur.budget_omission_note.is_none() {
                cur.budget_omission_note = incoming.budget_omission_note;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HunkHeader {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

/// Parse `@@ -old_start[,old_count] +new_start[,new_count] @@ ...`.
fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let rest = line.strip_prefix("@@ -")?;
    let end_idx = rest.find(" @@")?;
    let span = &rest[..end_idx];
    let (old_part, new_part) = span.split_once(" +")?;
    let (old_start, old_count) = parse_hunk_range(old_part)?;
    let (new_start, new_count) = parse_hunk_range(new_part)?;
    Some(HunkHeader {
        old_start,
        old_count,
        new_start,
        new_count,
    })
}

fn parse_hunk_range(spec: &str) -> Option<(u32, u32)> {
    match spec.split_once(',') {
        Some((s, c)) => Some((s.parse().ok()?, c.parse().ok()?)),
        None => Some((spec.parse().ok()?, 1)),
    }
}

/// Parse `diff --git <a_path> <b_path>`.
fn parse_diff_git_header(rest: &str) -> (Option<String>, Option<String>) {
    let rest = rest.trim();
    if let Some((first, tail)) = split_quoted_token(rest) {
        let tail = tail.trim_start();
        let second = if tail.starts_with('"') {
            split_quoted_token(tail).map(|(s, _)| s)
        } else {
            Some(tail.to_string())
        };
        return (
            clean_header_path(&first, true),
            second.as_deref().and_then(|s| clean_header_path(s, true)),
        );
    }
    // Common case (works even for unquoted paths containing spaces):
    // `a/<path> b/<path>` has exact symmetry around the middle space.
    if let Some(after_a) = rest.strip_prefix("a/") {
        if after_a.len() >= 3 && (after_a.len() - 3).is_multiple_of(2) {
            let mid = (after_a.len() - 3) / 2;
            if after_a.is_char_boundary(mid)
                && after_a[mid..].starts_with(" b/")
                && after_a[..mid] == after_a[mid + 3..]
            {
                let p = clean_header_path(&after_a[..mid], false);
                return (p.clone(), p);
            }
        }
        if let Some((left, right)) = after_a.rsplit_once(" b/") {
            return (
                clean_header_path(left, false),
                clean_header_path(right, false),
            );
        }
    }
    if let Some((left, right)) = rest.split_once(' ') {
        return (
            clean_header_path(left, true),
            clean_header_path(right, true),
        );
    }
    (None, None)
}

fn split_quoted_token(s: &str) -> Option<(String, &str)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut i = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return Some((s[..=i].to_string(), &s[i + 1..]));
        }
        i += 1;
    }
    None
}

fn clean_header_path(raw: &str, strip_side: bool) -> Option<String> {
    let raw = raw.split('\t').next().unwrap_or(raw).trim();
    if raw.is_empty() || raw == "/dev/null" {
        return None;
    }
    let unquoted = if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        unescape_git_quoted(&raw[1..raw.len() - 1])
    } else {
        raw.to_string()
    };
    if unquoted == "/dev/null" || unquoted.is_empty() {
        return None;
    }
    let stripped = if strip_side {
        unquoted
            .strip_prefix("a/")
            .or_else(|| unquoted.strip_prefix("b/"))
            .unwrap_or(&unquoted)
    } else {
        &unquoted
    };
    let norm = otto_state::review_findings::normalize_finding_path(stripped);
    (!norm.is_empty()).then(|| norm.to_string())
}

/// Decode git's C-style escapes inside quoted paths (`\"`, `\\`, `\t`, `\n`,
/// `\r`, and octal `\NNN` byte sequences).
fn unescape_git_quoted(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'"' => {
                    out.push(b'"');
                    i += 2;
                }
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                }
                b'0'..=b'3' if i + 3 < bytes.len() => {
                    if let Some(val) = std::str::from_utf8(&bytes[i + 1..i + 4])
                        .ok()
                        .and_then(|oct| u8::from_str_radix(oct, 8).ok())
                    {
                        out.push(val);
                        i += 4;
                    } else {
                        out.push(bytes[i + 1]);
                        i += 2;
                    }
                }
                other => {
                    out.push(other);
                    i += 2;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Default)]
struct RawFile {
    old_path: Option<String>,
    new_path: Option<String>,
    seen_plus_minus_pair: bool,
    seen_hunk: bool,
    added_nums: Vec<u32>,
    deleted_nums: Vec<u32>,
    rendered_added: u64,
    rendered_deleted: u64,
    clipped_added: u64,
    clipped_deleted: u64,
    header_samples: Vec<String>,
    is_binary: bool,
    budget_omitted: bool,
    budget_omission_note: Option<String>,
}

impl RawFile {
    fn has_hunks_or_omission(&self) -> bool {
        self.seen_hunk
            || self.rendered_added > 0
            || self.rendered_deleted > 0
            || self.is_binary
            || self.budget_omitted
    }

    fn into_entry(self) -> Option<DiffFileEntry> {
        let path = self.new_path.clone().or_else(|| self.old_path.clone())?;
        let old_path = match (&self.old_path, &self.new_path) {
            (Some(old), Some(new)) if old != new => Some(old.clone()),
            _ => None,
        };
        let header_refs: Vec<&str> = self.header_samples.iter().map(String::as_str).collect();
        let generated_reason = classify_generated_or_lockfile(&path, &header_refs);
        let added_lines = self.rendered_added.saturating_add(self.clipped_added);
        let deleted_lines = self.rendered_deleted.saturating_add(self.clipped_deleted);
        Some(DiffFileEntry {
            path,
            old_path,
            added_ranges: compress_line_ranges(&self.added_nums),
            deleted_ranges: compress_line_ranges(&self.deleted_nums),
            added_lines,
            deleted_lines,
            rendered_added_lines: self.rendered_added,
            rendered_deleted_lines: self.rendered_deleted,
            is_binary: self.is_binary,
            generated_reason,
            budget_omitted: self.budget_omitted,
            budget_omission_note: self.budget_omission_note,
        })
    }
}

#[derive(Default)]
struct ParserState {
    files: BTreeMap<String, DiffFileEntry>,
    current: Option<RawFile>,
    hunk_old_line: u32,
    hunk_new_line: u32,
    hunk_old_rem: u32,
    hunk_new_rem: u32,
    in_binary_patch: bool,
    diff_truncated: bool,
    unlisted_omitted_files: u64,
    global_omission_notes: Vec<String>,
    loose_changed_lines: u64,
}

impl ParserState {
    const fn in_hunk(&self) -> bool {
        self.hunk_old_rem > 0 || self.hunk_new_rem > 0
    }

    fn start_hunk(&mut self, h: HunkHeader) {
        self.finish_active_hunk(false);
        self.hunk_old_line = h.old_start;
        self.hunk_new_line = h.new_start;
        self.hunk_old_rem = h.old_count;
        self.hunk_new_rem = h.new_count;
        if let Some(cur) = self.current.as_mut() {
            cur.seen_hunk = true;
        }
    }

    fn finish_active_hunk(&mut self, clipped: bool) {
        if clipped && self.in_hunk() {
            if let Some(cur) = self.current.as_mut() {
                // Exact for pure-addition (`old_rem == 0`) or pure-deletion
                // (`new_rem == 0`) hunks, and a sound lower bound for mixed hunks.
                let extra_add = u64::from(self.hunk_new_rem.saturating_sub(self.hunk_old_rem));
                let extra_del = u64::from(self.hunk_old_rem.saturating_sub(self.hunk_new_rem));
                cur.clipped_added = cur.clipped_added.saturating_add(extra_add);
                cur.clipped_deleted = cur.clipped_deleted.saturating_add(extra_del);
            }
        }
        self.hunk_old_rem = 0;
        self.hunk_new_rem = 0;
    }

    fn record_added(&mut self, content: &str) {
        if let Some(cur) = self.current.as_mut() {
            cur.rendered_added += 1;
            if self.hunk_new_line > 0 {
                cur.added_nums.push(self.hunk_new_line);
                if self.hunk_new_line <= 15 && cur.header_samples.len() < 15 {
                    cur.header_samples.push(content.to_string());
                }
            }
        } else {
            self.loose_changed_lines += 1;
        }
        self.hunk_new_line = self.hunk_new_line.saturating_add(1);
        self.hunk_new_rem = self.hunk_new_rem.saturating_sub(1);
    }

    fn record_deleted(&mut self) {
        if let Some(cur) = self.current.as_mut() {
            cur.rendered_deleted += 1;
            if self.hunk_old_line > 0 {
                cur.deleted_nums.push(self.hunk_old_line);
            }
        } else {
            self.loose_changed_lines += 1;
        }
        self.hunk_old_line = self.hunk_old_line.saturating_add(1);
        self.hunk_old_rem = self.hunk_old_rem.saturating_sub(1);
    }

    fn record_context(&mut self, content: &str) {
        if let Some(cur) = self.current.as_mut() {
            if self.hunk_new_line > 0 && self.hunk_new_line <= 15 && cur.header_samples.len() < 15 {
                cur.header_samples.push(content.to_string());
            }
        }
        self.hunk_old_line = self.hunk_old_line.saturating_add(1);
        self.hunk_new_line = self.hunk_new_line.saturating_add(1);
        self.hunk_old_rem = self.hunk_old_rem.saturating_sub(1);
        self.hunk_new_rem = self.hunk_new_rem.saturating_sub(1);
    }

    fn record_headerless_added(&mut self, content: &str) {
        if let Some(cur) = self.current.as_mut() {
            cur.rendered_added += 1;
            if cur.header_samples.len() < 15 {
                cur.header_samples.push(content.to_string());
            }
        } else {
            self.loose_changed_lines += 1;
        }
    }

    fn record_headerless_deleted(&mut self) {
        if let Some(cur) = self.current.as_mut() {
            cur.rendered_deleted += 1;
        } else {
            self.loose_changed_lines += 1;
        }
    }

    fn handle_omission_marker(&mut self, detail: &str) {
        let lower = detail.to_ascii_lowercase();
        // Global aggregate trailers (not bound to a specific file).
        if let Some(count) = parse_unlisted_count(&lower) {
            self.diff_truncated = true;
            self.unlisted_omitted_files = self.unlisted_omitted_files.saturating_add(count);
            self.global_omission_notes.push(detail.to_string());
            return;
        }
        if lower.starts_with("the provider truncated this diff") {
            self.diff_truncated = true;
            self.global_omission_notes.push(detail.to_string());
            return;
        }

        if let Some(cur) = self.current.as_mut() {
            if lower.starts_with("binary file") {
                cur.is_binary = true;
            } else {
                cur.budget_omitted = true;
                cur.budget_omission_note = Some(detail.to_string());
                self.diff_truncated = true;
            }
        } else {
            self.diff_truncated = true;
            self.global_omission_notes.push(detail.to_string());
        }
    }

    fn flush_current_file(&mut self) {
        self.finish_active_hunk(false);
        self.in_binary_patch = false;
        if let Some(entry) = self.current.take().and_then(RawFile::into_entry) {
            if entry.budget_omitted {
                self.diff_truncated = true;
            }
            merge_entry(&mut self.files, entry);
        }
    }

    fn finish(mut self) -> ParsedDiff {
        self.flush_current_file();
        ParsedDiff {
            files: self.files.into_values().collect(),
            diff_truncated: self.diff_truncated,
            unlisted_omitted_files: self.unlisted_omitted_files,
            global_omission_notes: self.global_omission_notes,
            loose_changed_lines: self.loose_changed_lines,
        }
    }
}

/// Parse `"42 more untracked files not shown — ..."` -> `Some(42)`.
fn parse_unlisted_count(lower: &str) -> Option<u64> {
    let first = lower.split_whitespace().next()?;
    let count: u64 = first.parse().ok()?;
    if lower.contains("more untracked file") || lower.contains("more files not shown") {
        Some(count)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compresses_contiguous_and_disjoint_line_ranges() {
        assert_eq!(compress_line_ranges(&[]), vec![]);
        assert_eq!(compress_line_ranges(&[0]), vec![]);
        assert_eq!(
            compress_line_ranges(&[12, 10, 11, 10, 20, 21, 5]),
            vec![
                LineRange::new(5, 5),
                LineRange::new(10, 12),
                LineRange::new(20, 21),
            ]
        );
        assert_eq!(LineRange::new(5, 5).to_string(), "5");
        assert_eq!(LineRange::new(10, 12).to_string(), "10-12");
        assert_eq!(LineRange::new(10, 12).len(), 3);
    }

    #[test]
    fn parses_multi_hunk_diff_with_exact_line_ranges_and_sql_dashes() {
        let diff = "\
diff --git a/src/query.sql b/src/query.sql
index 111..222 100644
--- a/src/query.sql
+++ b/src/query.sql
@@ -10,4 +10,5 @@
 SELECT 1;
--- old sql comment
-SELECT 2;
+SELECT 20;
+SELECT 21;
+SELECT 22;
 SELECT 3;
@@ -40,2 +41,3 @@
 SELECT 4;
+SELECT 5;
 SELECT 6;
";
        let parsed = parse_unified_diff(diff);
        assert!(!parsed.diff_truncated);
        assert_eq!(parsed.files.len(), 1);
        let f = &parsed.files[0];
        assert_eq!(f.path, "src/query.sql");
        assert_eq!(
            f.added_ranges,
            vec![LineRange::new(11, 13), LineRange::new(42, 42)]
        );
        assert_eq!(f.deleted_ranges, vec![LineRange::new(11, 12)]);
        assert_eq!(f.added_lines, 4);
        assert_eq!(f.deleted_lines, 2);
        assert_eq!(f.changed_lines(), 6);
    }

    #[test]
    fn parses_renames_deletes_quoted_paths_and_binaries() {
        let diff = "\
diff --git a/old name.rs b/new name.rs
similarity index 100%
rename from old name.rs
rename to new name.rs
diff --git a/gone.rs b/gone.rs
deleted file mode 100644
--- a/gone.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-fn dead() {}
-fn gone() {}
diff --git \"a/dir/hello \\303\\251.rs\" \"b/dir/hello \\303\\251.rs\"
--- \"a/dir/hello \\303\\251.rs\"
+++ \"b/dir/hello \\303\\251.rs\"
@@ -1 +1,2 @@
 fn a() {}
+fn b() {}
diff --git a/assets/logo.png b/assets/logo.png
new file mode 100644
Binary files /dev/null and b/assets/logo.png differ
";
        let parsed = parse_unified_diff(diff);
        let paths: Vec<&str> = parsed.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "assets/logo.png",
                "dir/hello é.rs",
                "gone.rs",
                "new name.rs"
            ]
        );
        let logo = parsed
            .files
            .iter()
            .find(|f| f.path == "assets/logo.png")
            .unwrap();
        assert!(logo.is_binary);
        let renamed = parsed
            .files
            .iter()
            .find(|f| f.path == "new name.rs")
            .unwrap();
        assert_eq!(renamed.old_path.as_deref(), Some("old name.rs"));
        assert_eq!(renamed.changed_lines(), 0);
        let gone = parsed.files.iter().find(|f| f.path == "gone.rs").unwrap();
        assert_eq!(gone.old_path, None);
        assert_eq!(gone.deleted_ranges, vec![LineRange::new(1, 2)]);
        assert_eq!(gone.deleted_lines, 2);
    }

    #[test]
    fn parses_clipped_untracked_file_with_exact_rendered_vs_clipped_counts() {
        let diff = "\
diff --git a/big_new.rs b/big_new.rs
new file mode 100644
index 0000000..0000000
--- /dev/null
+++ b/big_new.rs
@@ -0,0 +1,500 @@
+line 1
+line 2
+line 3
(diff omitted: untracked file clipped at the review size cap — read big_new.rs on disk)
(diff omitted: 12 more untracked files not shown — review size cap reached)
";
        let parsed = parse_unified_diff(diff);
        assert!(parsed.diff_truncated);
        assert_eq!(parsed.unlisted_omitted_files, 12);
        assert_eq!(parsed.files.len(), 1);
        let f = &parsed.files[0];
        assert_eq!(f.path, "big_new.rs");
        assert!(f.budget_omitted);
        assert_eq!(f.rendered_added_lines, 3);
        assert_eq!(f.added_lines, 500);
        assert_eq!(f.added_ranges, vec![LineRange::new(1, 3)]);
    }

    #[test]
    fn classifies_lockfiles_generated_files_and_avoids_false_positives() {
        assert!(is_generated_or_lockfile_path("Cargo.lock"));
        assert!(is_generated_or_lockfile_path("ui/package-lock.json"));
        assert!(is_generated_or_lockfile_path("api/v1/service.pb.go"));
        assert!(is_generated_or_lockfile_path("dist/app.min.js"));
        assert!(is_generated_or_lockfile_path("vendor/github.com/a/b.go"));
        assert!(is_generated_or_lockfile_path("ui/node_modules/x/index.js"));
        assert!(is_generated_or_lockfile_path("src/__generated__/schema.ts"));
        assert!(is_generated_or_lockfile_path(
            "ui/tests/__snapshots__/a.test.ts.snap"
        ));

        // Hand-authored manifests and code must NOT be classified as generated.
        assert!(!is_generated_or_lockfile_path("Cargo.toml"));
        assert!(!is_generated_or_lockfile_path("ui/package.json"));
        assert!(!is_generated_or_lockfile_path("go.mod"));
        assert!(!is_generated_or_lockfile_path("src/vendor/stripe.rs"));
        assert!(!is_generated_or_lockfile_path(
            "crates/otto-review/src/diff.rs"
        ));

        // Top-of-file comment header detects go generate / protoc output,
        // while string literals (non-comment lines) do not.
        assert!(classify_generated_or_lockfile(
            "internal/mock/dao_mock.go",
            &[
                "// Code generated by mockery v2. DO NOT EDIT.",
                "package mock"
            ]
        )
        .is_some());
        assert!(classify_generated_or_lockfile(
            "src/parser.rs",
            &[r#"let marker = "// Code generated by protoc. DO NOT EDIT.";"#]
        )
        .is_none());
    }
}
