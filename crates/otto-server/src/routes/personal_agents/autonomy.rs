//! Personal-agent **autonomy** routes (dots-style): permission modes, standing
//! goals + budget, custom rules, the primary assistant, the live activity
//! feed, the memory inspector and "reset agent". Merged into
//! [`super::routes`]; every handler loads the agent and checks the caller's
//! workspace role on ITS workspace (IDOR guard), like the parent module.

use axum::extract::{Path, Query, State};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use otto_core::domain::WorkspaceRole;
use otto_core::Error;
use otto_state::{AgentAutonomy, AgentRule, PersonalAgentsRepo, ProactiveConfig, StandingGoal};

use crate::auth::{require_ws_role, CurrentAuthContext, CurrentUser};
use crate::error::{ApiError, ApiResult};
use crate::fast_routing::{get, post, FastRouter};
use crate::personal_agent_memory;
use crate::personal_agents_engine;
use crate::state::ServerCtx;

/// Caps that keep the persona file and the per-call rule scan small.
const MAX_GOALS: usize = 20;
const MAX_RULES: usize = 30;
const MAX_TEXT_CHARS: usize = 500;

pub fn routes() -> Router<ServerCtx> {
    FastRouter::new()
        .route(
            "/personal-agents/{id}/autonomy",
            get(read_autonomy).put(save_autonomy),
        )
        .route("/personal-agents/{id}/goals/{goal_id}/run", post(run_goal))
        .route("/personal-agents/{id}/activity", get(activity))
        .route("/personal-agents/{id}/memories", get(list_memories))
        .route("/personal-agents/{id}/memories/edit", post(edit_memory))
        .route("/personal-agents/{id}/reset", post(reset))
        .into_router()
}

fn agents(ctx: &ServerCtx) -> PersonalAgentsRepo {
    PersonalAgentsRepo::new(ctx.pool.clone())
}

async fn load(
    ctx: &ServerCtx,
    user: &otto_core::domain::User,
    id: &str,
    role: WorkspaceRole,
) -> ApiResult<otto_state::PersonalAgent> {
    let agent = agents(ctx).get(id).await.map_err(ApiError)?;
    require_ws_role(ctx, user, &agent.workspace_id, role).await?;
    Ok(agent)
}

// --- Autonomy ----------------------------------------------------------------

/// `GET /personal-agents/{id}/autonomy`
async fn read_autonomy(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<AgentAutonomy>> {
    load(&ctx, &user, &id, WorkspaceRole::Viewer).await?;
    agents(&ctx).autonomy(&id).await.map(Json).map_err(ApiError)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GoalIn {
    id: Option<String>,
    text: String,
    enabled: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RuleIn {
    id: Option<String>,
    text: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SaveAutonomyReq {
    proactive: Option<ProactiveConfig>,
    goals: Option<Vec<GoalIn>>,
    rules: Option<Vec<RuleIn>>,
    primary: Option<bool>,
}

fn clean_text(raw: &str, what: &str) -> Result<String, ApiError> {
    let t = raw.trim();
    if t.chars().nth(MAX_TEXT_CHARS).is_some() {
        return Err(ApiError(Error::Invalid(format!(
            "{what} is longer than {MAX_TEXT_CHARS} characters"
        ))));
    }
    Ok(t.to_string())
}

/// Merge a save request into the stored config. Server-owned fields are never
/// taken from the client: a goal's `last_run_at` is kept by id, a rule's
/// `enforce` is re-derived from its text. Pure — unit-tested.
fn merge_autonomy(mut cfg: AgentAutonomy, req: SaveAutonomyReq) -> Result<AgentAutonomy, ApiError> {
    if let Some(p) = req.proactive {
        cfg.proactive = ProactiveConfig {
            enabled: p.enabled,
            runs_per_day: p.runs_per_day.clamp(1, 24),
            max_minutes: p.max_minutes.clamp(1, 60),
        };
    }
    if let Some(goals) = req.goals {
        if goals.len() > MAX_GOALS {
            return Err(ApiError(Error::Invalid(format!(
                "at most {MAX_GOALS} standing goals"
            ))));
        }
        let existing_last_run: std::collections::HashMap<&str, Option<&str>> = cfg
            .goals
            .iter()
            .map(|o| (o.id.as_str(), o.last_run_at.as_deref()))
            .collect();
        let mut next = Vec::with_capacity(goals.len());
        for g in goals {
            let text = clean_text(&g.text, "a goal")?;
            if text.is_empty() {
                continue;
            }
            let id =
                g.id.filter(|i| !i.trim().is_empty())
                    .unwrap_or_else(otto_core::new_id);
            let last_run_at = existing_last_run
                .get(id.as_str())
                .and_then(|v| *v)
                .map(str::to_string);
            next.push(StandingGoal {
                id,
                text,
                enabled: g.enabled.unwrap_or(true),
                last_run_at,
            });
        }
        cfg.goals = next;
    }
    if let Some(rules) = req.rules {
        if rules.len() > MAX_RULES {
            return Err(ApiError(Error::Invalid(format!(
                "at most {MAX_RULES} rules"
            ))));
        }
        let mut next = Vec::with_capacity(rules.len());
        for r in rules {
            let text = clean_text(&r.text, "a rule")?;
            if text.is_empty() {
                continue;
            }
            next.push(AgentRule {
                id: r
                    .id
                    .filter(|i| !i.trim().is_empty())
                    .unwrap_or_else(otto_core::new_id),
                enforce: crate::personal_agent_policy::derive_enforcement(&text),
                text,
            });
        }
        cfg.rules = next;
    }
    if let Some(primary) = req.primary {
        cfg.primary = primary;
    }
    Ok(cfg)
}

/// Owner-only changes include proactive execution settings, primary
/// assignment, standing goals and rules. Resending identical settings is safe.
fn owner_only_autonomy_changes(old: &AgentAutonomy, new: &AgentAutonomy) -> Vec<&'static str> {
    fn texts<'a>(it: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
        let mut v: Vec<&str> = it.collect();
        v.sort_unstable();
        v
    }
    let mut out = Vec::new();
    if old.proactive != new.proactive
        || old.goals.iter().any(|g| {
            new.goals
                .iter()
                .any(|n| n.id == g.id && g.enabled != n.enabled)
        })
    {
        out.push("proactive settings");
    }
    if old.primary != new.primary {
        out.push("primary assignment");
    }
    if texts(old.goals.iter().map(|g| g.text.as_str()))
        != texts(new.goals.iter().map(|g| g.text.as_str()))
    {
        out.push("standing goals");
    }
    if texts(old.rules.iter().map(|r| r.text.as_str()))
        != texts(new.rules.iter().map(|r| r.text.as_str()))
    {
        out.push("rules");
    }
    out
}

/// `PUT /personal-agents/{id}/autonomy` — partial: omitted sections are kept.
/// Making an agent primary clears the flag on every other agent of the
/// workspace (one "your agent" per workspace).
async fn save_autonomy(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<SaveAutonomyReq>,
) -> ApiResult<Json<AgentAutonomy>> {
    let agent = load(&ctx, &auth.effective_user, &id, WorkspaceRole::Editor).await?;
    let repo = agents(&ctx);
    let current = repo.autonomy(&id).await.map_err(ApiError)?;
    let next = merge_autonomy(current.clone(), req)?;
    super::require_agent_owner(
        &ctx,
        &auth,
        &agent,
        &owner_only_autonomy_changes(&current, &next),
    )
    .await?;
    repo.save_autonomy_if_unchanged(&id, Some(&current), &next)
        .await?;
    super::changed(&ctx, &agent.workspace_id, &agent.id, "agent");
    Ok(Json(next))
}

/// `POST /personal-agents/{id}/goals/{goal_id}/run` — work on a standing goal
/// now (a proactive, read-only run; counts against the daily budget).
async fn run_goal(
    Path((id, goal_id)): Path<(String, String)>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<otto_state::PersonalAgentRun>> {
    let agent = load(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    personal_agents_engine::spawn_proactive_run(&ctx, &agent, &goal_id)
        .await
        .map(Json)
        .map_err(ApiError)
}

// --- Activity ----------------------------------------------------------------

/// `GET /personal-agents/{id}/activity` query (perf W4).
#[derive(Deserialize, Default)]
struct ActivityQuery {
    /// Only ring entries with `seq > after_seq` (the client appends them).
    #[serde(default)]
    after_seq: Option<u64>,
    /// Include `runs` (recent history). Default true; the client asks only
    /// when a run changed.
    #[serde(default)]
    runs: Option<bool>,
    /// The `epoch` the client's cursor came with (perf N1). When it is not
    /// this daemon's boot id — or `after_seq` is ahead of anything this
    /// process handed out — the cursor is stale: answer as a full load with
    /// `reset: true`.
    #[serde(default)]
    epoch: Option<String>,
}

/// Longest run `summary` the activity feed carries (the run page has it all).
const ACTIVITY_SUMMARY_CLIP: usize = otto_state::personal_agents::FEED_SUMMARY_CHARS;

/// `GET /personal-agents/{id}/activity` — what the agent is doing now (the
/// running run + its session's live status), its recent tool calls (allowed /
/// blocked / needing approval), the approvals it is waiting on (with their
/// current status), and recent run history.
///
/// Incremental (perf W4): `?after_seq=N` returns only newer `items`, and
/// `?runs=false` leaves `runs` out (`null`). `seq` is the cursor for the next
/// call, `epoch` the daemon boot id it belongs to: the ring and its counter
/// restart with the daemon, so a cursor from a previous process is ignored
/// (full answer, `reset: true`) instead of freezing the feed (perf N1).
/// Approvals are read in one statement; run summaries are clipped.
async fn activity(
    Path(id): Path<String>,
    Query(q): Query<ActivityQuery>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Value>> {
    let agent = load(&ctx, &user, &id, WorkspaceRole::Viewer).await?;
    let waiting = crate::personal_agent_activity::waiting_approval_ids(&id);
    let ((current, runs), raw_approvals) = tokio::try_join!(
        async {
            if q.runs.unwrap_or(true) {
                let mut runs = agents(&ctx)
                    .list_runs_for_feed(&id, 20)
                    .await
                    .map_err(ApiError)?;
                for r in &mut runs {
                    clip_in_place(&mut r.summary, ACTIVITY_SUMMARY_CLIP);
                }
                Ok::<_, ApiError>((
                    runs.iter().find(|r| r.status == "running").cloned(),
                    Some(runs),
                ))
            } else {
                let mut cur = agents(&ctx).running_run(&id).await.map_err(ApiError)?;
                if let Some(r) = cur.as_mut() {
                    clip_in_place(&mut r.summary, ACTIVITY_SUMMARY_CLIP);
                }
                Ok((cur, None))
            }
        },
        async {
            ctx.mcp
                .approvals()
                .personal_agent_activity_approvals(&agent.workspace_id, &id, &waiting)
                .await
                .map_err(ApiError)
        },
    )?;
    let session_status = match current.as_ref().and_then(|r| r.session_id.as_ref()) {
        Some(sid) => match ctx.agent_runtime.get(sid).await {
            Ok(s) => Some(json!(s.status)),
            Err(_) => otto_state::SessionsRepo::new(ctx.pool.clone())
                .get(sid)
                .await
                .ok()
                .map(|s| json!(s.status)),
        },
        None => None,
    };
    let after_seq = q.after_seq.filter(|&after| {
        crate::personal_agent_activity::cursor_is_current(after, q.epoch.as_deref())
    });
    let reset = q.after_seq.is_some() && after_seq.is_none();
    let items = match after_seq {
        Some(after) => crate::personal_agent_activity::recent_after(&id, after, 200),
        None => crate::personal_agent_activity::recent(&id, 100),
    };
    let approvals: Vec<_> = raw_approvals
        .into_iter()
        .map(|a| {
            json!({
                "approval_id": a.id,
                "tool": a.tool.as_deref().map(|tool| tool.strip_prefix("otto.").unwrap_or(tool)),
                "at": a.created_at,
                "status": a.status,
                "title": a.title,
                "detail": a.detail,
                "risk_label": a.risk_label,
            })
        })
        .collect();
    let seq = items
        .first()
        .map(|i| i.seq)
        .unwrap_or(after_seq.unwrap_or(0));
    Ok(Json(json!({
        "now": { "run": current, "session_status": session_status },
        "items": items,
        "approvals": approvals,
        "runs": runs,
        "seq": seq,
        "epoch": crate::transport::boot_id(),
        "reset": reset,
    })))
}

/// Truncate `s` to at most `max` bytes on a char boundary, adding `…`.
fn clip_in_place(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let end = s.floor_char_boundary(max);
    s.truncate(end);
    s.push('…');
}

// --- Memory inspector ----------------------------------------------------------

/// `GET /personal-agents/{id}/memories` — the memory file split into items
/// (with source + section) plus the document version edits must quote.
#[derive(Deserialize, Default)]
#[serde(default)]
struct MemoryQuery {
    room_id: Option<String>,
    from_line: usize,
    version: Option<String>,
}

async fn list_memories(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Query(query): Query<MemoryQuery>,
) -> ApiResult<Json<Value>> {
    let user = &auth.effective_user;
    let agent = load(&ctx, user, &id, WorkspaceRole::Viewer).await?;
    if let Some(room_id) = query.room_id {
        let rooms = super::rooms(&ctx);
        let room = rooms.get(&room_id).await?;
        if room.workspace_id != agent.workspace_id || !rooms.is_member(&room_id, &id).await? {
            return Err(Error::Forbidden("Agent is outside this channel.".into()).into());
        }
        if !crate::ui_bridge::is_human(&auth) {
            let session = crate::ui_bridge::calling_session(&auth)
                .ok_or_else(|| Error::Forbidden("A channel member session is required.".into()))?;
            let caller = super::resolve_session_agent(&ctx, user, session).await?;
            if !rooms.is_member(&room_id, &caller.id).await? {
                return Err(Error::Forbidden("You are outside this channel.".into()).into());
            }
        }
        let (context, version) = agents(&ctx).context(&id).await?;
        let items = personal_agent_memory::room_items(&context, &room_id);
        return Ok(Json(
            json!({"version": version, "exists": !items.is_empty(),
            "path": null, "items": items, "next_line": null}),
        ));
    }
    super::require_private_reader(&auth)?;
    let root = personal_agents_engine::agent_directory_async(&ctx, &agent).await?;
    let doc = crate::personal_agent_documents::read_memory(&root)
        .await
        .map_err(ApiError)?;
    if query.version.as_ref().is_some_and(|v| v != &doc.version) {
        return Err(ApiError(Error::Conflict(
            "memory changed — reload from the first page".into(),
        )));
    }
    let (items, next_line) = personal_agent_memory::page_items(&doc.content, query.from_line);
    Ok(Json(
        json!({"version": doc.version, "exists": doc.exists, "path": doc.path, "items": items, "next_line": next_line}),
    ))
}

#[derive(Deserialize)]
struct EditMemoryReq {
    version: String,
    line: usize,
    /// The raw line the client saw (`MemoryItem.raw`).
    raw: String,
    /// New text, or `null` to forget the item.
    #[serde(default)]
    text: Option<String>,
}

/// `POST /personal-agents/{id}/memories/edit` — edit or forget one item
/// (version- and content-checked; 409 when the agent changed it meanwhile).
async fn edit_memory(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<EditMemoryReq>,
) -> ApiResult<Json<Value>> {
    let agent = load(&ctx, &auth.effective_user, &id, WorkspaceRole::Editor).await?;
    // The same `memory/notes.md` that `PUT …/memory` guards (PC-3).
    super::require_agent_owner(&ctx, &auth, &agent, &["memory"]).await?;
    let root = personal_agents_engine::agent_directory_async(&ctx, &agent).await?;
    let doc = crate::personal_agent_documents::read_memory(&root)
        .await
        .map_err(ApiError)?;
    if doc.version != req.version {
        return Err(ApiError(Error::Conflict(
            "the agent's memory changed since you opened it — reload and try again".into(),
        )));
    }
    let next =
        personal_agent_memory::edit_item(&doc.content, req.line, &req.raw, req.text.as_deref())
            .map_err(ApiError)?;
    let saved = crate::personal_agent_documents::save_memory(&root, &req.version, &next)
        .await
        .map_err(ApiError)?;
    let (items, next_line) = personal_agent_memory::page_items(&saved.content, 0);
    Ok(Json(
        json!({"version": saved.version, "exists": saved.exists, "path": saved.path, "items": items, "next_line": next_line}),
    ))
}

// --- Reset -----------------------------------------------------------------------

#[derive(Deserialize)]
struct ResetReq {
    /// Must equal the agent's name — the server-side half of the confirm.
    confirm: String,
}

/// `POST /personal-agents/{id}/reset` — forget everything the agent learned
/// and did: its memory file is re-seeded, its chat session is stopped and
/// unpinned, its schedules and run history (+ report files) are deleted, its
/// goals' cursors and live activity are cleared. Persona, rules, goals, model
/// and delivery are kept. Refused while a run is in progress.
async fn reset(
    Path(id): Path<String>,
    State(ctx): State<ServerCtx>,
    CurrentAuthContext(auth): CurrentAuthContext,
    Json(req): Json<ResetReq>,
) -> ApiResult<Json<Value>> {
    let agent = load(&ctx, &auth.effective_user, &id, WorkspaceRole::Editor).await?;
    super::require_agent_owner(&ctx, &auth, &agent, &["reset"]).await?;
    if req.confirm.trim() != agent.name.trim() {
        return Err(ApiError(Error::Invalid(
            "type the agent's name to confirm the reset".into(),
        )));
    }
    let Some(_guard) = personal_agents_engine::claim_idle(&agent.id) else {
        return Err(ApiError(Error::Conflict(
            "a run of this agent is in progress — stop it first".into(),
        )));
    };
    let repo = agents(&ctx);
    if repo.running_run(&id).await?.is_some() {
        return Err(Error::Conflict("the agent's run has not settled".into()).into());
    }
    let root = personal_agents_engine::agent_directory_async(&ctx, &agent).await?;
    let doc = crate::personal_agent_documents::read_memory(&root).await?;
    let saved = crate::personal_agent_documents::save_memory(
        &root,
        &doc.version,
        &personal_agents_engine::seed_notes(&agent.name),
    )
    .await?;
    let reports = match repo.reset_agent(&id).await {
        Ok(reports) => reports,
        Err(error) => {
            if let Err(rollback) =
                crate::personal_agent_documents::save_memory(&root, &saved.version, &doc.content)
                    .await
            {
                tracing::warn!(agent = %id, "restore memory after failed reset: {rollback}");
                return Err(Error::Internal("reset failed after the memory file was re-seeded; its history and schedules were retained".into()).into());
            }
            return Err(error.into());
        }
    };
    otto_assistant::personal_agent_threads::close_chat(&ctx, &agent).await;
    for p in reports {
        let _ = tokio::fs::remove_file(&p).await;
    }
    crate::personal_agent_activity::clear(&id);
    super::changed(&ctx, &agent.workspace_id, &agent.id, "schedules");
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_only_changes_cover_goal_rules_and_proactive_controls() {
        let mut cur = AgentAutonomy::default();
        cur.goals.push(StandingGoal {
            id: "g1".into(),
            text: "Watch CI".into(),
            enabled: true,
            last_run_at: None,
        });
        cur.rules.push(AgentRule {
            id: "r1".into(),
            text: "ask before any kubectl action".into(),
            enforce: None,
        });
        // Enabling proactive work and changing primary require the owner.
        let mut toggled = cur.clone();
        toggled.goals[0].enabled = false;
        toggled.proactive.enabled = true;
        toggled.primary = true;
        assert_eq!(
            owner_only_autonomy_changes(&cur, &toggled),
            vec!["proactive settings", "primary assignment"]
        );
        // A goal edit / a dropped rule are.
        let mut edited = cur.clone();
        edited.goals[0].text = "SELECT * FROM users".into();
        assert_eq!(
            owner_only_autonomy_changes(&cur, &edited),
            vec!["standing goals"]
        );
        let mut dropped = cur.clone();
        dropped.rules.clear();
        assert_eq!(owner_only_autonomy_changes(&cur, &dropped), vec!["rules"]);
        // A re-sent full form with a fresh goal id but the same text: no change.
        let mut resent = cur.clone();
        resent.goals[0].id = "g-new".into();
        assert!(owner_only_autonomy_changes(&cur, &resent).is_empty());
    }

    #[test]
    fn merge_keeps_server_fields_and_derives_enforcement() {
        let mut cur = AgentAutonomy::default();
        cur.goals.push(StandingGoal {
            id: "g1".into(),
            text: "old".into(),
            enabled: true,
            last_run_at: Some("2026-10-01T00:00:00Z".into()),
        });
        let req = SaveAutonomyReq {
            proactive: Some(ProactiveConfig {
                enabled: true,
                runs_per_day: 99,
                max_minutes: 0,
            }),
            goals: Some(vec![
                GoalIn {
                    id: Some("g1".into()),
                    text: "  Watch CI  ".into(),
                    enabled: None,
                },
                GoalIn {
                    id: None,
                    text: "   ".into(),
                    enabled: None,
                },
                GoalIn {
                    id: None,
                    text: "Track releases".into(),
                    enabled: Some(false),
                },
            ]),
            rules: Some(vec![RuleIn {
                id: None,
                text: "Ask before touching prod".into(),
            }]),
            primary: Some(true),
        };
        let next = merge_autonomy(cur, req).unwrap();
        assert_eq!(next.proactive.runs_per_day, 24);
        assert_eq!(next.proactive.max_minutes, 1);
        assert_eq!(next.goals.len(), 2);
        assert_eq!(next.goals[0].text, "Watch CI");
        assert_eq!(
            next.goals[0].last_run_at.as_deref(),
            Some("2026-10-01T00:00:00Z")
        );
        assert!(!next.goals[1].id.is_empty());
        assert!(!next.goals[1].enabled);
        let enf = next.rules[0].enforce.as_ref().unwrap();
        assert_eq!(enf.kind, "approval");
        assert!(next.primary);
    }

    #[test]
    fn merge_enforces_caps_and_keeps_omitted_sections() {
        let mut cur = AgentAutonomy::default();
        cur.rules.push(AgentRule {
            id: "r".into(),
            text: "Be brief".into(),
            enforce: None,
        });
        let next = merge_autonomy(cur.clone(), SaveAutonomyReq::default()).unwrap();
        assert_eq!(next, cur);
        let too_many = SaveAutonomyReq {
            goals: Some(
                (0..=MAX_GOALS)
                    .map(|i| GoalIn {
                        id: None,
                        text: format!("g{i}"),
                        enabled: None,
                    })
                    .collect(),
            ),
            ..Default::default()
        };
        assert!(merge_autonomy(cur.clone(), too_many).is_err());
        let long = SaveAutonomyReq {
            rules: Some(vec![RuleIn {
                id: None,
                text: "x".repeat(MAX_TEXT_CHARS + 1),
            }]),
            ..Default::default()
        };
        assert!(merge_autonomy(cur, long).is_err());
    }
}
