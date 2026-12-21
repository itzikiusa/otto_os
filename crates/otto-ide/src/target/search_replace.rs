//! Multi-file search-and-replace (`dry_run` preview and atomic writes) across
//! primary and attached workspace roots on local and SSH targets.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use otto_core::{Error, Result};
use regex::Regex;

/// Maximum generated output bytes for a single file replacement on Apply (`16 MiB`).
const MAX_REPLACE_FILE_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum cumulative generated output bytes across one Apply request (`64 MiB`).
const MAX_REPLACE_BATCH_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum remote stdout bytes buffered for a single SSH text search (`1 MiB`).
const MAX_SSH_SEARCH_STDOUT_BYTES: usize = 1024 * 1024;
const MAX_SSH_SEARCH_STDERR_BYTES: usize = 64 * 1024;

use crate::lsp_host::pool::LspPool;
use crate::types::{
    IdeReplacePreview, IdeReplaceReq, IdeReplaceResp, IdeSearchItem, IdeSearchItemKind,
    IdeSearchMode, IdeSearchReq, IdeSearchResp,
};

use super::fs_ops::{resolve_local_existing_in_roots, sha256_hex};
use super::search::{collect_local_files_multi, display_rel_path, CompiledFileGlob};
use super::{
    join_remote, map_io_err, resolve_remote_in_roots, ResolvedTarget, TargetManager,
    MAX_SEARCH_FILE_BYTES,
};

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn replace_local_sync(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    req: &IdeReplaceReq,
    matcher: &Regex,
    lsp_pool: Option<&LspPool>,
) -> Result<IdeReplaceResp> {
    let candidates = match &req.paths {
        Some(explicit) => {
            let scope = req
                .scope_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| resolve_local_existing_in_roots(root, additional_roots, !restricted, s))
                .transpose()?;
            let mut v = Vec::with_capacity(explicit.len());
            for p in explicit {
                let (canon, _) =
                    resolve_local_existing_in_roots(root, additional_roots, !restricted, p)?;
                // A preview returns absolute, canonical file names. Do not
                // follow a link that replaced one of those paths before Apply.
                let requested = Path::new(p);
                if requested.is_absolute()
                    && requested != canon
                    && std::iter::once(root)
                        .chain(additional_roots.iter().map(PathBuf::as_path))
                        .any(|r| requested.starts_with(r))
                    && !requested
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                {
                    continue;
                }
                if scope.as_ref().is_none_or(|(dir, _)| canon.starts_with(dir)) {
                    v.push(canon.to_string_lossy().into_owned());
                }
            }
            v
        }
        None => collect_local_files_multi(
            root,
            additional_roots,
            restricted,
            req.scope_path.as_deref(),
            10_000,
        )?,
    };

    let compiled_glob = CompiledFileGlob::compile(req.file_glob.as_deref());
    let mut files_changed = 0usize;
    let mut total_replacements = 0usize;
    let mut total_generated_bytes = 0usize;
    let mut previews = Vec::new();
    let mut staged = Vec::new();
    let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);

    let mut seen = HashSet::new();
    // Cache `parent.canonicalize() == parent` per directory so a 10,000-file
    // scan across 50 directories performs ~50 `realpath(3)` chains instead of
    // 10,000. Leaf symlinks are rejected via `symlink_metadata` (1 `lstat`) and
    // verified against the opened file descriptor's (dev, ino) before reading;
    // any matched file still undergoes full `p.canonicalize()` verification.
    let mut parent_canon_cache: std::collections::HashMap<PathBuf, bool> =
        std::collections::HashMap::new();
    for full_path in candidates.into_iter().filter(|p| seen.insert(p.clone())) {
        let p = Path::new(&full_path);
        let rel = display_rel_path(p, root, additional_roots);
        if !compiled_glob.matches(&rel) {
            continue;
        }
        let Ok(lmeta) = std::fs::symlink_metadata(p) else {
            continue;
        };
        if !lmeta.file_type().is_file()
            || lmeta.len() > MAX_SEARCH_FILE_BYTES
            || lmeta.permissions().readonly()
        {
            continue;
        }
        let Some(parent) = p.parent() else {
            continue;
        };
        let parent_ok = if let Some(&ok) = parent_canon_cache.get(parent) {
            ok
        } else {
            let ok = parent.canonicalize().is_ok_and(|actual| actual == parent);
            parent_canon_cache.insert(parent.to_path_buf(), ok);
            ok
        };
        if !parent_ok {
            continue;
        }
        let Ok(f) = std::fs::File::open(p) else {
            continue;
        };
        let Ok(meta) = f.metadata() else {
            continue;
        };
        if meta.len() > MAX_SEARCH_FILE_BYTES || !meta.is_file() || meta.permissions().readonly() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != lmeta.dev() || meta.ino() != lmeta.ino() {
                // Path changed between lstat and open (possible symlink swap).
                if !p.canonicalize().is_ok_and(|actual| actual == p) {
                    continue;
                }
            }
        }
        scratch.clear();
        let want = meta.len() as usize;
        if scratch.capacity() < want {
            scratch.reserve(want - scratch.len());
        }
        use std::io::Read;
        if f.take(MAX_SEARCH_FILE_BYTES + 1)
            .read_to_end(&mut scratch)
            .is_err()
        {
            continue;
        }
        if scratch.len() as u64 > MAX_SEARCH_FILE_BYTES || scratch.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&scratch) else {
            continue;
        };

        let (count, sample_before, sample_after) = if req.dry_run {
            let Some(preview) = preview_replacement(text, matcher, &req.replacement, req.regex)
            else {
                continue;
            };
            if !p.canonicalize().is_ok_and(|actual| actual == p) {
                continue;
            }
            preview
        } else {
            let rem_batch = MAX_REPLACE_BATCH_OUTPUT_BYTES.saturating_sub(total_generated_bytes);
            let file_cap = MAX_REPLACE_FILE_OUTPUT_BYTES.min(rem_batch);
            let Some((replaced_text, count, sample_before, sample_after)) =
                apply_replacement(text, matcher, &req.replacement, req.regex, file_cap)?
            else {
                continue;
            };
            total_generated_bytes = total_generated_bytes.saturating_add(replaced_text.len());
            use std::io::Write;
            let Ok(canon_p) = p.canonicalize() else {
                continue;
            };
            let in_roots = std::iter::once(root)
                .chain(additional_roots.iter().map(PathBuf::as_path))
                .any(|r| canon_p.starts_with(r));
            if canon_p != p
                || !in_roots
                || (restricted
                    && (super::fs_ops::enforce_non_root_path(&canon_p).is_err()
                        || super::control_paths::control_path_denial(&canon_p).is_some()))
            {
                continue;
            }
            let parent = canon_p.parent().ok_or_else(|| {
                otto_core::Error::Invalid("replace target path has no parent directory".into())
            })?;
            let existing_perms = meta.permissions();
            let mut tmp = tempfile::NamedTempFile::new_in(parent)
                .map_err(|e| map_io_err("create replace temp", &canon_p, e))?;
            tmp.write_all(replaced_text.as_bytes())
                .map_err(|e| map_io_err("write replace temp", tmp.path(), e))?;
            let _ = tmp.as_file().sync_all();
            let _ = std::fs::set_permissions(tmp.path(), existing_perms);
            staged.push((tmp, canon_p, sha256_hex(&scratch)));
            (count, sample_before, sample_after)
        };

        files_changed += 1;
        total_replacements += count;
        previews.push(IdeReplacePreview {
            path: full_path,
            count,
            sample_before,
            sample_after,
        });
    }

    // All replacements have passed the output budgets before any publication.
    publish_replacements(staged, &mut scratch, lsp_pool)?;

    Ok(IdeReplaceResp {
        files_changed,
        replacements: total_replacements,
        previews,
    })
}

// A large batch can spend seconds staging temp files. Never publish an
// earlier snapshot over an edit or deletion discovered during that wait.
#[allow(clippy::disallowed_methods)]
fn publish_replacements(
    staged: Vec<(tempfile::NamedTempFile, PathBuf, String)>,
    scratch: &mut Vec<u8>,
    lsp_pool: Option<&LspPool>,
) -> Result<()> {
    for (_, path, expected) in &staged {
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !m.permissions().readonly())
            || super::search::read_text_file_into_scratch(path, scratch)
                .is_none_or(|bytes| sha256_hex(bytes) != *expected)
        {
            return Err(Error::Conflict(format!(
                "file changed while preparing replacement: {}",
                path.display()
            )));
        }
    }
    for (tmp, path, _) in staged {
        tmp.persist(&path)
            .map_err(|e| map_io_err("commit replace", &path, e.error))?;
        super::invalidate_file_index_cache(&path);
        if let Some(pool) = lsp_pool {
            pool.notify_watched_file(&path, 2);
        }
    }
    Ok(())
}

fn explicit_remote_paths(
    root: &str,
    additional_roots: &[String],
    req: &IdeReplaceReq,
    explicit: &[String],
) -> Result<Vec<String>> {
    let scope = req
        .scope_path
        .as_deref()
        .filter(|s| !s.is_empty() && *s != ".")
        .map(|s| resolve_remote_in_roots(root, additional_roots, s))
        .transpose()?;
    let mut out = Vec::with_capacity(explicit.len());
    for p in explicit {
        let path = resolve_remote_in_roots(root, additional_roots, p)?.0;
        if scope
            .as_ref()
            .is_none_or(|(dir, _)| Path::new(&path).starts_with(dir))
        {
            out.push(path);
        }
    }
    Ok(out)
}

pub(super) async fn replace_remote_ssh(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    root: &str,
    additional_roots: &[String],
    req: &IdeReplaceReq,
    matcher: &Regex,
) -> Result<IdeReplaceResp> {
    let candidates = match &req.paths {
        Some(explicit) => explicit_remote_paths(root, additional_roots, req, explicit)?,
        None => {
            let search_req = IdeSearchReq {
                target: req.target.clone(),
                query: req.query.clone(),
                mode: IdeSearchMode::Text,
                case_sensitive: req.case_sensitive,
                regex: req.regex,
                whole_word: req.whole_word,
                file_glob: req.file_glob.clone(),
                scope_path: req.scope_path.clone(),
                limit: Some(500),
                exclude_dependency_trees: false,
            };
            let hits =
                search_remote_ssh(mgr, target, root, additional_roots, &search_req, 500).await?;
            let mut uniq: Vec<String> = hits.items.into_iter().map(|i| i.path).collect();
            uniq.sort();
            uniq.dedup();
            uniq
        }
    };

    let mut files_changed = 0usize;
    let mut total_replacements = 0usize;
    let mut total_generated_bytes = 0usize;
    let mut previews = Vec::new();
    let mut staged = Vec::new();

    let mut seen = HashSet::new();
    let glob = CompiledFileGlob::compile(req.file_glob.as_deref());
    for remote_path in candidates.into_iter().filter(|p| seen.insert(p.clone())) {
        if !glob.matches(&display_remote_rel_path(
            &remote_path,
            root,
            additional_roots,
        )) {
            continue;
        }
        let Ok(file) = mgr.read_file(target, &remote_path).await else {
            continue;
        };
        if file.truncated || file.binary || file.read_only {
            continue;
        }
        let (count, sample_before, sample_after) = if req.dry_run {
            let Some(preview) =
                preview_replacement(&file.content, matcher, &req.replacement, req.regex)
            else {
                continue;
            };
            preview
        } else {
            let rem_batch = MAX_REPLACE_BATCH_OUTPUT_BYTES.saturating_sub(total_generated_bytes);
            let file_cap = MAX_REPLACE_FILE_OUTPUT_BYTES.min(rem_batch);
            let Some((replaced_text, count, sample_before, sample_after)) = apply_replacement(
                &file.content,
                matcher,
                &req.replacement,
                req.regex,
                file_cap,
            )?
            else {
                continue;
            };
            total_generated_bytes = total_generated_bytes.saturating_add(replaced_text.len());
            staged.push((remote_path.clone(), replaced_text, file.sha256));
            (count, sample_before, sample_after)
        };
        files_changed += 1;
        total_replacements += count;
        previews.push(IdeReplacePreview {
            path: remote_path,
            count,
            sample_before,
            sample_after,
        });
    }

    for (path, content, sha256) in staged {
        mgr.write_file(target, &path, &content, Some(&sha256), false)
            .await?;
    }

    Ok(IdeReplaceResp {
        files_changed,
        replacements: total_replacements,
        previews,
    })
}

fn line_bounds_at(text: &str, bytes: &[u8], pos: usize) -> (usize, usize) {
    let ls = bytes[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |p| p + 1);
    let le_raw = bytes[pos..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(text.len(), |rel| pos + rel);
    (ls, le_raw)
}

/// Count matches and build a bounded single-line before/after sample without
/// materializing the full replaced document (`dry_run: true`).
fn preview_replacement(
    text: &str,
    matcher: &Regex,
    replacement: &str,
    is_regex: bool,
) -> Option<(usize, String, String)> {
    let braced;
    let repl = if is_regex {
        braced = brace_numbered_groups(replacement);
        braced.as_str()
    } else {
        replacement
    };

    let bytes = text.as_bytes();
    let mut first_line_span: Option<(usize, usize)> = None;
    let mut count = 0usize;
    for m in matcher.find_iter(text) {
        count += 1;
        if first_line_span.is_none() {
            first_line_span = Some(line_bounds_at(text, bytes, m.start()));
        }
    }
    if count == 0 {
        return None;
    }
    let (ls, le) = first_line_span.unwrap_or((0, 0));
    let first_line = &text[ls..le];
    let sample_before: String = first_line.trim().chars().take(180).collect();

    // Start at the document boundary so \A and context-sensitive matches
    // agree with Apply. A match consuming a newline can join the next line.
    let mut after_line = String::with_capacity(first_line.len().min(512));
    let mut cursor = ls;
    let mut end = le;
    for caps in matcher.captures_iter(text) {
        let Some(m) = caps.get(0) else {
            continue;
        };
        if m.start() > end {
            break;
        }
        after_line.push_str(&text[cursor..m.start()]);
        if is_regex {
            caps.expand(repl, &mut after_line);
        } else {
            after_line.push_str(repl);
        }
        cursor = m.end();
        if after_line.len() >= 1024 {
            break;
        }
        if cursor > end {
            end = line_bounds_at(text, bytes, cursor).1;
        }
    }
    if cursor < end && after_line.len() < 1024 {
        after_line.push_str(&text[cursor..end]);
    }
    let after_first_line = after_line.split('\n').next().unwrap_or("");
    let sample_after: String = after_first_line.trim().chars().take(180).collect();
    Some((count, sample_before, sample_after))
}

/// Apply replacement with an explicit cap on generated output bytes.
fn apply_replacement(
    text: &str,
    matcher: &Regex,
    replacement: &str,
    is_regex: bool,
    max_output_bytes: usize,
) -> Result<Option<(String, usize, String, String)>> {
    // `$1_v2` is the named group `1_v2` to the regex crate (empty), not
    // group 1 then `_v2` as in every editor: brace numbered groups first.
    let braced;
    let repl = if is_regex {
        braced = brace_numbered_groups(replacement);
        braced.as_str()
    } else {
        replacement
    };

    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut last_end = 0usize;
    let mut count = 0usize;
    let mut first_line_start: Option<usize> = None;
    let mut sample_before = String::new();

    let check_budget = |current_len: usize, extra: usize| -> Result<()> {
        if current_len.saturating_add(extra) > max_output_bytes {
            return Err(Error::PayloadTooLarge(
                "replacement output exceeds generated byte budget".into(),
            ));
        }
        Ok(())
    };

    if is_regex {
        let mut iter = matcher.captures_iter(text);
        let Some(first_caps) = iter.next() else {
            return Ok(None);
        };
        out.reserve(text.len().min(max_output_bytes));
        for caps in std::iter::once(first_caps).chain(iter) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            count += 1;
            if first_line_start.is_none() {
                let (ls, le) = line_bounds_at(text, bytes, m.start());
                first_line_start = Some(ls);
                sample_before = text[ls..le].trim().chars().take(180).collect();
            }
            check_budget(out.len(), m.start() - last_end)?;
            out.push_str(&text[last_end..m.start()]);
            caps.expand(repl, &mut out);
            if out.len() > max_output_bytes {
                return Err(Error::PayloadTooLarge(
                    "replacement output exceeds generated byte budget".into(),
                ));
            }
            last_end = m.end();
        }
    } else {
        let mut iter = matcher.find_iter(text);
        let Some(first_m) = iter.next() else {
            return Ok(None);
        };
        out.reserve(text.len().min(max_output_bytes));
        for m in std::iter::once(first_m).chain(iter) {
            count += 1;
            if first_line_start.is_none() {
                let (ls, le) = line_bounds_at(text, bytes, m.start());
                first_line_start = Some(ls);
                sample_before = text[ls..le].trim().chars().take(180).collect();
            }
            check_budget(out.len(), (m.start() - last_end) + repl.len())?;
            out.push_str(&text[last_end..m.start()]);
            out.push_str(repl);
            last_end = m.end();
        }
    }

    check_budget(out.len(), text.len().saturating_sub(last_end))?;
    if let Some(tail) = text.get(last_end..) {
        out.push_str(tail);
    }
    let ls = first_line_start.unwrap_or(0).min(out.len());
    let out_bytes = out.as_bytes();
    let out_le_raw = out_bytes
        .get(ls..)
        .and_then(|slice| slice.iter().position(|&b| b == b'\n'))
        .map_or(out.len(), |rel| ls + rel);
    let out_le = if out_le_raw > ls && out_bytes.get(out_le_raw - 1) == Some(&b'\r') {
        out_le_raw - 1
    } else {
        out_le_raw
    };
    let sample_after = out
        .get(ls..out_le)
        .unwrap_or("")
        .trim()
        .chars()
        .take(180)
        .collect();
    Ok(Some((out, count, sample_before, sample_after)))
}

#[cfg(test)]
fn compute_replacement(
    text: &str,
    matcher: &Regex,
    replacement: &str,
    is_regex: bool,
) -> Option<(String, usize, String, String)> {
    apply_replacement(text, matcher, replacement, is_regex, usize::MAX)
        .ok()
        .flatten()
}

/// `$12` → `${12}`; `$$` (a literal `$`) and `${…}`/`$name` stay as they are.
fn brace_numbered_groups(replacement: &str) -> String {
    let mut out = String::with_capacity(replacement.len() + 4);
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '$' {
            continue;
        }
        if chars.peek() == Some(&'$') {
            out.push(chars.next().unwrap_or('$'));
        } else if chars.peek().is_some_and(char::is_ascii_digit) {
            out.push('{');
            while let Some(d) = chars.next_if(char::is_ascii_digit) {
                out.push(d);
            }
            out.push('}');
        }
    }
    out
}

fn display_remote_rel_path(path: &str, root: &str, additional_roots: &[String]) -> String {
    if path == root {
        return String::new();
    }
    let root_prefix = format!("{}/", root.trim_end_matches('/'));
    if let Some(rel) = path.strip_prefix(&root_prefix) {
        return rel.to_string();
    }
    for extra in additional_roots {
        let extra_clean = extra.trim_end_matches('/');
        let extra_prefix = format!("{extra_clean}/");
        if let Some(rel) = path.strip_prefix(&extra_prefix) {
            let base = extra_clean.rsplit('/').next().unwrap_or("attached");
            return format!("{base}/{rel}");
        }
    }
    path.trim_start_matches('/').to_string()
}

pub(super) async fn search_remote_ssh(
    mgr: &TargetManager,
    target: &ResolvedTarget,
    root: &str,
    additional_roots: &[String],
    req: &IdeSearchReq,
    limit: usize,
) -> Result<IdeSearchResp> {
    let mut items = Vec::new();
    let mut truncated = false;
    let q_lower = req.query.to_lowercase();
    let compiled_glob = CompiledFileGlob::compile(req.file_glob.as_deref());
    let search_roots: Vec<String> = match req
        .scope_path
        .as_deref()
        .filter(|s| !s.is_empty() && *s != ".")
    {
        Some(sp) => vec![resolve_remote_in_roots(root, additional_roots, sp)?.0],
        None => std::iter::once(root.to_string())
            .chain(additional_roots.iter().cloned())
            .collect(),
    };

    // Probe past the SSH candidate budget. A partial filename scan must
    // still let All mode search file contents.
    let mut partial_scan = false;
    if matches!(req.mode, IdeSearchMode::Files | IdeSearchMode::All) {
        const MAX_FILES: usize = 5_000;
        let files = mgr.list_files(target, MAX_FILES + 1).await?;
        partial_scan = files.len() > MAX_FILES;
        let q_lower_ascii = q_lower.is_ascii();
        for f in files.into_iter().take(MAX_FILES) {
            if !search_roots.iter().any(|sr| {
                let trimmed = sr.trim_end_matches('/');
                f.strip_prefix(trimmed)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            }) {
                continue;
            }
            let rel = display_remote_rel_path(&f, root, additional_roots);
            let matched = if req.case_sensitive {
                rel.contains(&req.query)
            } else if q_lower_ascii {
                crate::scratches::contains_ascii_ci_lower(&rel, q_lower.as_bytes())
            } else {
                rel.to_lowercase().contains(&q_lower)
            };
            if matched && compiled_glob.matches(&rel) {
                if items.len() >= limit {
                    truncated = true;
                    break;
                }
                items.push(IdeSearchItem {
                    kind: IdeSearchItemKind::File,
                    path: f,
                    line: None,
                    column: None,
                    preview: rel,
                    symbol_kind: None,
                    container: None,
                });
            }
        }
    }

    if !truncated && !matches!(req.mode, IdeSearchMode::Files) {
        let matcher = super::search::build_matcher(
            &req.query,
            req.regex,
            req.case_sensitive,
            req.whole_word,
        )?;
        for search_root in &search_roots {
            if items.len() >= limit {
                truncated = true;
                break;
            }
            let cap = limit.saturating_sub(items.len()) + 1;
            let case_flag = if req.case_sensitive { "-s" } else { "-i" };
            let fixed_flag = if req.regex { "" } else { "-F" };
            let word_flag = if req.whole_word { "-w" } else { "" };
            let q_escaped = shell_words::quote(&req.query);
            let mut rg_globs =
                String::from("-g '!.git' -g '!node_modules' -g '!/target' -g '!/dist' -g '!.venv'");
            let grep_globs = String::from(
                "--exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target --exclude-dir=dist --exclude-dir=.venv",
            );
            if let Some(raw_glob) = req.file_glob.as_deref() {
                // rg sees paths relative to the scanned folder, while masks
                // use workspace paths. Only push compatible basename filters
                // down. grep --include is case-sensitive even with -i.
                if super::search::masks(raw_glob)
                    .all(|m| !m.contains(['/', '[', ']', '{', '}', '\\']))
                {
                    for tok in super::search::masks(raw_glob) {
                        let quoted = shell_words::quote(tok);
                        rg_globs.push_str(&format!(" --iglob {quoted}"));
                    }
                }
            }
            let grep_mode = if req.regex { "-E" } else { "-F" };
            let grep_case = if req.case_sensitive { "" } else { "-i" };
            let grep_word = if req.whole_word { "-w" } else { "" };
            let script = format!(
                "if command -v rg >/dev/null 2>&1; then \
                   rg --null --line-number --column --no-heading --color=never {case_flag} {fixed_flag} {word_flag} {rg_globs} -- {q_escaped} . | head -n {cap}; \
                 else \
                   printf 'grep\\n'; {{ grep -rnIZ {grep_mode} {grep_case} {grep_word} {grep_globs} -- {q_escaped} . 2>/dev/null || grep -rnI {grep_mode} {grep_case} {grep_word} {grep_globs} -- {q_escaped} . 2>/dev/null; }} | head -n {cap}; \
                 fi",
            );
            if let Ok(out) = mgr
                .exec_shell_capped(
                    target,
                    &script,
                    Some(search_root),
                    &BTreeMap::new(),
                    crate::target::ssh_exec::ExecLimits {
                        timeout: Duration::from_secs(15),
                        stdout_cap: MAX_SSH_SEARCH_STDOUT_BYTES,
                        stderr_cap: MAX_SSH_SEARCH_STDERR_BYTES,
                    },
                )
                .await
            {
                let stdout = if out.stdout_truncated {
                    out.stdout
                        .rsplit_once('\n')
                        .map_or("", |(complete, _)| complete)
                } else {
                    &out.stdout
                };
                let (grep, stdout) = stdout
                    .strip_prefix("grep\n")
                    .map_or((false, stdout), |rest| (true, rest));
                // The remote line budget is applied before local mask checks.
                partial_scan |= stdout.lines().take(cap).count() == cap;
                for raw_line in stdout.lines() {
                    if items.len() >= limit {
                        truncated = true;
                        break;
                    }
                    if let Some(parsed) =
                        parse_rg_or_grep_line(search_root, raw_line, grep.then_some(&matcher))
                    {
                        let rel = display_remote_rel_path(&parsed.path, root, additional_roots);
                        if compiled_glob.matches(&rel) {
                            items.push(parsed);
                        }
                    }
                }
                if out.stdout_truncated {
                    truncated = true;
                    break;
                }
            } else {
                truncated = true;
            }
        }
    }

    Ok(IdeSearchResp {
        items,
        truncated: truncated || partial_scan,
    })
}

fn parse_rg_or_grep_line(
    root: &str,
    raw: &str,
    grep_matcher: Option<&Regex>,
) -> Option<IdeSearchItem> {
    let (file, fields) = raw.split_once('\0').or_else(|| raw.split_once(':'))?;
    let (line, rest) = fields.split_once(':')?;
    let (column, preview) = if let Some(matcher) = grep_matcher {
        // grep has no column field. Recover it before trimming indentation.
        let start = matcher.find(rest).map_or(0, |m| m.start());
        (rest[..start].encode_utf16().count() as u32 + 1, rest)
    } else {
        // rg reports a 1-based byte offset, Monaco a 1-based UTF-16 column.
        let (offset, text) = rest.split_once(':')?;
        let start = offset.parse::<usize>().ok()?.checked_sub(1)?;
        (text.get(..start)?.encode_utf16().count() as u32 + 1, text)
    };
    Some(IdeSearchItem {
        kind: IdeSearchItemKind::Text,
        path: join_remote(root, file.strip_prefix("./").unwrap_or(file)),
        line: Some(line.parse().ok()?),
        column: Some(column),
        preview: preview.trim().chars().take(200).collect(),
        symbol_kind: None,
        container: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_grep_keeps_colons_in_the_match_text() {
        let matcher = Regex::new("123").unwrap();
        for raw in ["./a\x001:123:abc", "./a:1:123:abc"] {
            let item = parse_rg_or_grep_line("/repo", raw, Some(&matcher)).unwrap();
            assert_eq!(item.preview, "123:abc");
            assert_eq!(item.column, Some(1));
        }
    }

    #[test]
    fn remote_grep_reports_utf16_columns_with_indentation() {
        let matcher = Regex::new("term").unwrap();
        let item = parse_rg_or_grep_line("/repo", "./a\x001:  😀éterm", Some(&matcher)).unwrap();
        assert_eq!(item.column, Some(6));
        assert_eq!(item.preview, "😀éterm");
    }

    #[tokio::test]
    async fn remote_search_matches_workspace_masks_below_a_scoped_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root_str = root.to_str().unwrap();
        let mgr = TargetManager::new();
        let spec = crate::types::IdeTargetSpec::local(root_str.to_owned());
        let target = mgr.resolve_local(&spec, true).unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/config.toml"), "term\n").unwrap();
        for mask in ["src/*.TOML", "*.TOML"] {
            let req = IdeSearchReq {
                target: spec.clone(),
                mode: IdeSearchMode::Text,
                scope_path: Some("src".into()),
                file_glob: Some(mask.into()),
                query: "term".into(),
                ..Default::default()
            };
            let hits = search_remote_ssh(&mgr, &target, root_str, &[], &req, 10)
                .await
                .unwrap();
            assert_eq!(hits.items.len(), 1, "{mask}");
            assert_eq!(
                hits.items[0].path,
                root.join("src/config.toml").to_string_lossy()
            );
        }
    }

    #[test]
    fn explicit_replace_paths_stay_within_scope() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        let inside = root.join("src/note.txt");
        let outside = root.join("src-other.txt");
        std::fs::write(&inside, "old").unwrap();
        std::fs::write(&outside, "old").unwrap();
        let matcher = Regex::new("old").unwrap();
        for dry_run in [true, false] {
            for paths in [
                vec![],
                vec!["src/note.txt".to_string(), "src-other.txt".to_string()],
            ] {
                let expected = usize::from(!paths.is_empty());
                let req = IdeReplaceReq {
                    paths: Some(paths),
                    query: "old".into(),
                    replacement: "new".into(),
                    scope_path: Some("src".into()),
                    dry_run,
                    ..Default::default()
                };
                let remote =
                    explicit_remote_paths("/repo", &[], &req, req.paths.as_ref().unwrap()).unwrap();
                assert_eq!(remote.len(), expected);
                assert!(remote.iter().all(|p| p == "/repo/src/note.txt"));
                let resp = replace_local_sync(&root, &[], false, &req, &matcher, None).unwrap();
                assert_eq!(resp.files_changed, expected);
                assert_eq!(std::fs::read(&outside).unwrap(), b"old");
            }
        }
        assert_eq!(std::fs::read(&inside).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn cached_replace_skips_files_replaced_by_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("note.txt");
        let sibling = root.join("excluded.md");
        std::fs::write(&file, "old").unwrap();
        std::fs::write(&sibling, "old").unwrap();
        let matcher = Regex::new("old").unwrap();
        let mut req = IdeReplaceReq {
            query: "old".into(),
            replacement: "new".into(),
            file_glob: Some("*.txt".into()),
            dry_run: true,
            ..Default::default()
        };
        assert_eq!(
            replace_local_sync(&root, &[], false, &req, &matcher, None)
                .unwrap()
                .files_changed,
            1
        );
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&sibling, &file).unwrap();
        req.dry_run = false;
        let result = replace_local_sync(&root, &[], false, &req, &matcher, None).unwrap();
        assert_eq!(std::fs::read(&sibling).unwrap(), b"old");
        assert_eq!(result.files_changed, 0);

        // Apply also takes the absolute paths returned by the preview.
        req.file_glob = None;
        req.paths = Some(vec![file.to_string_lossy().into_owned()]);
        let result = replace_local_sync(&root, &[], false, &req, &matcher, None).unwrap();
        assert_eq!(std::fs::read(&sibling).unwrap(), b"old");
        assert_eq!(result.files_changed, 0);
    }

    #[test]
    fn local_replace_leaves_read_only_files_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("locked.txt");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let matcher = Regex::new("old").unwrap();
        for dry_run in [true, false] {
            let req = IdeReplaceReq {
                query: "old".into(),
                replacement: "new".into(),
                paths: Some(vec!["locked.txt".into()]),
                dry_run,
                ..Default::default()
            };
            let resp = replace_local_sync(&root, &[], false, &req, &matcher, None).unwrap();
            assert_eq!(resp.files_changed, 0);
            assert_eq!(std::fs::read(&path).unwrap(), b"old");
        }
    }

    #[tokio::test]
    async fn remote_replace_skips_lossy_reads_and_excluded_paths() {
        // Use a local transport for the SSH replacement loop, including real
        // read responses, hash preconditions and writes without a remote host.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root_str = root.to_str().unwrap();
        let spec = crate::types::IdeTargetSpec::local(root_str.to_string());
        let mgr = TargetManager::new();
        let target = mgr.resolve_local(&spec, true).unwrap();
        std::fs::write(root.join("a.txt"), "old").unwrap();
        std::fs::write(root.join("b.txt"), b"old\xff").unwrap();
        std::fs::write(root.join("c.txt"), b"old\0").unwrap();
        std::fs::write(root.join("d.txt"), "old").unwrap();
        let matcher = Regex::new("old").unwrap();
        for dry_run in [true, false] {
            let req = IdeReplaceReq {
                target: spec.clone(),
                query: "old".into(),
                replacement: "new".into(),
                file_glob: Some("*.txt,!d.txt".into()),
                paths: Some(
                    ["a.txt", "b.txt", "c.txt", "d.txt", "./a.txt"]
                        .map(str::to_owned)
                        .to_vec(),
                ),
                dry_run,
                ..Default::default()
            };
            let resp = replace_remote_ssh(&mgr, &target, root_str, &[], &req, &matcher)
                .await
                .unwrap();
            assert_eq!(resp.files_changed, 1);
            assert_eq!(resp.previews[0].path, root.join("a.txt").to_string_lossy());
            assert_eq!(
                std::fs::read_to_string(root.join("a.txt")).unwrap(),
                if dry_run { "old" } else { "new" }
            );
        }
        assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"old\xff");
        assert_eq!(std::fs::read(root.join("c.txt")).unwrap(), b"old\0");
        assert_eq!(std::fs::read(root.join("d.txt")).unwrap(), b"old");
    }

    #[test]
    fn replace_checks_all_staged_sources_before_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        for removed in [false, true] {
            let mut staged = vec![];
            for path in [&a, &b] {
                std::fs::write(path, "before").unwrap();
                let tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
                std::fs::write(tmp.path(), "after").unwrap();
                staged.push((tmp, path.clone(), sha256_hex(b"before")));
            }
            if removed {
                std::fs::remove_file(&b).unwrap();
            } else {
                std::fs::write(&b, "edited").unwrap();
            }
            assert!(matches!(
                publish_replacements(staged, &mut vec![], None),
                Err(Error::Conflict(_))
            ));
            assert_eq!(std::fs::read(&a).unwrap(), b"before");
            if removed {
                assert!(!b.exists());
            } else {
                assert_eq!(std::fs::read(&b).unwrap(), b"edited");
            }
        }
    }

    #[test]
    fn replacement_preview_keeps_joined_line_and_document_context() {
        for (query, text) in [
            (r"old|B\nC", "old B\nC old"),
            (r"\Afirst|old", "unmatched\nfirst old"),
            (r"old|$", "old"),
            (r"(\r?\n)", "a\r\nb"),
            (r"\n", "a\r\nb"),
        ] {
            let matcher = Regex::new(query).unwrap();
            let (_, n, before, after) = compute_replacement(text, &matcher, "NEW", true).unwrap();
            assert_eq!(
                preview_replacement(text, &matcher, "NEW", true),
                Some((n, before, after)),
                "{query}"
            );
        }
    }

    #[test]
    fn remote_search_reports_editor_columns() {
        let item = parse_rg_or_grep_line("/repo", "./a\x001:7:😀éterm", None).unwrap();
        assert_eq!(item.column, Some(4));
        assert_eq!(item.preview, "😀éterm");
    }

    #[test]
    fn a_numbered_group_followed_by_word_chars_keeps_its_capture() {
        let re = Regex::new(r"def (withdraw)\(").unwrap();
        let text = "    def withdraw(self, amount):\n";
        let (full, n, _, after) = compute_replacement(text, &re, "def $1_v2(", true).unwrap();
        assert_eq!(n, 1);
        assert_eq!(full, "    def withdraw_v2(self, amount):\n");
        assert_eq!(after, "def withdraw_v2(self, amount):");
        let (full, ..) = compute_replacement(text, &re, "def $$1${1}x(", true).unwrap();
        assert_eq!(full, "    def $1withdrawx(self, amount):\n");
        let (full, ..) = compute_replacement(text, &re, "$1_v2", false).unwrap();
        assert_eq!(full, "    $1_v2self, amount):\n", "plain text is literal");
    }

    #[test]
    fn multiline_regex_replace_preview_never_panics() {
        let re = Regex::new(r"old|B\nC").unwrap();
        let text = "old B\nC old";
        let (full, n, before, after) = compute_replacement(text, &re, "NEW", true).unwrap();
        assert_eq!(n, 3);
        assert_eq!(full, "NEW NEW NEW");
        assert_eq!(before, "old B");
        assert_eq!(after, "NEW NEW NEW");
    }

    #[test]
    fn replace_local_sync_skips_file_with_nul_after_4kib() {
        use crate::types::IdeTargetSpec;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("late_nul.bin");
        let mut content = vec![b'a'; 5000];
        content.extend_from_slice(b" old \0 old ");
        std::fs::write(&file, &content).unwrap();

        let req = IdeReplaceReq {
            target: IdeTargetSpec::local(dir.path().to_string_lossy().into_owned()),
            query: "old".into(),
            replacement: "NEW".into(),
            case_sensitive: true,
            regex: false,
            whole_word: false,
            file_glob: None,
            scope_path: None,
            paths: None,
            dry_run: false,
        };
        let matcher = Regex::new("old").unwrap();
        let resp = replace_local_sync(dir.path(), &[], false, &req, &matcher, None).unwrap();
        assert_eq!(resp.files_changed, 0);
        assert_eq!(resp.replacements, 0);
        assert_eq!(
            std::fs::read(&file).unwrap(),
            content,
            "file with NUL byte after 4 KiB must never be overwritten"
        );
    }

    #[test]
    fn perf_guard_replace_local_sync_skips_symlinks_and_scans_many_files_fast() {
        use crate::types::IdeTargetSpec;
        let dir = tempfile::tempdir().unwrap();
        let canon_dir = dir.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("outside.txt");
        std::fs::write(&secret, "needle secret\n").unwrap();

        let sub = canon_dir.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, sub.join("escape.txt")).unwrap();

        for i in 0..300 {
            let body = if i == 150 {
                "target needle here\n"
            } else {
                "ordinary source line without match\n"
            };
            std::fs::write(sub.join(format!("f_{i:03}.rs")), body).unwrap();
        }

        let req = IdeReplaceReq {
            target: IdeTargetSpec::local(canon_dir.to_string_lossy().into_owned()),
            query: "needle".into(),
            replacement: "UPDATED".into(),
            case_sensitive: true,
            regex: false,
            whole_word: false,
            file_glob: None,
            scope_path: None,
            paths: None,
            dry_run: true,
        };
        let matcher = Regex::new("needle").unwrap();
        let started = std::time::Instant::now();
        let resp = replace_local_sync(&canon_dir, &[], false, &req, &matcher, None).unwrap();
        assert_eq!(resp.files_changed, 1);
        assert_eq!(resp.replacements, 1);
        assert_eq!(
            std::fs::read_to_string(&secret).unwrap(),
            "needle secret\n",
            "symlink pointing outside workspace must never be matched or touched"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "300-file dry-run replace took {:?}",
            started.elapsed()
        );
    }
}
