//! Provider-level PR capabilities, permission checklists, review-history
//! classification, and synthetic merge-commit CI detection.
//!
//! Pure, deterministic helpers shared by the hosted forge providers so UI and
//! server callers can distinguish:
//! - OT-14.10: provider-specific missing submission permissions
//! - OT-14.17: dismissed approvals vs active requested changes
//! - OT-14.19: CI runs executed on synthetic merge commits vs raw PR head
//! - OT-14.24: review requests unavailable on the selected forge

use std::collections::HashMap;

use otto_core::domain::GitProviderKind;
use serde::Serialize;
use serde_json::Value;

use super::detect;
use super::{vstr, vstr_opt};

/// Status of a required submission permission on a hosted git forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionStatus {
    Present,
    Missing,
    Unverified,
}

/// One checklist entry explaining a required permission and how to fix it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubmissionPermissionCheck {
    pub id: &'static str,
    pub label: &'static str,
    pub status: PermissionStatus,
    pub required_for: &'static str,
    pub remediation: &'static str,
}

/// Build a provider-specific checklist of submission permissions (OT-14.10).
pub fn provider_permission_checklist(
    kind: GitProviderKind,
    scopes: &[String],
    has_write_access: Option<bool>,
    forbidden_error: bool,
) -> Vec<SubmissionPermissionCheck> {
    let norm: Vec<String> = scopes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let scopes_known = !norm.is_empty();
    let has = |name: &str| norm.iter().any(|s| s == name);

    match kind {
        GitProviderKind::Github => {
            let pr_write = has("repo") || has("public_repo") || has("pull_requests:write");
            let contents_write = has("repo") || has("public_repo") || has("contents:write");
            vec![
                SubmissionPermissionCheck {
                    id: "gh-pr-write",
                    label: "Pull requests write scope (`repo` or `pull_requests:write`)",
                    status: if scopes_known {
                        if pr_write {
                            PermissionStatus::Present
                        } else {
                            PermissionStatus::Missing
                        }
                    } else if forbidden_error {
                        PermissionStatus::Missing
                    } else {
                        PermissionStatus::Unverified
                    },
                    required_for: "Opening, commenting, approving, requesting reviewers, and merging",
                    remediation: "Grant `repo` (classic PAT) or `Pull requests: Read & Write` (fine-grained PAT).",
                },
                SubmissionPermissionCheck {
                    id: "gh-contents-write",
                    label: "Repository contents write permission",
                    status: if has_write_access == Some(false) {
                        PermissionStatus::Missing
                    } else if scopes_known {
                        if contents_write {
                            PermissionStatus::Present
                        } else {
                            PermissionStatus::Missing
                        }
                    } else if has_write_access == Some(true) {
                        PermissionStatus::Present
                    } else {
                        PermissionStatus::Unverified
                    },
                    required_for: "Pushing branches, merging PRs, and deleting merged branches",
                    remediation: "Ensure repository write access and `Contents: Read & Write` on the token.",
                },
            ]
        }
        GitProviderKind::Gitlab => {
            let api_ok = has("api");
            vec![
                SubmissionPermissionCheck {
                    id: "gl-api-scope",
                    label: "GitLab `api` token scope",
                    status: if scopes_known {
                        if api_ok {
                            PermissionStatus::Present
                        } else {
                            PermissionStatus::Missing
                        }
                    } else if forbidden_error {
                        PermissionStatus::Missing
                    } else {
                        PermissionStatus::Unverified
                    },
                    required_for:
                        "Creating MRs, commenting, approving, setting reviewers, and merging",
                    remediation: "Create or rotate the GitLab access token with the `api` scope.",
                },
                SubmissionPermissionCheck {
                    id: "gl-branch-role",
                    label: "Protected branch merge role (Developer/Maintainer)",
                    status: match has_write_access {
                        Some(false) => PermissionStatus::Missing,
                        Some(true) => PermissionStatus::Present,
                        None => PermissionStatus::Unverified,
                    },
                    required_for: "Merging into a protected target branch",
                    remediation: "Request Maintainer merge permission on the target branch.",
                },
            ]
        }
        GitProviderKind::Bitbucket => {
            let pr_write = has("pullrequest:write") || has("pullrequest");
            let repo_write = has("repository:write") || has("repository");
            vec![
                SubmissionPermissionCheck {
                    id: "bb-pr-write",
                    label: "Bitbucket Cloud `pullrequest:write` permission",
                    status: if scopes_known {
                        if pr_write {
                            PermissionStatus::Present
                        } else {
                            PermissionStatus::Missing
                        }
                    } else if forbidden_error {
                        PermissionStatus::Missing
                    } else {
                        PermissionStatus::Unverified
                    },
                    required_for: "Opening, approving, commenting, declining, and merging PRs",
                    remediation:
                        "Enable Pull requests: Write on your Bitbucket app password or API token.",
                },
                SubmissionPermissionCheck {
                    id: "bb-repo-write",
                    label: "Bitbucket Cloud `repository:write` permission",
                    status: if has_write_access == Some(false) {
                        PermissionStatus::Missing
                    } else if scopes_known {
                        if repo_write {
                            PermissionStatus::Present
                        } else {
                            PermissionStatus::Missing
                        }
                    } else if has_write_access == Some(true) {
                        PermissionStatus::Present
                    } else {
                        PermissionStatus::Unverified
                    },
                    required_for: "Pushing branches and closing source branches after merge",
                    remediation: "Enable Repositories: Write on your Bitbucket token.",
                },
            ]
        }
    }
}

/// Forge capability matrix for PR review requests (OT-14.24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForgeReviewCapabilities {
    pub review_requests_available: bool,
    pub team_review_requests_available: bool,
    pub list_requested_reviews_available: bool,
    pub withdraw_changes_available: bool,
    pub reactions_available: bool,
    pub synthetic_merge_ci_supported: bool,
    pub unavailable_reason: Option<String>,
}

/// Evaluate review-request availability for the selected forge and remote URL (OT-14.24).
pub fn forge_review_capabilities(
    kind: Option<GitProviderKind>,
    remote_url: Option<&str>,
    gitlab_api_base: Option<&str>,
    read_only_token: bool,
    archived_repo: bool,
) -> ForgeReviewCapabilities {
    if archived_repo {
        return ForgeReviewCapabilities {
            review_requests_available: false,
            team_review_requests_available: false,
            list_requested_reviews_available: true,
            withdraw_changes_available: false,
            reactions_available: false,
            synthetic_merge_ci_supported: false,
            unavailable_reason: Some(
                "Review requests are unavailable because this repository is archived.".into(),
            ),
        };
    }
    if read_only_token {
        return ForgeReviewCapabilities {
            review_requests_available: false,
            team_review_requests_available: false,
            list_requested_reviews_available: true,
            withdraw_changes_available: false,
            reactions_available: false,
            synthetic_merge_ci_supported: false,
            unavailable_reason: Some(
                "Review requests are unavailable because the bound git account token is read-only."
                    .into(),
            ),
        };
    }
    match kind {
        Some(GitProviderKind::Github) => {
            let is_ghe = remote_url
                .and_then(detect::remote_host)
                .is_some_and(|h| !detect::is_github_dot_com(&h));
            if is_ghe {
                ForgeReviewCapabilities {
                    review_requests_available: false,
                    team_review_requests_available: false,
                    list_requested_reviews_available: false,
                    withdraw_changes_available: false,
                    reactions_available: false,
                    synthetic_merge_ci_supported: false,
                    unavailable_reason: Some(
                        "Review requests are unavailable for GitHub Enterprise remotes (only github.com is supported)."
                            .into(),
                    ),
                }
            } else {
                ForgeReviewCapabilities {
                    review_requests_available: true,
                    team_review_requests_available: true,
                    list_requested_reviews_available: true,
                    withdraw_changes_available: true,
                    reactions_available: true,
                    synthetic_merge_ci_supported: true,
                    unavailable_reason: None,
                }
            }
        }
        Some(GitProviderKind::Gitlab) => {
            let missing_base = gitlab_api_base.is_none_or(|b| b.trim().is_empty());
            let self_hosted = remote_url
                .and_then(detect::remote_host)
                .is_some_and(|h| !detect::is_gitlab_dot_com(&h));
            if self_hosted && missing_base {
                ForgeReviewCapabilities {
                    review_requests_available: false,
                    team_review_requests_available: false,
                    list_requested_reviews_available: false,
                    withdraw_changes_available: false,
                    reactions_available: false,
                    synthetic_merge_ci_supported: false,
                    unavailable_reason: Some(
                        "Review requests are unavailable until this self-hosted GitLab account's API base URL is configured."
                            .into(),
                    ),
                }
            } else {
                ForgeReviewCapabilities {
                    review_requests_available: true,
                    team_review_requests_available: false,
                    list_requested_reviews_available: true,
                    withdraw_changes_available: false,
                    reactions_available: true,
                    synthetic_merge_ci_supported: true,
                    unavailable_reason: None,
                }
            }
        }
        Some(GitProviderKind::Bitbucket) => ForgeReviewCapabilities {
            review_requests_available: true,
            team_review_requests_available: false,
            list_requested_reviews_available: true,
            withdraw_changes_available: true,
            reactions_available: false,
            synthetic_merge_ci_supported: false,
            unavailable_reason: None,
        },
        None => ForgeReviewCapabilities {
            review_requests_available: false,
            team_review_requests_available: false,
            list_requested_reviews_available: false,
            withdraw_changes_available: false,
            reactions_available: false,
            synthetic_merge_ci_supported: false,
            unavailable_reason: Some(
                "Review requests are unavailable on this unrecognized forge.".into(),
            ),
        },
    }
}

/// Distinct reviewer verdict outcome preserving dismissed approvals separately
/// from requested changes (OT-14.17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcomeKind {
    Approved,
    DismissedApproval,
    ChangesRequested,
    Commented,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClassifiedReviewerOutcome {
    pub reviewer: String,
    pub outcome: ReviewOutcomeKind,
    pub commit_id: Option<String>,
    pub is_blocking_change_request: bool,
}

/// Fold a chronological GitHub `/pulls/{n}/reviews` JSON array into per-reviewer
/// verdicts so a dismissed prior approval is reported as [`ReviewOutcomeKind::DismissedApproval`]
/// and NEVER misclassified as [`ReviewOutcomeKind::ChangesRequested`] (OT-14.17).
pub fn classify_github_review_history(reviews: &[Value]) -> Vec<ClassifiedReviewerOutcome> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, (ReviewOutcomeKind, Option<String>, bool)> = HashMap::new();

    for rv in reviews {
        let login = vstr(rv, &["user", "login"]);
        if login.is_empty() {
            continue;
        }
        let state = vstr(rv, &["state"]);
        let commit_id = vstr_opt(rv, &["commit_id"]);
        if !map.contains_key(&login) {
            order.push(login.clone());
        }
        let entry = map
            .entry(login)
            .or_insert((ReviewOutcomeKind::Commented, None, false));
        match state.as_str() {
            "APPROVED" => {
                entry.0 = ReviewOutcomeKind::Approved;
                entry.1 = commit_id;
                entry.2 = true; // has ever approved
            }
            "CHANGES_REQUESTED" => {
                entry.0 = ReviewOutcomeKind::ChangesRequested;
                entry.1 = commit_id;
            }
            "DISMISSED" => {
                if entry.2 || entry.0 == ReviewOutcomeKind::Approved {
                    entry.0 = ReviewOutcomeKind::DismissedApproval;
                } else {
                    entry.0 = ReviewOutcomeKind::Commented;
                }
                if commit_id.is_some() {
                    entry.1 = commit_id;
                }
            }
            "COMMENTED" => {
                // Comment-only reviews do not overwrite an existing opinion.
            }
            _ => {}
        }
    }

    order
        .into_iter()
        .filter_map(|reviewer| {
            let (outcome, commit_id, _) = map.remove(&reviewer)?;
            Some(ClassifiedReviewerOutcome {
                reviewer,
                outcome,
                commit_id,
                is_blocking_change_request: outcome == ReviewOutcomeKind::ChangesRequested,
            })
        })
        .collect()
}

/// Classification of whether CI ran on a synthetic merge commit vs raw PR head (OT-14.19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntheticMergeCiKind {
    SyntheticMergeCurrent,
    SyntheticMergeStale,
    BranchHeadOnly,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyntheticMergeCiInfo {
    pub kind: SyntheticMergeCiKind,
    pub is_synthetic_merge: bool,
    pub is_stale: bool,
    pub tested_sha: Option<String>,
    pub live_merge_commit_sha: Option<String>,
    pub ci_ref: Option<String>,
}

fn sha_matches(a: &str, b: &str) -> bool {
    let x = a.trim().to_ascii_lowercase();
    let y = b.trim().to_ascii_lowercase();
    x.len() >= 7 && y.len() >= 7 && (x.starts_with(&y) || y.starts_with(&x))
}

/// Detect whether CI executed against a synthetic merge commit (`refs/pull/N/merge`
/// or `refs/merge-requests/N/merge`) and whether a newer PR head or base commit
/// made that synthetic merge commit stale (OT-14.19).
pub fn detect_synthetic_merge_ci(
    kind: GitProviderKind,
    pr_number: u64,
    pr_head_sha: Option<&str>,
    tested_sha: Option<&str>,
    tested_merge_commit_sha: Option<&str>,
    live_merge_commit_sha: Option<&str>,
    ci_ref: Option<&str>,
) -> SyntheticMergeCiInfo {
    let clean = |o: Option<&str>| {
        o.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let head = clean(pr_head_sha);
    let tested = clean(tested_sha);
    let tested_merge = clean(tested_merge_commit_sha);
    let live_merge = clean(live_merge_commit_sha);
    let ref_str = clean(ci_ref);

    let ref_is_synthetic = ref_str.as_deref().is_some_and(|r| {
        r.contains("/merge")
            && (r.starts_with("refs/pull/") || r.starts_with("refs/merge-requests/"))
    });
    let sha_is_synthetic = match (head.as_deref(), tested.as_deref(), live_merge.as_deref()) {
        (Some(h), Some(t), Some(lm)) => !sha_matches(h, t) && sha_matches(t, lm),
        _ => false,
    };

    if tested_merge.is_some() || ref_is_synthetic || sha_is_synthetic {
        let actual_tested = tested_merge.or(tested).or_else(|| live_merge.clone());
        let is_stale = match (actual_tested.as_deref(), live_merge.as_deref()) {
            (Some(t), Some(lm)) => !sha_matches(t, lm),
            _ => false,
        };
        let default_ref = match kind {
            GitProviderKind::Gitlab => format!("refs/merge-requests/{pr_number}/merge"),
            GitProviderKind::Github => format!("refs/pull/{pr_number}/merge"),
            GitProviderKind::Bitbucket => format!("pull-requests/{pr_number}/merge"),
        };
        return SyntheticMergeCiInfo {
            kind: if is_stale {
                SyntheticMergeCiKind::SyntheticMergeStale
            } else {
                SyntheticMergeCiKind::SyntheticMergeCurrent
            },
            is_synthetic_merge: true,
            is_stale,
            tested_sha: actual_tested,
            live_merge_commit_sha: live_merge,
            ci_ref: ref_str.or(Some(default_ref)),
        };
    }

    if let (Some(h), Some(t)) = (head.as_deref(), tested.as_deref()) {
        if sha_matches(h, t) {
            return SyntheticMergeCiInfo {
                kind: SyntheticMergeCiKind::BranchHeadOnly,
                is_synthetic_merge: false,
                is_stale: false,
                tested_sha: tested,
                live_merge_commit_sha: live_merge,
                ci_ref: ref_str,
            };
        }
    }

    SyntheticMergeCiInfo {
        kind: SyntheticMergeCiKind::Unknown,
        is_synthetic_merge: false,
        is_stale: false,
        tested_sha: tested,
        live_merge_commit_sha: live_merge,
        ci_ref: ref_str,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ot_14_10_provider_permission_checklists_detect_missing_scopes() {
        let gh = provider_permission_checklist(
            GitProviderKind::Github,
            &["read:user".into()],
            Some(false),
            true,
        );
        assert!(gh.iter().all(|c| c.status == PermissionStatus::Missing));

        let gh_ok = provider_permission_checklist(
            GitProviderKind::Github,
            &["repo".into()],
            Some(true),
            false,
        );
        assert!(gh_ok.iter().all(|c| c.status == PermissionStatus::Present));

        let gl = provider_permission_checklist(
            GitProviderKind::Gitlab,
            &["read_api".into()],
            Some(false),
            true,
        );
        assert!(gl.iter().all(|c| c.status == PermissionStatus::Missing));

        let bb = provider_permission_checklist(
            GitProviderKind::Bitbucket,
            &["pullrequest".into(), "repository:write".into()],
            Some(true),
            false,
        );
        assert!(bb.iter().all(|c| c.status == PermissionStatus::Present));
    }

    #[test]
    fn ot_14_24_forge_review_capabilities_mark_unsupported_forges_unavailable() {
        let ghe = forge_review_capabilities(
            Some(GitProviderKind::Github),
            Some("https://github.corp.example/org/repo.git"),
            None,
            false,
            false,
        );
        assert!(!ghe.review_requests_available);
        assert!(ghe
            .unavailable_reason
            .unwrap()
            .contains("GitHub Enterprise"));

        let gl_self = forge_review_capabilities(
            Some(GitProviderKind::Gitlab),
            Some("https://gitlab.corp.example/g/r.git"),
            None,
            false,
            false,
        );
        assert!(!gl_self.review_requests_available);

        let gh = forge_review_capabilities(
            Some(GitProviderKind::Github),
            Some("https://github.com/org/repo.git"),
            None,
            false,
            false,
        );
        assert!(gh.review_requests_available);
        assert!(gh.team_review_requests_available);

        let ro = forge_review_capabilities(
            Some(GitProviderKind::Github),
            Some("https://github.com/org/repo.git"),
            None,
            true,
            false,
        );
        assert!(!ro.review_requests_available);
    }

    #[test]
    fn ot_14_17_distinguishes_dismissed_approval_from_changes_requested() {
        let reviews = vec![
            json!({ "user": { "login": "alice" }, "state": "APPROVED", "commit_id": "aaaa1111111" }),
            json!({ "user": { "login": "alice" }, "state": "DISMISSED", "commit_id": "aaaa1111111" }),
            json!({ "user": { "login": "bob" }, "state": "CHANGES_REQUESTED", "commit_id": "bbbb2222222" }),
            json!({ "user": { "login": "carol" }, "state": "APPROVED", "commit_id": "bbbb2222222" }),
        ];
        let out = classify_github_review_history(&reviews);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].reviewer, "alice");
        assert_eq!(out[0].outcome, ReviewOutcomeKind::DismissedApproval);
        assert!(!out[0].is_blocking_change_request);

        assert_eq!(out[1].reviewer, "bob");
        assert_eq!(out[1].outcome, ReviewOutcomeKind::ChangesRequested);
        assert!(out[1].is_blocking_change_request);

        assert_eq!(out[2].reviewer, "carol");
        assert_eq!(out[2].outcome, ReviewOutcomeKind::Approved);
        assert!(!out[2].is_blocking_change_request);
    }

    #[test]
    fn ot_14_19_detects_current_and_stale_synthetic_merge_commit_ci() {
        let current = detect_synthetic_merge_ci(
            GitProviderKind::Github,
            42,
            Some("1111aaa0000"),
            Some("9999fff0000"),
            Some("9999fff0000"),
            Some("9999fff0000"),
            Some("refs/pull/42/merge"),
        );
        assert_eq!(current.kind, SyntheticMergeCiKind::SyntheticMergeCurrent);
        assert!(current.is_synthetic_merge);
        assert!(!current.is_stale);

        // Second head arrives -> live merge commit moves to 8888eee0000 -> synthetic CI becomes stale.
        let stale = detect_synthetic_merge_ci(
            GitProviderKind::Github,
            42,
            Some("2222bbb0000"),
            Some("9999fff0000"),
            Some("9999fff0000"),
            Some("8888eee0000"),
            Some("refs/pull/42/merge"),
        );
        assert_eq!(stale.kind, SyntheticMergeCiKind::SyntheticMergeStale);
        assert!(stale.is_synthetic_merge);
        assert!(stale.is_stale);
    }
}
