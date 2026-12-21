//! Discovery Chat — the story Chat's earlier engine, now READ-ONLY history.
//!
//! The story Chat runs on the refinement engine (`refine`): one conversation
//! that writes a proposed body as a `suggested` version and carries this
//! chat's action cards (`chat_actions`). What stays here:
//! - the old chats and their transcripts, readable as "Earlier chats" (nothing
//!   is deleted or migrated);
//! - the relevance-bounded context bundle (`assemble_context`) and the reply
//!   splitter (`split_actions`), which the merged Chat reuses.
//!
//! Routes (registered in modules.rs under the `/product/` policy prefix):
//!   POST /api/v1/product/stories/{sid}/discovery-chats   (ws editor) → DiscoveryChat
//!   GET  /api/v1/product/stories/{sid}/discovery-chats   (ws viewer) → DiscoveryChat[]
//!   GET  /api/v1/product/discovery-chats/{cid}           (ws viewer) → ChatDetail
//!   POST /api/v1/product/discovery-chats/{cid}/messages  (ws editor) → 409, read-only
//!   POST /api/v1/product/discovery-chats/{cid}/archive   (ws editor) → DiscoveryChat
//!   POST /api/v1/product/discovery-chats/{cid}/apply     (ws editor) → ApplyResult

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::Json;
use otto_core::domain::{User, WorkspaceRole};
use otto_core::{new_id, Error, Id};
use otto_state::{DiscoveryChat, DiscoveryChatMessage, NewDiscoveryChat};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat_actions::{apply_story_action, ActionTarget, ApplyReq, ApplyResult};
use crate::host::ProductStudioHost;
use crate::http::{ApiError, ApiResult, CurrentUser};

/// Total context-bundle char budget (oldest/least-relevant trimmed first).
const CTX_BUDGET: usize = 24_000;
/// Per-attachment inline cap for text mockups.
const ATTACH_INLINE_CAP: usize = 4_000;
/// Discovery report cap.
const DISCOVERY_BUDGET: usize = 4_000;

// ---------------------------------------------------------------------------
// Request / response bodies
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct CreateChatReq {
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ChatDetail {
    pub chat: DiscoveryChat,
    pub messages: Vec<DiscoveryChatMessage>,
}

// ---------------------------------------------------------------------------
// Workspace resolution helper
// ---------------------------------------------------------------------------

async fn chat_with_role(
    ctx: &dyn ProductStudioHost,
    user: &User,
    cid: &Id,
    role: WorkspaceRole,
) -> ApiResult<DiscoveryChat> {
    let chat = ctx
        .discovery_chat_repo()
        .get_chat(cid)
        .await
        .map_err(ApiError)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("discovery chat {cid}"))))?;
    ctx.roles().check(user, &chat.workspace_id, role).await?;
    Ok(chat)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `POST /product/stories/{sid}/discovery-chats` — start a discovery chat on a
/// story (Editor). Allocates a fresh scratch working dir for the agent.
pub async fn create_chat(
    Path(sid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    body: Option<Json<CreateChatReq>>,
) -> ApiResult<Json<DiscoveryChat>> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Editor)
        .await?;

    // Prefer the story's cwd (a real repo) so the agent can research code; else a
    // fresh scratch dir under data_dir.
    let cwd = match &story.cwd {
        Some(c) if !c.trim().is_empty() => c.clone(),
        _ => ctx
            .data_dir()
            .join("product/discovery-chat")
            .join(new_id())
            .to_string_lossy()
            .to_string(),
    };
    let title = req
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Discovery".to_string());

    let chat = ctx
        .discovery_chat_repo()
        .create_chat(NewDiscoveryChat {
            story_id: story.id.clone(),
            workspace_id: story.workspace_id.clone(),
            cwd,
            title,
            model: None,
            created_by: user.id.clone(),
        })
        .await
        .map_err(ApiError)?;
    Ok(Json(chat))
}

/// `GET /product/stories/{sid}/discovery-chats` — list a story's chats (Viewer).
pub async fn list_chats(
    Path(sid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Vec<DiscoveryChat>>> {
    let story = ctx.product_repo().get_story(&sid).await.map_err(ApiError)?;
    ctx.roles()
        .check(&user, &story.workspace_id, WorkspaceRole::Viewer)
        .await?;
    let chats = ctx
        .discovery_chat_repo()
        .list_for_story(&sid)
        .await
        .map_err(ApiError)?;
    Ok(Json(chats))
}

/// `GET /product/discovery-chats/{cid}` — a chat + its transcript (Viewer).
pub async fn get_chat(
    Path(cid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<ChatDetail>> {
    let chat = chat_with_role(&ctx, &user, &cid, WorkspaceRole::Viewer).await?;
    let messages = ctx
        .discovery_chat_repo()
        .get_messages(&cid)
        .await
        .map_err(ApiError)?;
    Ok(Json(ChatDetail { chat, messages }))
}

/// `POST /product/discovery-chats/{cid}/archive` — archive a chat (Editor).
pub async fn archive_chat(
    Path(cid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<DiscoveryChat>> {
    chat_with_role(&ctx, &user, &cid, WorkspaceRole::Editor).await?;
    let chat = ctx
        .discovery_chat_repo()
        .set_status(&cid, "archived")
        .await
        .map_err(ApiError)?;
    Ok(Json(chat))
}

/// `POST /product/discovery-chats/{cid}/messages` — refused (409): a
/// discovery chat is read-only history. The conversation continues in the
/// story Chat (`refine`), which writes suggestions instead of replacing text.
/// Kept as a route so an old client gets a clear answer, not a 404.
pub async fn send_message(
    Path(cid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<Json<Value>> {
    chat_with_role(&ctx, &user, &cid, WorkspaceRole::Editor).await?;
    Err(ApiError(Error::Conflict(
        "this discovery chat is read-only; continue in the story's Chat tab".into(),
    )))
}

/// `POST /product/discovery-chats/{cid}/apply` — apply ONE action proposed
/// in an earlier chat (Editor), on the same rules as the story Chat
/// (`chat_actions`): a proposed body becomes a `suggested` version.
pub async fn apply_action(
    Path(cid): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<ApplyReq>,
) -> ApiResult<Json<ApplyResult>> {
    let chat = chat_with_role(&ctx, &user, &cid, WorkspaceRole::Editor).await?;
    let target = ActionTarget {
        story_id: &chat.story_id,
        workspace_id: &chat.workspace_id,
        user_id: &user.id,
    };
    let result = apply_story_action(ctx.product(), ctx.canvas_repo(), &target, &req.action)
        .await
        .map_err(ApiError)?;
    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Grounded context types (OT-32.26)
// ---------------------------------------------------------------------------

/// An explicitly approved attachment/mockup included in a Story Chat turn,
/// carrying its deterministic version identifier for citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundedAttachment {
    pub id: String,
    pub filename: String,
    pub mime: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub path: String,
    pub inlined: bool,
}

/// Material requested or referenced for grounding that could not be accessed
/// (missing file, out-of-bounds path, symlink, missing branch, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InaccessibleMaterial {
    /// `"branch"` | `"repository"` | `"attachment"`
    pub kind: String,
    pub identifier: String,
    pub reason: String,
}

/// Relevance-bounded story context together with structured attachment
/// grounding metadata (approved items, excluded unapproved items, and
/// inaccessible material flags).
#[derive(Debug, Clone, Default)]
pub(crate) struct GroundedContextBundle {
    pub context_md: String,
    pub approved_attachments: Vec<GroundedAttachment>,
    pub inaccessible_materials: Vec<InaccessibleMaterial>,
    pub excluded_unapproved_attachments: Vec<String>,
}

/// Deterministic version label for a story attachment / mockup, combining
/// `meta_json.version` (when set) and the short `sha256` digest so answers can
/// cite an exact mockup version.
pub(crate) fn attachment_version_tag(att: &otto_state::ProductAttachment) -> String {
    let meta_ver = att
        .meta_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| {
            v.get("version").and_then(|ver| {
                ver.as_str()
                    .map(str::to_string)
                    .or_else(|| ver.as_i64().map(|n| format!("v{n}")))
                    .or_else(|| ver.as_u64().map(|n| format!("v{n}")))
            })
        })
        .filter(|s| !s.trim().is_empty());
    let short_sha = att
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| &s[..s.len().min(12)]);
    match (meta_ver, short_sha) {
        (Some(v), Some(sha)) => format!("{v} (sha256:{sha})"),
        (Some(v), None) => v,
        (None, Some(sha)) => format!("sha256:{sha}"),
        (None, None) => format!("rev:{}", att.updated_at.format("%Y%m%dT%H%M%SZ")),
    }
}

/// Whether an attachment is approved for grounding in Story Chat.
/// When `explicit_approved_ids` is `Some(ids)`, only those IDs are approved.
/// Otherwise, attachments are approved unless `meta_json` explicitly marks
/// `"approved": false` or `"status": "unapproved" | "rejected"`.
pub(crate) fn is_attachment_approved(
    att: &otto_state::ProductAttachment,
    explicit_approved_ids: Option<&[String]>,
) -> bool {
    if let Some(ids) = explicit_approved_ids {
        return ids.iter().any(|id| id == &att.id);
    }
    let Some(raw) = att.meta_json.as_deref() else {
        return true;
    };
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return true;
    };
    if v.get("approved").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    if let Some(status) = v.get("status").and_then(Value::as_str) {
        if matches!(
            status.trim().to_ascii_lowercase().as_str(),
            "unapproved" | "rejected" | "blocked"
        ) {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Context assembly (DB + fs)
// ---------------------------------------------------------------------------

/// Build the relevance-bounded context string for a story. Pulls the latest
/// relevant version, attachments (text mockups inlined), the most recent
/// discovery report, open questions and notes. Bounded by `CTX_BUDGET`.
#[allow(dead_code)]
pub(crate) async fn assemble_context(ctx: &dyn ProductStudioHost, story_id: &Id) -> String {
    assemble_grounded_context(ctx, story_id, None)
        .await
        .context_md
}

/// Build the relevance-bounded story context filtered strictly to approved
/// attachments, preserving version citations and flagging missing/unreadable
/// or out-of-bounds attachments.
pub(crate) async fn assemble_grounded_context(
    ctx: &dyn ProductStudioHost,
    story_id: &Id,
    approved_attachment_ids: Option<&[String]>,
) -> GroundedContextBundle {
    let body_fut = async {
        for kind in ["suggested", "draft", "source"] {
            if let Ok(Some(v)) = ctx
                .product_repo()
                .latest_version_of_kind(story_id, kind)
                .await
            {
                if !v.body_md.trim().is_empty() {
                    return v.body_md;
                }
            }
        }
        String::new()
    };
    let (story_res, mut body, atts_res, questions_res, notes_res) = tokio::join!(
        ctx.product_repo().get_story(story_id),
        body_fut,
        ctx.attachments().list_for_story(story_id),
        ctx.product_repo().list_questions(story_id),
        ctx.product_repo().list_notes(story_id),
    );
    let story = match story_res {
        Ok(s) => s,
        Err(_) => return GroundedContextBundle::default(),
    };

    if body.trim().is_empty() {
        body = story.title.clone();
    }
    if story.source_kind != "manual" {
        body = otto_orchestrator::fence_untrusted("the external story body", &body);
    }

    // Attachments — enforce approval filter, confine strictly under
    // ATTACH_ROOT, inline text mockups (byte-capped), and record exact
    // version citations + inaccessible/unapproved flags.
    let mut attachments: Vec<(String, String, String, Option<String>)> = Vec::new();
    let mut approved_attachments: Vec<GroundedAttachment> = Vec::new();
    let mut inaccessible_materials: Vec<InaccessibleMaterial> = Vec::new();
    let mut excluded_unapproved_attachments: Vec<String> = Vec::new();

    match atts_res {
        Ok(atts) => {
            if let Some(requested_ids) = approved_attachment_ids {
                for req_id in requested_ids {
                    if !atts.iter().any(|a| &a.id == req_id) {
                        inaccessible_materials.push(InaccessibleMaterial {
                            kind: "attachment".into(),
                            identifier: req_id.clone(),
                            reason: "requested attachment was not found on this story".into(),
                        });
                    }
                }
            }
            for a in atts {
                if !is_attachment_approved(&a, approved_attachment_ids) {
                    excluded_unapproved_attachments.push(format!("{} ({})", a.filename, a.id));
                    continue;
                }
                let version = attachment_version_tag(&a);
                let Some(path) = confine_attachment_path(ctx.data_dir(), &a.storage_path) else {
                    inaccessible_materials.push(InaccessibleMaterial {
                        kind: "attachment".into(),
                        identifier: format!("{} [{}]", a.filename, version),
                        reason: "attachment path is outside the allowed storage root".into(),
                    });
                    continue;
                };
                let accessible = match tokio::fs::symlink_metadata(&path).await {
                    Ok(meta) => !meta.file_type().is_symlink() && meta.is_file(),
                    Err(_) => false,
                };
                if !accessible {
                    inaccessible_materials.push(InaccessibleMaterial {
                        kind: "attachment".into(),
                        identifier: format!("{} [{}]", a.filename, version),
                        reason: "attachment file is missing, a symlink, or unreadable on disk"
                            .into(),
                    });
                    continue;
                }
                let inlined = if is_text_mockup(&a.mime, &a.filename) {
                    read_inline_mockup_capped(&path, ATTACH_INLINE_CAP).await
                } else {
                    None
                };
                let display_name = format!("{} [{}]", a.filename, version);
                let path_str = path.display().to_string();
                approved_attachments.push(GroundedAttachment {
                    id: a.id,
                    filename: a.filename,
                    mime: a.mime.clone(),
                    version,
                    sha256: a.sha256,
                    path: path_str.clone(),
                    inlined: inlined.is_some(),
                });
                attachments.push((display_name, a.mime, path_str, inlined));
            }
        }
        Err(_) => {
            inaccessible_materials.push(InaccessibleMaterial {
                kind: "attachment".into(),
                identifier: "story_attachments".into(),
                reason: "could not load attachments for this story".into(),
            });
        }
    }

    // Open questions + notes.
    let questions: Vec<String> = questions_res
        .unwrap_or_default()
        .into_iter()
        .filter(|q| q.status == "open")
        .map(|q| q.text)
        .collect();
    let notes: Vec<String> = notes_res
        .unwrap_or_default()
        .into_iter()
        .map(|n| n.body)
        .collect();

    let context_md = format_context(&story.title, &body, &attachments, None, &questions, &notes);
    GroundedContextBundle {
        context_md,
        approved_attachments,
        inaccessible_materials,
        excluded_unapproved_attachments,
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Confine an attachment's `storage_path` strictly inside `data_dir/product/attachments`
/// (rejecting both traversal outside `data_dir` and paths into sibling daemon files
/// like `otto.db` or `secrets.enc`).
fn confine_attachment_path(
    data_dir: &std::path::Path,
    storage_path: &str,
) -> Option<std::path::PathBuf> {
    let full = otto_core::paths::confine_join(data_dir, storage_path)?;
    let attach_root = data_dir.join(crate::media::ATTACH_ROOT);
    if !crate::media::path_within(&attach_root, &full) {
        return None;
    }
    Some(full)
}

/// Async, symlink-refusing, byte-capped read of a text mockup for inlining into
/// discovery/refinement context. Caps raw bytes to at most `max_chars * 4 + 4`
/// (bounded to 64 KiB) so multi-megabyte attachments never load into RAM.
async fn read_inline_mockup_capped(path: &std::path::Path, max_chars: usize) -> Option<String> {
    use tokio::io::AsyncReadExt;

    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = tokio::fs::File::open(path).await.ok()?;
    let opened_meta = file.metadata().await.ok()?;
    if !opened_meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != (opened_meta.dev(), opened_meta.ino()) {
            return None;
        }
    }
    let byte_cap = max_chars.saturating_mul(4).saturating_add(4).min(64 * 1024) as u64;
    let mut buf = Vec::with_capacity((byte_cap as usize).min(16 * 1024));
    file.take(byte_cap).read_to_end(&mut buf).await.ok()?;
    let text = String::from_utf8_lossy(&buf);
    let trimmed = truncate(&text, max_chars);
    if opened_meta.len() > byte_cap && !trimmed.contains("[truncated]") {
        Some(format!("{trimmed}\n...[truncated]"))
    } else {
        Some(trimmed)
    }
}

fn is_text_mockup(mime: &str, filename: &str) -> bool {
    let fb = filename.as_bytes();
    mime.eq_ignore_ascii_case("text/vnd.mermaid")
        || mime.eq_ignore_ascii_case("text/html")
        || mime.eq_ignore_ascii_case("text/markdown")
        || mime.eq_ignore_ascii_case("text/plain")
        || (fb.len() >= 4 && fb[fb.len() - 4..].eq_ignore_ascii_case(b".mmd"))
        || (fb.len() >= 3 && fb[fb.len() - 3..].eq_ignore_ascii_case(b".md"))
}

/// Assemble the bounded context string. Text mockups are inlined; the whole
/// bundle is capped at `CTX_BUDGET` with a clear truncation marker.
fn format_context(
    title: &str,
    body: &str,
    attachments: &[(String, String, String, Option<String>)],
    discovery: Option<&str>,
    questions: &[String],
    notes: &[String],
) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(256 + title.len() + body.len());
    let _ = writeln!(s, "## Latest version\n# {title}\n\n{body}\n");

    if !attachments.is_empty() {
        s.push_str("## Mockups & attachments\n");
        for (filename, mime, path, inlined) in attachments {
            let _ = writeln!(s, "- {filename} ({mime}) at {path}");
            if let Some(text) = inlined {
                s.push_str("```\n");
                s.push_str(text);
                s.push_str("\n```\n");
            }
        }
        s.push('\n');
    }

    if let Some(report) = discovery {
        s.push_str("## Discovery findings\n");
        s.push_str(&truncate(report, DISCOVERY_BUDGET));
        s.push_str("\n\n");
    }

    if !questions.is_empty() {
        s.push_str("## Open questions\n");
        for q in questions {
            let _ = writeln!(s, "- {q}");
        }
        s.push('\n');
    }

    if !notes.is_empty() {
        s.push_str("## Notes\n");
        for n in notes {
            let _ = writeln!(s, "- {n}");
        }
        s.push('\n');
    }

    truncate(&s, CTX_BUDGET)
}

/// Split an agent reply into `(markdown, actions_json)`. The `actions` array
/// (when present, non-empty and valid) is returned as a JSON string; the
/// markdown is the reply with ONLY the block that carried it removed — an
/// example payload fence, a `{orderId}` placeholder and every word after them
/// stay. (It used to cut at the first ```` ```json ```` or `{`, so a reply that
/// showed an example payload lost it, everything after it, and — since the
/// example parsed first — the actions too.) Tolerant — never panics.
pub(crate) fn split_actions(raw: &str) -> (String, Option<String>) {
    let has_actions = |v: &Value| {
        v.get("actions")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    };
    let Some(found) = otto_core::text::extract_json_where(raw, has_actions) else {
        return (raw.trim().to_string(), None);
    };
    let actions_json = found.get("actions").map(Value::to_string);

    let mut markdown = match actions_span(raw, &found) {
        Some(span) => {
            let before = raw[..span.start].trim_end();
            let after = raw[span.end..].trim_start();
            match (before.is_empty(), after.is_empty()) {
                (false, false) => format!("{before}\n\n{after}"),
                (false, true) => before.to_string(),
                _ => after.to_string(),
            }
        }
        None => raw.trim().to_string(),
    };
    if markdown.is_empty() {
        markdown = "Here are some suggestions.".to_string();
    }
    (markdown, actions_json)
}

/// The byte range in `raw` of the block that parsed to `found`: a whole
/// ```` ```json … ``` ```` fence (markers included) when one holds it, else
/// the bare balanced object.
fn actions_span(raw: &str, found: &Value) -> Option<std::ops::Range<usize>> {
    const FENCE: &str = "```json";
    let mut from = 0;
    while let Some(rel) = raw[from..].find(FENCE) {
        let start = from + rel;
        let body_start = start + FENCE.len();
        let Some(end_rel) = raw[body_start..].find("```") else {
            break;
        };
        let body_end = body_start + end_rel;
        if serde_json::from_str::<Value>(raw[body_start..body_end].trim())
            .ok()
            .as_ref()
            == Some(found)
        {
            return Some(start..body_end + 3);
        }
        from = body_end + 3;
    }
    // No fence holds it: try each `{` in turn, skipping past objects that
    // parse but are not the one we want (their inner `{`s are not
    // candidates — same order as the shared balanced-span scan).
    let mut i = 0;
    while let Some(rel) = raw[i..].find('{') {
        let start = i + rel;
        let mut stream = serde_json::Deserializer::from_str(&raw[start..]).into_iter::<Value>();
        match stream.next() {
            Some(Ok(v)) => {
                let end = start + stream.byte_offset();
                if &v == found {
                    return Some(start..end);
                }
                i = end;
            }
            _ => i = start + 1,
        }
    }
    None
}

fn truncate(text: &str, max: usize) -> String {
    otto_core::text::clip_chars_with(text, max, "\n…[truncated]")
}

/// Stop exactly the caller's turn and wait for managed-session cleanup.
pub async fn stop_turn(
    Path(id): Path<Id>,
    State(ctx): State<Arc<dyn ProductStudioHost>>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<StopTurnReq>,
) -> ApiResult<Json<StopTurnResp>> {
    let conversation = chat_with_role(&ctx, &user, &id, WorkspaceRole::Editor).await?;
    let stopped =
        crate::studio_turn::stop("discovery", &conversation.workspace_id, &id, &req.turn_id).await;
    Ok(Json(StopTurnResp { stopped }))
}

#[derive(Debug, Deserialize)]
pub struct StopTurnReq {
    pub turn_id: String,
}
#[derive(Debug, Serialize)]
pub struct StopTurnResp {
    pub stopped: bool,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use otto_state::{DiscoveryChatRepo, NewDiscoveryChatMessage};

    #[tokio::test]
    async fn earlier_chats_stay_listable_and_readable_with_their_proposals() {
        // Nothing migrates or deletes the old Discovery Chat rows: the story's
        // list and each transcript (with the agent's `actions_json`) are what
        // the merged tab's "Earlier chats" renders.
        let (_svc, pool, user, ws, sid) = crate::chat_actions::tests::fixture_with_pool().await;
        let repo = DiscoveryChatRepo::new(pool);
        let chat = repo
            .create_chat(NewDiscoveryChat {
                story_id: sid.clone(),
                workspace_id: ws,
                cwd: "/tmp/discovery".into(),
                title: "Discovery".into(),
                model: None,
                created_by: user,
            })
            .await
            .unwrap();
        for (role, body, actions) in [
            ("user", "help me scope login", None),
            (
                "agent",
                "Two questions first.",
                Some(r#"[{"type":"add_questions","questions":[{"text":"SLA?"}]}]"#),
            ),
        ] {
            repo.add_message(NewDiscoveryChatMessage {
                chat_id: chat.id.clone(),
                role: role.into(),
                body: body.into(),
                actions_json: actions.map(str::to_string),
                meta_json: None,
            })
            .await
            .unwrap();
        }

        let listed = repo.list_for_story(&sid).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, chat.id);
        let messages = repo.get_messages(&chat.id).await.unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert!(messages[1]
            .actions_json
            .as_deref()
            .is_some_and(|a| a.contains("add_questions")));
    }

    #[test]
    fn context_includes_version_mockup_and_discovery() {
        let atts = vec![(
            "flow.mmd".to_string(),
            "text/vnd.mermaid".to_string(),
            "/data/a/flow.mmd".to_string(),
            Some("sequenceDiagram\n A->>B: x".to_string()),
        )];
        let s = format_context(
            "Login",
            "As a user I log in.",
            &atts,
            Some("Affected: auth-svc."),
            &["What is the lockout policy?".to_string()],
            &["saw a similar flow in billing".to_string()],
        );
        assert!(s.contains("As a user I log in."));
        assert!(s.contains("flow.mmd"));
        assert!(s.contains("A->>B: x")); // inlined mockup text
        assert!(s.contains("Affected: auth-svc"));
        assert!(s.contains("lockout policy"));
        assert!(s.contains("billing"));
    }

    #[test]
    fn context_respects_budget() {
        let big = "x".repeat(CTX_BUDGET * 2);
        let s = format_context("T", &big, &[], None, &[], &[]);
        assert!(s.chars().count() <= CTX_BUDGET + 32); // bounded + marker
        assert!(s.contains("[truncated]"));
    }

    #[test]
    fn split_actions_extracts_array_and_prose() {
        let raw = "Here's my take.\n\n```json\n{\"actions\":[{\"type\":\"add_questions\",\"questions\":[{\"text\":\"q1\"}]}]}\n```";
        let (md, actions) = split_actions(raw);
        assert_eq!(md, "Here's my take.");
        let actions = actions.expect("actions");
        assert!(actions.contains("add_questions"));
    }

    #[test]
    fn split_actions_keeps_example_fence_and_trailing_prose() {
        // An example payload fence comes first and parses; the actions fence
        // is the second one, and prose follows both. The example and the
        // prose survive, and the actions are still found.
        let raw = "The webhook body looks like\n\n```json\n{\"event\":\"paid\"}\n```\n\nEdge cases: refunds, retries.\n\n```json\n{\"actions\":[{\"type\":\"add_questions\",\"questions\":[{\"text\":\"q1\"}]}]}\n```\n\nTell me which fits.";
        let (md, actions) = split_actions(raw);
        let actions = actions.expect("actions found past the example fence");
        assert!(actions.contains("add_questions"));
        assert!(md.contains("{\"event\":\"paid\"}"), "example kept: {md}");
        assert!(md.contains("Edge cases: refunds, retries."), "{md}");
        assert!(md.contains("Tell me which fits."), "{md}");
        assert!(!md.contains("add_questions"), "actions block removed: {md}");
    }

    #[test]
    fn split_actions_bare_object_keeps_placeholders_and_prose() {
        // No fence: a `{orderId}` placeholder before the bare actions object
        // used to be the cut point, dropping everything after it.
        let raw = "Use the `{orderId}` path parameter. {\"actions\":[{\"type\":\"add_questions\",\"questions\":[]}]} And log it.";
        let (md, actions) = split_actions(raw);
        assert!(actions.is_some());
        assert_eq!(md, "Use the `{orderId}` path parameter.\n\nAnd log it.");
    }

    #[test]
    fn split_actions_no_block_keeps_prose() {
        let raw = "Just some thoughts, no proposal yet.";
        let (md, actions) = split_actions(raw);
        assert_eq!(md, raw);
        assert!(actions.is_none());
    }

    #[tokio::test]
    async fn inline_mockup_read_confines_to_attach_root_and_caps_bytes() {
        let td = tempfile::tempdir().unwrap();
        let data_dir = td.path();
        let attach_dir = data_dir.join(crate::media::ATTACH_ROOT).join("s1");
        tokio::fs::create_dir_all(&attach_dir).await.unwrap();

        // Sibling daemon file inside data_dir but outside ATTACH_ROOT is rejected.
        let secret = data_dir.join("secrets.enc");
        tokio::fs::write(&secret, b"top-secret").await.unwrap();
        assert!(confine_attachment_path(data_dir, "secrets.enc").is_none());
        assert!(confine_attachment_path(data_dir, "../etc/passwd").is_none());

        // Large text mockup inside ATTACH_ROOT is read with a strict byte cap.
        let big = attach_dir.join("big.md");
        tokio::fs::write(&big, "x".repeat(200_000)).await.unwrap();
        let confined = confine_attachment_path(
            data_dir,
            &format!("{}/s1/big.md", crate::media::ATTACH_ROOT),
        )
        .expect("inside attach root");
        let inlined = read_inline_mockup_capped(&confined, 120)
            .await
            .expect("readable");
        assert!(inlined.contains("[truncated]"));
        assert!(inlined.len() < 256);

        // Symlinks inside ATTACH_ROOT are refused.
        #[cfg(unix)]
        {
            let link = attach_dir.join("link.md");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(read_inline_mockup_capped(&link, 120).await.is_none());
        }
    }

    #[test]
    fn attachment_version_tag_and_approval_filter_work() {
        let now = chrono::Utc::now();
        let make =
            |id: &str, sha: Option<&str>, meta: Option<&str>| otto_state::ProductAttachment {
                id: id.into(),
                story_id: "s1".into(),
                workspace_id: "ws1".into(),
                filename: "checkout-mockup.mmd".into(),
                mime: "text/vnd.mermaid".into(),
                size_bytes: 128,
                sha256: sha.map(str::to_string),
                storage_path: "product/attachments/s1/checkout-mockup.mmd".into(),
                kind: "mockup".into(),
                source: "upload".into(),
                meta_json: meta.map(str::to_string),
                created_by: "u1".into(),
                created_at: now,
                updated_at: now,
            };

        let a1 = make(
            "att-1",
            Some("abcdef0123456789abcdef"),
            Some(r#"{"version":"v3","approved":true}"#),
        );
        assert_eq!(attachment_version_tag(&a1), "v3 (sha256:abcdef012345)");
        assert!(is_attachment_approved(&a1, None));
        assert!(is_attachment_approved(&a1, Some(&["att-1".to_string()])));
        assert!(!is_attachment_approved(&a1, Some(&["att-2".to_string()])));

        let unapproved = make("att-2", None, Some(r#"{"approved":false}"#));
        assert!(!is_attachment_approved(&unapproved, None));
        assert!(attachment_version_tag(&unapproved).starts_with("rev:"));

        // OT-32.26: an explicit empty allowlist rejects unmarked attachments
        // (such as when listAttachments is delayed or failed in the UI).
        let unmarked = make("att-3", None, None);
        assert!(!is_attachment_approved(&unmarked, Some(&[])));
    }
}
