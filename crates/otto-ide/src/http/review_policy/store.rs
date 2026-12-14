//! Saved-count limits. The only mutable collection field is the revision.
//! A project sees the common history plus its own pin and unpin events.
use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use sqlx::{Row, SqliteConnection};
use std::collections::BTreeMap;

const MAX_SAFE: i64 = (1_i64 << 53) - 1;

// An omitted field means no limit. Explicit null is not a limit.
fn present<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<i64>, D::Error> {
    i64::deserialize(d).map(Some)
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Limits {
    version: i64,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    max_open: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    max_in_progress: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    max_unreviewed_growth: Option<i64>,
}

impl Limits {
    fn valid(&self) -> bool {
        let counts = [
            self.max_open,
            self.max_in_progress,
            self.max_unreviewed_growth,
        ];
        self.version == 1
            && counts.iter().any(Option::is_some)
            && counts
                .into_iter()
                .flatten()
                .all(|n| (0..=MAX_SAFE).contains(&n))
    }
}

// Only omission or blank text means no note. Reject invalid input without echoing
// private text in the extractor's error response.
fn note<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    use serde::de::Error as _;
    let text = String::deserialize(d).map_err(|_| D::Error::custom("Expected a text note."))?;
    let text = text.replace("\r\n", "\n");
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(D::Error::custom("Invalid characters in note."));
    }
    let text = text.trim();
    if text.chars().count() > 500 {
        return Err(D::Error::custom("Use up to 500 characters for a note."));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

// A tagged request also rejects fields belonging to a different operation.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Propose {
        revision: i64,
        limits: Limits,
        #[serde(default, deserialize_with = "note")]
        rationale: Option<String>,
    },
    Promote {
        revision: i64,
        version_id: i64,
        #[serde(default, deserialize_with = "note")]
        review_note: Option<String>,
    },
    Restore {
        revision: i64,
        version_id: i64,
        #[serde(default, deserialize_with = "note")]
        review_note: Option<String>,
    },
    Pin {
        revision: i64,
        version_id: i64,
    },
    Unpin {
        revision: i64,
    },
}

#[derive(Deserialize)]
#[serde(try_from = "Request")]
pub(in crate::http) struct Change(Request);

impl TryFrom<Request> for Change {
    type Error = &'static str;

    fn try_from(request: Request) -> std::result::Result<Self, Self::Error> {
        match &request {
            Request::Propose { limits, .. } if !limits.valid() => {
                return Err("Invalid count limits.")
            }
            Request::Promote { version_id, .. }
            | Request::Restore { version_id, .. }
            | Request::Pin { version_id, .. }
                if !(1..=MAX_SAFE).contains(version_id) =>
            {
                return Err("Invalid version ID.")
            }
            _ => {}
        }
        if !(0..=MAX_SAFE).contains(&request.revision()) {
            return Err("Invalid revision.");
        }
        Ok(Self(request))
    }
}

impl Request {
    fn revision(&self) -> i64 {
        match self {
            Self::Propose { revision, .. }
            | Self::Promote { revision, .. }
            | Self::Restore { revision, .. }
            | Self::Pin { revision, .. }
            | Self::Unpin { revision } => *revision,
        }
    }
}

fn db(e: sqlx::Error) -> Error {
    // Database messages may include a submitted value. Log only the code.
    let code = e.as_database_error().and_then(|db| db.code());
    tracing::error!(?code, "review policy storage");
    Error::Internal("Could not access the saved count limits.".into())
}

fn inconsistent() -> Error {
    Error::Internal("Inconsistent saved count history.".into())
}

#[derive(Serialize)]
struct Version {
    id: i64,
    limits: Limits,
    mine: bool,
    approved: bool,
    created_at: String,
}

struct Collection<'a> {
    actor: &'a str,
    person: bool,
    root: bool,
    revision: i64,
    default_id: Option<i64>,
    pin_id: Option<i64>,
    versions: BTreeMap<i64, Version>,
    history: Vec<Value>,
}

impl<'a> Collection<'a> {
    fn record(
        &mut self,
        action: &str,
        id: i64,
        author: &str,
        time: &str,
        limits: Option<Limits>,
        note: Option<&str>,
    ) -> Result<()> {
        match action {
            "propose" => {
                let limits = limits.filter(Limits::valid).ok_or_else(inconsistent)?;
                self.versions.insert(
                    id,
                    Version {
                        id,
                        limits,
                        mine: self.actor == author,
                        approved: false,
                        created_at: time.into(),
                    },
                );
            }
            "promote" => {
                self.versions
                    .get_mut(&id)
                    .ok_or_else(inconsistent)?
                    .approved = true;
                self.default_id = Some(id);
            }
            "restore" => self.default_id = Some(id),
            "pin" => self.pin_id = Some(id),
            "unpin" => self.pin_id = None,
            _ => return Err(inconsistent()),
        }
        let mut event = json!({
            "action": action, "version_id": id, "created_at": time, "actor_id": self.root.then_some(author)
        });
        if let Some(text) = note {
            match action {
                "propose" if self.root || (self.person && self.actor == author) => {
                    event["rationale"] = text.into();
                }
                "promote" | "restore" if self.root => event["review_note"] = text.into(),
                _ => {}
            }
        }
        self.history.push(event);
        Ok(())
    }

    // Replay only the events returned to this caller. Pin events don't carry
    // the underlying limits, so changing a default never copies any pins.
    async fn load(
        conn: &mut SqliteConnection,
        project: &str,
        actor: &'a str,
        person: bool,
        root: bool,
        revision: i64,
    ) -> Result<Self> {
        let mut data = Self {
            actor,
            person,
            root,
            revision,
            default_id: None,
            pin_id: None,
            versions: BTreeMap::new(),
            history: Vec::new(),
        };
        let rows = sqlx::query(
            "SELECT e.action, e.version_id, e.created_at, e.actor_id, e.note, v.limits
             FROM ide_review_policy_events e
             LEFT JOIN ide_review_policy_versions v ON e.action='propose' AND v.id=e.version_id
             WHERE e.project_id IS NULL OR e.project_id=? ORDER BY e.revision",
        )
        .bind(project)
        .fetch_all(conn)
        .await
        .map_err(db)?;
        for row in rows {
            let action: &str = row.try_get("action").map_err(db)?;
            let id = row.try_get("version_id").map_err(db)?;
            let author: &str = row.try_get("actor_id").map_err(db)?;
            let time: &str = row.try_get("created_at").map_err(db)?;
            let raw: Option<&str> = row.try_get("limits").map_err(db)?;
            let limits = raw
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| inconsistent())?;
            let note = row.try_get("note").map_err(db)?;
            data.record(action, id, author, time, limits, note)?;
        }
        Ok(data)
    }

    fn version(&self, id: i64) -> Result<&Version> {
        self.versions
            .get(&id)
            .ok_or_else(|| Error::Invalid("Unknown shared version.".into()))
    }

    fn approved(&self, id: i64) -> Result<()> {
        if self.version(id)?.approved {
            Ok(())
        } else {
            Err(Error::Invalid("Select an approved version.".into()))
        }
    }

    async fn apply(
        &mut self,
        conn: &mut SqliteConnection,
        project: &str,
        request: Request,
    ) -> Result<()> {
        let (action, id, scope, proposed, note) = match request {
            Request::Propose {
                limits, rationale, ..
            } => {
                if self
                    .versions
                    .values()
                    .any(|v| (v.mine || v.approved) && v.limits == limits)
                {
                    return Err(Error::Invalid(
                        "These limits are already approved or proposed by you.".into(),
                    ));
                }
                let raw = serde_json::to_string(&limits).map_err(|_| inconsistent())?;
                let id = sqlx::query_scalar(
                    "INSERT INTO ide_review_policy_versions(limits) VALUES (?) RETURNING id",
                )
                .bind(raw)
                .fetch_one(&mut *conn)
                .await
                .map_err(db)?;
                ("propose", id, None, Some(limits), rationale)
            }
            Request::Promote {
                version_id: id,
                review_note,
                ..
            } => {
                let version = self.version(id)?;
                if version.mine {
                    return Err(Error::Forbidden(
                        "A different administrator must approve this version.".into(),
                    ));
                }
                if version.approved {
                    return Err(Error::Invalid("This version is already approved.".into()));
                }
                ("promote", id, None, None, review_note)
            }
            Request::Restore {
                version_id: id,
                review_note,
                ..
            } => {
                self.approved(id)?;
                if self.default_id == Some(id) {
                    return Err(Error::Invalid(
                        "This version is already the default.".into(),
                    ));
                }
                ("restore", id, None, None, review_note)
            }
            Request::Pin { version_id: id, .. } => {
                self.approved(id)?;
                if self.pin_id == Some(id) {
                    return Err(Error::Invalid(
                        "This project already pins that version.".into(),
                    ));
                }
                ("pin", id, Some(project), None, None)
            }
            Request::Unpin { .. } => {
                let id = self
                    .pin_id
                    .ok_or_else(|| Error::Invalid("This project has no pin.".into()))?;
                ("unpin", id, Some(project), None, None)
            }
        };
        self.revision += 1;
        sqlx::query(
            "INSERT INTO ide_review_policy_head(singleton,revision) VALUES (1,?)
             ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision",
        )
        .bind(self.revision)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
        let time: String = sqlx::query_scalar(
            "INSERT INTO ide_review_policy_events(revision,action,version_id,project_id,actor_id,note)
             VALUES (?,?,?,?,?,?) RETURNING created_at",
        )
        .bind(self.revision)
        .bind(action)
        .bind(id)
        .bind(scope)
        .bind(self.actor)
        .bind(note.as_deref())
        .fetch_one(conn)
        .await
        .map_err(db)?;
        self.record(action, id, self.actor, &time, proposed, note.as_deref())
    }
}

pub(super) async fn state(
    pool: &DbPool,
    project: &str,
    actor: &str,
    person: bool,
    root: bool,
    change: Option<Change>,
) -> Result<Value> {
    let mut tx = if change.is_some() {
        pool.begin().await
    } else {
        pool.begin_read().await
    }
    .map_err(db)?;
    // A restored archive may have skipped the original seeded counter. Take
    // the greater of it and the last event, including other projects' pins.
    // Conversely, deleting a project's pins must never rewind the counter.
    let (owner, revision): (String, i64) = sqlx::query_as(
        "SELECT owner_user_id,
           MAX(COALESCE((SELECT revision FROM ide_review_policy_head WHERE singleton=1),0),
               COALESCE((SELECT MAX(revision) FROM ide_review_policy_events),0))
         FROM ide_named_projects WHERE id=?",
    )
    .bind(project)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or_else(|| Error::NotFound("Project unavailable.".into()))?;
    let can_promote = person && root;
    let can_edit = person && (root || owner == actor);
    if let Some(Change(request)) = &change {
        if !can_edit
            || (!can_promote
                && matches!(request, Request::Promote { .. } | Request::Restore { .. }))
        {
            return Err(Error::Forbidden(
                "You cannot change these shared limits.".into(),
            ));
        }
        if request.revision() != revision || revision >= MAX_SAFE {
            return Err(Error::Conflict(
                "The shared limits changed. Reload before saving.".into(),
            ));
        }
    }
    let mut data = Collection::load(&mut tx, project, actor, person, can_promote, revision).await?;
    if let Some(Change(request)) = change {
        data.apply(&mut tx, project, request).await?;
    }
    tx.commit().await.map_err(db)?;
    data.history.reverse();
    Ok(json!({
        "revision": data.revision, "default_id": data.default_id, "pin_id": data.pin_id,
        "can_edit": can_edit, "can_promote": can_promote,
        "versions": data.versions.into_values().rev().collect::<Vec<_>>(),
        "history": data.history,
    }))
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
