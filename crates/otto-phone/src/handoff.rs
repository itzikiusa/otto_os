//! Single trustworthy task state across desktop ↔ phone handoffs (OT-36.01).
//!
//! Every "Continue on phone" handoff token / deep link binds strictly to:
//! `(machine_id, workspace_id, entity_kind, entity_id, revision)` (where
//! `revision` identifies the turn or pending question revision).
//!
//! Guarantees:
//! - Both desktop and phone edits to a pending question draft are preserved
//!   without clobbering each other, with explicit divergence detection and a
//!   non-destructive merged preview.
//! - At most ONE answer can be accepted for a given bound revision: an
//!   idempotent retry with the same `idempotency_key` returns the accepted
//!   answer; any competing answer (or stale revision) is rejected with `409 Conflict`.

use std::collections::HashMap;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::budget::TriageEvidenceItem;
use otto_core::phone::validate_next_route;
use otto_core::{Error, Id};
use serde::{Deserialize, Serialize};

/// Default lifetime of a handoff token (30 minutes).
pub const HANDOFF_TTL: Duration = Duration::from_secs(30 * 60);
/// Upper bound on concurrently retained handoff records in memory.
const HANDOFF_MAX_RECORDS: usize = 512;
/// Maximum stored draft or answer length in bytes (64 KiB).
pub const DRAFT_MAX_BYTES: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffEntityKind {
    Session,
    Thread,
    Approval,
}

impl HandoffEntityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Thread => "thread",
            Self::Approval => "approval",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "session" => Some(Self::Session),
            "thread" => Some(Self::Thread),
            "approval" => Some(Self::Approval),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffSurface {
    Desktop,
    Phone,
}

impl HandoffSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
        }
    }
}

/// Exact five-tuple binding a handoff to one task/turn on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HandoffBinding {
    pub machine_id: String,
    pub workspace_id: String,
    pub entity_kind: HandoffEntityKind,
    pub entity_id: String,
    pub revision: String,
}

fn valid_ident(raw: &str, max_len: usize) -> bool {
    !raw.is_empty()
        && raw.len() <= max_len
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
        && !raw.contains("..")
}

fn valid_route_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl HandoffBinding {
    /// Validate every field of the binding; returns a trimmed canonical copy.
    pub fn validate(&self) -> Result<Self, Error> {
        let machine_id = self.machine_id.trim().to_string();
        let workspace_id = self.workspace_id.trim().to_string();
        let entity_id = self.entity_id.trim().to_string();
        let revision = self.revision.trim().to_string();

        if !valid_ident(&machine_id, 128) {
            return Err(Error::Invalid(
                "handoff machine_id must be 1–128 safe ASCII characters".into(),
            ));
        }
        if !valid_ident(&workspace_id, 64) {
            return Err(Error::Invalid(
                "handoff workspace_id must be 1–64 safe ASCII characters".into(),
            ));
        }
        if !valid_route_id(&entity_id) {
            return Err(Error::Invalid(
                "handoff entity_id must be 1–64 [A-Za-z0-9_-] characters".into(),
            ));
        }
        if !valid_ident(&revision, 128) {
            return Err(Error::Invalid(
                "handoff revision/turn_id must be 1–128 safe ASCII characters".into(),
            ));
        }
        Ok(Self {
            machine_id,
            workspace_id,
            entity_kind: self.entity_kind,
            entity_id,
            revision,
        })
    }

    /// The canonical in-app route (verified against `validate_next_route`).
    pub fn canonical_route(&self) -> Result<String, Error> {
        let raw = match self.entity_kind {
            HandoffEntityKind::Session => format!("agents/{}", self.entity_id),
            HandoffEntityKind::Thread | HandoffEntityKind::Approval => {
                format!("threads/{}", self.entity_id)
            }
        };
        validate_next_route(&raw).ok_or_else(|| {
            Error::Invalid("handoff binding does not map to an allowed route".into())
        })
    }

    /// Encode binding fields as URL-safe fragment query parameters.
    pub fn fragment_query(&self, handoff_id: Option<&str>) -> String {
        let mut out = format!(
            "m={}&w={}&k={}&e={}&r={}",
            self.machine_id,
            self.workspace_id,
            self.entity_kind.as_str(),
            self.entity_id,
            self.revision
        );
        if let Some(hid) = handoff_id.filter(|h| valid_route_id(h)) {
            out.push_str("&h=");
            out.push_str(hid);
        }
        out
    }

    /// Build the full deep-link URL anchored on `served_url`.
    pub fn deep_link(&self, served_url: &str, handoff_id: Option<&str>) -> Result<String, Error> {
        let valid = self.validate()?;
        let route = valid.canonical_route()?;
        let base = served_url.trim_end_matches('/');
        Ok(format!(
            "{base}/#/{route}?{}",
            valid.fragment_query(handoff_id)
        ))
    }
}

/// One surface's draft for a handed-off task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceDraft {
    pub surface: HandoffSurface,
    pub text: String,
    pub base_revision: String,
    pub updated_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

/// The single authoritative answer accepted for a pending question revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedAnswer {
    pub answer_id: String,
    pub text: String,
    pub surface: HandoffSurface,
    pub revision: String,
    pub accepted_at_ms: u64,
    pub idempotency_key: String,
}

/// Snapshot returned by handoff creation, resolution, draft save, and answer accept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffSnapshot {
    pub handoff_id: String,
    pub binding: HandoffBinding,
    pub route: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_draft: Option<SurfaceDraft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_draft: Option<SurfaceDraft>,
    /// Non-destructive preview preserving both desktop and phone edits when both exist.
    pub merged_draft: String,
    /// True when desktop and phone both carry distinct non-empty edits.
    pub has_divergent_drafts: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_answer: Option<AcceptedAnswer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<TriageEvidenceItem>,
    pub expires_at_ms: u64,
}

/// Outcome of `accept_answer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptAnswerOutcome {
    pub snapshot: HandoffSnapshot,
    pub idempotent_replay: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn compute_merged_draft(
    desktop: Option<&SurfaceDraft>,
    phone: Option<&SurfaceDraft>,
) -> (String, bool) {
    let d = desktop.map(|x| x.text.trim()).filter(|s| !s.is_empty());
    let p = phone.map(|x| x.text.trim()).filter(|s| !s.is_empty());
    match (d, p) {
        (None, None) => (String::new(), false),
        (Some(d), None) => (d.to_string(), false),
        (None, Some(p)) => (p.to_string(), false),
        (Some(d), Some(p)) if d == p => (d.to_string(), false),
        (Some(d), Some(p)) => (format!("[Desktop draft]\n{d}\n\n[Phone draft]\n{p}"), true),
    }
}

struct StoredHandoff {
    owner_id: Id,
    primary_handoff_id: String,
    binding: HandoffBinding,
    route: String,
    prompt_summary: Option<String>,
    desktop_draft: Option<SurfaceDraft>,
    phone_draft: Option<SurfaceDraft>,
    accepted_answer: Option<AcceptedAnswer>,
    evidence: Vec<TriageEvidenceItem>,
    created_at: Instant,
    expires_at_ms: u64,
    ttl: Duration,
}

impl StoredHandoff {
    fn is_expired(&self) -> bool {
        self.created_at.elapsed() >= self.ttl
    }

    fn snapshot_for(&self, handoff_id: &str) -> HandoffSnapshot {
        let (merged_draft, has_divergent_drafts) =
            compute_merged_draft(self.desktop_draft.as_ref(), self.phone_draft.as_ref());
        HandoffSnapshot {
            handoff_id: handoff_id.to_string(),
            binding: self.binding.clone(),
            route: self.route.clone(),
            prompt_summary: self.prompt_summary.clone(),
            desktop_draft: self.desktop_draft.clone(),
            phone_draft: self.phone_draft.clone(),
            merged_draft,
            has_divergent_drafts,
            accepted_answer: self.accepted_answer.clone(),
            evidence: self.evidence.clone(),
            expires_at_ms: self.expires_at_ms,
        }
    }

    fn snapshot(&self) -> HandoffSnapshot {
        self.snapshot_for(&self.primary_handoff_id)
    }
}

#[derive(Default)]
struct HandoffStoreInner {
    /// Canonical task state keyed by `(owner_id, binding)` so opening
    /// "Continue on phone" multiple times for the same pending revision always
    /// resolves to ONE authoritative draft & answer record (OT-36.01).
    by_binding: HashMap<(Id, HandoffBinding), StoredHandoff>,
    /// Link alias map: every issued `handoff_id` -> canonical `(owner_id, binding)`.
    aliases: HashMap<String, (Id, HandoffBinding)>,
}

impl HandoffStoreInner {
    fn prune_expired(&mut self) {
        self.by_binding.retain(|_, v| !v.is_expired());
        self.aliases
            .retain(|_, key| self.by_binding.contains_key(key));
    }

    fn resolve_key(&self, owner_id: &Id, handoff_id: &str) -> Option<(Id, HandoffBinding)> {
        self.aliases
            .get(handoff_id)
            .filter(|(uid, _)| uid == owner_id)
            .cloned()
    }
}

/// Bounded in-memory store for active phone ↔ desktop handoffs.
#[derive(Default)]
pub struct HandoffStore {
    inner: StdMutex<HandoffStoreInner>,
}

impl HandoffStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn global() -> &'static Self {
        static STORE: OnceLock<HandoffStore> = OnceLock::new();
        STORE.get_or_init(HandoffStore::new)
    }

    /// Create (or attach a fresh link alias to) the canonical handoff record
    /// bound to `(owner_id, binding)`.
    pub fn create(
        &self,
        owner_id: &Id,
        binding: HandoffBinding,
        prompt_summary: Option<String>,
        initial_desktop_draft: Option<String>,
    ) -> Result<HandoffSnapshot, Error> {
        self.create_with_evidence(
            owner_id,
            binding,
            prompt_summary,
            initial_desktop_draft,
            Vec::new(),
            HANDOFF_TTL,
        )
    }

    pub fn create_with_ttl(
        &self,
        owner_id: &Id,
        binding: HandoffBinding,
        prompt_summary: Option<String>,
        initial_desktop_draft: Option<String>,
        ttl: Duration,
    ) -> Result<HandoffSnapshot, Error> {
        self.create_with_evidence(
            owner_id,
            binding,
            prompt_summary,
            initial_desktop_draft,
            Vec::new(),
            ttl,
        )
    }

    pub fn create_with_evidence(
        &self,
        owner_id: &Id,
        binding: HandoffBinding,
        prompt_summary: Option<String>,
        initial_desktop_draft: Option<String>,
        evidence: Vec<TriageEvidenceItem>,
        ttl: Duration,
    ) -> Result<HandoffSnapshot, Error> {
        let valid = binding.validate()?;
        let route = valid.canonical_route()?;
        let ts = now_ms();
        let desktop_draft = match initial_desktop_draft {
            Some(text) if !text.is_empty() => {
                if text.len() > DRAFT_MAX_BYTES {
                    return Err(Error::PayloadTooLarge(
                        "handoff draft exceeds 64 KiB limit".into(),
                    ));
                }
                Some(SurfaceDraft {
                    surface: HandoffSurface::Desktop,
                    text,
                    base_revision: valid.revision.clone(),
                    updated_at_ms: ts,
                    device_id: None,
                })
            }
            _ => None,
        };
        let prompt_summary = prompt_summary
            .map(|s| s.trim().chars().take(400).collect::<String>())
            .filter(|s| !s.is_empty());

        let handoff_id = otto_core::new_id();
        let key = (owner_id.clone(), valid.clone());
        let new_expires_at = ts.saturating_add(ttl.as_millis() as u64);

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();

        if let Some(existing) = guard.by_binding.get_mut(&key) {
            // Re-opening "Continue on phone" for the same `(owner_id, binding)`
            // issues a distinct link ID that resolves to the SAME canonical record,
            // preserving any existing drafts, evidence, and accepted answer.
            existing.created_at = Instant::now();
            existing.expires_at_ms = existing.expires_at_ms.max(new_expires_at);
            existing.ttl = existing.ttl.max(ttl);
            if existing.prompt_summary.is_none() {
                existing.prompt_summary = prompt_summary;
            }
            if existing.desktop_draft.is_none() {
                existing.desktop_draft = desktop_draft;
            }
            if existing.evidence.is_empty() && !evidence.is_empty() {
                existing.evidence = evidence;
            }
            let snap = existing.snapshot_for(&handoff_id);
            guard.aliases.insert(handoff_id, key);
            return Ok(snap);
        }

        if guard.by_binding.len() >= HANDOFF_MAX_RECORDS {
            if let Some(oldest_key) = guard
                .by_binding
                .iter()
                .min_by_key(|(_, v)| v.created_at)
                .map(|(k, _)| k.clone())
            {
                guard.by_binding.remove(&oldest_key);
                guard.aliases.retain(|_, k| k != &oldest_key);
            }
        }

        let record = StoredHandoff {
            owner_id: owner_id.clone(),
            primary_handoff_id: handoff_id.clone(),
            binding: valid,
            route,
            prompt_summary,
            desktop_draft,
            phone_draft: None,
            accepted_answer: None,
            evidence,
            created_at: Instant::now(),
            expires_at_ms: new_expires_at,
            ttl,
        };
        let snap = record.snapshot_for(&handoff_id);
        guard.by_binding.insert(key.clone(), record);
        guard.aliases.insert(handoff_id, key);
        Ok(snap)
    }

    /// Resolve a handoff record owned by `owner_id` (across any link alias for
    /// the same `(owner_id, binding)`).
    pub fn get(&self, owner_id: &Id, handoff_id: &str) -> Result<HandoffSnapshot, Error> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();
        let key = guard
            .resolve_key(owner_id, handoff_id)
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;
        let rec = guard
            .by_binding
            .get(&key)
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;
        Ok(rec.snapshot_for(handoff_id))
    }

    /// Resolve the canonical handoff record directly by exact `(owner_id, binding)`.
    pub fn get_by_binding(
        &self,
        owner_id: &Id,
        binding: &HandoffBinding,
    ) -> Result<HandoffSnapshot, Error> {
        let valid = binding.validate()?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();
        let rec = guard
            .by_binding
            .get(&(owner_id.clone(), valid))
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;
        Ok(rec.snapshot())
    }

    /// List all active canonical handoffs for `owner_id` (most recent first).
    pub fn list_for_owner(&self, owner_id: &Id) -> Vec<HandoffSnapshot> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();
        let mut items: Vec<_> = guard
            .by_binding
            .values()
            .filter(|r| &r.owner_id == owner_id)
            .collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.created_at));
        items.into_iter().map(StoredHandoff::snapshot).collect()
    }

    /// Resolve the owner's latest active handoff for `(entity_kind, entity_id)`
    /// (and optionally matching `revision`) so desktop docks can bind without a
    /// URL fragment query (OT-36.01).
    pub fn find_for_entity(
        &self,
        owner_id: &Id,
        entity_kind: HandoffEntityKind,
        entity_id: &str,
        revision: Option<&str>,
    ) -> Option<HandoffSnapshot> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();
        let clean_entity = entity_id.trim();
        let clean_rev = revision.map(str::trim).filter(|s| !s.is_empty());
        guard
            .by_binding
            .values()
            .filter(|r| {
                &r.owner_id == owner_id
                    && r.binding.entity_kind == entity_kind
                    && r.binding.entity_id == clean_entity
                    && clean_rev.is_none_or(|rev| r.binding.revision == rev)
            })
            .max_by_key(|r| r.created_at)
            .map(StoredHandoff::snapshot)
    }

    /// Save a draft for `surface` (`desktop` or `phone`), preserving the other
    /// surface's draft untouched so neither edit is ever lost across handoffs.
    pub fn save_draft(
        &self,
        owner_id: &Id,
        handoff_id: &str,
        surface: HandoffSurface,
        text: String,
        base_revision: &str,
        device_id: Option<String>,
    ) -> Result<HandoffSnapshot, Error> {
        if text.len() > DRAFT_MAX_BYTES {
            return Err(Error::PayloadTooLarge(
                "handoff draft exceeds 64 KiB limit".into(),
            ));
        }
        let rev = base_revision.trim();
        if !valid_ident(rev, 128) {
            return Err(Error::Invalid(
                "base_revision must be 1–128 safe ASCII characters".into(),
            ));
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();
        let key = guard
            .resolve_key(owner_id, handoff_id)
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;
        let rec = guard
            .by_binding
            .get_mut(&key)
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;

        let draft = SurfaceDraft {
            surface,
            text,
            base_revision: rev.to_string(),
            updated_at_ms: now_ms(),
            device_id,
        };
        match surface {
            HandoffSurface::Desktop => rec.desktop_draft = Some(draft),
            HandoffSurface::Phone => rec.phone_draft = Some(draft),
        }
        Ok(rec.snapshot_for(handoff_id))
    }

    /// Accept the single authoritative answer for a pending question revision.
    ///
    /// - Resolves ANY link alias for `(owner_id, binding)` to the same canonical
    ///   record so distinct links can NEVER accept competing answers (OT-36.01).
    /// - Rejects stale revisions (`expected_revision != binding.revision`) with `Conflict`.
    /// - Replays idempotently if the same `idempotency_key` already succeeded.
    /// - Rejects any second distinct answer with `Conflict`, guaranteeing exactly one
    ///   accepted answer across phone and desktop.
    pub fn accept_answer(
        &self,
        owner_id: &Id,
        handoff_id: &str,
        surface: HandoffSurface,
        text: String,
        expected_revision: &str,
        idempotency_key: &str,
    ) -> Result<AcceptAnswerOutcome, Error> {
        let trimmed_text = text.trim();
        if trimmed_text.is_empty() {
            return Err(Error::Invalid("answer text cannot be empty".into()));
        }
        if trimmed_text.len() > DRAFT_MAX_BYTES {
            return Err(Error::PayloadTooLarge("answer exceeds 64 KiB limit".into()));
        }
        let key_str = idempotency_key.trim();
        if !valid_ident(key_str, 128) {
            return Err(Error::Invalid(
                "idempotency_key must be 1–128 safe ASCII characters".into(),
            ));
        }
        let rev = expected_revision.trim();

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_expired();
        let binding_key = guard
            .resolve_key(owner_id, handoff_id)
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;
        let rec = guard
            .by_binding
            .get_mut(&binding_key)
            .ok_or_else(|| Error::NotFound("handoff not found or expired".into()))?;

        if rec.binding.revision != rev {
            return Err(Error::Conflict(format!(
                "stale revision: expected '{}', active revision is '{}'",
                rev, rec.binding.revision
            )));
        }

        if let Some(existing) = &rec.accepted_answer {
            if existing.idempotency_key == key_str {
                return Ok(AcceptAnswerOutcome {
                    snapshot: rec.snapshot_for(handoff_id),
                    idempotent_replay: true,
                });
            }
            return Err(Error::Conflict(format!(
                "this pending question already has an accepted answer from {}",
                existing.surface.as_str()
            )));
        }

        rec.accepted_answer = Some(AcceptedAnswer {
            answer_id: otto_core::new_id(),
            text: trimmed_text.to_string(),
            surface,
            revision: rec.binding.revision.clone(),
            accepted_at_ms: now_ms(),
            idempotency_key: key_str.to_string(),
        });
        Ok(AcceptAnswerOutcome {
            snapshot: rec.snapshot_for(handoff_id),
            idempotent_replay: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_binding() -> HandoffBinding {
        HandoffBinding {
            machine_id: "mac-studio-01".into(),
            workspace_id: "ws-payments".into(),
            entity_kind: HandoffEntityKind::Thread,
            entity_id: "thread-01JXYZ".into(),
            revision: "turn-42".into(),
        }
    }

    #[test]
    fn binding_validates_and_builds_canonical_deep_link() {
        let b = sample_binding();
        let link = b
            .deep_link("https://mac.tail1.ts.net/", Some("hnd_123"))
            .unwrap();
        assert_eq!(
            link,
            "https://mac.tail1.ts.net/#/threads/thread-01JXYZ?m=mac-studio-01&w=ws-payments&k=thread&e=thread-01JXYZ&r=turn-42&h=hnd_123"
        );

        let mut bad = sample_binding();
        bad.entity_id = "../settings".into();
        assert!(bad.validate().is_err());

        let mut bad_rev = sample_binding();
        bad_rev.revision = "   ".into();
        assert!(bad_rev.validate().is_err());
    }

    #[test]
    fn desktop_and_phone_drafts_are_both_preserved_and_exactly_one_answer_is_accepted() {
        let store = HandoffStore::new();
        let owner = Id::from("user-1");

        // 1. Move pending question from desktop to mobile with initial desktop draft.
        let created = store
            .create(
                &owner,
                sample_binding(),
                Some("Approve database migration?".into()),
                Some("Initial desktop draft".into()),
            )
            .unwrap();
        assert_eq!(created.route, "threads/thread-01JXYZ");
        assert!(!created.has_divergent_drafts);

        // 2. Phone edits its draft while desktop also edits its draft.
        let after_phone = store
            .save_draft(
                &owner,
                &created.handoff_id,
                HandoffSurface::Phone,
                "Ship after backup verification".into(),
                "turn-42",
                Some("dev-iphone".into()),
            )
            .unwrap();
        assert!(after_phone.has_divergent_drafts);
        assert_eq!(
            after_phone.desktop_draft.as_ref().unwrap().text,
            "Initial desktop draft"
        );
        assert_eq!(
            after_phone.phone_draft.as_ref().unwrap().text,
            "Ship after backup verification"
        );

        let after_desktop = store
            .save_draft(
                &owner,
                &created.handoff_id,
                HandoffSurface::Desktop,
                "Also check replica lag first".into(),
                "turn-42",
                None,
            )
            .unwrap();
        assert!(after_desktop.has_divergent_drafts);
        assert_eq!(
            after_desktop.desktop_draft.as_ref().unwrap().text,
            "Also check replica lag first"
        );
        assert_eq!(
            after_desktop.phone_draft.as_ref().unwrap().text,
            "Ship after backup verification"
        );
        assert!(after_desktop
            .merged_draft
            .contains("Also check replica lag first"));
        assert!(after_desktop
            .merged_draft
            .contains("Ship after backup verification"));

        // 3. Stale revision answer is refused.
        let stale = store.accept_answer(
            &owner,
            &created.handoff_id,
            HandoffSurface::Phone,
            "Approve".into(),
            "turn-41",
            "idem-stale",
        );
        assert!(matches!(stale, Err(Error::Conflict(_))));

        // 4. First valid answer is accepted.
        let accepted = store
            .accept_answer(
                &owner,
                &created.handoff_id,
                HandoffSurface::Phone,
                "Ship after backup verification and replica lag check".into(),
                "turn-42",
                "idem-phone-1",
            )
            .unwrap();
        assert!(!accepted.idempotent_replay);
        let answer_id = accepted
            .snapshot
            .accepted_answer
            .as_ref()
            .unwrap()
            .answer_id
            .clone();

        // 5. Idempotent retry returns the exact same answer without duplicating.
        let replay = store
            .accept_answer(
                &owner,
                &created.handoff_id,
                HandoffSurface::Phone,
                "Ship after backup verification and replica lag check".into(),
                "turn-42",
                "idem-phone-1",
            )
            .unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(
            replay.snapshot.accepted_answer.as_ref().unwrap().answer_id,
            answer_id
        );

        // 6. Competing answer from desktop is rejected (exactly one accepted answer).
        let competing = store.accept_answer(
            &owner,
            &created.handoff_id,
            HandoffSurface::Desktop,
            "Reject migration".into(),
            "turn-42",
            "idem-desktop-2",
        );
        assert!(matches!(competing, Err(Error::Conflict(_))));

        // 7. Returning to desktop still preserves both drafts and the single accepted answer.
        let returned = store.get(&owner, &created.handoff_id).unwrap();
        assert_eq!(
            returned.desktop_draft.as_ref().unwrap().text,
            "Also check replica lag first"
        );
        assert_eq!(
            returned.phone_draft.as_ref().unwrap().text,
            "Ship after backup verification"
        );
        assert_eq!(
            returned.accepted_answer.as_ref().unwrap().answer_id,
            answer_id
        );
    }

    #[test]
    fn handoff_is_owner_scoped() {
        let store = HandoffStore::new();
        let owner_a = Id::from("user-a");
        let owner_b = Id::from("user-b");
        let created = store
            .create(&owner_a, sample_binding(), None, None)
            .unwrap();
        assert!(matches!(
            store.get(&owner_b, &created.handoff_id),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn distinct_links_for_same_owner_and_revision_share_state_and_accept_one_answer() {
        let store = HandoffStore::new();
        let owner = Id::from("user-1");

        // Open "Continue on phone" twice for the same pending revision.
        let link1 = store
            .create(
                &owner,
                sample_binding(),
                Some("Approve database migration?".into()),
                Some("Desktop initial".into()),
            )
            .unwrap();
        let link2 = store
            .create(
                &owner,
                sample_binding(),
                Some("Approve database migration?".into()),
                Some("Second open must not clobber".into()),
            )
            .unwrap();
        assert_ne!(link1.handoff_id, link2.handoff_id);
        assert_eq!(
            link2.desktop_draft.as_ref().unwrap().text,
            "Desktop initial",
            "re-creating a link must preserve existing draft state"
        );
        assert_eq!(
            store.list_for_owner(&owner).len(),
            1,
            "list_for_owner must not duplicate canonical revisions"
        );

        // Phone saves a draft through link2 -> visible through link1.
        store
            .save_draft(
                &owner,
                &link2.handoff_id,
                HandoffSurface::Phone,
                "Phone edit via second link".into(),
                "turn-42",
                Some("dev-iphone".into()),
            )
            .unwrap();
        let via_link1 = store.get(&owner, &link1.handoff_id).unwrap();
        assert!(via_link1.has_divergent_drafts);
        assert_eq!(
            via_link1.phone_draft.as_ref().unwrap().text,
            "Phone edit via second link"
        );

        // Phone accepts through link1.
        let accepted = store
            .accept_answer(
                &owner,
                &link1.handoff_id,
                HandoffSurface::Phone,
                "Ship with replica check".into(),
                "turn-42",
                "idem-link1",
            )
            .unwrap();
        assert!(!accepted.idempotent_replay);

        // Competing answer through distinct link2 is atomically rejected with 409 Conflict.
        let competing = store.accept_answer(
            &owner,
            &link2.handoff_id,
            HandoffSurface::Desktop,
            "Cancel migration".into(),
            "turn-42",
            "idem-link2-competing",
        );
        assert!(matches!(competing, Err(Error::Conflict(_))));

        // Idempotent retry of the winning key through link2 replays cleanly.
        let replay = store
            .accept_answer(
                &owner,
                &link2.handoff_id,
                HandoffSurface::Phone,
                "Ship with replica check".into(),
                "turn-42",
                "idem-link1",
            )
            .unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(
            replay.snapshot.accepted_answer.as_ref().unwrap().answer_id,
            accepted
                .snapshot
                .accepted_answer
                .as_ref()
                .unwrap()
                .answer_id
        );
    }
}
