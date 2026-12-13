//! Outgoing push preflight safety gate (`E-09`).
//!
//! Scans commits about to be pushed for:
//! 1. High-confidence secrets (`otto_core::redact::redact_text`, excluding plain emails)
//! 2. Sensitive control-path edits (`.git/`, `.github/workflows/`, `.claude/`, `.ssh/`, `.env`, `*.pem`, `*.key`)
//! 3. Oversized blobs (`> 5 MiB`)
//!
//! Runs strictly on local repository state (no network I/O) and never echoes raw
//! secret values back in findings.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use otto_core::redact::redact_text;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::local::{GitCmd, LocalGit, SpawnClass};

/// Blobs strictly larger than 5 MiB trigger a `large_blobs` preflight warning.
pub const LARGE_BLOB_THRESHOLD_BYTES: u64 = 5 * 1024 * 1024;
/// Maximum outgoing commits inspected in a single preflight call; a longer
/// push reports `incomplete` (and not `ok`) instead of passing unscanned.
const MAX_COMMITS_SCANNED: usize = 1000;
/// Maximum findings emitted per category to keep responses bounded.
const MAX_FINDINGS_PER_BUCKET: usize = 50;

#[derive(Debug, Default, Deserialize)]
pub struct PushPreflightReq {
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub expected_target: Option<crate::push::PushTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightFinding {
    pub kind: String,
    pub path: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushPreflightResp {
    pub ok: bool,
    pub commits_ahead: usize,
    pub secrets: Vec<PreflightFinding>,
    pub control_paths: Vec<PreflightFinding>,
    pub large_blobs: Vec<PreflightFinding>,
    /// Some outgoing commits or blob sizes could not be checked (G-010).
    #[serde(default)]
    pub incomplete: bool,
}

impl PushPreflightResp {
    pub fn empty() -> Self {
        Self {
            ok: true,
            commits_ahead: 0,
            secrets: Vec::new(),
            control_paths: Vec::new(),
            large_blobs: Vec::new(),
            incomplete: false,
        }
    }
}

/// Classify a repository-relative path as a sensitive control/credential path.
/// Returns a short human-readable reason if sensitive, or `None` otherwise.
pub fn classify_control_path(path: &str) -> Option<&'static str> {
    let norm = path.replace('\\', "/");
    let norm = norm.trim_start_matches("./");
    let lower = norm.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }

    if segments.contains(&".git") || segments.last() == Some(&".gitmodules") {
        return Some("git metadata or submodule control path");
    }
    if lower.starts_with(".github/workflows/")
        || segments
            .windows(2)
            .any(|w| w[0] == ".github" && w[1] == "workflows")
    {
        return Some("GitHub Actions workflow definition");
    }
    if segments.contains(&".claude") {
        return Some("Claude agent control directory (.claude/)");
    }
    if segments.contains(&".ssh") {
        return Some("SSH configuration or key directory (.ssh/)");
    }

    let file = *segments.last()?;
    if file == ".env" || file.starts_with(".env.") {
        let is_template = matches!(
            file,
            ".env.example" | ".env.sample" | ".env.template" | ".env.dist"
        );
        if !is_template {
            return Some("environment secret file (.env)");
        }
    }
    if file.ends_with(".pem")
        || file.ends_with(".key")
        || file.ends_with(".p12")
        || file.ends_with(".pfx")
        || matches!(file, "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa")
    {
        return Some("private key or certificate material");
    }
    None
}

fn contains_pem_header(line: &str) -> bool {
    let mut rest = line;
    while let Some(idx) = rest.find("-----BEGIN ") {
        let after = &rest[idx + "-----BEGIN ".len()..];
        if let Some(end) = after.find("-----") {
            let label = &after[..end];
            if !label.is_empty()
                && label.bytes().all(|b| {
                    b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b' ' | b'-')
                })
                && (label.contains("KEY") || label.contains("CERTIFICATE") || label.contains("PGP"))
            {
                return true;
            }
        }
        rest = after;
    }
    false
}

/// Scan unified diff output (`git show --format= --unified=0`) for added lines
/// containing high-confidence secrets, never returning the raw secret value.
pub fn scan_patch_for_secrets(
    patch: &str,
    commit_short: Option<&str>,
    out: &mut Vec<PreflightFinding>,
    seen: &mut HashSet<(String, u32, String)>,
) {
    let mut current_path: Option<&str> = None;
    let mut new_line: u32 = 0;

    for raw_line in patch.lines() {
        if out.len() >= MAX_FINDINGS_PER_BUCKET {
            break;
        }
        if let Some(rest) = raw_line.strip_prefix("+++ ") {
            current_path = if rest == "/dev/null" {
                None
            } else {
                Some(rest.strip_prefix("b/").unwrap_or(rest).trim_matches('"'))
            };
            continue;
        }
        if raw_line.starts_with("@@ ") {
            if let Some(plus_part) = raw_line.split('+').nth(1) {
                let start_str = plus_part
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .unwrap_or("");
                if let Ok(n) = start_str.parse::<u32>() {
                    new_line = n;
                }
            }
            continue;
        }
        if raw_line.starts_with("diff --git ")
            || raw_line.starts_with("--- ")
            || raw_line.starts_with("index ")
        {
            continue;
        }
        if let Some(added) = raw_line.strip_prefix('+') {
            let line_no = new_line;
            new_line = new_line.saturating_add(1);
            let Some(path) = current_path else {
                continue;
            };
            // Normalize common inline delimiters (`"`, `'`, `,`, `&`) to spaces
            // only when present (zero per-line String alloc on ordinary lines)
            // so compact JSON (`{"k":"ghp_..."}`), query strings, and function
            // args are tokenized by `redact_text` without breaking PEM headers
            // or `Bearer <tok>` / `KEY=VALUE` shapes.
            let normalized: std::borrow::Cow<'_, str> = if added
                .bytes()
                .any(|b| matches!(b, b'"' | b'\'' | b',' | b'&'))
            {
                std::borrow::Cow::Owned(
                    added
                        .chars()
                        .map(|c| {
                            if matches!(c, '"' | '\'' | ',' | '&') {
                                ' '
                            } else {
                                c
                            }
                        })
                        .collect(),
                )
            } else {
                std::borrow::Cow::Borrowed(added)
            };
            let mut hit_kinds: Vec<String> = redact_text(&normalized)
                .hits
                .into_iter()
                .map(|h| h.kind)
                .filter(|k| k != "email")
                .collect();
            if contains_pem_header(added) {
                hit_kinds.push("private_key".into());
            }
            for kind in hit_kinds {
                if out.len() >= MAX_FINDINGS_PER_BUCKET {
                    break;
                }
                let dedupe_key = (path.to_string(), line_no, kind.clone());
                if seen.insert(dedupe_key) {
                    out.push(PreflightFinding {
                        kind: "secret".into(),
                        path: path.to_string(),
                        detail: format!("potential {kind} secret detected"),
                        commit: commit_short.map(str::to_string),
                        line: Some(line_no),
                        bytes: None,
                    });
                }
            }
        } else if raw_line.starts_with(' ') {
            new_line = new_line.saturating_add(1);
        }
    }
}

/// Changed files on disk over [`LARGE_BLOB_THRESHOLD_BYTES`], path → bytes
/// (G-096): the status warns while they can still be left out of a commit.
pub(crate) fn large_files(
    root: &std::path::Path,
    paths: &[String],
) -> std::collections::BTreeMap<String, u64> {
    paths
        .iter()
        .filter_map(|p| {
            let m = std::fs::symlink_metadata(root.join(p)).ok()?;
            (m.is_file() && m.len() > LARGE_BLOB_THRESHOLD_BYTES).then(|| (p.clone(), m.len()))
        })
        .collect()
}

fn format_mib(bytes: u64) -> String {
    let mib = (bytes as f64) / (1024.0 * 1024.0);
    format!("{mib:.1} MiB (> 5 MiB)")
}

impl LocalGit {
    /// Run a local-only push preflight scan over outgoing commits.
    pub async fn push_preflight(&self, req: &PushPreflightReq) -> Result<PushPreflightResp> {
        let branch_opt = req
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        if let Some(b) = branch_opt {
            Self::guard_ref(b)?;
        }
        let remote_opt = req
            .remote
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty());
        if let Some(r) = remote_opt {
            Self::guard_ref(r)?;
        }

        let (target_ref, base_ref) = if let Some(expected) = &req.expected_target {
            // Scan the immutable source, never a local branch named after
            // the remote destination (which may not even exist locally).
            if self.push_target().await.as_ref().ok() != Some(expected) {
                return Err(Error::Conflict(
                    "push target changed — refresh and review again".into(),
                ));
            }
            (expected.source_sha.clone(), expected.remote_sha.clone())
        } else {
            // Determine target ref, branch name, and base ref via `git2` (0 spawns).
            let (target_ref, branch_name, target_exists) =
                crate::plumbing::resolve_preflight_target(
                    self.path().to_path_buf(),
                    branch_opt.map(str::to_string),
                )
                .await?;
            if !target_exists {
                return Ok(PushPreflightResp::empty());
            }

            let base_ref = crate::plumbing::resolve_preflight_base(
                self.path().to_path_buf(),
                remote_opt.map(str::to_string),
                branch_name,
                target_ref.clone(),
            )
            .await;

            (target_ref, base_ref)
        };

        let range_arg = match base_ref {
            Some(ref base) => format!("{base}..{target_ref}"),
            None => target_ref.clone(),
        };

        let max_arg = format!("--max-count={MAX_COMMITS_SCANNED}");
        let count_args = ["rev-list", "--count", &range_arg];
        let list_args = ["rev-list", &max_arg, &range_arg];
        let (count_res, list_res) = tokio::join!(
            self.run_raw_class(&count_args, &[], SpawnClass::LocalRead),
            self.run_raw_class(&list_args, &[], SpawnClass::LocalRead),
        );
        let (count_ok, count_out, _, _) = count_res?;
        let (list_ok, list_out, _, _) = list_res?;
        if !count_ok || !list_ok {
            return Ok(PushPreflightResp {
                ok: false,
                incomplete: true,
                ..PushPreflightResp::empty()
            });
        }
        let commits_ahead = count_out.trim().parse::<usize>().unwrap_or(0);
        if commits_ahead == 0 {
            return Ok(PushPreflightResp::empty());
        }
        let commits: Vec<String> = list_out
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if commits.is_empty() {
            return Ok(PushPreflightResp::empty()); // a bare `git show` would read HEAD
        }

        // Two spawns for the whole range, run concurrently via `tokio::join!`:
        // `diff-tree --stdin` prints each commit's sha ahead of its entries,
        // and `git show` over every commit starts each patch with a `\x1e`
        // line, which no diff line can start with.
        let mut incomplete = commits_ahead > commits.len();
        let revs: String = commits.iter().map(|s| format!("{s}\n")).collect();
        let raw_cmd = GitCmd::read(&["diff-tree", "--stdin", "--root", "-r", "--raw", "-z"]);
        // `--no-show-signature`: a user's `log.showSignature=true` prints the
        // signature check ahead of a signed commit's record, which hid every
        // patch from the scan. A record we cannot read fails the preflight
        // instead of passing it unscanned.
        let mut show = vec!["show", "--no-show-signature", "--format=%x1e%H"];
        show.extend([
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
        ]);
        show.extend(commits.iter().map(String::as_str));
        let (dt_res, show_res) = tokio::join!(
            self.exec(&raw_cmd, Some(revs.as_bytes())),
            self.run_read(&show)
        );
        let (dt_ok, dt_bytes, dt_err, code) = dt_res?;
        if !dt_ok {
            let dt_out = String::from_utf8_lossy(&dt_bytes);
            return Err(crate::local::upstream_err(&dt_err, &dt_out, code));
        }
        let show_out = show_res?;

        // Offload diff-tree parsing, control-path classification, and secret
        // scanning off the Tokio runtime.
        let scan_size = dt_bytes.len().saturating_add(show_out.len());
        let (secrets, control_paths, blob_candidates) =
            crate::local::off_runtime(scan_size, move || {
                let dt_out = String::from_utf8_lossy(&dt_bytes);
                let mut raw_by_commit: HashMap<String, Vec<(String, String, String)>> =
                    HashMap::new();
                for (commit, status, dst_oid, path) in parse_raw_diff_tree_z(&dt_out) {
                    raw_by_commit
                        .entry(commit)
                        .or_default()
                        .push((status, dst_oid, path));
                }
                let patches: HashMap<&str, &str> = show_out
                    .strip_prefix('\u{1e}')
                    .unwrap_or("")
                    .split("\n\u{1e}")
                    // An empty commit's record is its sha alone: when it is not the
                    // last one, the split took its only newline.
                    .map(|c| c.split_once('\n').unwrap_or((c, "")))
                    .collect();
                if commits.iter().any(|c| !patches.contains_key(c.as_str())) {
                    return Err(Error::Upstream(
                        "push preflight could not read the outgoing commits' patches".into(),
                    ));
                }

                let mut secrets = Vec::new();
                let mut secret_seen = HashSet::new();
                let mut control_paths = Vec::new();
                let mut control_seen = HashSet::new();
                let mut blob_candidates: Vec<(String, String, String)> = Vec::new();
                let mut blob_oids_seen = HashSet::new();

                for sha in &commits {
                    let short = &sha[..sha.len().min(7)];

                    // 1. Touched files and new blob OIDs (diff-tree --raw -z).
                    for (status, dst_oid, path) in raw_by_commit.remove(sha).unwrap_or_default() {
                        if status == "D" {
                            continue;
                        }
                        if control_paths.len() < MAX_FINDINGS_PER_BUCKET {
                            if let Some(reason) = classify_control_path(&path) {
                                if control_seen.insert(path.clone()) {
                                    control_paths.push(PreflightFinding {
                                        kind: "control_path".into(),
                                        path: path.clone(),
                                        detail: reason.into(),
                                        commit: Some(short.to_string()),
                                        line: None,
                                        bytes: None,
                                    });
                                }
                            }
                        }
                        if !dst_oid.chars().all(|c| c == '0')
                            && blob_oids_seen.insert(dst_oid.clone())
                        {
                            blob_candidates.push((dst_oid, path, short.to_string()));
                        }
                    }

                    // 2. Scan added diff lines for secrets.
                    if let Some(patch) = patches.get(sha.as_str()) {
                        if secrets.len() < MAX_FINDINGS_PER_BUCKET {
                            scan_patch_for_secrets(
                                patch,
                                Some(short),
                                &mut secrets,
                                &mut secret_seen,
                            );
                        }
                    }
                }
                Ok((secrets, control_paths, blob_candidates))
            })
            .await??;

        // 3. Batch-check blob sizes via `git cat-file --batch-check`.
        let mut large_blobs = Vec::new();
        if !blob_candidates.is_empty() {
            let sizes = self
                .batch_blob_sizes(blob_candidates.iter().map(|(oid, _, _)| oid.as_str()))
                .await;
            incomplete |= sizes.is_none();
            let sizes = sizes.unwrap_or_default();
            for (oid, path, short) in blob_candidates {
                if large_blobs.len() >= MAX_FINDINGS_PER_BUCKET {
                    break;
                }
                if let Some(&size) = sizes.get(&oid) {
                    if size > LARGE_BLOB_THRESHOLD_BYTES {
                        large_blobs.push(PreflightFinding {
                            kind: "large_blob".into(),
                            path,
                            detail: format_mib(size),
                            commit: Some(short),
                            line: None,
                            bytes: Some(size),
                        });
                    }
                }
            }
        }

        let ok =
            !incomplete && secrets.is_empty() && control_paths.is_empty() && large_blobs.is_empty();
        Ok(PushPreflightResp {
            ok,
            commits_ahead,
            secrets,
            control_paths,
            large_blobs,
            incomplete,
        })
    }

    /// Potential secrets on the staged side, checked before a commit (G-007).
    pub async fn refuse_staged_secrets(&self) -> Result<()> {
        let patch = self
            .run_read(&[
                "diff",
                "--cached",
                "--unified=0",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ])
            .await?;
        let (mut found, mut seen) = (Vec::new(), HashSet::new());
        scan_patch_for_secrets(&patch, None, &mut found, &mut seen);
        if found.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = found
            .iter()
            .take(5)
            .map(|f| format!("{}:{}", f.path, f.line.unwrap_or(0)))
            .collect();
        Err(Error::Conflict(format!(
            "commit refused: {} potential secret(s) in the staged changes ({}) — unstage them, or commit anyway",
            found.len(),
            list.join(", ")
        )))
    }

    /// The binding half of the check (G-009): refuse a push whose outgoing
    /// commits carry a potential secret. Agents and automation always pass
    /// through it; a person's push skips it only after the confirm listed the
    /// findings (`preflight_ack`).
    pub async fn refuse_secret_push(&self, branch: Option<&str>) -> Result<()> {
        self.refuse_unreviewed_secrets(branch, None).await
    }

    pub(crate) async fn refuse_unreviewed_secrets(
        &self,
        branch: Option<&str>,
        target: Option<&crate::push::PushTarget>,
    ) -> Result<()> {
        let req = PushPreflightReq {
            branch: branch.map(str::to_string),
            expected_target: target.cloned(),
            ..Default::default()
        };
        let found = self.push_preflight(&req).await?.secrets;
        if found.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = found
            .iter()
            .take(5)
            .map(|f| format!("{}:{}", f.path, f.line.unwrap_or(0)))
            .collect();
        Err(Error::Conflict(format!(
            "push refused: the safety check found {} potential secret(s) in the outgoing commits ({}) — remove them from the commits, or push from the Git page and choose Push anyway",
            found.len(),
            list.join(", ")
        )))
    }

    async fn batch_blob_sizes<'a>(
        &self,
        oids: impl Iterator<Item = &'a str>,
    ) -> Option<HashMap<String, u64>> {
        use tokio::io::AsyncWriteExt;
        let input: String = oids.map(|o| format!("{o}\n")).collect();
        if input.is_empty() {
            return Some(HashMap::new());
        }
        let mut cmd = crate::hardened_command();
        cmd.arg("-C")
            .arg(self.path())
            .args([
                "cat-file",
                "--batch-check=%(objectname) %(objecttype) %(objectsize)",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let Ok(mut child) = cmd.spawn() else {
            return None;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let bytes = input.into_bytes();
            tokio::spawn(async move {
                let _ = stdin.write_all(&bytes).await;
                let _ = stdin.shutdown().await;
            });
        }
        let Ok(Ok(out)) =
            tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
                .await
        else {
            return None;
        };
        if !out.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut sizes = HashMap::new();
        for line in stdout.lines() {
            let mut parts = line.split_whitespace();
            let (Some(oid), Some(ty), Some(sz)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            if ty == "blob" {
                if let Ok(n) = sz.parse::<u64>() {
                    sizes.insert(oid.to_string(), n);
                }
            }
        }
        Some(sizes)
    }
}

/// Parse `git diff-tree --stdin --raw -z` NUL-delimited output into
/// `(commit, status_code, dst_oid, path)`: a token in meta position that is
/// not a `:` entry is the sha of the commit whose entries follow.
fn parse_raw_diff_tree_z(raw: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let mut commit = String::new();
    let mut parts = raw.split('\0').peekable();
    while let Some(meta) = parts.next() {
        let meta = meta.trim_start_matches('\n');
        if !meta.starts_with(':') {
            commit = meta.to_string();
            continue;
        }
        // Format: `:oldmode newmode oldoid newoid status`
        let fields: Vec<&str> = meta[1..].split_whitespace().collect();
        if fields.len() < 5 {
            continue;
        }
        let dst_oid = fields[3].to_string();
        let status = fields[4];
        let code = status.chars().next().unwrap_or('M').to_string();
        let path = if code == "R" || code == "C" {
            let _old = parts.next();
            parts.next()
        } else {
            parts.next()
        };
        if let Some(p) = path {
            if !p.is_empty() && Path::new(p).components().next().is_some() {
                out.push((commit.clone(), code, dst_oid, p.to_string()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run_git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn classify_control_path_detects_sensitive_files_and_ignores_env_examples() {
        assert!(classify_control_path(".github/workflows/release.yml").is_some());
        assert!(classify_control_path(".claude/settings.json").is_some());
        assert!(classify_control_path(".ssh/authorized_keys").is_some());
        assert!(classify_control_path(".git/config").is_some());
        assert!(classify_control_path("infra/.env").is_some());
        assert!(classify_control_path(".env.production").is_some());
        assert!(classify_control_path("certs/server.pem").is_some());
        assert!(classify_control_path("keys/tls.key").is_some());
        assert!(classify_control_path("id_ed25519").is_some());

        assert!(classify_control_path(".env.example").is_none());
        assert!(classify_control_path(".env.sample").is_none());
        assert!(classify_control_path("src/main.rs").is_none());
        assert!(classify_control_path("docs/guide.md").is_none());
    }

    #[test]
    fn scan_patch_for_secrets_detects_tokens_and_pem_without_leaking_values() {
        let fake_gh = format!("ghp_{}", "A".repeat(36));
        let patch = format!(
            "diff --git a/src/cfg.rs b/src/cfg.rs\n\
             --- a/src/cfg.rs\n\
             +++ b/src/cfg.rs\n\
             @@ -1,0 +1,4 @@\n\
             +// Contact dev@example.com\n\
             +const TOKEN: &str = \"{fake_gh}\";\n\
             +const KEY: &str = \"-----BEGIN RSA PRIVATE KEY-----\";\n\
             +const OK: &str = \"hello\";\n"
        );
        let mut findings = Vec::new();
        let mut seen = HashSet::new();
        scan_patch_for_secrets(&patch, Some("abc1234"), &mut findings, &mut seen);
        assert_eq!(findings.len(), 2, "got {findings:?}");
        assert_eq!(findings[0].path, "src/cfg.rs");
        assert_eq!(findings[0].line, Some(2));
        assert!(!findings[0].detail.contains(&fake_gh));
        assert_eq!(findings[1].line, Some(3));
        assert!(findings[1].detail.contains("private_key"));
    }

    #[tokio::test]
    async fn push_preflight_flags_secret_control_path_and_large_blob_in_outgoing_commits() {
        let td = tempfile::tempdir().unwrap();
        let bare = td.path().join("remote.git");
        let work = td.path().join("work");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        run_git(&bare, &["init", "--bare", "-b", "main"]);
        run_git(&work, &["init", "-b", "main"]);
        run_git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(work.join("README.md"), "# demo\n").unwrap();
        run_git(&work, &["add", "README.md"]);
        run_git(&work, &["commit", "-m", "initial"]);
        run_git(&work, &["push", "-u", "origin", "main"]);

        let git = LocalGit::new(&work);

        // Clean state: nothing ahead -> ok: true.
        let clean = git
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert!(clean.ok);
        assert_eq!(clean.commits_ahead, 0);

        // Add outgoing commit with a secret, a workflow file, and a >5 MiB blob.
        std::fs::create_dir_all(work.join(".github/workflows")).unwrap();
        std::fs::write(
            work.join(".github/workflows/deploy.yml"),
            "name: deploy\non: push\n",
        )
        .unwrap();
        let fake_tok = format!("ghp_{}", "B".repeat(36));
        std::fs::write(work.join("config.txt"), format!("token={fake_tok}\n")).unwrap();
        std::fs::write(
            work.join("big.bin"),
            vec![0x55u8; (LARGE_BLOB_THRESHOLD_BYTES as usize) + 1024],
        )
        .unwrap();
        run_git(&work, &["add", "."]);
        run_git(&work, &["commit", "-m", "risky changes"]);

        let resp = git
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.commits_ahead, 1);
        assert_eq!(resp.secrets.len(), 1, "{resp:?}");
        assert_eq!(resp.secrets[0].path, "config.txt");
        assert!(!resp.secrets[0].detail.contains(&fake_tok));
        assert_eq!(resp.control_paths.len(), 1, "{resp:?}");
        assert_eq!(resp.control_paths[0].path, ".github/workflows/deploy.yml");
        assert_eq!(resp.large_blobs.len(), 1, "{resp:?}");
        assert_eq!(resp.large_blobs[0].path, "big.bin");
        assert!(resp.large_blobs[0].bytes.unwrap() > LARGE_BLOB_THRESHOLD_BYTES);
    }

    /// `log.showSignature=true` prints the signature check ahead of a signed
    /// commit's `git show` record: the scan must still see every patch.
    #[tokio::test]
    async fn push_preflight_scans_signed_commits_under_show_signature() {
        let td = tempfile::tempdir().unwrap();
        let bare = td.path().join("remote.git");
        let work = td.path().join("work");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        run_git(&bare, &["init", "--bare", "-b", "main"]);
        run_git(&work, &["init", "-b", "main"]);
        run_git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(work.join("README.md"), "# demo\n").unwrap();
        run_git(&work, &["add", "README.md"]);
        run_git(&work, &["commit", "-m", "initial"]);
        run_git(&work, &["push", "-u", "origin", "main"]);
        let key = td.path().join("sigkey");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .output();
        if !made.is_ok_and(|o| o.status.success()) {
            eprintln!("ssh-keygen unavailable — skipping");
            return;
        }
        run_git(&work, &["config", "gpg.format", "ssh"]);
        run_git(&work, &["config", "user.signingkey", key.to_str().unwrap()]);
        let tok = format!("ghp_{}", "D".repeat(36));
        std::fs::write(work.join("a.txt"), format!("token={tok}\n")).unwrap();
        run_git(&work, &["add", "."]);
        run_git(&work, &["commit", "-S", "-m", "signed with a secret"]);
        std::fs::write(work.join("b.txt"), "plain\n").unwrap();
        run_git(&work, &["add", "."]);
        run_git(&work, &["commit", "-S", "-m", "signed"]);
        run_git(&work, &["config", "log.showSignature", "true"]);

        let resp = LocalGit::new(&work)
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert_eq!(resp.commits_ahead, 2);
        assert_eq!(resp.secrets.len(), 1, "{resp:?}");
        assert_eq!(resp.secrets[0].path, "a.txt");
    }

    /// An empty commit's `git show` record is its sha line alone: one that is
    /// not the last record must not read as missing (every push with an
    /// `--allow-empty` commit ahead of another failed).
    #[tokio::test]
    async fn push_preflight_reads_ranges_with_empty_commits() {
        let td = tempfile::tempdir().unwrap();
        let bare = td.path().join("remote.git");
        let work = td.path().join("work");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        run_git(&bare, &["init", "--bare", "-b", "main"]);
        run_git(&work, &["init", "-b", "main"]);
        run_git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(work.join("README.md"), "# demo\n").unwrap();
        run_git(&work, &["add", "README.md"]);
        run_git(&work, &["commit", "-m", "initial"]);
        run_git(&work, &["push", "-u", "origin", "main"]);
        let git = LocalGit::new(&work);

        // Only empty commits.
        run_git(&work, &["commit", "--allow-empty", "-m", "e1"]);
        run_git(&work, &["commit", "--allow-empty", "-m", "e2"]);
        let only = git
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert_eq!((only.commits_ahead, only.ok), (2, true), "{only:?}");

        // An empty commit between two real ones, the secret in the oldest.
        let tok = format!("ghp_{}", "E".repeat(36));
        std::fs::write(work.join("a.txt"), format!("token={tok}\n")).unwrap();
        run_git(&work, &["add", "."]);
        run_git(&work, &["commit", "-m", "secret"]);
        run_git(&work, &["commit", "--allow-empty", "-m", "e3"]);
        std::fs::write(work.join("b.txt"), "plain\n").unwrap();
        run_git(&work, &["add", "."]);
        run_git(&work, &["commit", "-m", "plain"]);
        let mixed = git
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert_eq!(mixed.commits_ahead, 5);
        assert_eq!(mixed.secrets.len(), 1, "{mixed:?}");
        assert_eq!(mixed.secrets[0].path, "a.txt");
    }

    fn pushed_fixture(td: &Path) -> std::path::PathBuf {
        let bare = td.join("remote.git");
        let work = td.join("work");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        run_git(&bare, &["init", "--bare", "-b", "main"]);
        run_git(&work, &["init", "-b", "main"]);
        run_git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        std::fs::write(work.join("README.md"), "# demo\n").unwrap();
        run_git(&work, &["add", "README.md"]);
        run_git(&work, &["commit", "-m", "initial"]);
        run_git(&work, &["push", "-u", "origin", "main"]);
        work
    }

    /// Append `n` commits on main with one `git fast-import`; the first adds
    /// `first_file` with `first_body`.
    fn fast_commits(work: &Path, n: usize, first_file: &str, first_body: &str) {
        let mut s = String::new();
        for i in 0..n {
            let (path, body) = if i == 0 {
                (first_file.to_string(), first_body.to_string())
            } else {
                (format!("f{i}.txt"), format!("{i}\n"))
            };
            let from = if i == 0 {
                "from refs/heads/main^0\n"
            } else {
                ""
            };
            s.push_str(&format!(
                "commit refs/heads/main\ncommitter T <t@e> 1700000000 +0000\ndata 2\nc\n{from}M 100644 inline {path}\ndata {}\n{body}\n",
                body.len()
            ));
        }
        let mut child = Command::new("git")
            .arg("-C")
            .arg(work)
            .args(["fast-import", "--quiet", "--force"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        run_git(work, &["reset", "-q", "--hard", "main"]);
    }

    /// G-010: a secret in the oldest of 70 outgoing commits is found (the
    /// 64-commit cap passed it as ok), and a push longer than the cap says
    /// `incomplete` and is not ok.
    #[tokio::test]
    async fn push_preflight_scans_long_pushes_and_never_passes_unscanned_commits() {
        let td = tempfile::tempdir().unwrap();
        let work = pushed_fixture(td.path());
        let tok = format!("ghp_{}", "F".repeat(36));
        fast_commits(&work, 70, "secret.txt", &format!("token={tok}"));
        let git = LocalGit::new(&work);
        let r = git
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert_eq!(r.commits_ahead, 70);
        assert!(!r.ok && !r.incomplete, "{r:?}");
        assert_eq!(r.secrets.len(), 1, "{r:?}");

        fast_commits(&work, MAX_COMMITS_SCANNED, "x.txt", "x");
        let r = git
            .push_preflight(&PushPreflightReq::default())
            .await
            .unwrap();
        assert_eq!(r.commits_ahead, 70 + MAX_COMMITS_SCANNED);
        assert!(r.incomplete && !r.ok, "{r:?}");
    }

    /// G-010: a size check that could not run is "unknown", not "no large blobs".
    #[tokio::test]
    async fn failed_blob_size_check_is_none_not_empty() {
        let td = tempfile::tempdir().unwrap();
        let git = LocalGit::new(td.path().join("missing"));
        assert!(git
            .batch_blob_sizes(["0".repeat(40).as_str()].into_iter())
            .await
            .is_none());
        assert_eq!(
            git.batch_blob_sizes(std::iter::empty()).await,
            Some(HashMap::new())
        );
    }
}
