//! Research-session crash recovery without automatic form resubmission
//! (OT-23.03).
//!
//! Tracks per-tab safe read-only (`GET`) navigation snapshots — safe URL,
//! title, scroll position, and attached annotation/mark IDs — alongside any
//! mutating (`POST`/`PUT`/`PATCH`/`DELETE`) form submission state. When a
//! renderer crashes, [`plan_recovery`] restores every marked tab's safe `GET`
//! location, scroll position, and annotations while refusing to blindly
//! resubmit pending forms without explicit human confirmation.
//!
//! All recovery snapshots are strictly scoped by `(workspace_id, owner_id)` so
//! switching workspaces or identities never exposes another context's session.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::live::types::safe_segment;

/// Maximum recovery snapshots retained per `(workspace_id, owner_id)` scope.
const MAX_TABS_PER_SCOPE: usize = 64;

/// Scroll position in CSS pixels captured for read-only recovery.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrollPosition {
    pub x: f64,
    pub y: f64,
}

impl ScrollPosition {
    pub fn sanitized(self) -> Self {
        Self {
            x: if self.x.is_finite() && self.x >= 0.0 {
                self.x
            } else {
                0.0
            },
            y: if self.y.is_finite() && self.y >= 0.0 {
                self.y
            } else {
                0.0
            },
        }
    }
}

/// Whether a tab's last state is safely re-navigable with `GET` or involves a
/// pending/in-flight form submission that must stay manual on recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigationSafety {
    /// Safe, idempotent read-only (`GET`) navigation.
    SafeReadOnly,
    /// A `POST`/`PUT`/`PATCH`/`DELETE` form submission or unsaved dirty form
    /// was active — never blindly resubmit on crash recovery.
    PendingFormSubmission,
}

/// Safe metadata about a pending or in-flight form submission.
///
/// Deliberately omits form bodies, field values, query parameters, and
/// credentials so recovery snapshots never persist secrets on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFormState {
    /// Last safe `GET` page URL where the form lived.
    pub form_page_url: String,
    /// Redacted target endpoint (`scheme://host[:port]/path` — no query/creds).
    pub action_target: String,
    /// Uppercased HTTP method (`POST`, `PUT`, `PATCH`, `DELETE`).
    pub method: String,
    /// Count of non-password dirty fields if known (metadata only).
    #[serde(default)]
    pub dirty_field_count: u32,
    /// RFC-3339 UTC timestamp when the form submission was observed.
    pub recorded_at: String,
}

/// Persisted recovery snapshot for one browser tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabRecoverySnapshot {
    pub tab_id: String,
    pub workspace_id: String,
    pub owner_id: String,
    /// Last known safe read-only (`GET`) URL that can be restored automatically.
    pub safe_url: String,
    pub title: String,
    /// HTTP method for `safe_url` — always `"GET"`.
    pub method: String,
    #[serde(default)]
    pub scroll: ScrollPosition,
    #[serde(default)]
    pub annotation_ids: Vec<String>,
    pub safety: NavigationSafety,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_form: Option<PendingFormState>,
    /// True once a renderer crash was observed on this tab.
    #[serde(default)]
    pub crashed: bool,
    pub updated_at: String,
}

/// Action chosen for a tab when building a crash-recovery plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabRestoreAction {
    /// Restore `restore_url` via safe `GET`, restore scroll, preserve marks.
    RestoreSafeGet,
    /// Restore `restore_url` (the safe pre-submit page) and preserve marks,
    /// while refusing automatic form resubmission until the user acts manually.
    RestoreSafeHoldForm,
    /// No safe `http(s)` URL available; preserve marks without navigating.
    SkipUnsafeUrl,
}

/// Per-tab recovery plan entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabRecoveryDecision {
    pub tab_id: String,
    pub action: TabRestoreAction,
    pub restore_url: Option<String>,
    pub title: String,
    pub scroll: ScrollPosition,
    pub annotation_ids: Vec<String>,
    /// Always `true` whenever a pending form exists and automatic recovery runs.
    pub resubmit_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_form: Option<PendingFormState>,
    pub reason: String,
}

/// Recovery plan for all crashed tabs in one `(workspace_id, owner_id)` scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRecoveryPlan {
    pub workspace_id: String,
    pub owner_id: String,
    pub tabs: Vec<TabRecoveryDecision>,
    pub safe_restorable_count: usize,
    pub blocked_form_count: usize,
    pub preserved_annotation_count: usize,
}

/// Only `http://` and `https://` URLs with a host are safe for automatic `GET`
/// recovery. Non-web schemes (`javascript:`, `data:`, `file:`, `about:blank`)
/// are refused.
pub fn is_safe_restore_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
}

/// Strip userinfo, query parameters, and fragments from a form action URL so
/// recovery records never leak tokens or credentials.
pub fn redact_action_target(url: &str) -> String {
    match reqwest::Url::parse(url.trim()) {
        Ok(mut parsed) => {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => String::new(),
    }
}

/// Compute the safe recovery decision for a single tab snapshot.
///
/// Crash recovery NEVER auto-resubmits mutating forms: whenever `pending_form`
/// is present (or `safety == NavigationSafety::PendingFormSubmission`),
/// `resubmit_blocked` is `true` and only the safe `GET` URL + marks are
/// restored, leaving form submission explicitly manual.
pub fn plan_tab_recovery(snap: &TabRecoverySnapshot) -> TabRecoveryDecision {
    let has_pending_form =
        snap.safety == NavigationSafety::PendingFormSubmission || snap.pending_form.is_some();
    let safe_url = is_safe_restore_url(&snap.safe_url).then(|| snap.safe_url.clone());
    let scroll = snap.scroll.sanitized();

    if has_pending_form {
        let form = snap.pending_form.clone();
        let method = form.as_ref().map(|f| f.method.as_str()).unwrap_or("POST");
        let target = form
            .as_ref()
            .map(|f| f.action_target.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or("the form endpoint");
        let reason = format!(
            "Restored safe page and marks without resubmitting {method} to {target}; review and submit manually."
        );
        return TabRecoveryDecision {
            tab_id: snap.tab_id.clone(),
            action: if safe_url.is_some() {
                TabRestoreAction::RestoreSafeHoldForm
            } else {
                TabRestoreAction::SkipUnsafeUrl
            },
            restore_url: safe_url,
            title: snap.title.clone(),
            scroll,
            annotation_ids: snap.annotation_ids.clone(),
            resubmit_blocked: true,
            pending_form: form,
            reason,
        };
    }

    match safe_url {
        Some(url) => TabRecoveryDecision {
            tab_id: snap.tab_id.clone(),
            action: TabRestoreAction::RestoreSafeGet,
            restore_url: Some(url),
            title: snap.title.clone(),
            scroll,
            annotation_ids: snap.annotation_ids.clone(),
            resubmit_blocked: false,
            pending_form: None,
            reason: "Safe read-only GET location and marks restored.".into(),
        },
        None => TabRecoveryDecision {
            tab_id: snap.tab_id.clone(),
            action: TabRestoreAction::SkipUnsafeUrl,
            restore_url: None,
            title: snap.title.clone(),
            scroll,
            annotation_ids: snap.annotation_ids.clone(),
            resubmit_blocked: false,
            pending_form: None,
            reason: "Skipped non-web URL while preserving saved marks.".into(),
        },
    }
}

/// Build a recovery plan for all snapshots in one `(workspace_id, owner_id)`
/// scope.
pub fn plan_recovery(
    workspace_id: &str,
    owner_id: &str,
    snapshots: &[TabRecoverySnapshot],
) -> SessionRecoveryPlan {
    let mut tabs = Vec::new();
    let mut safe_restorable_count = 0usize;
    let mut blocked_form_count = 0usize;
    let mut preserved_annotation_count = 0usize;

    for snap in snapshots {
        if snap.workspace_id != workspace_id || snap.owner_id != owner_id {
            continue;
        }
        let decision = plan_tab_recovery(snap);
        preserved_annotation_count += decision.annotation_ids.len();
        if decision.resubmit_blocked {
            blocked_form_count += 1;
        }
        if matches!(
            decision.action,
            TabRestoreAction::RestoreSafeGet | TabRestoreAction::RestoreSafeHoldForm
        ) {
            safe_restorable_count += 1;
        }
        tabs.push(decision);
    }

    SessionRecoveryPlan {
        workspace_id: workspace_id.to_string(),
        owner_id: owner_id.to_string(),
        tabs,
        safe_restorable_count,
        blocked_form_count,
        preserved_annotation_count,
    }
}

/// Thread-safe, `(workspace_id, owner_id)`-scoped recovery snapshot store,
/// optionally persisted atomically under `<data_dir>/browser/recovery/<ws>/<owner>.json`.
#[derive(Debug, Default)]
pub struct RecoveryStore {
    root: Option<PathBuf>,
    scopes: Mutex<HashMap<(String, String), HashMap<String, TabRecoverySnapshot>>>,
}

impl RecoveryStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn new(data_dir: &Path) -> Self {
        let root =
            (!data_dir.as_os_str().is_empty()).then(|| data_dir.join("browser").join("recovery"));
        Self {
            root,
            scopes: Mutex::new(HashMap::new()),
        }
    }

    fn scope_file(&self, workspace_id: &str, owner_id: &str) -> Option<PathBuf> {
        self.root.as_ref().map(|r| {
            r.join(safe_segment(workspace_id))
                .join(format!("{}.json", safe_segment(owner_id)))
        })
    }

    fn ensure_loaded(
        &self,
        map: &mut HashMap<(String, String), HashMap<String, TabRecoverySnapshot>>,
        key: &(String, String),
    ) {
        if map.contains_key(key) {
            return;
        }
        let loaded = self
            .scope_file(&key.0, &key.1)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str::<HashMap<String, TabRecoverySnapshot>>(&raw).ok())
            .unwrap_or_default();
        map.insert(key.clone(), loaded);
    }

    fn persist_scope(
        &self,
        workspace_id: &str,
        owner_id: &str,
        entries: &HashMap<String, TabRecoverySnapshot>,
    ) {
        let Some(path) = self.scope_file(workspace_id, owner_id) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec(entries) {
            let _ = otto_core::fs_atomic::write_atomic_mode(&path, &bytes, Some(0o600));
        }
    }

    /// Upsert a tab recovery snapshot inside its `(workspace_id, owner_id)` scope.
    pub fn upsert(&self, mut snap: TabRecoverySnapshot) {
        snap.method = "GET".to_string();
        snap.scroll = snap.scroll.sanitized();
        if let Some(form) = snap.pending_form.as_mut() {
            form.action_target = redact_action_target(&form.action_target);
            form.method = form.method.to_ascii_uppercase();
        }
        let key = (snap.workspace_id.clone(), snap.owner_id.clone());
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, &key);
        let scope = guard.entry(key.clone()).or_default();
        if !scope.contains_key(&snap.tab_id) && scope.len() >= MAX_TABS_PER_SCOPE {
            if let Some(oldest) = scope
                .iter()
                .min_by(|(_, a), (_, b)| a.updated_at.cmp(&b.updated_at))
                .map(|(k, _)| k.clone())
            {
                scope.remove(&oldest);
            }
        }
        scope.insert(snap.tab_id.clone(), snap);
        let snapshot = scope.clone();
        drop(guard);
        self.persist_scope(&key.0, &key.1, &snapshot);
    }

    /// Retrieve one tab's snapshot if it belongs to `(workspace_id, owner_id)`.
    pub fn get(
        &self,
        workspace_id: &str,
        owner_id: &str,
        tab_id: &str,
    ) -> Option<TabRecoverySnapshot> {
        let key = (workspace_id.to_string(), owner_id.to_string());
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, &key);
        guard.get(&key).and_then(|s| s.get(tab_id)).cloned()
    }

    /// Return all crashed snapshots for `(workspace_id, owner_id)` as a recovery plan.
    pub fn crashed_plan(&self, workspace_id: &str, owner_id: &str) -> SessionRecoveryPlan {
        let key = (workspace_id.to_string(), owner_id.to_string());
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, &key);
        let mut crashed: Vec<TabRecoverySnapshot> = guard
            .get(&key)
            .map(|s| s.values().filter(|t| t.crashed).cloned().collect())
            .unwrap_or_default();
        crashed.sort_by(|a, b| a.tab_id.cmp(&b.tab_id));
        plan_recovery(workspace_id, owner_id, &crashed)
    }

    /// Mark a tab as recovered (removes its pending crash entry).
    pub fn remove(&self, workspace_id: &str, owner_id: &str, tab_id: &str) {
        let key = (workspace_id.to_string(), owner_id.to_string());
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_loaded(&mut guard, &key);
        let Some(scope) = guard.get_mut(&key) else {
            return;
        };
        if scope.remove(tab_id).is_some() {
            let snapshot = scope.clone();
            drop(guard);
            self.persist_scope(&key.0, &key.1, &snapshot);
        }
    }

    /// Clear all recovery snapshots for `(workspace_id, owner_id)`.
    pub fn clear_scope(&self, workspace_id: &str, owner_id: &str) {
        let key = (workspace_id.to_string(), owner_id.to_string());
        let mut guard = self.scopes.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key.clone(), HashMap::new());
        drop(guard);
        self.persist_scope(&key.0, &key.1, &HashMap::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab_snap(
        tab_id: &str,
        url: &str,
        marks: &[&str],
        pending_form: Option<PendingFormState>,
    ) -> TabRecoverySnapshot {
        let safety = if pending_form.is_some() {
            NavigationSafety::PendingFormSubmission
        } else {
            NavigationSafety::SafeReadOnly
        };
        TabRecoverySnapshot {
            tab_id: tab_id.into(),
            workspace_id: "ws-1".into(),
            owner_id: "alice".into(),
            safe_url: url.into(),
            title: format!("Title {tab_id}"),
            method: "GET".into(),
            scroll: ScrollPosition { x: 0.0, y: 420.0 },
            annotation_ids: marks.iter().map(|m| m.to_string()).collect(),
            safety,
            pending_form,
            crashed: true,
            updated_at: "2026-12-20T12:00:00Z".into(),
        }
    }

    #[test]
    fn crash_with_three_marked_tabs_and_pending_form_restores_safe_locations_without_resubmitting()
    {
        let form = PendingFormState {
            form_page_url: "https://forms.example/apply".into(),
            action_target: "https://user:pass@forms.example/api/submit?csrf=secret#step2".into(),
            method: "POST".into(),
            dirty_field_count: 4,
            recorded_at: "2026-12-20T12:01:00Z".into(),
        };
        let store = RecoveryStore::in_memory();
        store.upsert(tab_snap(
            "tab-1",
            "https://docs.example/architecture",
            &["m1", "m2"],
            None,
        ));
        store.upsert(tab_snap(
            "tab-2",
            "https://specs.example/rfc-42",
            &["m3"],
            None,
        ));
        store.upsert(tab_snap(
            "tab-3",
            "https://forms.example/apply",
            &["m4"],
            Some(form),
        ));

        let plan = store.crashed_plan("ws-1", "alice");
        assert_eq!(plan.tabs.len(), 3);
        assert_eq!(plan.safe_restorable_count, 3);
        assert_eq!(plan.blocked_form_count, 1);
        assert_eq!(plan.preserved_annotation_count, 4);

        let t1 = plan.tabs.iter().find(|t| t.tab_id == "tab-1").unwrap();
        assert_eq!(t1.action, TabRestoreAction::RestoreSafeGet);
        assert_eq!(
            t1.restore_url.as_deref(),
            Some("https://docs.example/architecture")
        );
        assert_eq!(t1.annotation_ids, vec!["m1", "m2"]);
        assert!(!t1.resubmit_blocked);

        let t2 = plan.tabs.iter().find(|t| t.tab_id == "tab-2").unwrap();
        assert_eq!(t2.action, TabRestoreAction::RestoreSafeGet);
        assert_eq!(t2.annotation_ids, vec!["m3"]);

        let t3 = plan.tabs.iter().find(|t| t.tab_id == "tab-3").unwrap();
        assert_eq!(t3.action, TabRestoreAction::RestoreSafeHoldForm);
        assert_eq!(
            t3.restore_url.as_deref(),
            Some("https://forms.example/apply")
        );
        assert_eq!(t3.annotation_ids, vec!["m4"]);
        assert!(t3.resubmit_blocked, "POST form must never auto-resubmit");
        let pf = t3.pending_form.as_ref().unwrap();
        assert_eq!(pf.action_target, "https://forms.example/api/submit");
        assert!(!pf.action_target.contains("secret"));
        assert!(!pf.action_target.contains("pass"));
    }

    #[test]
    fn recovery_store_isolates_scopes_and_skips_unsafe_urls() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecoveryStore::new(dir.path());
        store.upsert(tab_snap("tab-js", "javascript:alert(1)", &["m9"], None));
        let plan_alice = store.crashed_plan("ws-1", "alice");
        assert_eq!(plan_alice.tabs.len(), 1);
        assert_eq!(plan_alice.tabs[0].action, TabRestoreAction::SkipUnsafeUrl);
        assert_eq!(plan_alice.tabs[0].restore_url, None);
        assert_eq!(plan_alice.tabs[0].annotation_ids, vec!["m9"]);

        // Different user or workspace sees zero tabs from alice's ws-1.
        assert!(store.crashed_plan("ws-1", "bob").tabs.is_empty());
        assert!(store.crashed_plan("ws-2", "alice").tabs.is_empty());

        // Reloading from disk retains alice's snapshot.
        let reloaded = RecoveryStore::new(dir.path());
        assert_eq!(reloaded.crashed_plan("ws-1", "alice").tabs.len(), 1);
        reloaded.clear_scope("ws-1", "alice");
        assert!(reloaded.crashed_plan("ws-1", "alice").tabs.is_empty());
    }
}
