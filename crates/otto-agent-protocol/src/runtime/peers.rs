//! Linked-thread peer operations (`open_peer`, `message_peer`, `close_peer`,
//! `peer_reply`, `latest_reply`) and custom provider slug resolution for
//! [`AgentRuntime`].

use std::time::{Duration, Instant};

use otto_core::agent_runtime::{
    CreateRuntimeSessionReq, OpenPeerReq, PeerInfo, PeerReply, ProviderTurn, RuntimePromptReq,
    RuntimePromptResp, RuntimeProvider, RuntimeSession, RuntimeSessionStatus, SubagentTarget,
    TurnItemKind,
};
use otto_core::{Error, Id, Result};

use super::{children, delegation, inherit_embedded_origin, is_busy, AgentRuntime};

impl AgentRuntime {
    /// Resolve a custom provider slug (e.g. `"claudework"`) via the host's
    /// `ProviderRegistry` when enabled.
    pub fn resolve_custom_provider(&self, slug: &str) -> Option<RuntimeProvider> {
        self.inner.host.resolve_custom_provider(slug)
    }

    /// Resolve a built-in or custom provider slug while enforcing
    /// `RuntimeHost::is_provider_enabled` (so disabled built-ins like `"grok"`
    /// return `None`).
    pub fn resolve_runtime_provider(&self, slug: &str) -> Option<RuntimeProvider> {
        let trimmed = slug.trim();
        if trimmed.is_empty() || !self.inner.host.is_provider_enabled(trimmed) {
            return None;
        }
        self.resolve_custom_provider(trimmed)
            .or_else(|| RuntimeProvider::parse(trimmed))
    }

    /// Resolve an optional `provider_slug` override against built-in and custom
    /// providers, returning `(effective_provider, custom_slug_for_meta)`.
    pub(super) fn resolve_target_provider(
        &self,
        fallback: RuntimeProvider,
        provider_slug: Option<&str>,
    ) -> Result<(RuntimeProvider, Option<String>)> {
        let Some(slug) = provider_slug.map(str::trim).filter(|s| !s.is_empty()) else {
            if !self.inner.host.is_provider_enabled(fallback.as_str()) {
                return Err(Error::Invalid(format!(
                    "unknown or disabled provider '{}'",
                    fallback.as_str()
                )));
            }
            return Ok((fallback, None));
        };
        if !self.inner.host.is_provider_enabled(slug) {
            return Err(Error::Invalid(format!(
                "unknown or disabled provider '{slug}'"
            )));
        }
        if let Some(custom) = self.resolve_custom_provider(slug) {
            let meta_slug = RuntimeProvider::parse(slug)
                .is_none()
                .then(|| slug.to_string());
            return Ok((custom, meta_slug));
        }
        if let Some(builtin) = RuntimeProvider::parse(slug) {
            return Ok((builtin, None));
        }
        Err(Error::Invalid(format!(
            "unknown or disabled provider '{slug}'"
        )))
    }

    /// The linked group `caller` belongs to: its root and every thread opened
    /// under it, same owner, not closed — `caller` first-class among them.
    pub(super) async fn group(&self, caller: &RuntimeSession) -> Result<Vec<RuntimeSession>> {
        let root = caller
            .parent_id
            .clone()
            .unwrap_or_else(|| caller.id.clone());
        Ok(self
            .linked(&root)
            .await?
            .into_iter()
            .filter(|s| s.status != RuntimeSessionStatus::Closed)
            .collect())
    }

    /// 409 when `c`'s linked group has no room for another thread. One
    /// confused agent must not fan out without bound: `group` lists the OPEN
    /// threads of this linked group, the root included.
    pub(super) async fn ensure_group_room(&self, c: &RuntimeSession) -> Result<()> {
        let open = self.group(c).await?.len();
        let engine = otto_core::agent_runtime::is_engine_thread(c.meta.as_ref());
        if engine && self.inner.host.memory_critical().await {
            return Err(Error::Conflict(
                "the machine is short of memory — do this part yourself".into(),
            ));
        }
        let cap = self.inner.host.max_linked_open().await;
        if open > cap {
            if engine {
                return Err(Error::Conflict(format!(
                    "a workflow step may have {cap} open sub-threads at once — close one \
                     (otto_thread_close) or raise the limit in Settings → Threads"
                )));
            }
            return Err(Error::Conflict(format!(
                "this thread group already has {cap} open linked threads — close \
                 one (otto_thread_close) or raise the limit in Settings → Threads"
            )));
        }
        Ok(())
    }

    pub(super) fn peer_info(s: &RuntimeSession, caller: &Id) -> PeerInfo {
        PeerInfo {
            id: s.id.clone(),
            provider: s.provider,
            title: s.title.clone(),
            status: s.status,
            is_self: &s.id == caller,
        }
    }

    /// `peer` when it is in `caller`'s group (and not `caller` itself).
    pub(super) async fn group_member(
        &self,
        caller: &RuntimeSession,
        peer: &Id,
    ) -> Result<RuntimeSession> {
        if peer == &caller.id {
            return Err(Error::Invalid("that is this thread itself".into()));
        }
        self.group(caller)
            .await?
            .into_iter()
            .find(|s| &s.id == peer)
            .ok_or_else(|| {
                Error::NotFound(format!(
                    "no linked thread '{peer}' (list them with otto_thread_list)"
                ))
            })
    }

    /// The header a peer's message arrives under, so the receiving agent
    /// knows who wrote it and how to answer.
    pub(super) fn peer_header(from: &RuntimeSession, verb: &str) -> String {
        format!(
            "[{verb} thread \"{}\" ({}, id {}). Answer it with the otto_thread_message tool \
             (session_id {}); see every linked thread with otto_thread_list.]",
            from.title,
            from.provider_slug(),
            from.id,
            from.id
        )
    }

    /// Open a linked thread from `caller`: same owner, workspace, cwd and
    /// access mode (never wider than the opener's), grouped under the
    /// caller's root; the opening prompt (if any) is sent framed.
    pub async fn open_peer(&self, caller: &Id, mut req: OpenPeerReq) -> Result<RuntimeSession> {
        use otto_core::agent_runtime::{ChildOpener, CHILD_META_KEY};

        let only_slug_meta = req.meta.as_ref().is_none_or(|m| {
            m.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| k == otto_core::agent_runtime::PROVIDER_SLUG_META_KEY)
            })
        });
        let flow_worker = req
            .meta
            .as_ref()
            .and_then(|m| m.get("source"))
            .and_then(|s| s.as_str())
            == Some("thread_flow");
        if only_slug_meta || flow_worker {
            let by = if flow_worker {
                ChildOpener::Person
            } else {
                ChildOpener::Agent
            };
            let child_obj = children::child_meta(caller, by);
            let target = req.meta.get_or_insert_with(|| serde_json::json!({}));
            if let Some(dst) = target.as_object_mut() {
                dst.entry(CHILD_META_KEY)
                    .or_insert_with(|| child_obj[CHILD_META_KEY].clone());
            }
        }
        self.open_linked(caller, req, true).await
    }

    /// HTTP entry point for `POST /runtime-sessions/{id}/peers`: when called
    /// with an agent session credential (`!by_person`), confines `req.cwd` via
    /// [`crate::RuntimeHost::check_agent_cwd`] and restricts `req.meta` to
    /// `provider_slug` so an agent cannot escape its sandbox/workspace CWD or
    /// smuggle privileged session metadata (`personal_agent`,
    /// `network_profile_id`, `account_id`, etc.).
    pub async fn open_peer_by(
        &self,
        caller: &Id,
        mut req: OpenPeerReq,
        by_person: bool,
    ) -> Result<RuntimeSession> {
        if !by_person {
            let c = self.get(caller).await?;
            let ws = self.inner.host.workspace(&c.workspace_id).await?;
            self.inner
                .host
                .check_agent_cwd(&ws, &c.id, &c.cwd, req.cwd.as_deref())
                .await?;
            req.meta = sanitize_agent_peer_meta(req.meta);
        }
        self.open_peer(caller, req).await
    }

    /// [`Self::open_peer`]. `framed = false` (daemon-only) sends the opening
    /// prompt as it is, without the "Opened by …" header: a prompt the daemon
    /// built itself (a council synthesis) that no thread's agent wrote.
    pub(super) async fn open_linked(
        &self,
        caller: &Id,
        req: OpenPeerReq,
        framed: bool,
    ) -> Result<RuntimeSession> {
        let c = self.get(caller).await?;
        if c.status == RuntimeSessionStatus::Closed {
            return Err(Error::Conflict("the session is closed".into()));
        }
        let requested_slug = req.provider_slug().to_string();
        let (provider, custom_slug) =
            self.resolve_target_provider(req.provider, Some(&requested_slug))?;
        self.ensure_group_room(&c).await?;
        // An agent's opening prompt is an agent-to-agent message (`loop_guard`).
        let admitted = framed && req.prompt.as_deref().is_some_and(|p| !p.trim().is_empty());
        if admitted {
            self.admit_agent_prompt(&c).await?;
        }
        let root = c.parent_id.clone().unwrap_or_else(|| c.id.clone());
        let mut meta = req.meta;
        if let Some(slug) = custom_slug {
            let m = meta.get_or_insert_with(|| serde_json::json!({}));
            if let Some(o) = m.as_object_mut() {
                o.insert(
                    otto_core::agent_runtime::PROVIDER_SLUG_META_KEY.into(),
                    serde_json::Value::String(slug),
                );
            }
        } else if let Some(o) = meta.as_mut().and_then(|m| m.as_object_mut()) {
            o.remove(otto_core::agent_runtime::PROVIDER_SLUG_META_KEY);
        }
        if c.meta_flag("read_only") {
            let m = meta.get_or_insert_with(|| serde_json::json!({}));
            if let Some(o) = m.as_object_mut() {
                o.insert("read_only".into(), serde_json::Value::Bool(true));
            }
        }
        inherit_embedded_origin(&c, &mut meta);
        children::inherit_tools(&c, provider, &mut meta);
        // An empty peer has no opening prompt to validate its saved effort.
        // Resolve the inherited login first, before creating any thread.
        if provider == RuntimeProvider::Codex
            && req.prompt.as_deref().is_none_or(|p| p.trim().is_empty())
        {
            if let Some(e) = req
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|e| !e.is_empty())
            {
                self.check_codex_selection(
                    &c.created_by,
                    meta.as_ref(),
                    req.model.as_deref(),
                    e,
                    false,
                )
                .await?;
            }
        }
        let created = match self
            .create_linked(
                &c.created_by,
                &c.workspace_id,
                CreateRuntimeSessionReq {
                    title_auto: false,
                    provider: Some(provider),
                    cwd: Some(req.cwd.unwrap_or_else(|| c.cwd.clone())),
                    title: req.title,
                    model: req.model,
                    access_mode: Some(c.access_mode),
                    meta,
                },
                Some(root),
            )
            .await
        {
            Ok(s) => s,
            Err(e) => {
                if admitted {
                    self.refund_agent_prompt(&c);
                }
                return Err(e);
            }
        };
        let effort = req.effort.filter(|e| !e.trim().is_empty());
        if let Some(p) = req.prompt.filter(|p| !p.trim().is_empty()) {
            let text = if framed {
                format!("{}\n\n{p}", delegation::task_header(&c))
            } else {
                p
            };
            let mut prompt = RuntimePromptReq::of(&text);
            // Stored on the thread once its agent takes the prompt.
            prompt.effort = effort;
            if let Err(e) = self.prompt_with(&created.id, &prompt).await {
                if admitted {
                    self.refund_agent_prompt(&c);
                }
                let _ = self.delete(&created.id).await;
                return Err(e);
            }
        } else if let Some(e) = effort.as_deref() {
            // No opening prompt: the thread keeps the pick for its first turn.
            if let Err(err) = self.set_effort(&created.id, Some(e)).await {
                let _ = self.delete(&created.id).await;
                return Err(err);
            }
        }
        self.get(&created.id).await
    }

    /// The providers, models and efforts `caller`'s agent may delegate to.
    pub async fn subagent_targets(&self, caller: &Id) -> Result<Vec<SubagentTarget>> {
        self.get(caller).await?;
        Ok(self.inner.host.subagent_targets().await)
    }

    /// Every thread in `caller`'s linked group.
    pub async fn peers(&self, caller: &Id) -> Result<Vec<PeerInfo>> {
        let c = self.get(caller).await?;
        Ok(self
            .group(&c)
            .await?
            .iter()
            .map(|s| Self::peer_info(s, caller))
            .collect())
    }

    /// Send `text` to linked thread `peer` as its next turn, from `caller`'s
    /// agent. A peer still working its turn refuses (409) — read it with
    /// [`Self::peer_reply`] and send again.
    pub async fn message_peer(
        &self,
        caller: &Id,
        peer: &Id,
        text: &str,
    ) -> Result<RuntimePromptResp> {
        self.message_peer_by(caller, peer, text, false).await
    }

    /// [`Self::message_peer`]; `by_person` = the thread's owner sent it (it
    /// resumes a paused group instead of counting toward `loop_guard`).
    pub async fn message_peer_by(
        &self,
        caller: &Id,
        peer: &Id,
        text: &str,
        by_person: bool,
    ) -> Result<RuntimePromptResp> {
        if text.trim().is_empty() {
            return Err(Error::Invalid("message text is empty".into()));
        }
        let c = self.get(caller).await?;
        let p = self.group_member(&c, peer).await?;
        if by_person {
            self.person_prompted(caller).await;
        } else {
            self.admit_agent_prompt(&c).await?;
        }
        // Its own subagent's reply comes back on its own: no need to answer.
        let header = if p.child_of().is_some_and(|of| of.id == c.id) {
            format!(
                "[Message from thread \"{}\" ({}, id {}). Your reply goes back to it on its own \
                 when your turn ends.]",
                c.title,
                c.provider_slug(),
                c.id
            )
        } else {
            Self::peer_header(&c, "Message from")
        };
        let framed = format!("{header}\n\n{text}");
        let sent = self.prompt(&p.id, &framed).await;
        if sent.is_err() && !by_person {
            self.refund_agent_prompt(&c);
        }
        sent.map_err(|e| match e {
            Error::Conflict(m) if m.contains("turn is already running") => Error::Conflict(format!(
                "thread \"{}\" is busy with a turn — wait for it with otto_thread_read, then send again",
                p.title
            )),
            other => other,
        })
    }

    /// Close linked thread `peer` (stop its agent; it stays in History).
    /// `remove` also deletes it — only a subagent `caller`'s own agent
    /// opened, once it has answered: its answer has reached `caller` and a
    /// compact record of it stays on `caller` (`meta.removed_children`).
    pub async fn close_peer(&self, caller: &Id, peer: &Id, remove: bool) -> Result<RuntimeSession> {
        let c = self.get(caller).await?;
        if remove {
            return self.remove_child(&c, peer).await;
        }
        let p = self.group_member(&c, peer).await?;
        if p.parent_id.is_none() {
            return Err(Error::Forbidden(
                "that is the group's lead thread — only a person closes it".into(),
            ));
        }
        self.close(&p.id).await
    }

    /// [`Self::close_peer`] with `remove`. The child may already be closed.
    async fn remove_child(&self, c: &RuntimeSession, peer: &Id) -> Result<RuntimeSession> {
        let p = self.get(peer).await?;
        let mine = p.child_of().is_some_and(|of| {
            of.id == c.id && of.by == otto_core::agent_runtime::ChildOpener::Agent
        });
        if !mine || p.created_by != c.created_by {
            return Err(Error::Forbidden(
                "only the thread that opened it can remove it — close it instead".into(),
            ));
        }
        let live = self.live(&p.id).await?;
        if is_busy(&live.lock()) {
            return Err(Error::Conflict(
                "it is still working — wait for its answer or close it first".into(),
            ));
        }
        if self
            .group(c)
            .await?
            .iter()
            .any(|s| s.child_of().is_some_and(|of| of.id == p.id))
        {
            return Err(Error::Conflict("close its subagents first".into()));
        }
        // Its answer reaches the parent before the child goes (the wake it
        // announced as its turn ended leaves the parent's pending set).
        let parent = self.live(&c.id).await?;
        loop {
            let changed = parent.deadline_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !parent.pending_wakes().contains(&p.id) {
                break;
            }
            changed.await;
        }
        let record = {
            let st = live.lock();
            removed_record(&st.session, &st.proj.snapshot().turns)
        };
        // Two removals at once (parallel tool calls) each append to what the
        // other wrote: read and write the list under the parent's prompt lock.
        let meta_lock = parent.prompt_lock.lock().await;
        let mut kept: Vec<serde_json::Value> = parent
            .lock()
            .session
            .meta
            .as_ref()
            .and_then(|m| m.get(REMOVED_CHILDREN_META_KEY))
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        kept.push(record);
        let over = kept.len().saturating_sub(REMOVED_CHILDREN_KEPT);
        kept.drain(..over);
        let mut patch = serde_json::Map::new();
        patch.insert(REMOVED_CHILDREN_META_KEY.into(), kept.into());
        self.update_thread_meta(&c.id, patch).await?;
        drop(meta_lock);
        let closed = self.close(&p.id).await?;
        self.delete(&p.id).await?;
        if let Err(e) = self.notice(&c.id, &children::removed_notice(c, &p)).await {
            tracing::debug!(session = %c.id, "removed-child notice skipped: {e}");
        }
        Ok(closed)
    }

    /// Linked thread `peer`'s latest reply: waits up to `wait` for its
    /// running turn to settle, then returns that turn's assistant text.
    pub async fn peer_reply(&self, caller: &Id, peer: &Id, wait: Duration) -> Result<PeerReply> {
        let c = self.get(caller).await?;
        let p = self.group_member(&c, peer).await?;
        let mut reply = self.latest_reply(&p.id, wait).await?;
        reply.peer.is_self = false;
        Ok(reply)
    }

    /// Session `id`'s latest reply: waits up to `wait` for it to settle.
    pub async fn latest_reply(&self, id: &Id, wait: Duration) -> Result<PeerReply> {
        let deadline = Instant::now() + wait;
        let live = self.live(id).await?;
        loop {
            if Instant::now() >= deadline {
                break;
            }
            if !is_busy(&live.lock()) {
                tokio::time::sleep(Duration::from_millis(300)).await;
                if !is_busy(&live.lock()) {
                    break;
                }
                continue;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let (peer, busy, background_tasks, turn_status, text) = {
            let st = live.lock();
            let busy = is_busy(&st);
            let peer = Self::peer_info(&st.session, id);
            let background_tasks = st.session.background_tasks.len().min(u32::MAX as usize) as u32;
            let turn_status = st
                .proj
                .turn_entries
                .last()
                .and_then(|e| st.proj.turns.get(&e.id))
                .filter(|t| t.status.is_terminal())
                .and_then(|t| serde_json::to_value(t.status).ok())
                .and_then(|v| v.as_str().map(str::to_string));
            let mut text = String::new();
            for entry in st.proj.turn_entries.iter().rev() {
                let Some(ids) = st.proj.items_by_turn.get(&entry.id) else {
                    continue;
                };
                let mut parts: Vec<(u32, &str)> = ids
                    .iter()
                    .filter_map(|iid| st.proj.items.get(iid))
                    .filter(|i| i.parent_item_id.is_none())
                    .filter_map(|i| match &i.kind {
                        TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                            Some((i.ordinal, text.as_str()))
                        }
                        _ => None,
                    })
                    .collect();
                if !parts.is_empty() {
                    parts.sort_by_key(|(ord, _)| *ord);
                    text = parts
                        .into_iter()
                        .map(|(_, s)| s)
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    break;
                }
            }
            (peer, busy, background_tasks, turn_status, text)
        };
        Ok(PeerReply {
            peer,
            busy,
            background_tasks,
            turn_status,
            text,
        })
    }
}

/// `meta` key on a parent: the subagents its agent removed (newest last).
pub(super) const REMOVED_CHILDREN_META_KEY: &str = "removed_children";
/// How many of them the parent keeps.
const REMOVED_CHILDREN_KEPT: usize = 20;

/// The compact record a removed subagent leaves on its parent: who it was,
/// how its last turn ended and what all its turns used.
fn removed_record(s: &RuntimeSession, turns: &[ProviderTurn]) -> serde_json::Value {
    let mut usage = otto_core::agent_runtime::TurnTokenUsage::default();
    for u in turns.iter().filter_map(|t| t.turn_token_usage.as_ref()) {
        usage.add(u);
    }
    let model = turns
        .iter()
        .max_by_key(|t| t.ordinal)
        .and_then(|t| t.model.clone())
        .or_else(|| s.model.clone());
    let status = s
        .last_turn_status
        .and_then(|o| serde_json::to_value(o).ok())
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "idle".into());
    serde_json::to_value(otto_core::agent_runtime::SubThreadUse {
        id: s.id.clone(),
        provider: s.provider_slug().to_string(),
        model,
        title: Some(s.title.clone()),
        status,
        usage,
    })
    .unwrap_or_default()
}

/// Allowlist metadata keys an agent credential may supply when opening a peer
/// thread via HTTP: only `provider_slug` (as a string) survives, ensuring
/// `open_peer` always stamps `child_meta` and preventing privilege/sandbox
/// metadata injection.
fn sanitize_agent_peer_meta(meta: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let key = otto_core::agent_runtime::PROVIDER_SLUG_META_KEY;
    let slug = meta
        .as_ref()
        .and_then(|m| m.get(key))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(serde_json::json!({ key: slug }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::check_agent_cwd_basic;
    use chrono::Utc;
    use otto_core::domain::Workspace;

    fn test_ws(root: &std::path::Path) -> Workspace {
        Workspace {
            id: "ws-1".into(),
            name: "test".into(),
            root_path: root.to_string_lossy().into_owned(),
            created_at: Utc::now(),
            settings: serde_json::json!({}),
            archived: false,
        }
    }

    #[test]
    fn agent_peer_cwd_rejects_outside_workspace_and_nonexistent() {
        let ws_dir = tempfile::tempdir().unwrap();
        let sub = ws_dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ws = test_ws(ws_dir.path());

        assert!(check_agent_cwd_basic(&ws, &ws.root_path, None).is_ok());
        assert!(check_agent_cwd_basic(&ws, &ws.root_path, Some(sub.to_str().unwrap())).is_ok());
        assert!(matches!(
            check_agent_cwd_basic(&ws, &ws.root_path, Some(outside.path().to_str().unwrap())),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            check_agent_cwd_basic(&ws, &ws.root_path, Some("/nonexistent/otto/path")),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            check_agent_cwd_basic(&ws, &ws.root_path, Some("relative/path")),
            Err(Error::Forbidden(_))
        ));
    }

    #[test]
    fn agent_peer_meta_strips_privileged_keys() {
        let raw = serde_json::json!({
            "provider_slug": "claudework",
            "personal_agent": "ops",
            "network_profile_id": "prod-vpn",
            "account_id": "other",
            "read_only": false,
        });
        let clean = sanitize_agent_peer_meta(Some(raw)).unwrap();
        assert_eq!(clean, serde_json::json!({ "provider_slug": "claudework" }));
        assert_eq!(
            sanitize_agent_peer_meta(Some(serde_json::json!({ "personal_agent": "ops" }))),
            None
        );
    }
}
