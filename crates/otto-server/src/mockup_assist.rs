//! Agent-assisted product **mockups** — FILE-BACKED, in-place (mirrors
//! `canvas_assist`).
//!
//! A mockup is a `ProductAttachment` of `kind:"mockup"`. A specialized agent
//! generates / refines it by EDITING a backing file the daemon owns, kept in a
//! per-mockup directory so a resumed session always finds the same file. One
//! "Create with AI" / "Refine" turn:
//!   1. resolves (or creates) the mockup attachment + materializes its current
//!      source into the working file,
//!   2. runs ONE resumed agent turn whose prompt says "edit the file in place"
//!      (follow-ups REFINE the same mockup instead of regenerating it),
//!   3. reads the file back, writes it to the attachment's storage + records the
//!      new size + resumable session id, and
//!   4. broadcasts `Event::MockupUpdated` so the open Assistant panel re-renders.
//!
//! While the turn runs the file is polled and each change broadcast LIVE, so
//! the mockup "builds itself" as the agent writes. The claim, the turn, the
//! poll and the turn's resume-ownership check are the shared assist job
//! (`otto_agent_run::assist::run_assist_job`, architecture-4-02); this module
//! is its mockup adapter ([`MockupTurn`]). The agent shell is surfaced at turn
//! START via `Event::MockupSessionStarted` so the panel attaches the live
//! Terminal then.
//!
//! Four formats — the one `DesignFormat` enum (`design_format.rs`): a
//! self-contained **HTML** screen (default), a **Mermaid** diagram, an
//! **Excalidraw** board or a **scene3d** 3D document (`design_scene3d.rs`). An
//! unknown `format` is a 400, never a silent fallback. The reply is a FALLBACK
//! source: if the agent printed a ```html / ```mermaid / ```json block instead
//! of editing the file (or in the offline E2E stub, where no agent runs), we take
//! the source from the reply. A `scene3d` result must validate before commit.
//!
//! Route (registered in modules.rs):
//!   POST /api/v1/product/stories/{sid}/mockups/assist  (ws editor) → ProductAttachment

use otto_agent_run::assist::{
    run_assist_job, AssistClaim, AssistOutcome, AssistSlots, AssistState, AssistTarget, Stage,
};
use otto_agent_run::fence::extract_fenced;
use otto_agent_run::session_turn::AgentTurn;

use axum::extract::{Path, State};
use axum::Json;
use otto_core::domain::{User, Workspace, WorkspaceRole};
use otto_core::event::Event;
use otto_core::{Error, Id};
use otto_state::{NewAttachment, ProductAttachment, ProductStory};
use serde::Deserialize;
use serde_json::Value;

use crate::auth::CurrentUser;
use crate::design_format::DesignFormat;
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;

/// Attachment storage root (mirrors `otto_product::media::ATTACH_ROOT`).
const ATTACH_ROOT: &str = "product/attachments";
/// Per-artifact agent scratch dirs: `data_dir/product/mockup_assist/<aid>/`.
/// The story delete route removes them (via `ProductCtx::mockup_scratch_root`).
pub(crate) const SCRATCH_ROOT: &str = "product/mockup_assist";

#[derive(Debug, Deserialize)]
pub struct MockupAssistReq {
    /// What to draw / change.
    pub prompt: String,
    /// `html` (default) | `mermaid` | `excalidraw` | `scene3d` — anything else
    /// is a 400. Only honored when creating a NEW artifact; a refine keeps the
    /// existing artifact's stored format.
    #[serde(default)]
    pub format: Option<String>,
    /// Refine an EXISTING agent mockup (resume its session); omit to create one.
    #[serde(default)]
    pub mockup_id: Option<Id>,
    /// Agent provider to run the mockup on (built-in or custom, e.g. grok). Only
    /// used when the mockup's session is FIRST created; a refine resumes the
    /// existing session regardless. Empty/absent = default agent.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional model alias for the first turn (empty = provider default).
    #[serde(default)]
    pub model: Option<String>,
}

/// `POST /product/stories/{sid}/mockups/assist` — generate or refine a mockup with
/// the in-place agent, commit it as a `kind:"mockup"` attachment, and broadcast it.
pub async fn assist_mockup(
    Path(sid): Path<Id>,
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<MockupAssistReq>,
) -> ApiResult<Json<ProductAttachment>> {
    let story = ctx.product_repo.get_story(&sid).await.map_err(ApiError)?;
    crate::auth::require_ws_role(&ctx, &user, &story.workspace_id, WorkspaceRole::Editor).await?;
    let ws = ctx
        .workspaces
        .get(&story.workspace_id)
        .await
        .map_err(ApiError)?;

    // Own an existing target before reading its resumable session and source.
    let ownership = req.mockup_id.as_deref().map(claim_mockup).transpose()?;

    // Resolve the agent provider (honored only when a NEW mockup session is
    // created; a refine resumes the existing one). Precedence mirrors Discovery
    // Chat: request → workspace default → global default → claude.
    let provider = ctx
        .resolve_provider(Some(&ws), req.provider.as_deref())
        .await
        .map_err(ApiError)?;

    // Resolve the target attachment (+ whether THIS call minted it, for cleanup on
    // failure), its format, current source, and the resumable assist session id.
    let (att, created_now, format, current, session_id) =
        resolve_target(&ctx, &story, &user.id, &req).await?;
    let attachment_id = att.id.clone();
    // A new mockup is claimed once minted (its id cannot be busy before).
    let claim = match ownership {
        Some(claim) => claim,
        None => claim_mockup(&attachment_id)?,
    };

    // Working dir (isolated from sibling attachments) — the agent's cwd + file.
    // Attachment ids are daemon-minted, but a refine's id arrived in the request
    // body — confine the join under the mockup_assist root so a hostile id can't
    // steer the fs ops (rust/path-injection).
    let dir = otto_core::paths::confine_join(&ctx.data_dir.join(SCRATCH_ROOT), &attachment_id)
        .ok_or_else(|| ApiError(Error::Invalid(format!("unsafe mockup id {attachment_id}"))))?;
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        if created_now {
            cleanup(&ctx, &att).await;
        }
        return Err(ApiError(Error::Internal(format!(
            "mockup scratch dir: {e}"
        ))));
    }
    let target = MockupTurn {
        ctx: &ctx,
        story: &story,
        ws: &ws,
        user: &user,
        att: &att,
        format,
        current,
        session_id,
        provider,
        request: &req.prompt,
        model: req.model.as_deref(),
        work_file: dir.join(format.file_name()),
        dir_str: dir.to_string_lossy().to_string(),
        title: format!("Mockup: {}", story.title),
    };
    match run_assist_job(&ctx.manager, &target, &claim).await {
        AssistOutcome::Applied { applied, .. } => Ok(Json(applied)),
        // Nothing stops a mockup turn today; treat it like a failed turn.
        AssistOutcome::Stopped { .. } => {
            discard(&ctx, &att, created_now, Some(dir.as_path())).await;
            Err(ApiError(Error::Conflict(
                "the mockup turn was stopped".into(),
            )))
        }
        AssistOutcome::Failed { stage, error, .. } => {
            // (S2) A failed preparation or turn must not leak the just-minted
            // "Generating…" attachment (nor, after a turn, its scratch dir).
            match stage {
                Stage::Load => discard(&ctx, &att, created_now, None).await,
                Stage::Turn | Stage::Deadline => {
                    discard(&ctx, &att, created_now, Some(dir.as_path())).await
                }
                Stage::Parse | Stage::Apply => {}
            }
            Err(ApiError(error))
        }
    }
}

/// Drop what a failed "Create with AI" minted (and the scratch dir).
async fn discard(
    ctx: &ServerCtx,
    att: &ProductAttachment,
    created_now: bool,
    dir: Option<&std::path::Path>,
) {
    if created_now {
        cleanup(ctx, att).await;
    }
    if let Some(dir) = dir {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
}

/// One mockup turn as the shared assist job sees it.
struct MockupTurn<'a> {
    ctx: &'a ServerCtx,
    story: &'a ProductStory,
    ws: &'a Workspace,
    user: &'a User,
    att: &'a ProductAttachment,
    format: DesignFormat,
    current: String,
    /// The mockup's resumable assist session.
    session_id: Option<Id>,
    provider: String,
    request: &'a str,
    model: Option<&'a str>,
    work_file: std::path::PathBuf,
    dir_str: String,
    title: String,
}

impl AssistTarget for MockupTurn<'_> {
    type Proposal = Vec<u8>;
    type Applied = ProductAttachment;

    fn busy_key(&self) -> &str {
        &self.att.id
    }

    async fn load(&self) -> otto_core::Result<()> {
        write_source(&self.work_file, self.current.as_bytes()).await?;
        if self.format == DesignFormat::Scene3d {
            let dir = std::path::PathBuf::from(&self.dir_str);
            tokio::task::spawn_blocking(move || {
                otto_skills::stage_forma_skill(&dir)?;
                otto_skills::stage_blender_skills(&dir)?;
                Ok::<(), std::io::Error>(())
            })
            .await
            .map_err(|e| Error::Internal(format!("stage 3d skills task failed: {e}")))?
            .map_err(|e| Error::Internal(format!("stage 3d skills: {e}")))?;
        }
        otto_sessions::trust::ensure_trusted(&self.provider, &self.dir_str);
        Ok(())
    }

    fn prompt(&self) -> String {
        build_mockup_prompt(
            self.request,
            self.format,
            self.format.file_name(),
            &self.current,
            &self.story.title,
        )
    }

    fn turn<'a>(&'a self, prompt: &'a str) -> AgentTurn<'a> {
        let mut meta = serde_json::json!({
            "source": "mockup_assist", "story_id": self.story.id, "attachment_id": self.att.id,
        });
        if let Some(m) = self.model.map(str::trim).filter(|m| !m.is_empty()) {
            meta["model"] = serde_json::json!(m);
        }
        AgentTurn {
            ws: self.ws,
            user: self.user,
            existing: self.session_id.as_ref(),
            title: &self.title,
            cwd: &self.dir_str,
            provider: &self.provider,
            meta,
            prompt,
            stuck_after: crate::agent_session::STUCK_IDLE,
            done_file: None,
            quiet_done: None,
        }
    }

    fn live_path(&self) -> Option<std::path::PathBuf> {
        Some(self.work_file.clone())
    }

    /// A runaway agent file over the raw attachment cap is skipped, never
    /// loaded into memory or broadcast.
    fn live_cap(&self) -> usize {
        otto_product::media::MAX_RAW_BYTES
    }

    fn live_base(&self) -> Vec<u8> {
        self.current.as_bytes().to_vec()
    }

    fn on_live(&self, bytes: &[u8]) {
        if std::str::from_utf8(bytes).is_err() {
            return;
        }
        // A half-written / invalid 3D document is never pushed to viewers —
        // the next poll picks up the agent's completed edit.
        if self.format == DesignFormat::Scene3d
            && crate::design_scene3d::validate_bytes(bytes).is_err()
        {
            return;
        }
        let _ = self.ctx.events.send(Event::MockupUpdated {
            workspace_id: self.story.workspace_id.clone(),
            story_id: self.story.id.clone(),
            attachment_id: self.att.id.clone(),
            format: self.format.to_string(),
            // `None` above the WS payload cap → clients re-fetch.
            content: otto_product::media::event_content(self.format.mime(), bytes),
        });
    }

    /// Surface the session the MOMENT it exists (turn start) so the Assistant
    /// panel attaches the live shell immediately, not after the turn.
    fn report(&self, state: AssistState<'_>) {
        if let AssistState::Running { session } = state {
            let _ = self.ctx.events.send(Event::MockupSessionStarted {
                workspace_id: self.story.workspace_id.clone(),
                story_id: self.story.id.clone(),
                attachment_id: self.att.id.clone(),
                session_id: session.clone(),
            });
        }
    }

    /// Committed source = the agent's file edit, or the reply's fenced block.
    /// A 3D document that fails validation is NOT committed (the prior source
    /// stays) — the viewer must never receive an unvalidated scene.
    async fn parse(&self, reply: &str) -> otto_core::Result<Vec<u8>> {
        let mut new_source =
            resolve_source(&self.work_file, &self.current, self.format, reply).await;
        if self.format == DesignFormat::Scene3d {
            if let Err(e) = crate::design_scene3d::validate_bytes(new_source.as_bytes()) {
                tracing::warn!(
                    "mockup assist: agent produced an invalid scene3d, keeping prior: {e}"
                );
                new_source = self.current.clone();
            }
        }
        Ok(new_source.into_bytes())
    }

    /// Write the committed bytes to the attachment's storage + record size +
    /// the resumable session id and format in meta_json, then broadcast.
    async fn apply(&self, bytes: Vec<u8>, sid: &Id) -> otto_core::Result<ProductAttachment> {
        let meta_json = serde_json::json!({
            "assist_session_id": sid, "format": self.format, "group": self.format.default_group(),
        })
        .to_string();
        let updated = otto_product::media::publish_content(
            &self.ctx.attachment_repo,
            &self.ctx.data_dir,
            self.att,
            &bytes,
            true,
            Some(meta_json),
        )
        .await?;
        let _ = self.ctx.events.send(Event::MockupUpdated {
            workspace_id: self.story.workspace_id.clone(),
            story_id: self.story.id.clone(),
            attachment_id: self.att.id.clone(),
            format: self.format.to_string(),
            content: otto_product::media::event_content(self.format.mime(), &bytes),
        });
        Ok(updated)
    }
}

// Preparation and publication share checked writes; the owner spans the turn.
fn claim_mockup(id: &str) -> ApiResult<AssistClaim> {
    static TURNS: std::sync::OnceLock<AssistSlots> = std::sync::OnceLock::new();
    TURNS
        .get_or_init(Default::default)
        .claim(id)
        .ok_or_else(|| ApiError(Error::Conflict("a mockup turn is already running".into())))
}

async fn write_source(path: &std::path::Path, bytes: &[u8]) -> otto_core::Result<()> {
    otto_core::fs_atomic::write_atomic_async(path, bytes)
        .await
        .map_err(|e| Error::Internal(format!("write mockup source: {e}")))
}

/// Resolve the artifact we're going to edit. Either an existing `mockup_id`
/// (resume its session) or a freshly-minted `source:"agent"` attachment seeded
/// with a stub so the row/serve are valid before the turn commits. New rows get
/// `kind` from `DesignFormat::attachment_kind` (`mockup` for html/mermaid,
/// `design` for the arena-native formats).
async fn resolve_target(
    ctx: &ServerCtx,
    story: &otto_state::ProductStory,
    user_id: &Id,
    req: &MockupAssistReq,
) -> ApiResult<(ProductAttachment, bool, DesignFormat, String, Option<Id>)> {
    if let Some(mid) = req.mockup_id.as_ref() {
        let att = ctx
            .attachment_repo
            .get(mid)
            .await
            .map_err(ApiError)?
            .filter(|a| a.story_id == story.id && (a.kind == "mockup" || a.kind == "design"))
            .ok_or_else(|| ApiError(Error::NotFound(format!("mockup {mid}"))))?;
        // Only text-backed artifacts are agent-editable — refusing a binary
        // (image / glb) avoids reading non-UTF-8 bytes as text and committing HTML
        // over a `.png` storage path (the row's mime/filename would lie). The
        // stored mime is authoritative for the format; `meta.format` is only a
        // hint that must agree with it.
        let format = DesignFormat::from_mime(&att.mime).ok_or_else(|| {
            ApiError(Error::Invalid(format!(
                "mockup {mid} is not agent-editable ({})",
                att.mime
            )))
        })?;
        let meta: Value = att
            .meta_json
            .as_deref()
            .and_then(|m| serde_json::from_str(m).ok())
            .unwrap_or(Value::Null);
        let session_id = meta
            .get("assist_session_id")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .map(Id::from);
        // Current content from storage (so the agent refines, not restarts).
        let full = storage_full(ctx, &att).map_err(ApiError)?;
        let current = read_text_capped(&full)
            .await
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format.base_stub(&story.title));
        Ok((att, false, format, current, session_id))
    } else {
        let format =
            crate::design_format::parse_or_default(req.format.as_deref(), DesignFormat::Html)
                .map_err(ApiError)?;
        let current = format.base_stub(&story.title);
        // Mirror upload_attachment: the storage filename id is independent of the
        // row id (storage_path is authoritative for serving).
        let file_id = otto_core::new_id();
        let rel = format!("{ATTACH_ROOT}/{}/{}{}", story.id, file_id, format.ext());
        // story.id echoes a route param — confine the join (rust/path-injection).
        let full = otto_core::paths::confine_join(&ctx.data_dir, &rel)
            .ok_or_else(|| ApiError(Error::Invalid(format!("unsafe story id {}", story.id))))?;
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ApiError(Error::Internal(format!("attachment dir: {e}"))))?;
        }
        write_source(&full, current.as_bytes())
            .await
            .map_err(ApiError)?;
        let att = ctx
            .attachment_repo
            .create(NewAttachment {
                story_id: story.id.clone(),
                workspace_id: story.workspace_id.clone(),
                filename: format.title(),
                mime: format.mime().to_string(),
                size_bytes: current.len() as i64,
                sha256: None,
                storage_path: rel,
                kind: format.attachment_kind().into(),
                source: "agent".into(),
                meta_json: Some(
                    serde_json::json!({ "format": format, "group": format.default_group() })
                        .to_string(),
                ),
                created_by: user_id.clone(),
            })
            .await
            .map_err(ApiError)?;
        Ok((att, true, format, current, None))
    }
}

/// Best-effort removal of a just-minted attachment (row + its storage file) after
/// the turn failed — so a failed "Create with AI" leaves nothing behind.
async fn cleanup(ctx: &ServerCtx, att: &ProductAttachment) {
    if let Ok(full) = storage_full(ctx, att) {
        let _ = tokio::fs::remove_file(full).await;
    }
    let _ = ctx.attachment_repo.delete(&att.id).await;
}

/// Read a text file the agent may have written, refusing anything over the raw
/// attachment cap (`otto_product::media::MAX_RAW_BYTES`) or not UTF-8: `None` means
/// "unusable", and callers keep the prior source.
async fn read_text_capped(path: &std::path::Path) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let file = tokio::fs::File::open(path).await.ok()?;
    let opened = file.metadata().await.ok()?;
    if !opened.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != (opened.dev(), opened.ino()) {
            return None;
        }
    }
    let mut bytes = Vec::new();
    file.take(otto_product::media::MAX_RAW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > otto_product::media::MAX_RAW_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Confine an attachment's stored `storage_path` under the data dir before any
/// fs op. Rows are daemon-written, but the join must not trust them — a
/// traversing path fails closed instead of escaping (rust/path-injection).
fn storage_full(ctx: &ServerCtx, att: &ProductAttachment) -> Result<std::path::PathBuf, Error> {
    otto_core::paths::confine_join(&ctx.data_dir, &att.storage_path).ok_or_else(|| {
        Error::Invalid(format!(
            "attachment {} storage path escapes the data dir",
            att.id
        ))
    })
}

// ---------------------------------------------------------------------------
// Source resolution (file else reply fence)
// ---------------------------------------------------------------------------

/// Decide the committed source: prefer the agent's in-place file edit; fall back
/// to a ```html / ```mermaid / ```json fence in the reply (E2E stub / agent that
/// printed instead of editing), writing it into the file so the next resumed turn
/// sees it; else keep the prior source.
async fn resolve_source(
    work_file: &std::path::Path,
    current: &str,
    format: DesignFormat,
    raw: &str,
) -> String {
    let after = read_text_capped(work_file).await.unwrap_or_default();
    if !after.trim().is_empty() && after.trim() != current.trim() {
        return after;
    }
    if let Some(src) = extract_fenced(raw, format.fence_lang()) {
        if let Err(e) = write_source(work_file, src.as_bytes()).await {
            tracing::warn!(path = %work_file.display(), error = %e, "mockup_assist: persist fenced fallback failed");
        }
        return src;
    }
    current.to_string()
}

// ---------------------------------------------------------------------------
// Prompt (unit-tested, no DB / no agent)
// ---------------------------------------------------------------------------

/// Build the file-edit prompt. The `OTTO_TASK: mockup_assist` sentinel routes the
/// deterministic E2E stub; the rest instructs the real agent to edit the file.
/// The arena-native formats inline the bundled `otto-design-2d` / `otto-design-3d`
/// skills (via `resolve_skill_inline`'s bundled-skill arm) when they exist.
fn build_mockup_prompt(
    user_prompt: &str,
    format: DesignFormat,
    file: &str,
    current: &str,
    story: &str,
) -> String {
    match format {
        DesignFormat::Mermaid => format!(
            "OTTO_TASK: mockup_assist\n\
             You are producing a Mermaid diagram MOCKUP for the product story \"{story}\" by EDITING \
             the file `{file}` in your working directory. Read it, make the requested change IN \
             PLACE, and save it. Keep refining this SAME file across the conversation. The file must \
             always hold ONE COMPLETE, valid Mermaid diagram (no ``` fences inside the file).\n\n\
             Pick the BEST diagram type (flowchart, sequenceDiagram, classDiagram, erDiagram, \
             stateDiagram-v2). Use short emoji-prefixed labels, rhombus decisions with labelled \
             edges, subgraph lanes, and colour via classDef/class at the end.\n\n\
             The file currently contains:\n{current}\n\n\
             Reply with ONE short sentence describing what you changed.\n\n\
             Request: {user_prompt}\n"
        ),
        DesignFormat::Html => format!(
            "OTTO_TASK: mockup_assist\n\
             You are producing a high-fidelity UI MOCKUP (an HTML mockup) for the product story \
             \"{story}\" by EDITING the file `{file}` in your working directory. Read it, apply the \
             requested change IN PLACE, and save it. Keep refining this SAME file across the \
             conversation.\n\n\
             RULES — the file must always hold ONE COMPLETE, SELF-CONTAINED HTML document:\n\
             - A full `<!doctype html>` page with `<meta name=viewport>` for responsiveness.\n\
             - ALL CSS inline in a single `<style>` block. NO external network requests, NO `<link>` to \
             CDNs, NO external fonts/images/scripts (use system-ui fonts, CSS shapes, inline SVG, emoji).\n\
             - Realistic, representative sample content (real-looking labels/data, not lorem ipsum).\n\
             - Clean, modern visual design: clear hierarchy, spacing, a small cohesive colour palette, \
             rounded cards, subtle borders/shadows. It should read as a polished product screen.\n\
             - It renders inside a sandboxed iframe with scripts DISABLED — make it look right with \
             pure HTML + CSS (no JS needed to convey the design).\n\n\
             The file currently contains:\n{current}\n\n\
             Reply with ONE short sentence describing what you changed.\n\n\
             Request: {user_prompt}\n"
        ),
        DesignFormat::Excalidraw => {
            let skill = bundled_skill_section("otto-design-2d");
            format!(
                "OTTO_TASK: mockup_assist\n\
                 You are producing a DESIGN BOARD (an Excalidraw scene) for the product story \
                 \"{story}\" by EDITING the file `{file}` in your working directory. Read it, apply \
                 the requested change IN PLACE, and save it. Keep refining this SAME file across the \
                 conversation.\n\n\
                 RULES — the file must always hold ONE COMPLETE, valid Excalidraw JSON document \
                 (`{{\"type\":\"excalidraw\",\"version\":2,\"elements\":[…],\"appState\":{{…}},\"files\":{{}}}}`; \
                 no ``` fences inside the file):\n\
                 - Use `frame` elements as artboards (one per screen / state), named clearly.\n\
                 - Snap to an 8-pt grid; consistent stroke widths; a small cohesive palette.\n\
                 - Build screens from rectangles, text, ellipses, arrows and lines with real-looking \
                 labels (not lorem ipsum). Give every element a unique `id`, `versionNonce`, `seed`.\n\
                 - No images / `files` entries (nothing external).\n\n\
                 {skill}\
                 The file currently contains:\n{current}\n\n\
                 Reply with ONE short sentence describing what you changed.\n\n\
                 Request: {user_prompt}\n"
            )
        }
        DesignFormat::Scene3d => {
            let skill = bundled_skill_section("otto-design-3d");
            let skills_3d = otto_skills::three_d_skills_prompt_section(user_prompt);
            format!(
                "OTTO_TASK: mockup_assist\n\
                 You are producing a 3D SCENE (an `otto-scene3d` JSON document) for the product story \
                 \"{story}\" by EDITING the file `{file}` in your working directory. Read it, apply \
                 the requested change IN PLACE, and save it. Keep refining this SAME file across the \
                 conversation.\n\n\
                 RULES — the file must always hold ONE COMPLETE, valid `otto-scene3d` document \
                 (`type: \"otto-scene3d\", version: 1`; no ``` fences inside the file):\n\
                 - Units are metres, y-up, origin at the floor; `rotation` is in DEGREES.\n\
                 - `objects[].type` ∈ box | sphere | cylinder | cone | torus | plane | text | gltf | group; \
                 primitives have a unit bounding box before `scale`.\n\
                 - `material`: `color` (#rrggbb), `metalness`, `roughness`, `opacity` (0..1), \
                 `emissive` (#rrggbb), `wireframe`. `lights[].type` ∈ directional | ambient | point | \
                 spot | hemisphere. Every `id` is unique, short and path-safe (no spaces or slashes).\n\
                 - `gltf` objects reference an existing attachment by `attachment_id` ONLY (never a URL \
                 or path). At most 2000 objects; all numbers finite.\n\
                 - Use `groups` to organise props; keep a floor plane, a directional key light with \
                 shadow, and an ambient fill so the blockout reads well.\n\n\
                 {skill}\
                 {skills_3d}\
                 The file currently contains:\n{current}\n\n\
                 Reply with ONE short sentence describing what you changed.\n\n\
                 Request: {user_prompt}\n"
            )
        }
    }
}

/// The bundled skill body for the arena-native formats, wrapped as a prompt
/// section — empty when the skill isn't compiled in (the prompt's inline rules
/// carry the essentials either way).
fn bundled_skill_section(name: &str) -> String {
    match otto_skills::bundled_body(name) {
        Some(body) if !body.trim().is_empty() => {
            format!("SKILL `{name}` — follow it:\n{}\n\n", body.trim())
        }
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_prompt_has_sentinel_file_and_rules() {
        let p = build_mockup_prompt(
            "a settings page",
            DesignFormat::Html,
            "design.html",
            "<html></html>",
            "My Story",
        );
        assert!(p.contains("OTTO_TASK: mockup_assist"));
        assert!(p.contains("design.html"));
        assert!(p.contains("SELF-CONTAINED HTML"));
        assert!(p.contains("My Story"));
        assert!(p.contains("a settings page"));
    }

    #[test]
    fn mermaid_prompt_points_at_mmd_file() {
        let p = build_mockup_prompt(
            "a login flow",
            DesignFormat::Mermaid,
            "design.mmd",
            "flowchart TD\n",
            "S",
        );
        assert!(p.contains("OTTO_TASK: mockup_assist"));
        assert!(p.contains("design.mmd"));
        assert!(p.contains("sequenceDiagram"));
        assert!(!p.contains("SELF-CONTAINED HTML"));
    }

    #[test]
    fn excalidraw_and_scene3d_prompts_carry_their_schemas() {
        let p = build_mockup_prompt(
            "a checkout flow",
            DesignFormat::Excalidraw,
            "design.excalidraw",
            "{}",
            "S",
        );
        assert!(p.contains("OTTO_TASK: mockup_assist"));
        assert!(p.contains("design.excalidraw"));
        assert!(p.contains("\"type\":\"excalidraw\""));
        assert!(p.contains("frame"));
        let p = build_mockup_prompt("a kiosk", DesignFormat::Scene3d, "scene.json", "{}", "S");
        assert!(p.contains("scene.json"));
        assert!(p.contains("otto-scene3d"));
        assert!(p.contains("DEGREES"));
        assert!(p.contains("attachment_id"));
        assert!(p.contains("EMBEDDED FORMA 3D SKILL"));
        assert!(p.contains("npx -y forma-3d@latest"));
        assert!(p.contains("EMBEDDED BLENDER SKILLS (on-demand"));
        assert!(!p.contains("SKILL `blender-core`"));
        let pb = build_mockup_prompt(
            "sculpt a character in blender",
            DesignFormat::Scene3d,
            "scene.json",
            "{}",
            "S",
        );
        assert!(pb.contains("SKILL `blender-core`"));
    }

    #[test]
    fn unknown_format_is_rejected_not_defaulted() {
        // The old `normalize_format("weird") == "html"` fallback is gone: a bad
        // format on a NEW artifact is a 400 from `parse_or_default`.
        let err =
            crate::design_format::parse_or_default(Some("weird"), DesignFormat::Html).unwrap_err();
        assert!(matches!(err, Error::Invalid(_)));
        assert_eq!(
            crate::design_format::parse_or_default(None, DesignFormat::Html).unwrap(),
            DesignFormat::Html
        );
        assert_eq!(DesignFormat::Mermaid.file_name(), "design.mmd");
        assert_eq!(DesignFormat::Html.file_name(), "design.html");
        assert_eq!(DesignFormat::Mermaid.mime(), "text/vnd.mermaid");
        assert_eq!(DesignFormat::Html.mime(), "text/html");
        assert!(DesignFormat::Html
            .base_stub("T")
            .contains("<!doctype html>"));
        assert!(DesignFormat::Mermaid.base_stub("T").contains("flowchart"));
    }

    #[test]
    fn extract_fenced_html_and_mermaid() {
        let raw = "Built it.\n\n```html\n<!doctype html><body>hi</body>\n```";
        assert_eq!(
            extract_fenced(raw, "html").as_deref(),
            Some("<!doctype html><body>hi</body>")
        );
        let raw2 = "Done.\n\n```mermaid\nflowchart TD\n  A-->B\n```";
        assert_eq!(
            extract_fenced(raw2, "mermaid").as_deref(),
            Some("flowchart TD\n  A-->B")
        );
        assert!(extract_fenced("no fence", "html").is_none());
        let raw3 = "```json\n{\"type\":\"otto-scene3d\"}\n```";
        assert_eq!(
            extract_fenced(raw3, DesignFormat::Scene3d.fence_lang()).as_deref(),
            Some("{\"type\":\"otto-scene3d\"}")
        );
    }

    #[test]
    fn ownership_rejects_overlap_and_releases_after_failure() {
        let id = otto_core::new_id();
        let owner = claim_mockup(&id).unwrap();
        assert!(claim_mockup(&id).is_err());
        drop(owner);
        assert!(claim_mockup(&id).is_ok());
    }

    #[tokio::test]
    async fn failed_storage_write_cannot_report_success() {
        let dir = tempfile::tempdir().unwrap();
        // A regular file standing in as parent directory forces a real ENOTDIR
        // write failure even when atomic writes lazily create missing parents.
        let blocker = dir.path().join("not-a-dir");
        tokio::fs::write(&blocker, b"x").await.unwrap();
        assert!(write_source(&blocker.join("file"), b"new source")
            .await
            .is_err());
        let path = dir.path().join("source");
        write_source(&path, b"stored").await.unwrap();
        assert_eq!(tokio::fs::read(path).await.unwrap(), b"stored");
    }

    #[tokio::test]
    async fn capped_read_refuses_non_utf8_and_missing() {
        let dir = std::env::temp_dir().join(format!("otto-mockup-cap-{}", std::process::id()));
        let _ = tokio::fs::create_dir_all(&dir).await;
        let small = dir.join("small.html");
        tokio::fs::write(&small, "<p>ok</p>").await.unwrap();
        assert_eq!(read_text_capped(&small).await.as_deref(), Some("<p>ok</p>"));
        let bin = dir.join("bin.html");
        tokio::fs::write(&bin, [0xFF, 0xFE, 0x00]).await.unwrap();
        assert!(read_text_capped(&bin).await.is_none());
        assert!(read_text_capped(&dir.join("missing")).await.is_none());
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn resolve_prefers_edited_file_then_reply() {
        let dir = std::env::temp_dir().join(format!("otto-mockup-test-{}", std::process::id()));
        let _ = tokio::fs::create_dir_all(&dir).await;
        let path = dir.join("design.html");

        // Agent edited the file → use the file.
        tokio::fs::write(&path, "<html>edited</html>")
            .await
            .unwrap();
        let got = resolve_source(&path, "<html>stub</html>", DesignFormat::Html, "").await;
        assert!(got.contains("edited"));

        // File unchanged (== current) → fall back to the reply fence + write it back.
        tokio::fs::write(&path, "<html>stub</html>").await.unwrap();
        let raw = "Here.\n\n```html\n<html>from-reply</html>\n```";
        let got = resolve_source(&path, "<html>stub</html>", DesignFormat::Html, raw).await;
        assert!(got.contains("from-reply"));
        let on_disk = tokio::fs::read_to_string(&path).await.unwrap();
        assert!(
            on_disk.contains("from-reply"),
            "reply source written back to file"
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
