//! Lexical identifier extraction, comment/string masking, word-boundary
//! occurrence/rename scanning, and `rg` local candidate discovery for [`super`] (`lsp_service`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncBufReadExt;
use tokio::process::Command;

use crate::types::{IdeReferenceLocation, IdeRenameFileEdit, IdeRenameLinePreview};

pub fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' || (!ch.is_ascii() && ch.is_alphabetic())
}

pub fn is_valid_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_' || first == '$') && chars.all(is_ident_char)
}

pub fn extract_identifier_at(content: &str, line: u32, column: u32) -> Option<String> {
    let raw_line = content.lines().nth(line.saturating_sub(1) as usize)?;
    let line_str = crate::text_pos::strip_cr(raw_line);
    if line_str.is_empty() {
        return None;
    }
    let mut b_pos =
        crate::text_pos::utf16_col_to_byte_idx(line_str, column.saturating_sub(1) as usize);
    if b_pos >= line_str.len() {
        b_pos = line_str
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    let cur_ch = line_str[b_pos..].chars().next()?;
    if !is_ident_char(cur_ch) {
        let prev_ident = line_str[..b_pos]
            .char_indices()
            .next_back()
            .filter(|(_, ch)| is_ident_char(*ch))
            .map(|(i, _)| i);
        if let Some(prev_i) = prev_ident {
            b_pos = prev_i;
        } else if let Some((next_rel, next_ch)) =
            line_str[b_pos + cur_ch.len_utf8()..].char_indices().next()
        {
            if is_ident_char(next_ch) {
                b_pos = b_pos + cur_ch.len_utf8() + next_rel;
            } else {
                return None;
            }
        } else {
            return None;
        }
    }
    let mut start = b_pos;
    while let Some((prev_i, prev_ch)) = line_str[..start].char_indices().next_back() {
        if is_ident_char(prev_ch) {
            start = prev_i;
        } else {
            break;
        }
    }
    let mut end = b_pos;
    for (rel_i, ch) in line_str[b_pos..].char_indices() {
        if is_ident_char(ch) {
            end = b_pos + rel_i + ch.len_utf8();
        } else {
            break;
        }
    }
    let ident = &line_str[start..end];
    is_valid_identifier(ident).then(|| ident.to_string())
}

pub(crate) fn code_mask_for_line(lang: &str, line: &str, in_block_comment: &mut bool) -> Vec<bool> {
    let mut mask = Vec::new();
    fill_code_mask_for_line(lang, line, in_block_comment, &mut mask);
    mask
}

pub(crate) fn fill_code_mask_for_line(
    lang: &str,
    line: &str,
    in_block_comment: &mut bool,
    mask: &mut Vec<bool>,
) {
    let bytes = line.as_bytes();
    mask.clear();
    mask.resize(bytes.len(), false);
    let hash_comment = matches!(
        lang,
        "python" | "shell" | "yaml" | "toml" | "makefile" | "graphql"
    );
    let mut i = 0;

    while i < bytes.len() {
        if *in_block_comment {
            if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if !hash_comment && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if !hash_comment && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            *in_block_comment = true;
            i += 2;
            continue;
        }
        if hash_comment && bytes[i] == b'#' {
            break;
        }
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            let q = bytes[i];
            if lang == "rust"
                && q == b'\''
                && (i + 2 >= bytes.len() || bytes[i + 2] != b'\'')
                && (i + 3 >= bytes.len() || bytes[i + 1] != b'\\' || bytes[i + 3] != b'\'')
            {
                mask[i] = true;
                i += 1;
                continue;
            }
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == q {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        mask[i] = true;
        i += 1;
    }
}

fn find_word_byte_ranges_on_line(line: &str, mask: &[bool], symbol: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if symbol.is_empty() || line.len() < symbol.len() {
        return ranges;
    }
    let mut from = 0;
    while let Some(rel) = line[from..].find(symbol) {
        let start = from + rel;
        let end = start + symbol.len();
        let code_ok = mask.get(start..end).is_some_and(|s| s.iter().all(|&b| b));
        let prev_ok = line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let next_ok = line[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if code_ok && prev_ok && next_ok {
            ranges.push((start, end));
        }
        from = start + line[start..].chars().next().map_or(1, char::len_utf8);
    }
    ranges
}

pub fn find_symbol_occurrences_in_text(
    path: &str,
    lang: &str,
    content: &str,
    symbol: &str,
) -> Vec<IdeReferenceLocation> {
    if symbol.is_empty() || !content.contains(symbol) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut in_block = false;
    let mut mask = Vec::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let line = crate::text_pos::strip_cr(raw_line);
        let has_sym = line.contains(symbol);
        if !in_block && !has_sym && !line.contains("/*") {
            continue;
        }
        fill_code_mask_for_line(lang, line, &mut in_block, &mut mask);
        if !has_sym {
            continue;
        }
        for (byte_start, _) in find_word_byte_ranges_on_line(line, &mask, symbol) {
            let col = crate::text_pos::byte_idx_to_utf16_col(line, byte_start) as u32 + 1;
            out.push(IdeReferenceLocation {
                path: path.to_string(),
                line: (idx + 1) as u32,
                column: col,
                preview: line.trim().to_string(),
            });
        }
    }
    out
}

pub fn rename_identifier_in_text(
    path: &str,
    lang: &str,
    content: &str,
    symbol: &str,
    new_name: &str,
) -> Option<(String, IdeRenameFileEdit)> {
    if symbol.is_empty() || !content.contains(symbol) {
        return None;
    }
    let eol = crate::text_pos::detect_eol(content);
    let trailing_nl = content.ends_with('\n');
    let (mut in_block, mut occurrences) = (false, 0usize);
    let mut mask = Vec::new();
    let mut updated = String::with_capacity(content.len());
    let mut preview_lines = Vec::new();
    let mut first_line = true;
    for (idx, raw_line) in content.lines().enumerate() {
        if !first_line {
            updated.push_str(eol);
        }
        first_line = false;
        let line = crate::text_pos::strip_cr(raw_line);
        let has_sym = line.contains(symbol);
        if !in_block && !has_sym && !line.contains("/*") {
            updated.push_str(line);
            continue;
        }
        fill_code_mask_for_line(lang, line, &mut in_block, &mut mask);
        if !has_sym {
            updated.push_str(line);
            continue;
        }
        let ranges = find_word_byte_ranges_on_line(line, &mask, symbol);
        if ranges.is_empty() {
            updated.push_str(line);
            continue;
        }
        occurrences += ranges.len();
        let line_start_in_updated = updated.len();
        let mut cur = 0;
        for (s, e) in ranges {
            updated.push_str(&line[cur..s]);
            updated.push_str(new_name);
            cur = e;
        }
        updated.push_str(&line[cur..]);
        if preview_lines.len() < 25 {
            preview_lines.push(IdeRenameLinePreview {
                line: (idx + 1) as u32,
                before: line.to_string(),
                after: updated[line_start_in_updated..].to_string(),
            });
        }
    }
    if occurrences == 0 {
        return None;
    }
    if trailing_nl {
        updated.push_str(eol);
    }
    Some((
        updated,
        IdeRenameFileEdit {
            path: path.to_string(),
            occurrences,
            preview_lines,
        },
    ))
}

#[cfg(test)]
pub(super) async fn rg_local_candidate_files(
    root: &Path,
    is_root_user: bool,
    symbol: &str,
    origin_path: &str,
) -> Option<Vec<String>> {
    rg_local_candidate_files_multi(
        &[root.to_path_buf()],
        root,
        is_root_user,
        symbol,
        origin_path,
    )
    .await
}

const MAX_RG_CANDIDATES: usize = 250;
const MAX_RG_LINE_BYTES: usize = 16 * 1024;
const MAX_RG_STDOUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_RG_LINES: usize = 8192;

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_line_bytes: usize,
) -> Option<(usize, bool)> {
    buf.clear();
    let mut total = 0usize;
    let mut truncated = false;
    loop {
        let avail = reader.fill_buf().await.ok()?;
        if avail.is_empty() {
            return Some((total, truncated));
        }
        if let Some(nl) = avail.iter().position(|&b| b == b'\n') {
            let take_end = nl + 1;
            if !truncated {
                let room = max_line_bytes.saturating_sub(buf.len());
                let copy_len = take_end.min(room);
                buf.extend_from_slice(&avail[..copy_len]);
                if copy_len < take_end {
                    truncated = true;
                }
            }
            total += take_end;
            reader.consume(take_end);
            return Some((total, truncated));
        }
        let chunk_len = avail.len();
        if !truncated {
            let room = max_line_bytes.saturating_sub(buf.len());
            let copy_len = chunk_len.min(room);
            buf.extend_from_slice(&avail[..copy_len]);
            if copy_len < chunk_len {
                truncated = true;
            }
        }
        total += chunk_len;
        reader.consume(chunk_len);
    }
}

pub(super) async fn rg_local_candidate_files_multi(
    roots: &[PathBuf],
    primary_root: &Path,
    is_root_user: bool,
    symbol: &str,
    origin_path: &str,
) -> Option<Vec<String>> {
    let rg_bin =
        crate::toolchains::find_executable_in(&crate::toolchains::system_search_dirs(), &["rg"])
            .unwrap_or_else(|| PathBuf::from("rg"));
    let mut cmd = Command::new(rg_bin);
    if !is_root_user {
        cmd.env_clear()
            .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
    }
    // Anchor `!/target` to root so tracked source packages named `target` (such as
    // `src/target/` or `internal/target/`) remain searchable and refactorable.
    cmd.args([
        "--files-with-matches",
        "--fixed-strings",
        "--hidden",
        "-g",
        "!.git",
        "-g",
        "!node_modules",
        "-g",
        "!/target",
        "--",
        symbol,
    ]);
    for r in roots {
        cmd.arg(r);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;

    tokio::time::timeout(Duration::from_secs(5), async {
        let mut reader = tokio::io::BufReader::new(stdout);
        let mut ordered = vec![origin_path.to_string()];
        let origin_abs = if Path::new(origin_path).is_absolute() {
            PathBuf::from(origin_path)
        } else {
            primary_root.join(origin_path)
        };
        let mut seen_canon = BTreeSet::new();
        if let Ok(c) = origin_abs.canonicalize() {
            seen_canon.insert(c);
        }
        let keep_abs = origin_path.starts_with('/');

        let mut line_buf = Vec::with_capacity(512);
        let mut total_bytes = 0usize;
        let mut lines_seen = 0usize;
        let mut stopped_early = false;

        loop {
            if ordered.len() >= MAX_RG_CANDIDATES
                || lines_seen >= MAX_RG_LINES
                || total_bytes >= MAX_RG_STDOUT_BYTES
            {
                stopped_early = true;
                break;
            }
            let (n, truncated) =
                read_bounded_line(&mut reader, &mut line_buf, MAX_RG_LINE_BYTES).await?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n);
            lines_seen += 1;
            if truncated {
                continue;
            }
            let raw_lossy = String::from_utf8_lossy(&line_buf);
            let raw = raw_lossy.trim();
            if raw.is_empty() {
                continue;
            }
            let Ok(canon) = Path::new(raw).canonicalize() else {
                continue;
            };
            let Some(owning_root) = roots.iter().find(|r| canon.starts_with(r)) else {
                continue;
            };
            if has_generated_build_ancestor(&canon, owning_root) {
                continue;
            }
            if !is_root_user && crate::target::enforce_non_root_path(&canon).is_err() {
                continue;
            }
            if seen_canon.insert(canon.clone()) {
                let formatted = if !keep_abs && canon.starts_with(primary_root) {
                    canon
                        .strip_prefix(primary_root)
                        .map(|r| r.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_else(|_| canon.to_string_lossy().into_owned())
                } else {
                    canon.to_string_lossy().into_owned()
                };
                ordered.push(formatted);
            }
        }

        drop(reader);
        if stopped_early {
            let _ = child.kill().await;
            return Some(ordered);
        }
        let status = child.wait().await.ok()?;
        match status.code() {
            Some(0) | Some(1) => Some(ordered),
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

fn has_generated_build_ancestor(canon_file: &Path, owning_root: &Path) -> bool {
    let mut cur = canon_file.parent();
    while let Some(dir) = cur {
        if dir == owning_root || !dir.starts_with(owning_root) {
            break;
        }
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            if matches!(name, "target" | "build" | "dist")
                && crate::target::is_generated_build_dir(dir, name, owning_root)
            {
                return true;
            }
        }
        cur = dir.parent();
    }
    false
}
