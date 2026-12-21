//! GitHub reviewer reads and writes: the "review requested from you" list
//! and adding / removing requested reviewers on an existing PR.
//!
//! GitHub has no list filter for "review requested from user X" on the pulls
//! endpoint, so the list comes from the search API (`review-requested:@me`
//! matches the account and its teams, and drops a reviewer once they
//! review — exactly "still waiting on you"). Search rows are issues without
//! branches, so each hit is read through the cached PR endpoint. Filtering
//! pages of every open PR instead left the first page empty with 300 open
//! PRs and never matched team requests.

use otto_core::api::{PrReviewSummary, PrState, PrSummary};
use otto_core::Result;
use serde_json::{json, Value};

use super::{summary_for, user_keys, Github};
use crate::providers::client::{memo_read, memo_store, write_generation};
use crate::providers::identity::Me;
use crate::providers::{varr, vstr, PrPage, RemoteRef};

/// The PR row asks `me` for a review (stable ids, never a display name).
pub(crate) fn requested_from(pr: &Value, me: &Me) -> bool {
    varr(pr, &["requested_reviewers"])
        .iter()
        .any(|u| me.owns(&user_keys(u)))
}

/// One PR's verdict from its `reviewDecision` and latest opinionated reviews
/// (one per reviewer). `requested`: the REST row still asks someone.
fn review_of(pr: &Value, requested: bool) -> Option<PrReviewSummary> {
    let decision = vstr(pr, &["reviewDecision"]);
    let states: Vec<String> = varr(pr, &["latestOpinionatedReviews", "nodes"])
        .iter()
        .map(|n| vstr(n, &["state"]))
        .collect();
    PrReviewSummary::from_counts(
        decision == "CHANGES_REQUESTED" || states.iter().any(|s| s == "CHANGES_REQUESTED"),
        states.iter().filter(|s| *s == "APPROVED").count() as u32,
        requested || decision == "REVIEW_REQUIRED",
    )
}

/// Split normalized reviewer entries into individual GitHub logins (`reviewers`)
/// and GitHub team slugs (`team_reviewers`) so `@org/team` and `org/team` form
/// real GitHub team review requests consistently in both PR create and edit
/// (OT-14.09).
pub(crate) fn split_github_reviewers(names: &[String]) -> (Vec<String>, Vec<String>) {
    let mut users: Vec<String> = Vec::new();
    let mut teams: Vec<String> = Vec::new();
    let mut seen_users = std::collections::HashSet::new();
    let mut seen_teams = std::collections::HashSet::new();
    for raw in names {
        let trimmed = raw.trim().trim_start_matches('@').trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((_, slug)) = trimmed.split_once('/') {
            let slug = slug.trim();
            if !slug.is_empty() && seen_teams.insert(slug.to_ascii_lowercase()) {
                teams.push(slug.to_string());
            }
        } else if let Some(slug) = trimmed.strip_prefix("team:") {
            let slug = slug.trim();
            if !slug.is_empty() && seen_teams.insert(slug.to_ascii_lowercase()) {
                teams.push(slug.to_string());
            }
        } else if seen_users.insert(trimmed.to_ascii_lowercase()) {
            users.push(trimmed.to_string());
        }
    }
    (users, teams)
}

/// Build the JSON payload for `POST`/`DELETE /pulls/{n}/requested_reviewers`,
/// emitting `reviewers` and/or `team_reviewers` as appropriate.
pub(crate) fn reviewer_request_body(names: &[String]) -> Option<Value> {
    let (users, teams) = split_github_reviewers(names);
    if users.is_empty() && teams.is_empty() {
        return None;
    }
    let mut obj = serde_json::Map::new();
    if !users.is_empty() {
        obj.insert("reviewers".into(), json!(users));
    }
    if !teams.is_empty() {
        obj.insert("team_reviewers".into(), json!(teams));
    }
    Some(Value::Object(obj))
}

/// The bodies of the two reviewer writes: `POST` (add) and `DELETE` (remove)
/// `/pulls/{n}/requested_reviewers`. `None` = nothing to send that way.
pub(crate) fn reviewer_bodies(add: &[String], remove: &[String]) -> (Option<Value>, Option<Value>) {
    (reviewer_request_body(add), reviewer_request_body(remove))
}

impl Github {
    pub(crate) async fn review_requested_page(
        &self,
        r: &RemoteRef,
        page: u32,
        per_page: u32,
    ) -> Result<PrPage> {
        let q = format!(
            "is:pr is:open review-requested:@me repo:{}/{}",
            r.owner, r.repo
        );
        let (found, me) = tokio::join!(
            self.http
                .json(self.req(reqwest::Method::GET, "/search/issues").query(&[
                    ("q", q),
                    ("per_page", per_page.to_string()),
                    ("page", page.to_string()),
                ])),
            self.me(),
        );
        let found = found?;
        let prs = futures_util::future::try_join_all(
            varr(&found, &["items"])
                .iter()
                .map(|i| self.pr_raw(r, crate::providers::vu64(i, &["number"]))),
        )
        .await?;
        let mut items: Vec<PrSummary> = prs
            .iter()
            .map(|p| PrSummary {
                asks_me: true,
                ..summary_for(p, me.as_ref())
            })
            .collect();
        self.overlay_reviews(r, &mut items).await;
        let total = crate::providers::vu64(&found, &["total_count"]);
        Ok(PrPage {
            items,
            has_more: u64::from(page) * u64::from(per_page) < total,
        })
    }

    /// The verdicts of a page's open PRs in ONE GraphQL read (the REST list
    /// carries none), memoised like the review threads: a write to the repo
    /// drops it. Best-effort — on failure a row keeps its REST "waiting" hint.
    pub(crate) async fn overlay_reviews(&self, r: &RemoteRef, items: &mut [PrSummary]) {
        let open: Vec<u64> = items
            .iter()
            .filter(|p| p.state == PrState::Open)
            .map(|p| p.number)
            .collect();
        if open.is_empty() {
            return;
        }
        let fields: String = open
            .iter()
            .map(|n| {
                format!(
                    "p{n}:pullRequest(number:{n}){{reviewDecision \
                     latestOpinionatedReviews(first:100){{nodes{{state}}}}}}"
                )
            })
            .collect();
        let q = format!(
            "query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
        );
        let numbers: Vec<String> = open.iter().map(u64::to_string).collect();
        let memo_url = format!(
            "{}/repos/{}/{}/pulls#reviews={}",
            self.base,
            r.owner,
            r.repo,
            numbers.join(",")
        );
        let auth = format!("Bearer {}", self.token);
        let repo = match memo_read(&memo_url, &auth).and_then(|b| serde_json::from_str(&b).ok()) {
            Some(repo) => repo,
            None => {
                let generation = write_generation(&memo_url);
                let vars = json!({ "owner": r.owner, "name": r.repo });
                match self.graphql(&q, vars).await {
                    Ok(v) => {
                        let repo = v["data"]["repository"].clone();
                        memo_store(&memo_url, &auth, repo.to_string(), generation);
                        repo
                    }
                    Err(e) => {
                        tracing::debug!("github: PR review verdicts unavailable: {e}");
                        return;
                    }
                }
            }
        };
        for p in items.iter_mut() {
            if let Some(pr) = repo.get(format!("p{}", p.number)) {
                p.review = review_of(pr, p.review.is_some());
            }
        }
    }

    /// Request (`add`) and un-request (`remove`) reviewers by login. A login
    /// GitHub refuses (not a collaborator) fails the call with its message.
    pub(crate) async fn edit_reviewers(
        &self,
        r: &RemoteRef,
        number: u64,
        add: &[String],
        remove: &[String],
    ) -> Result<()> {
        let path = format!("{}/{number}/requested_reviewers", Self::prs_path(r));
        let (add, remove) = reviewer_bodies(add, remove);
        if let Some(body) = add {
            self.http
                .json(self.req(reqwest::Method::POST, &path).json(&body))
                .await?;
        }
        if let Some(body) = remove {
            self.http
                .ok(self.req(reqwest::Method::DELETE, &path).json(&body))
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::identity;

    #[test]
    fn a_row_is_kept_only_when_it_names_the_account() {
        let me = Me::from_keys(vec![identity::key("login", "Ann"), identity::num_key(7)]).unwrap();
        let asks = json!({ "requested_reviewers": [{ "login": "bob", "id": 2 }, { "login": "ann", "id": 7 }] });
        let other = json!({ "requested_reviewers": [{ "login": "bob", "id": 2 }] });
        let none = json!({ "number": 1 });
        assert!(requested_from(&asks, &me));
        assert!(!requested_from(&other, &me));
        assert!(!requested_from(&none, &me));
    }

    #[test]
    fn reviewer_bodies_skip_empty_sides_and_blank_names() {
        let (add, remove) = reviewer_bodies(&["ann".into(), " ".into()], &[]);
        assert_eq!(add, Some(json!({ "reviewers": ["ann"] })));
        assert_eq!(remove, None);
        let (add, remove) = reviewer_bodies(&[], &["bob".into()]);
        assert_eq!(add, None);
        assert_eq!(remove, Some(json!({ "reviewers": ["bob"] })));
    }

    #[test]
    fn ot14_09_team_aliases_split_into_team_reviewers_for_create_and_edit() {
        let req = vec![
            "@alice".to_string(),
            "@org/platform".to_string(),
            "org/Platform".to_string(),
            "team:security".to_string(),
        ];
        let body = reviewer_request_body(&req).expect("payload");
        assert_eq!(
            body,
            json!({
                "reviewers": ["alice"],
                "team_reviewers": ["platform", "security"],
            })
        );
        let (add, remove) = reviewer_bodies(&["@org/platform".into()], &["@org/old-team".into()]);
        assert_eq!(add, Some(json!({ "team_reviewers": ["platform"] })));
        assert_eq!(remove, Some(json!({ "team_reviewers": ["old-team"] })));
    }
}
