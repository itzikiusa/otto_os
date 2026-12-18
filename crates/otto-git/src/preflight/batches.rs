//! Bound the combined patch buffer without changing the order or identity of rows.
use super::*;

#[derive(Default)]
pub(super) struct Collected {
    pub(super) oversized_patches: Vec<String>,
    pub(super) secrets: Vec<PreflightFinding>,
    secret_seen: HashSet<(String, u32, String)>,
    pub(super) control_paths: Vec<PreflightFinding>,
    control_seen: HashSet<String>,
    pub(super) blob_candidates: Vec<(String, String, String)>,
    blob_oids_seen: HashSet<String>,
}

impl LocalGit {
    pub(super) async fn collect_push_batches(
        &self,
        outgoing: &[String],
        batch_bytes: usize,
    ) -> Result<Collected> {
        let mut collected = Collected::default();
        let mut pending = vec![outgoing];
        while let Some(commits) = pending.pop() {
            if commits.is_empty() {
                continue;
            }
            let mut show = vec![
                "show",
                "--no-show-signature",
                "--format=%x1e%H",
                "--unified=0",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
            ];
            show.extend(commits.iter().map(String::as_str));
            // Keep the normal single-commit ceiling. Partial records are never
            // parsed. Retry the two halves in original order until they fit.
            let limit = if commits.len() == 1 {
                crate::local::GIT_STDOUT_CAP
            } else {
                batch_bytes
            };
            let cmd = GitCmd::read(&show).truncate_stdout(limit);
            let (bytes, cut) = self.exec_truncated(&cmd, None).await?;
            let show_out = if cut {
                drop(bytes);
                if commits.len() > 1 {
                    let (first, second) = commits.split_at(commits.len() / 2);
                    pending.extend([second, first]);
                    continue;
                }
                // The user can review an incomplete result. Retain file and
                // size information and keep checking the rest of the range.
                collected
                    .oversized_patches
                    .push(commits[0].chars().take(7).collect());
                String::new()
            } else {
                String::from_utf8(bytes)
                    .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
            };
            let revs: String = commits.iter().map(|s| format!("{s}\n")).collect();
            let raw_cmd = GitCmd::read(&["diff-tree", "--stdin", "--root", "-r", "--raw", "-z"]);
            let (ok, dt_bytes, err, code) = self.exec(&raw_cmd, Some(revs.as_bytes())).await?;
            if !ok {
                return Err(crate::local::upstream_err(
                    &err,
                    &String::from_utf8_lossy(&dt_bytes),
                    code,
                ));
            }
            let commits = commits.to_owned();
            // Offload diff-tree parsing, control-path classification, and secret
            // scanning off the Tokio runtime.
            let scan_size = dt_bytes.len().saturating_add(show_out.len());
            collected = crate::local::off_runtime(scan_size, move || {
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
                if !cut && commits.iter().any(|c| !patches.contains_key(c.as_str())) {
                    return Err(Error::Upstream(
                        "push preflight could not read the outgoing commits' patches".into(),
                    ));
                }

                let Collected {
                    secrets,
                    secret_seen,
                    control_paths,
                    control_seen,
                    blob_candidates,
                    blob_oids_seen,
                    ..
                } = &mut collected;
                for sha in &commits {
                    let short = &sha[..sha.floor_char_boundary(7)];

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
                            scan_patch_for_secrets(patch, Some(short), secrets, secret_seen);
                        }
                    }
                }
                Ok(collected)
            })
            .await??;
        }
        Ok(collected)
    }
}
