//! ChannelManager — starts per-integration listener tasks and keeps them in
//! sync with the stored config.
//!
//! `start()` spawns a supervisor task that scans all enabled integrations,
//! resolves each token from the secret store, and spawns the appropriate
//! adapter loop. Every ~15s it re-scans; when the enabled set changes (a
//! channel toggled / added / removed in the UI) it cancels the current
//! generation of adapters and respawns — so config edits apply without a
//! daemon restart. A top-level `cancel` flag stops everything on shutdown.
//!
//! An integration whose token can't be read yet (a Keychain read failing
//! right after login/boot, or a token not saved yet) is kept PENDING and
//! retried on every rescan, without restarting the listeners that did start.
//! It used to be skipped for the whole generation — a failed read at daemon
//! start left that channel dead until the integration was edited.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use otto_core::domain::Channel;
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_sessions::SessionManager;
use otto_state::{IntegrationsRepo, SettingsRepo, WorkspacesRepo};
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::bridge::Bridge;
use crate::mirror::Mirror;

const RESCAN_INTERVAL: Duration = Duration::from_secs(15);

type AdapterKey = (String, &'static str);

fn adapter_key(integ: &otto_core::domain::Integration) -> AdapterKey {
    (integ.workspace_id.clone(), integ.channel.as_str())
}

#[cfg(test)]
type GenerationSignature = Vec<(String, String, String)>;

#[cfg(test)]
fn generation_signature(integrations: &[otto_core::domain::Integration]) -> GenerationSignature {
    let mut sig: GenerationSignature = integrations
        .iter()
        .map(|i| {
            (
                i.workspace_id.clone(),
                i.channel.as_str().to_string(),
                i.updated_at.to_rfc3339(),
            )
        })
        .collect();
    sig.sort();
    sig
}

/// One reconciled `(workspace_id, channel)` listener slot. Each running adapter
/// has its own cancel flag so editing or removing one integration only restarts
/// that adapter and leaves every other workspace/channel listener untouched.
struct RunningAdapter {
    channel: Channel,
    updated_at: String,
    cancel: Arc<AtomicBool>,
    /// Inbound token claimed by this running listener (Telegram bot token or
    /// Slack app token) for duplicate-token conflict detection; `None` while
    /// pending/conflicted or for webhook integrations.
    token_key: Option<String>,
    /// True when waiting for a readable token or waiting for a token conflict
    /// to clear; retried on each rescan without restarting healthy listeners.
    pending: bool,
}

/// Pure diff of the current `running` map against `integrations`. Returns
/// `(removed_keys, to_start_integrations)` while cancelling removed/changed
/// adapters in-place so unaffected listeners stay live.
fn diff_adapters(
    running: &mut HashMap<AdapterKey, RunningAdapter>,
    integrations: &[otto_core::domain::Integration],
) -> (Vec<(String, Channel)>, Vec<otto_core::domain::Integration>) {
    let mut desired: HashMap<AdapterKey, &otto_core::domain::Integration> =
        HashMap::with_capacity(integrations.len());
    for integ in integrations {
        desired.insert(adapter_key(integ), integ);
    }

    // 1. Stop and remove adapters that are no longer enabled.
    let mut removed = Vec::new();
    running.retain(|key, entry| {
        if desired.contains_key(key) {
            true
        } else {
            entry.cancel.store(true, Ordering::Relaxed);
            removed.push((key.0.clone(), entry.channel));
            false
        }
    });

    // 2. Collect integrations that are new, updated, or still pending;
    //    cancel the previous instance only when its `updated_at` changed.
    let mut to_start = Vec::new();
    let mut desired_sorted: Vec<&otto_core::domain::Integration> = integrations.iter().collect();
    desired_sorted.sort_by(|a, b| {
        a.workspace_id
            .cmp(&b.workspace_id)
            .then_with(|| a.channel.as_str().cmp(b.channel.as_str()))
    });
    for integ in desired_sorted {
        let key = adapter_key(integ);
        let sig = integ.updated_at.to_rfc3339();
        match running.get(&key) {
            Some(entry) if entry.updated_at == sig && !entry.pending => {
                // Unchanged and actively running: keep alive!
            }
            Some(_) => {
                if let Some(old) = running.remove(&key) {
                    old.cancel.store(true, Ordering::Relaxed);
                }
                to_start.push(integ.clone());
            }
            None => {
                to_start.push(integ.clone());
            }
        }
    }

    (removed, to_start)
}

/// Tokens an inbound listener needs, or why it can't start yet.
#[derive(Debug, Clone, PartialEq)]
enum ListenerTokens {
    Telegram {
        token: String,
    },
    Slack {
        bot_token: String,
        app_token: String,
    },
    /// Request-driven channel (webhook): nothing to spawn.
    None,
}

/// Read one secret; a read error and "not saved" are both "not ready yet"
/// (retried on the next rescan), but logged differently. The `Err` is the
/// user-facing reason shown on the Channels page (`health::waiting_for_token`).
fn read_secret(
    secrets: &dyn SecretStore,
    key: &str,
    ws: &str,
    what: &str,
) -> Result<String, String> {
    match secrets.get(key) {
        Ok(Some(t)) if !t.is_empty() => Ok(t),
        Ok(_) => {
            warn!(workspace = %ws, "{what} missing — will retry on the next rescan");
            Err(format!("{what} is not saved"))
        }
        Err(e) => {
            warn!(workspace = %ws, "{what} could not be read ({e}) — will retry on the next rescan");
            Err(format!(
                "{what} could not be read from the Keychain yet — retrying every {}s",
                RESCAN_INTERVAL.as_secs()
            ))
        }
    }
}

/// Resolve an integration's listener tokens. `Err` = not ready yet (why).
fn resolve_tokens(
    secrets: &dyn SecretStore,
    integ: &otto_core::domain::Integration,
) -> Result<ListenerTokens, String> {
    let ws = integ.workspace_id.as_str();
    match integ.channel {
        Channel::Telegram => {
            let token = read_secret(
                secrets,
                &format!("chan-bot-{ws}-telegram"),
                ws,
                "Telegram bot token",
            )?;
            Ok(ListenerTokens::Telegram { token })
        }
        Channel::Slack => {
            let bot_token = read_secret(
                secrets,
                &format!("chan-bot-{ws}-slack"),
                ws,
                "Slack bot token (xoxb-…)",
            )?;
            let app_token = read_secret(
                secrets,
                &format!("chan-app-{ws}-slack"),
                ws,
                "Slack app token (xapp-…, needed for Socket Mode)",
            )?;
            Ok(ListenerTokens::Slack {
                bot_token,
                app_token,
            })
        }
        Channel::Webhook => Ok(ListenerTokens::None),
    }
}

/// [`resolve_tokens`] for every integration, off the runtime: Keychain reads
/// can block (a locked keychain, a prompt), so the whole batch runs as ONE
/// blocking-pool task instead of parking a tokio worker per secret.
async fn resolve_all_tokens(
    secrets: &Arc<dyn SecretStore>,
    integrations: &[otto_core::domain::Integration],
) -> Vec<Result<ListenerTokens, String>> {
    let secrets = Arc::clone(secrets);
    let list = integrations.to_vec();
    let n = list.len();
    tokio::task::spawn_blocking(move || {
        list.iter()
            .map(|i| resolve_tokens(secrets.as_ref(), i))
            .collect()
    })
    .await
    .unwrap_or_else(|e| vec![Err(format!("token read task failed: {e}")); n])
}

/// Run a Slack / Telegram listener under [`otto_core::supervise`] (SF-07).
/// `run` only returns on cancel, so the one way out is a panic while handling
/// an inbound message: before, that ended the bridge for good while Settings →
/// Channels still said "connected". Supervised, a panic restarts it with
/// backoff, and the restart first reports `reconnecting` on the SAME health
/// generation (a superseded generation's update is a no-op). A run whose
/// generation was cancelled meanwhile does not come back.
fn spawn_listener<S, F, Fut>(
    name: &'static str,
    cancel: Arc<AtomicBool>,
    health: crate::health::Health,
    state: S,
    run: F,
) -> JoinHandle<()>
where
    S: Clone + Send + 'static,
    F: Fn(S, Arc<AtomicBool>, crate::health::Health) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let first = Arc::new(AtomicBool::new(true));
    let run = Arc::new(run);
    otto_core::supervise::spawn(
        name,
        (state, cancel, health, first),
        move |(state, cancel, health, first)| {
            let run = Arc::clone(&run);
            async move {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if !first.swap(false, Ordering::Relaxed) {
                    health.reconnecting("the listener stopped unexpectedly; restarting");
                }
                run(state, cancel, health).await;
            }
        },
    )
}

/// The `(workspace, channel)` keys of the listener-backed integrations in
/// `integrations` (webhooks have no listener, so no health entry).
#[cfg(test)]
fn listener_keys(integrations: &[otto_core::domain::Integration]) -> Vec<(String, Channel)> {
    integrations
        .iter()
        .filter(|i| i.channel != Channel::Webhook)
        .map(|i| (i.workspace_id.clone(), i.channel))
        .collect()
}

/// Handle returned by `ChannelManager::start`. Keep it alive for the process
/// lifetime; dropping it sets the cancel flag and stops the supervisor.
pub struct ChannelHandle {
    cancel: Arc<AtomicBool>,
    /// Wakes the sleeping supervisor on shutdown (`notify_one` keeps a permit,
    /// so a shutdown racing the flag check is never lost).
    wake: Arc<Notify>,
    _supervisor: JoinHandle<()>,
}

impl ChannelHandle {
    /// Signal the supervisor + all listener tasks to stop (best-effort).
    pub fn shutdown(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }
}

impl Drop for ChannelHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Wires together the repos, secrets store and session manager to drive
/// channel integrations.
pub struct ChannelManager {
    pub manager: Arc<SessionManager>,
    pub workspaces: WorkspacesRepo,
    pub integrations: IntegrationsRepo,
    pub settings: SettingsRepo,
    pub secrets: Arc<dyn SecretStore>,
    pub root_user_id: String,
    admission: crate::admission::InboundAdmission,
    /// Daemon event bus (the same one the WS subscribes to). The proactive
    /// self-improvement notifier subscribes to this; `None` disables it.
    pub events: Option<broadcast::Sender<Event>>,
    /// Optional hook: after a channel interaction finishes, run self-improvement
    /// on it and reply in-thread. Injected by otto-server (owns the engine).
    pub improver: Option<Arc<dyn crate::mirror::InteractionImprover>>,
    /// Optional hook: a structured `Action: Workflow` message starts a workflow
    /// run. Injected by otto-server (owns the workflow engine).
    pub workflow_trigger: Option<Arc<dyn crate::workflow_trigger::WorkflowChatTrigger>>,
}

impl ChannelManager {
    pub fn new(
        manager: Arc<SessionManager>,
        workspaces: WorkspacesRepo,
        integrations: IntegrationsRepo,
        settings: SettingsRepo,
        secrets: Arc<dyn SecretStore>,
        root_user_id: String,
        events: Option<broadcast::Sender<Event>>,
    ) -> Self {
        Self {
            manager,
            workspaces,
            integrations,
            settings,
            secrets,
            root_user_id,
            admission: Default::default(),
            events,
            improver: None,
            workflow_trigger: None,
        }
    }

    /// Share the daemon budget with the separately constructed webhook bridge.
    pub fn with_admission(mut self, admission: crate::admission::InboundAdmission) -> Self {
        self.admission = admission;
        self
    }

    /// Wire the workflow-command hook (otto-server provides the implementation).
    pub fn with_workflow_trigger(
        mut self,
        trigger: Arc<dyn crate::workflow_trigger::WorkflowChatTrigger>,
    ) -> Self {
        self.workflow_trigger = Some(trigger);
        self
    }

    /// Wire the self-improvement-on-interaction hook (otto-server provides the
    /// implementation; `None` leaves the mirror unchanged).
    pub fn with_improver(mut self, improver: Arc<dyn crate::mirror::InteractionImprover>) -> Self {
        self.improver = Some(improver);
        self
    }

    /// Start the supervisor. Returns immediately; adapters run in the
    /// background and stay in sync with the config until the handle is dropped.
    pub async fn start(self) -> ChannelHandle {
        let cancel = Arc::new(AtomicBool::new(false));

        // Spawn the proactive self-improvement notifier alongside the adapter
        // supervisor (opt-in, gated inside on `channels.notify_self_improvement`).
        // It shares the top-level cancel flag so it stops on shutdown.
        if let Some(events) = &self.events {
            crate::improve_notify::spawn(
                events.subscribe(),
                self.integrations.clone(),
                self.settings.clone(),
                Arc::clone(&self.secrets),
                Arc::clone(&cancel),
            );
            info!("channel manager: self-improvement notifier started (opt-in)");
        }

        let wake = Arc::new(Notify::new());
        let supervisor = tokio::spawn(self.supervise(Arc::clone(&cancel), Arc::clone(&wake)));
        ChannelHandle {
            cancel,
            wake,
            _supervisor: supervisor,
        }
    }

    /// Re-scan loop: reconcile per-`(workspace_id, channel)` adapters so
    /// editing, adding, or disabling one integration never restarts unaffected
    /// listeners (Codex #169).
    async fn supervise(self, cancel: Arc<AtomicBool>, wake: Arc<Notify>) {
        // Shared mirror + bridge survive across adapter restarts so an in-flight
        // session keeps its channel mapping when an adapter is respawned.
        let mirror = Mirror::new_with_improver(Arc::clone(&self.manager), self.improver.clone());
        let bridge = Bridge::new_with_workflow_trigger(
            Arc::clone(&self.manager),
            self.workspaces.clone(),
            self.settings.clone(),
            Arc::clone(&mirror),
            self.root_user_id.clone(),
            self.workflow_trigger.clone(),
            self.admission.clone(),
        );

        let mut running: HashMap<AdapterKey, RunningAdapter> = HashMap::new();

        loop {
            if cancel.load(Ordering::Relaxed) {
                for entry in running.values() {
                    entry.cancel.store(true, Ordering::Relaxed);
                }
                return;
            }

            let integrations = match self.integrations.list_all_enabled().await {
                Ok(list) => list,
                Err(e) => {
                    warn!("channel manager: failed to load integrations; retaining current listeners: {e}");
                    // A failed read is not an explicit empty configuration.
                    // Preserve healthy listeners and retry on the usual timer.
                    tokio::select! {
                        _ = tokio::time::sleep(RESCAN_INTERVAL) => {}
                        _ = wake.notified() => {}
                    }
                    continue;
                }
            };

            let (removed, to_start) = diff_adapters(&mut running, &integrations);
            for (ws, ch) in removed {
                if ch != Channel::Webhook {
                    crate::health::remove(&ws, ch);
                }
            }

            if !to_start.is_empty() {
                let mut listening: HashSet<String> = running
                    .values()
                    .filter_map(|e| e.token_key.clone())
                    .collect();
                let tokens = resolve_all_tokens(&self.secrets, &to_start).await;
                let started =
                    self.spawn_adapters(&to_start, tokens, &bridge, &mut running, &mut listening);
                if started > 0 {
                    let active = running
                        .values()
                        .filter(|e| !e.pending && e.token_key.is_some())
                        .count();
                    info!("channel manager: started {started} adapter(s) ({active} active total)");
                }
            }

            // One timer per rescan; shutdown wakes it (was 500 ms slices).
            // The loop head then stops the adapters and returns.
            tokio::select! {
                _ = tokio::time::sleep(RESCAN_INTERVAL) => {}
                _ = wake.notified() => {}
            }
        }
    }

    /// Spawn individual adapter tasks for the new/changed/pending integrations,
    /// each with its own cancel flag. Returns how many listener tasks started.
    fn spawn_adapters(
        &self,
        integrations: &[otto_core::domain::Integration],
        resolved: Vec<Result<ListenerTokens, String>>,
        bridge: &Arc<Bridge>,
        running: &mut HashMap<AdapterKey, RunningAdapter>,
        listening: &mut HashSet<String>,
    ) -> usize {
        let mut count = 0;
        for (integ, tokens) in integrations.iter().zip(resolved) {
            let key = adapter_key(integ);
            let channel = integ.channel;
            let updated_at = integ.updated_at.to_rfc3339();
            let ws_id = integ.workspace_id.clone();
            let tokens = match tokens {
                Ok(t) => t,
                Err(why) => {
                    crate::health::waiting_for_token(&ws_id, channel, &why);
                    running.insert(
                        key,
                        RunningAdapter {
                            channel,
                            updated_at,
                            cancel: Arc::new(AtomicBool::new(false)),
                            token_key: None,
                            pending: true,
                        },
                    );
                    continue;
                }
            };
            let integ = integ.clone();
            if crate::bridge::open_to_everyone(&integ) {
                // Loud on every start: anyone who can message this bot drives
                // an agent session as the owner (review S5-02). Kept only for
                // integrations configured before the allow-list was required.
                warn!(
                    workspace = %ws_id,
                    channel = channel.as_str(),
                    "channel OPEN TO EVERYONE: blank allowed_users with open_to_all — any sender \
                     can drive an agent session; set an allow-list in Settings → Channels"
                );
            }
            match tokens {
                ListenerTokens::Telegram { token } => {
                    if !listening.insert(token.clone()) {
                        warn!(
                            workspace = %ws_id,
                            "telegram: bot token already polled by another enabled workspace, skipping (disable one of them)"
                        );
                        crate::health::conflict(
                            &ws_id,
                            Channel::Telegram,
                            "This bot token is already polled by another enabled workspace — disable one of them.",
                        );
                        running.insert(
                            key,
                            RunningAdapter {
                                channel,
                                updated_at,
                                cancel: Arc::new(AtomicBool::new(false)),
                                token_key: None,
                                pending: true,
                            },
                        );
                        continue;
                    }
                    info!(workspace = %ws_id, "starting Telegram listener");
                    count += 1;
                    let c = Arc::new(AtomicBool::new(false));
                    let b = Arc::clone(bridge);
                    let h = crate::health::Health::begin(&ws_id, Channel::Telegram);
                    running.insert(
                        key,
                        RunningAdapter {
                            channel,
                            updated_at,
                            cancel: Arc::clone(&c),
                            token_key: Some(token.clone()),
                            pending: false,
                        },
                    );
                    spawn_listener(
                        "channels-telegram-listener",
                        c,
                        h,
                        (integ, token, b),
                        |(integ, token, b), c, h| crate::telegram::run(integ, token, b, c, h),
                    );
                }
                ListenerTokens::Slack {
                    bot_token,
                    app_token,
                } => {
                    if !listening.insert(app_token.clone()) {
                        warn!(
                            workspace = %ws_id,
                            "slack: app token already connected for another enabled workspace, skipping (Slack would split events between them; disable one)"
                        );
                        crate::health::conflict(
                            &ws_id,
                            Channel::Slack,
                            "This Slack app token is already connected for another enabled workspace — Slack would split messages between them. Disable one of them.",
                        );
                        running.insert(
                            key,
                            RunningAdapter {
                                channel,
                                updated_at,
                                cancel: Arc::new(AtomicBool::new(false)),
                                token_key: None,
                                pending: true,
                            },
                        );
                        continue;
                    }
                    info!(workspace = %ws_id, "starting Slack Socket Mode listener");
                    count += 1;
                    let c = Arc::new(AtomicBool::new(false));
                    let b = Arc::clone(bridge);
                    let h = crate::health::Health::begin(&ws_id, Channel::Slack);
                    running.insert(
                        key,
                        RunningAdapter {
                            channel,
                            updated_at,
                            cancel: Arc::clone(&c),
                            token_key: Some(app_token.clone()),
                            pending: false,
                        },
                    );
                    spawn_listener(
                        "channels-slack-listener",
                        c,
                        h,
                        (integ, bot_token, app_token, b),
                        |(integ, bot_token, app_token, b), c, h| {
                            crate::slack::run(integ, bot_token, app_token, b, c, h)
                        },
                    );
                }
                // Webhooks are request-driven (the inbound HTTP route calls the
                // bridge directly), so the supervisor spawns no listener for them.
                ListenerTokens::None => {
                    running.insert(
                        key,
                        RunningAdapter {
                            channel,
                            updated_at,
                            cancel: Arc::new(AtomicBool::new(false)),
                            token_key: None,
                            pending: false,
                        },
                    );
                }
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use otto_core::domain::Integration;

    #[tokio::test]
    async fn a_panicking_listener_is_restarted_and_reports_reconnecting() {
        use crate::health::{snapshot, Health, ListenerState};
        use std::sync::atomic::AtomicU32;
        const WS: &str = "ws_sf07_supervised";
        let ws = WS;
        let runs = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let h = Health::begin(ws, Channel::Telegram);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let task = spawn_listener(
            "test-listener",
            Arc::clone(&cancel),
            h,
            (Arc::clone(&runs), Arc::clone(&seen)),
            |(runs, seen), cancel, h| async move {
                let n = runs.fetch_add(1, Ordering::SeqCst);
                seen.lock().unwrap().push(snapshot(WS)[0].state);
                if n == 0 {
                    h.connected();
                    panic!("bad inbound payload");
                }
                // Second generation: stays up until cancelled.
                while !cancel.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            },
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while runs.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            runs.load(Ordering::SeqCst),
            2,
            "the listener was not restarted after a panic"
        );
        // The restart left the stale "connected" before running again.
        assert_eq!(
            *seen.lock().unwrap(),
            vec![ListenerState::Connecting, ListenerState::Reconnecting]
        );
        cancel.store(true, Ordering::Relaxed);
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
    }

    fn integration(channel: Channel, updated_at: chrono::DateTime<Utc>) -> Integration {
        Integration {
            workspace_id: "ws_1".to_string(),
            channel,
            enabled: true,
            allowed_users: String::new(),
            open_to_all: false,
            agent_reply: true,
            reply_instructions: String::new(),
            channel_id: String::new(),
            preferred_cli: String::new(),
            has_bot_token: true,
            has_app_token: channel == Channel::Slack,
            updated_at,
        }
    }

    #[test]
    fn generation_signature_changes_when_integration_is_updated() {
        let old = vec![integration(
            Channel::Slack,
            Utc.with_ymd_and_hms(2026, 6, 13, 8, 0, 0).unwrap(),
        )];
        let new = vec![integration(
            Channel::Slack,
            Utc.with_ymd_and_hms(2026, 6, 13, 8, 1, 0).unwrap(),
        )];

        assert_ne!(generation_signature(&old), generation_signature(&new));
    }

    /// Fails every read until `ready` is set, then serves the tokens — a
    /// Keychain that isn't available yet right after login/boot.
    struct FlakyStore {
        ready: AtomicBool,
    }
    impl SecretStore for FlakyStore {
        fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
            if !self.ready.load(Ordering::Relaxed) {
                return Err(otto_core::Error::Internal("keychain not available".into()));
            }
            Ok(Some(format!("tok-{key}")))
        }
        fn put(&self, _key: &str, _value: &str) -> otto_core::Result<()> {
            Ok(())
        }
        fn delete(&self, _key: &str) -> otto_core::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_unreadable_token_is_not_ready_then_resolves_once_readable() {
        let store = FlakyStore {
            ready: AtomicBool::new(false),
        };
        let slack = integration(
            Channel::Slack,
            Utc.with_ymd_and_hms(2026, 9, 29, 8, 0, 0).unwrap(),
        );
        // First scan (daemon start, Keychain not ready): not ready → pending,
        // with a reason the Channels page can show.
        let why = resolve_tokens(&store, &slack).unwrap_err();
        assert!(why.contains("Keychain"), "{why}");
        // A later rescan: the same integration now resolves.
        store.ready.store(true, Ordering::Relaxed);
        assert_eq!(
            resolve_tokens(&store, &slack),
            Ok(ListenerTokens::Slack {
                bot_token: "tok-chan-bot-ws_1-slack".into(),
                app_token: "tok-chan-app-ws_1-slack".into(),
            })
        );
        let hook = integration(
            Channel::Webhook,
            Utc.with_ymd_and_hms(2026, 9, 29, 8, 0, 0).unwrap(),
        );
        assert_eq!(resolve_tokens(&store, &hook), Ok(ListenerTokens::None));
        assert_eq!(
            listener_keys(&[slack.clone(), hook]),
            vec![("ws_1".to_string(), Channel::Slack)],
            "webhooks have no listener health"
        );
    }

    #[test]
    fn diff_adapters_restarts_only_changed_or_removed_channel() {
        let t0 = Utc.with_ymd_and_hms(2026, 10, 1, 8, 0, 0).unwrap();
        let t1 = Utc.with_ymd_and_hms(2026, 10, 1, 8, 5, 0).unwrap();
        let slack = integration(Channel::Slack, t0);
        let tg = integration(Channel::Telegram, t0);

        let slack_cancel = Arc::new(AtomicBool::new(false));
        let tg_cancel = Arc::new(AtomicBool::new(false));
        let mut running = HashMap::new();
        running.insert(
            adapter_key(&slack),
            RunningAdapter {
                channel: Channel::Slack,
                updated_at: t0.to_rfc3339(),
                cancel: Arc::clone(&slack_cancel),
                token_key: Some("xapp-1".into()),
                pending: false,
            },
        );
        running.insert(
            adapter_key(&tg),
            RunningAdapter {
                channel: Channel::Telegram,
                updated_at: t0.to_rfc3339(),
                cancel: Arc::clone(&tg_cancel),
                token_key: Some("tg-1".into()),
                pending: false,
            },
        );

        // Update Telegram only: Slack stays alive and uncancelled.
        let tg_updated = integration(Channel::Telegram, t1);
        let (removed, to_start) = diff_adapters(&mut running, &[slack.clone(), tg_updated]);
        assert!(removed.is_empty());
        assert_eq!(to_start.len(), 1);
        assert_eq!(to_start[0].channel, Channel::Telegram);
        assert!(!slack_cancel.load(Ordering::Relaxed));
        assert!(tg_cancel.load(Ordering::Relaxed));
        assert!(running.contains_key(&adapter_key(&slack)));

        // Remove Slack: cancelled and reported in removed.
        let (removed2, to_start2) = diff_adapters(&mut running, &[]);
        assert_eq!(removed2, vec![("ws_1".to_string(), Channel::Slack)]);
        assert!(to_start2.is_empty());
        assert!(slack_cancel.load(Ordering::Relaxed));
    }
}
