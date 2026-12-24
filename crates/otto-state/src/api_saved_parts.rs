//! Saved parts of the API client (`api_saved_parts`): a login, a group of
//! headers or a script that many requests point at from `extras.saved`.
//!
//! Part of [`ApiClientRepo`], so the lists span the same reach as requests.
//! `used_by`, `hosts` and `needs_key` of a returned part are empty:
//! `otto-apiclient` fills them (a login's hosts are kept with its secret, in
//! the Keychain).

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use otto_core::api::{ApiSavedKind, ApiSavedPart};
use otto_core::{Error, Id, Result};
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::api_client::ApiClientRepo;
use crate::convert::{dberr, dberr_unique, fmt, json, ts};

const TAKEN: &str = "a preset with this name already exists";

/// Every id a request's `extras.saved` names, one row each. A cheap look for
/// the word first: most requests have no link and their extras are not parsed.
macro_rules! links {
    () => {
        " FROM api_requests r, json_tree(CASE WHEN json_valid(r.extras_json) \
          THEN r.extras_json ELSE '{}' END, '$.saved') j \
          WHERE instr(r.extras_json, '\"saved\"') > 0 AND j.type = 'text' AND "
    };
}

/// A request that uses a saved part.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedPartUser {
    pub id: Id,
    pub workspace_id: Id,
    pub name: String,
}

fn from_row(r: &SqliteRow) -> Result<ApiSavedPart> {
    let kind: String = r.get("kind");
    Ok(ApiSavedPart {
        id: r.get("id"),
        workspace_id: r.get("workspace_id"),
        kind: ApiSavedKind::parse(&kind)
            .ok_or_else(|| Error::Internal(format!("saved part kind {kind}")))?,
        name: r.get("name"),
        data: json(&r.get::<String, _>("data_json"))?,
        used_by: 0,
        hosts: Vec::new(),
        needs_key: false,
        by_agent: r.get::<i64, _>("by_agent") != 0,
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
    })
}

impl ApiClientRepo {
    /// Every saved part in reach, by kind and name.
    pub async fn list_saved_parts(&self, ws: &Id) -> Result<Vec<ApiSavedPart>> {
        self.scoped_query("SELECT * FROM api_saved_parts WHERE ", ws)
            .push(" ORDER BY kind, name COLLATE NOCASE, id")
            .build()
            .fetch_all(self.pool())
            .await
            .map_err(dberr("saved parts"))?
            .iter()
            .map(from_row)
            .collect()
    }

    pub async fn get_saved_part(&self, id: &str) -> Result<ApiSavedPart> {
        let row = sqlx::query("SELECT * FROM api_saved_parts WHERE id = ?")
            .bind(id)
            .fetch_one(self.pool())
            .await
            .map_err(dberr("saved part"))?;
        from_row(&row)
    }

    /// Part id → how many requests in reach use it.
    pub async fn saved_part_use_counts(&self, ws: &Id) -> Result<HashMap<Id, i64>> {
        let mut qb = QueryBuilder::<Sqlite>::new(concat!(
            "SELECT j.atom AS part, COUNT(DISTINCT r.id) AS uses",
            links!()
        ));
        self.push_ws_in(&mut qb, ws);
        let rows = qb
            .push(" GROUP BY j.atom")
            .build()
            .fetch_all(self.pool())
            .await
            .map_err(dberr("saved part uses"))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("part"), r.get("uses")))
            .collect())
    }

    /// Every request that uses `id`, in any workspace, by name.
    pub async fn saved_part_users(&self, id: &str) -> Result<Vec<SavedPartUser>> {
        let rows = sqlx::query(concat!(
            "SELECT DISTINCT r.id, r.workspace_id, r.name",
            links!(),
            "j.atom = ? ORDER BY r.name COLLATE NOCASE, r.id"
        ))
        .bind(id)
        .fetch_all(self.pool())
        .await
        .map_err(dberr("saved part uses"))?;
        Ok(rows
            .iter()
            .map(|r| SavedPartUser {
                id: r.get("id"),
                workspace_id: r.get("workspace_id"),
                name: r.get("name"),
            })
            .collect())
    }

    /// Store a new part. The caller gives the id: a login's secret is in the
    /// Keychain under it before the row exists.
    pub async fn insert_saved_part(
        &self,
        id: &Id,
        ws: &Id,
        kind: ApiSavedKind,
        name: &str,
        data: &serde_json::Value,
        by_agent: bool,
    ) -> Result<ApiSavedPart> {
        let now = fmt(Utc::now());
        let row = sqlx::query(
            "INSERT INTO api_saved_parts \
                (id, workspace_id, kind, name, data_json, by_agent, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING *",
        )
        .bind(id)
        .bind(ws)
        .bind(kind.as_str())
        .bind(name)
        .bind(data.to_string())
        .bind(by_agent)
        .bind(&now)
        .bind(&now)
        .fetch_one(self.pool())
        .await
        .map_err(dberr_unique("create saved part", TAKEN))?;
        from_row(&row)
    }

    /// Store a change that started from the part as it was at `expected`. A
    /// part saved since is left alone and answers `Conflict`.
    pub async fn update_saved_part(
        &self,
        id: &Id,
        name: &str,
        data: &serde_json::Value,
        by_agent: bool,
        expected: DateTime<Utc>,
    ) -> Result<ApiSavedPart> {
        // Never the version it replaces, whatever the clock did in between.
        let now = Utc::now().max(expected + Duration::microseconds(1));
        let row = sqlx::query(
            "UPDATE api_saved_parts SET name = ?, data_json = ?, by_agent = ?, updated_at = ? \
             WHERE id = ? AND replace(updated_at, 'Z', '+00:00') = ? RETURNING *",
        )
        .bind(name)
        .bind(data.to_string())
        .bind(by_agent)
        .bind(fmt(now))
        .bind(id)
        .bind(fmt(expected))
        .fetch_optional(self.pool())
        .await
        .map_err(dberr_unique("update saved part", TAKEN))?;
        match row {
            Some(row) => from_row(&row),
            // Not stored: gone (NotFound, from this read) or saved since.
            None => Err(self
                .get_saved_part(id)
                .await
                .map_or_else(|e| e, |_| stale_saved_part())),
        }
    }

    /// Delete a part no request uses, on a pool or a caller's transaction.
    /// `false`: one still does (or it is gone) and nothing was deleted. The
    /// DELETE itself checks it, so a request saved meanwhile keeps its part.
    pub async fn delete_unused_saved_part<'e>(
        db: impl sqlx::Executor<'e, Database = Sqlite>,
        id: &str,
    ) -> Result<bool> {
        let done = sqlx::query(concat!(
            "DELETE FROM api_saved_parts WHERE id = ? AND NOT EXISTS (SELECT 1",
            links!(),
            "j.atom = ?)"
        ))
        .bind(id)
        .bind(id)
        .execute(db)
        .await
        .map_err(dberr("delete saved part"))?;
        Ok(done.rows_affected() > 0)
    }
}

/// The refusal of an edit whose part was saved again after it started.
pub fn stale_saved_part() -> Error {
    Error::Conflict(
        "this preset was changed elsewhere after this edit started; load the newer version first"
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_client::NewApiRequest;
    use serde_json::{json, Value};

    async fn repo() -> ApiClientRepo {
        let pool = crate::DbPool::connect("sqlite::memory:").await.unwrap();
        crate::migrator().run(&pool).await.unwrap();
        for ws in ["a", "b"] {
            sqlx::query(
                "INSERT INTO workspaces (id, name, root_path, created_at) \
                 VALUES (?, ?, '/tmp', '2026-01-01T00:00:00Z')",
            )
            .bind(ws)
            .bind(ws)
            .execute(&pool)
            .await
            .unwrap();
        }
        ApiClientRepo::new(pool)
    }

    fn request(ws: &str, name: &str, extras: Option<Value>) -> NewApiRequest {
        NewApiRequest {
            id: None,
            workspace_id: ws.into(),
            collection_id: None,
            name: name.into(),
            method: "GET".into(),
            url: "https://example.com".into(),
            headers: json!([]),
            query: json!([]),
            body_mode: "none".into(),
            body: String::new(),
            auth: json!({"type": "none"}),
            ssh_connection_id: None,
            k8s_route: None,
            extras,
            position: 0,
        }
    }

    #[tokio::test]
    async fn a_name_is_taken_once_per_workspace_and_kind() {
        let repo = repo().await;
        let (a, b) = ("a".to_string(), "b".to_string());
        let add = |id: &str, ws: &Id, kind| {
            let (repo, id, ws) = (repo.clone(), id.to_string(), ws.clone());
            async move {
                repo.insert_saved_part(&id, &ws, kind, "Internal", &json!({}), false)
                    .await
            }
        };
        add("1", &a, ApiSavedKind::Auth).await.unwrap();
        assert!(matches!(
            add("2", &a, ApiSavedKind::Auth).await,
            Err(Error::Conflict(_))
        ));
        add("3", &a, ApiSavedKind::Script).await.unwrap();
        add("4", &b, ApiSavedKind::Auth).await.unwrap();
        assert_eq!(repo.list_saved_parts(&a).await.unwrap().len(), 2);
        let both = repo.clone().within(vec![a.clone(), b]);
        assert_eq!(both.list_saved_parts(&a).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn uses_are_the_links_and_nothing_else() {
        let repo = repo().await;
        let (a, b) = ("a".to_string(), "b".to_string());
        for (ws, name, extras) in [
            (
                "a",
                "one",
                Some(json!({"v": 1, "saved": {"headers": ["p", "q"], "pre": ["p"]}})),
            ),
            ("b", "two", Some(json!({"v": 1, "saved": {"auth": "p"}}))),
            // The id somewhere else is no link.
            (
                "a",
                "three",
                Some(json!({"v": 1, "docs_md": "p", "scripts": {"pre": "\"saved\" p"}})),
            ),
            ("a", "four", None),
        ] {
            repo.create_request(request(ws, name, extras))
                .await
                .unwrap();
        }
        let near = repo.saved_part_use_counts(&a).await.unwrap();
        assert_eq!((near.get("p"), near.get("q")), (Some(&1), Some(&1)));
        let far = repo.clone().within(vec![a.clone(), b]);
        assert_eq!(far.saved_part_use_counts(&a).await.unwrap()["p"], 2);
        let names: Vec<_> = repo
            .saved_part_users("p")
            .await
            .unwrap()
            .into_iter()
            .map(|u| (u.workspace_id, u.name))
            .collect();
        assert_eq!(
            names,
            [("a".into(), "one".into()), ("b".into(), "two".into())]
        );
    }

    #[tokio::test]
    async fn only_an_unused_part_is_deleted() {
        let repo = repo().await;
        let ws = "a".to_string();
        let id = "p".to_string();
        repo.insert_saved_part(
            &id,
            &ws,
            ApiSavedKind::Headers,
            "H",
            &json!({"headers": []}),
            false,
        )
        .await
        .unwrap();
        let saved = repo
            .create_request(request(
                "a",
                "one",
                Some(json!({"saved": {"headers": ["p"]}})),
            ))
            .await
            .unwrap();
        assert!(!ApiClientRepo::delete_unused_saved_part(repo.pool(), &id)
            .await
            .unwrap());
        repo.delete_request(&saved.id).await.unwrap();
        assert!(ApiClientRepo::delete_unused_saved_part(repo.pool(), &id)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn of_two_edits_of_one_version_one_is_stored() {
        let repo = repo().await;
        let (ws, id) = ("a".to_string(), "p".to_string());
        let was = repo
            .insert_saved_part(
                &id,
                &ws,
                ApiSavedKind::Script,
                "S",
                &json!({"code": "1"}),
                true,
            )
            .await
            .unwrap();
        let data = json!({"code": "2"});
        repo.update_saved_part(&id, "S", &data, false, was.updated_at)
            .await
            .unwrap();
        assert!(matches!(
            repo.update_saved_part(&id, "S", &json!({"code": "3"}), true, was.updated_at)
                .await,
            Err(Error::Conflict(_))
        ));
        let now = repo.get_saved_part(&id).await.unwrap();
        assert_eq!((now.data, was.by_agent, now.by_agent), (data, true, false));
    }

    #[tokio::test]
    async fn a_summary_names_the_saved_logins_type() {
        let repo = repo().await;
        let (ws, id) = ("a".to_string(), "p".to_string());
        repo.insert_saved_part(
            &id,
            &ws,
            ApiSavedKind::Auth,
            "L",
            &json!({"auth": {"type": "jwt"}}),
            false,
        )
        .await
        .unwrap();
        for (name, link) in [("a", "p"), ("b", "gone")] {
            repo.create_request(request("a", name, Some(json!({"saved": {"auth": link}}))))
                .await
                .unwrap();
        }
        let types: Vec<_> = repo
            .list_request_summaries(&ws, None)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.auth_type)
            .collect();
        assert_eq!(types, ["jwt", "none"]);
    }
}
