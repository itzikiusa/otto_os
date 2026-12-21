//! The real claim, create, provider-read, receipt and retry path. The fake
//! forge stores an accepted request before returning a transport failure.
use super::Fixture;
use otto_core::{api::*, Error, Result};
use otto_git::{
    providers::{PrPage, RemoteRepoSummary},
    GitProvider, RemoteRef,
};
use otto_state::workflows::pr_operation::Operation;
use otto_workflows::pr_operation::{create_or_recover, recover};
use serde_json::{json, Value};
use std::sync::Mutex;

#[derive(Default)]
struct Calls {
    description: String,
    creates: usize,
    invalidations: usize,
    pages: u32,
    details: usize,
}

enum Outcome {
    Accepted,
    Duplicate,
    EndlessPages,
    TooManyCandidates,
    Refused(Error),
}

struct Forge {
    outcome: Outcome,
    calls: Mutex<Calls>,
}

fn summary(number: u64) -> PrSummary {
    serde_json::from_value(json!({
        "number":number,"title":"update","author":"a","state":"open",
        "source_branch":"feature","target_branch":"main","updated_at":"2026-12-20T00:00:00Z",
        "url":format!("https://forge.test/pr/{number}"),"head_sha":"b".repeat(40)
    }))
    .unwrap()
}

#[async_trait::async_trait]
impl GitProvider for Forge {
    async fn create_pr(&self, _: &RemoteRef, request: &CreatePrReq) -> Result<PrSummary> {
        let mut calls = self.calls.lock().unwrap();
        calls.creates += 1;
        if let Outcome::Refused(e) = &self.outcome {
            return Err(e.clone());
        }
        calls.description.clone_from(&request.description);
        Err(Error::Upstream("connection closed".into()))
    }

    fn invalidate_repo_reads(&self, _: &RemoteRef) {
        self.calls.lock().unwrap().invalidations += 1;
    }

    async fn list_prs(
        &self,
        _: &RemoteRef,
        state: PrState,
        page: u32,
        size: u32,
    ) -> Result<PrPage> {
        let mut calls = self.calls.lock().unwrap();
        assert_eq!((state, size), (PrState::Open, 50));
        assert_eq!(calls.invalidations, 1);
        calls.pages += 1;
        assert_eq!(page, calls.pages);
        let count = match self.outcome {
            Outcome::Accepted if page == 1 => 0,
            Outcome::Accepted => 1,
            Outcome::Duplicate => 2,
            Outcome::EndlessPages => u64::from(page == 1),
            Outcome::TooManyCandidates => 9,
            Outcome::Refused(_) => 0,
        };
        Ok(PrPage {
            items: (1..=count).map(summary).collect(),
            has_more: matches!(self.outcome, Outcome::EndlessPages)
                || (matches!(self.outcome, Outcome::Accepted) && page == 1),
        })
    }

    async fn get_pr(&self, _: &RemoteRef, number: u64) -> Result<PrDetail> {
        let mut calls = self.calls.lock().unwrap();
        calls.details += 1;
        let mut detail = serde_json::to_value(summary(number)).unwrap();
        detail["description_md"] = if number == 1 || matches!(self.outcome, Outcome::Duplicate) {
            json!(calls.description)
        } else {
            json!("A different operation")
        };
        detail["comments"] = json!([]);
        detail["approved_by"] = json!([]);
        Ok(serde_json::from_value(detail).unwrap())
    }

    async fn get_pr_diff(&self, _: &RemoteRef, _: u64) -> Result<DiffResp> {
        unreachable!()
    }
    async fn update_pr(&self, _: &RemoteRef, _: u64, _: &UpdatePrReq) -> Result<()> {
        unreachable!()
    }
    async fn comment(&self, _: &RemoteRef, _: u64, _: &NewPrCommentReq) -> Result<PrComment> {
        unreachable!()
    }
    async fn approve(&self, _: &RemoteRef, _: u64) -> Result<()> {
        unreachable!()
    }
    async fn merge(&self, _: &RemoteRef, _: u64, _: MergeStrategy, _: bool) -> Result<()> {
        unreachable!()
    }
    async fn decline(&self, _: &RemoteRef, _: u64) -> Result<()> {
        unreachable!()
    }
    async fn request_changes(&self, _: &RemoteRef, _: u64, _: Option<&str>) -> Result<()> {
        unreachable!()
    }
    async fn list_pr_commits(&self, _: &RemoteRef, _: u64) -> Result<Vec<PrCommit>> {
        unreachable!()
    }
    async fn list_repos(&self, _: &str, _: Option<&str>) -> Result<Vec<RemoteRepoSummary>> {
        unreachable!()
    }
}

fn remote() -> RemoteRef {
    RemoteRef {
        owner: "example".into(),
        repo: "checkout".into(),
    }
}

async fn dispatch(f: &Fixture, forge: &Forge, id: &str) -> Result<Value> {
    let pool = &f.ctx.pool;
    if let Some(prior) = Operation::prior(pool, &f.run_id, id, &f.repo.id).await? {
        return recover(&prior, pool, forge, &remote(), &f.repo).await;
    }
    let op = Operation::new("feature", "main", "b".repeat(40));
    op.claim(pool, &f.run_id, id, &f.repo.id).await?;
    let request = CreatePrReq {
        title: "Update".into(),
        description: format!("Body\n\n{}", op.marker()),
        source_branch: op.source.clone(),
        target_branch: op.target.clone(),
        reviewers: None,
        draft: None,
    };
    create_or_recover(&op, pool, forge, &remote(), &f.repo, &request).await
}

#[tokio::test]
async fn lost_response_records_the_url_and_reuses_the_receipt() {
    let f = Fixture::new().await;
    let forge = Forge {
        outcome: Outcome::Accepted,
        calls: Default::default(),
    };
    let first = dispatch(&f, &forge, "pr").await.unwrap();
    assert_eq!(first["url"], "https://forge.test/pr/1");
    assert_eq!(dispatch(&f, &forge, "pr").await.unwrap(), first);
    let calls = forge.calls.lock().unwrap();
    assert_eq!(
        (
            calls.creates,
            calls.invalidations,
            calls.pages,
            calls.details
        ),
        (1, 1, 2, 1)
    );
}

#[tokio::test]
async fn ambiguous_or_incomplete_provider_reads_never_record_a_receipt() {
    let f = Fixture::new().await;
    for (id, outcome, pages, details) in [
        ("duplicate", Outcome::Duplicate, 1, 2),
        ("pages", Outcome::EndlessPages, 5, 1),
        ("details", Outcome::TooManyCandidates, 1, 8),
    ] {
        let forge = Forge {
            outcome,
            calls: Default::default(),
        };
        assert!(matches!(
            dispatch(&f, &forge, id).await,
            Err(Error::Conflict(_))
        ));
        let prior = Operation::prior(&f.ctx.pool, &f.run_id, id, &f.repo.id)
            .await
            .unwrap()
            .unwrap();
        assert!(prior.receipt.is_none());
        let calls = forge.calls.lock().unwrap();
        assert_eq!(
            (calls.creates, calls.pages, calls.details),
            (1, pages, details)
        );
    }
}

#[tokio::test]
async fn provider_rejections_keep_the_status_reason_and_duplicate_guard() {
    let f = Fixture::new().await;
    for (status, rejection) in [
        (
            "401",
            Error::Forbidden("github 401: expired credential".into()),
        ),
        (
            "403",
            Error::Forbidden("github 403: branch protected".into()),
        ),
        (
            "422",
            Error::Conflict("github 422: invalid base branch".into()),
        ),
    ] {
        let reason = rejection.public_message();
        let forge = Forge {
            outcome: Outcome::Refused(rejection),
            calls: Default::default(),
        };
        let message = dispatch(&f, &forge, status).await.unwrap_err().to_string();
        assert!(message.contains(&reason), "{message}");
        assert!(message.contains("will not create another"), "{message}");
        let calls = forge.calls.lock().unwrap();
        assert_eq!(calls.creates, 1);
    }
}
