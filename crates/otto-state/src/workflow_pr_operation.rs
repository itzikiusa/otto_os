//! A lost create response must never turn into a second pull request.
//! Claim the operation before dispatch and keep the receipt outside node state,
//! which in-place retry clears. A loop child already carries #iteration.index.
use crate::DbPool;
use otto_core::{api::PrSummary, domain::Repo, Error, Result};
use serde_json::{json, Value};

pub struct Operation {
    pub id: String,
    pub source: String,
    pub target: String,
    pub head: String,
    pub receipt: Option<String>,
}

fn storage(_: sqlx::Error) -> Error {
    Error::Internal(
        "Could not verify the workflow PR operation. Check the provider before retrying.".into(),
    )
}

impl Operation {
    pub fn new(source: &str, target: &str, head: String) -> Self {
        Self {
            id: otto_core::new_id(),
            source: source.into(),
            target: target.into(),
            head,
            receipt: None,
        }
    }

    pub fn marker(&self) -> String {
        format!("<!-- otto-operation:{} -->", self.id)
    }

    pub async fn prior(pool: &DbPool, run: &str, node: &str, repo: &str) -> Result<Option<Self>> {
        type Stored = (String, String, String, String, Option<String>);
        let row: Option<Stored> = sqlx::query_as(
            "SELECT operation_id, source, target, head_sha, receipt FROM workflow_pr_operations WHERE run_id=? AND node_id=? AND repo_id=?"
        ).bind(run).bind(node).bind(repo).fetch_optional(pool).await.map_err(storage)?;
        Ok(row.map(|(id, source, target, head, receipt)| Self {
            id,
            source,
            target,
            head,
            receipt,
        }))
    }

    pub async fn claim(&self, pool: &DbPool, run: &str, node: &str, repo: &str) -> Result<()> {
        let inserted = sqlx::query(
            "INSERT INTO workflow_pr_operations(run_id,node_id,repo_id,operation_id,source,target,head_sha) VALUES(?,?,?,?,?,?,?) ON CONFLICT(run_id,node_id,repo_id) DO NOTHING"
        ).bind(run).bind(node).bind(repo).bind(&self.id).bind(&self.source).bind(&self.target).bind(&self.head)
            .execute(pool).await.map_err(storage)?.rows_affected();
        if inserted != 1 {
            return Err(self.uncertain());
        }
        Ok(())
    }

    pub fn uncertain(&self) -> Error {
        Error::Conflict(format!("PR operation {} needs review. Check {} → {} on the provider. Otto could not confirm exactly one matching PR and will not create another.", self.id, self.source, self.target))
    }

    pub async fn record(&self, pool: &DbPool, repo: &Repo, summary: &PrSummary) -> Result<Value> {
        let receipt = json!({
            "repo_id": repo.id, "repo": repo.name, "title": summary.title,
            "source_branch": self.source, "target_branch": self.target,
            "opened": true, "number": summary.number, "url": summary.url,
            "operation_id": self.id,
        });
        let saved = sqlx::query(
            "UPDATE workflow_pr_operations SET receipt=? WHERE operation_id=? AND receipt IS NULL",
        )
        .bind(receipt.to_string())
        .bind(&self.id)
        .execute(pool)
        .await
        .map_err(storage)?;
        if saved.rows_affected() != 1 {
            return Err(self.uncertain());
        }
        Ok(receipt)
    }
}
