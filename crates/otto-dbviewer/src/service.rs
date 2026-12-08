//! `DbViewerService` — the orchestration layer behind the HTTP routes.
//!
//! Resolves a stored connection profile + keychain secret into a
//! [`ResolvedConfig`], establishes an SSH tunnel when configured (rewriting the
//! endpoint to the local forward), dispatches to the engine [`Driver`], and
//! records query history.
//!
//! For speed, both layers are cached across calls: each driver keeps a
//! per-`cache_key` connection cache, and this service keeps the SSH tunnel
//! alive in [`DbViewerService::tunnels`] instead of re-spawning an `ssh` child
//! every operation. A cached tunnel keeps a stable local port, which keeps the
//! driver's `cache_key` (host:port-derived) stable, which keeps the driver's
//! cached connection valid — the two caches compose.

mod changes;
mod completion;
pub mod ide_watch;
mod meta_cache;
mod metadata;
mod multirun;
mod persistence;
pub mod process_list;
mod read_only_guard;
mod validation;

use meta_cache::{GraphCache, TtlCache};

#[cfg(test)]
use persistence::{ensure_widget_statement, widget_request};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt as _};

use crate::resource_cache::{Lifecycle, ResourceCache};
use otto_core::domain::Connection;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::{ConnectionsRepo, DbExplorerRepo};
use serde_json::Value;

use crate::config::{self};
use crate::driver::Driver;
use crate::registry::Registry;
/// The refusal for a guarded write an agent credential "confirmed" (S6-304).
pub(crate) const AGENT_CONFIRM_REFUSED: &str =
    "an agent session's credential cannot confirm a write to a production / read-only \
     connection — a person signed in to Otto must run it";

/// `confirm_write` as a PERSON asserted it: the flag is a body field the
/// client sets, so a non-human credential (an agent session's own token, a
/// session MCP credential) never counts as having confirmed (S6-304). Outside
/// an HTTP request (no request credential — e.g. a spawned task that did not
/// carry it) nobody confirmed: it fails closed.
pub(crate) fn person_confirmed(confirm_write: bool) -> bool {
    confirm_write && !otto_core::auth::request_is_agent()
}

/// The connection setting(s) that lift a write-guard, for a refusal an agent
/// cannot confirm past: `read_only` and a `Prod` environment each guard.
fn guard_setting_hint(conn: &Connection) -> &'static str {
    match (conn.read_only, conn.environment.is_production()) {
        (true, true) => "turn off Read-only and set an environment other than Production",
        (true, false) => "turn off Read-only",
        _ => "set an environment other than Production",
    }
}

#[cfg(test)]
mod person_confirm_tests {
    use otto_core::auth::{with_request_credential, RequestCredential};

    #[tokio::test]
    async fn an_agent_credential_never_confirms_a_guarded_write() {
        assert!(
            !super::person_confirmed(true),
            "no request credential: nobody confirmed (fails closed)"
        );
        assert!(!super::person_confirmed(false));
        let agent = RequestCredential {
            agent: true,
            root_withheld: true,
        };
        assert!(!with_request_credential(agent, async { super::person_confirmed(true) }).await);
        let human = RequestCredential::default();
        assert!(with_request_credential(human, async { super::person_confirmed(true) }).await);
    }
}

#[cfg(test)]
use crate::types::QueryHandle;
use crate::types::{
    statement_is_write, CancelToken, Capabilities, CompletionContext, CompletionResponse,
    DbQueryPlan, Engine, GraphColumn, GraphEdge, GraphTable, NodeKind, NodePath, ObjectDetail,
    ObjectSearchReq, ObjectSearchResult, QueryRequest, QueryResult, QueryStatus, ResolvedConfig,
    SchemaGraph, SchemaNode, TestResult,
};
use otto_core::redact;
use otto_ssh::SshTunnel;

/// Stable marker prefixed to the write-gate rejection message so the UI can
/// recognise it (and prompt for a typed confirmation) without string-matching
/// prose. The text after it stays human-readable.
pub const WRITE_BLOCKED_PREFIX: &str = "write_blocked: ";

/// Stable marker prefixed to the **MCP read-only** rejection message. Distinct
/// from [`WRITE_BLOCKED_PREFIX`] because there is no confirm path here — the
/// read-only MCP query endpoint refuses writes outright, regardless of the
/// connection's write-guard, so an agent-supplied statement can never mutate data.
pub const MCP_READ_ONLY_PREFIX: &str = "mcp_read_only: ";

/// Stable marker prefixed to the refusal of a write on a connection marked
/// Read-only (403). Unlike [`WRITE_BLOCKED_PREFIX`] there is no confirm path:
/// only turning the setting off allows a write (see `read_only_guard`).
pub const READ_ONLY_CONNECTION_PREFIX: &str = "read_only_connection: ";

/// Stable marker prefixed to the rejection of a [`QueryRequest::read_only`]
/// request (a UI run an agent asked for) whose statement is a write/DDL.
/// Distinct from [`MCP_READ_ONLY_PREFIX`] (no human in that loop) and from
/// [`WRITE_BLOCKED_PREFIX`] (a guarded connection; a typed confirm lifts it):
/// here the UI asks the human, then re-runs WITHOUT `read_only`.
pub const READ_ONLY_PREFIX: &str = "read_only: ";

/// Hard ceiling on rows a read-only MCP query may return, applied server-side
/// regardless of the request (the `ottod mcp-tools` process caps again before the
/// rows reach the agent transcript). Keeps a runaway `SELECT *` from flooding an
/// agent's context.
pub const MCP_MAX_ROWS: usize = 200;

/// Characters of one cell an agent receives; a longer value (text, or JSON
/// serialized) is cut there with a marker naming its true length, so one
/// TEXT / JSON column cannot fill the model's context. The agent reads the
/// rest with `SUBSTRING`.
pub const MCP_CELL_CHARS: usize = 500;

fn clip_cells(res: &mut QueryResult, cap: usize) {
    let sets =
        std::iter::once(&mut res.rows).chain(res.more_results.iter_mut().map(|r| &mut r.rows));
    for cell in sets.flatten().flatten() {
        let text = match cell {
            Value::String(s) if s.len() > cap => std::mem::take(s),
            Value::Array(_) | Value::Object(_) => match cell.to_string() {
                json if json.len() > cap => json,
                _ => continue,
            },
            _ => continue,
        };
        let total = text.chars().count();
        *cell = Value::String(match text.char_indices().nth(cap) {
            Some((cut, _)) => format!("{}… [{total} chars total]", &text[..cut]),
            None => text,
        });
    }
}

/// Server-side time limit of an agent's read-only query (`/db/mcp-query`),
/// below the MCP bridge's own call budget (≥ 20 s): the engine stops the
/// statement itself (MySQL `MAX_EXECUTION_TIME`, Postgres `statement_timeout`,
/// ClickHouse `max_execution_time`, the Redis/Mongo client deadline) instead
/// of running on after the bridge gave up — the inline MCP path has no cancel.
pub const MCP_QUERY_TIMEOUT_MS: u64 = 15_000;

/// The timeout an MCP read-only query runs with: the caller's, clamped to
/// [`MCP_QUERY_TIMEOUT_MS`]; absent or `0` ("no limit") is the cap itself.
pub fn mcp_query_timeout_ms(requested: Option<u64>) -> u64 {
    match requested {
        Some(ms) if ms > 0 => ms.min(MCP_QUERY_TIMEOUT_MS),
        _ => MCP_QUERY_TIMEOUT_MS,
    }
}

/// Recursively PII-mask a result's cells in place (via `otto_core::redact`) and
/// flag it `masked`, including every later result set in a multi-statement
/// batch's `more_results` — so an unmasked cell never leaks just because it was
/// produced by the 2nd+ statement.
fn mask_result(res: &mut QueryResult) {
    for row in &mut res.rows {
        for cell in row.iter_mut() {
            *cell = redact::redact_json(cell).value;
        }
    }
    res.masked = true;
    for more in &mut res.more_results {
        mask_result(more);
    }
}

/// The MCP read-only policy gate: decide whether `statement` may run over the
/// read-only MCP query path for `engine`. Pure (no I/O) so it is unit-tested
/// exhaustively without a database. Returns:
/// - `Err(Invalid)` for an empty statement,
/// - `Err(Forbidden)` when the statement is classified as a write/DDL (reusing the
///   conservative [`statement_is_write`] classifier — unknown counts as a write),
/// - `Ok(())` for a recognised read.
///
/// This classification is the FIRST of two barriers, never the only one: it
/// splits with the engine's own lexer and (MySQL/PostgreSQL) requires a
/// parser-proven read, and [`DbViewerService::run_read_only`] then executes
/// whatever passes in the engine's native read-only mode, so a statement the
/// classifier misjudges still cannot change data.
pub fn ensure_read_only(engine: Engine, statement: &str) -> Result<()> {
    classify_read_only(
        engine,
        statement,
        MCP_READ_ONLY_PREFIX,
        "only read-only statements may run over MCP",
    )
}

/// The same gate as [`ensure_read_only`] for a [`QueryRequest::read_only`]
/// request, tagged [`READ_ONLY_PREFIX`] so the UI can tell "the agent's
/// statement writes — ask the human" apart from the MCP and write-guard refusals.
pub fn ensure_read_only_request(engine: Engine, statement: &str) -> Result<()> {
    classify_read_only(
        engine,
        statement,
        READ_ONLY_PREFIX,
        "this run was requested read-only",
    )
}

/// Shared body of the read-only gates: `prefix` is the stable marker, `why`
/// the human-readable reason that leads the write/DDL refusal.
fn classify_read_only(engine: Engine, statement: &str, prefix: &str, why: &str) -> Result<()> {
    if statement.trim().is_empty() {
        return Err(Error::Invalid("empty statement".into()));
    }
    if statement_is_write(engine, statement) {
        let detail = (engine == Engine::Mongodb)
            .then(|| crate::types::mongo_unverified_reason(statement))
            .flatten()
            .unwrap_or_else(|| "this statement is classified as a write/DDL".into());
        return Err(Error::Forbidden(format!("{prefix}{why}; {detail}")));
    }
    if engine == Engine::Redis && crate::types::redis_uses_keys(statement) {
        return Err(Error::Forbidden(format!(
            "{prefix}KEYS blocks the Redis server while it scans every key; \
             use SCAN with MATCH and COUNT instead"
        )));
    }
    Ok(())
}

/// The export gate (S16-303): an export re-runs its statement, so only a
/// read may be exported, on every connection. Tagged [`READ_ONLY_PREFIX`]
/// like a read-only run; the UI explains that export re-runs the statement.
pub fn ensure_export_read_only(engine: Engine, statement: &str) -> Result<()> {
    classify_read_only(
        engine,
        statement,
        READ_ONLY_PREFIX,
        "an export re-runs the statement, so it must be a read",
    )
}

/// Set the server-derived `__read_only_execution` flag on resolved driver
/// params (config parsing strips `__` keys from stored params, and the flag
/// is excluded from the pool cache key).
fn force_read_only_execution(params: &mut Value) {
    if !params.is_object() {
        *params = Value::Object(serde_json::Map::new());
    }
    if let Some(map) = params.as_object_mut() {
        map.insert("__read_only_execution".into(), Value::Bool(true));
    }
}

/// Evict cached SSH tunnels idle longer than this — dropping them kills the
/// `ssh` child via `SshTunnel::Drop`. Enforced both lazily (on the next
/// `resolve`) and by a background reaper (`reap_idle`) so an idle daemon doesn't
/// keep an orphaned `ssh` child alive indefinitely. Conservative window: a
/// reconnect on the next query after a long idle is transparent to the user.
const TUNNEL_IDLE_TTL: Duration = Duration::from_secs(30 * 60);

/// Hard cap on an import file's size. The whole file is read into RAM and the
/// parse + INSERT-rendering pipeline holds several transformed copies of it, so
/// this bounds worst-case daemon memory for `import_from_path` at a few × this.
const IMPORT_MAX_BYTES: u64 = 100 * 1024 * 1024;

/// `INSERT INTO <table> FORMAT <fmt>` for a streamed ClickHouse import; the
/// table is quoted like the batched-insert path's.
fn clickhouse_insert(table: &str, format: crate::import::ImportFormat) -> String {
    format!(
        "INSERT INTO {} FORMAT {}",
        crate::import::SqlFlavor::Clickhouse.ident(table),
        format.clickhouse_format()
    )
}

/// Table cap for [`DbViewerService::schema_context`] — the COMPLETE schema fed to
/// the DB Assistant agent. Generous (a model wants the whole picture) but bounded:
/// each table is one `object_detail` round-trip, so a runaway schema with tens of
/// thousands of tables can't stall the assist's seed step.
const SCHEMA_CONTEXT_MAX_TABLES: usize = 300;

/// A cached SSH tunnel kept alive between operations.
#[derive(Clone)]
struct CachedTunnel {
    tunnel: Arc<SshTunnel>,
    last_used: Arc<std::sync::Mutex<Instant>>,
}
#[derive(Default)]
struct ConnectionLifecycle {
    token: Lifecycle,
    closing: Option<tokio::sync::watch::Sender<bool>>,
}
struct CloseCompletion {
    registry: Arc<std::sync::Mutex<HashMap<Id, ConnectionLifecycle>>>,
    conn_id: Id,
    token: Lifecycle,
    done: tokio::sync::watch::Sender<bool>,
}
impl Drop for CloseCompletion {
    fn drop(&mut self) {
        if let Some(state) = self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&self.conn_id)
        {
            if state.token.same(&self.token) {
                *state = ConnectionLifecycle::default();
            }
        }
        self.done.send_replace(true);
    }
}

/// One in-flight, cancellable query. Holds the engine-native handle slot (filled
/// by the driver once it knows the backend connection id / `query_id`) plus the
/// connection it ran against, so a cancel can re-resolve a *fresh* connection to
/// that same endpoint and issue the engine-native KILL on it.
#[derive(Clone)]
struct InFlightQuery {
    conn_id: Id,
    user_id: Id,
    resolved: Option<Resolved>,
    token: CancelToken,
    /// The detached execution task (set right after it is spawned; `None` for
    /// inline governed execution). A cancel ABORTS it when the engine has no
    /// native handle — or the native cancel did not end it — so a Stop really
    /// stops Otto's side: a mongosh child is killed (`kill_on_drop`) and no
    /// further statement of a batch is sent.
    abort: Option<tokio::task::AbortHandle>,
    /// When the query was registered. `query_status` reports it as
    /// `elapsed_ms`, so a client that did not start the run itself (an agent's
    /// UI-control run, another window, a reload with an old marker) still shows
    /// the real running time instead of counting from 0.
    started: Instant,
}

impl InFlightQuery {
    /// The `running` status of this in-flight query, with its elapsed time.
    fn running_status(&self) -> QueryStatus {
        QueryStatus {
            status: "running",
            result: None,
            error: None,
            elapsed_ms: Some(u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)),
        }
    }
}

/// How long a cancel waits for an execution to end on its own after an
/// engine-native cancel (so the driver's "interrupted" error is recorded in
/// history like any other outcome) before aborting the task outright.
const CANCEL_GRACE: Duration = Duration::from_secs(2);

/// What a Stop actually achieved. Reported to the client so the UI never says
/// "stopped" about work that is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelStatus {
    /// An engine-native cancel was issued and the execution ended.
    Cancelled,
    /// Otto dropped the execution: its `mongosh` process is killed and no
    /// further statement is sent, but a statement ALREADY sent to the server
    /// (a Mongo write, a Redis command) may still complete there.
    Aborted,
    /// Nothing is running under that id (already finished, or unknown).
    NotRunning,
    /// Still running: the engine has no native cancel for it and the execution
    /// is not one Otto can drop from here.
    NotStoppable,
}

/// Body of `POST …/db/cancel`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CancelOutcome {
    pub status: CancelStatus,
}

mod export_ops;
mod finished;
use finished::{ensure_finished_janitor, FinishedStore};
#[cfg(test)]
use finished::{FINISHED_MAX, FINISHED_MAX_BYTES, FINISHED_TTL};

#[derive(Clone)]
pub struct DbViewerService {
    connections: ConnectionsRepo,
    secrets: Arc<dyn SecretStore>,
    repo: DbExplorerRepo,
    registry: Registry,
    /// Live SSH tunnels, keyed by physical route fingerprint (`route\0<sha256>`),
    /// shared across DB profiles that traverse the exact same bastion + destination
    /// while keeping credentials, pools, and access grants isolated per profile.
    tunnels: Arc<ResourceCache<CachedTunnel>>,
    /// Active `conn_id → tunnel route_key` leases so `close_connection` / config
    /// edits only tear down a physical tunnel once no remaining connection uses it.
    tunnel_routes: Arc<std::sync::Mutex<HashMap<Id, String>>>,
    /// In-flight cancellable queries, keyed by the client's `query_id`. Populated
    /// for the duration of a `run` that carries a `query_id`; a `cancel` request
    /// looks the target up here to issue engine-native cancellation. A plain
    /// `std::sync::Mutex` (held only for the brief map insert/remove/lookup, never
    /// across an await). Tunnel initialization has independent per-key guards.
    in_flight: Arc<std::sync::Mutex<HashMap<String, InFlightQuery>>>,
    /// Outcomes of detached queries that finished with no HTTP waiter left,
    /// keyed by `query_id`, kept for [`FINISHED_TTL`] so the client can
    /// re-attach ([`Self::query_status`]) after navigating away.
    finished: Arc<std::sync::Mutex<FinishedStore>>,
    /// The driver cache key each connection last resolved to. Driver caches are
    /// keyed by [`ResolvedConfig::cache_key`], not connection id, so this map is
    /// what lets the service (a) tear a connection's pool down on an explicit
    /// close ([`Self::close_connection`]) and (b) evict the SUPERSEDED pool when
    /// a config change (password edit, tunnel restart → new local port) rekeys a
    /// connection — previously the old pool leaked for the daemon's lifetime.
    /// Plain `std::sync::Mutex`: held only for map ops, never across an await.
    active_keys: Arc<std::sync::Mutex<HashMap<Id, (Engine, String)>>>,
    lifecycles: Arc<std::sync::Mutex<HashMap<Id, ConnectionLifecycle>>>,
    close_phase_timeout: Duration,
    /// Secrets recently read for COMPLETION, by `secret_ref`, with the read time.
    /// Completion fires once per word typed and each request used to pay a
    /// synchronous Keychain read; within [`COMPLETION_SECRET_TTL`] it reuses
    /// this copy. Only completion inserts entries, but EVERY fresh read of a
    /// cached ref refreshes it, so after a credential change the next ordinary
    /// operation (which always reads fresh) brings completion up to date — it
    /// can never keep resolving an older cache key than the other operations
    /// and flip-flop the tracked pool. Plain `std::sync::Mutex`: map ops only.
    completion_secrets: Arc<std::sync::Mutex<CompletionSecrets>>,
    /// Completion snapshots for ACCESS-ENFORCED connections, built from the
    /// caller's authorized `schema_graph` and keyed by connection id + (user,
    /// schema). Short-lived ([`ENFORCED_COMPLETION_TTL`]); cleared by the
    /// refresh action like the drivers' own caches.
    enforced_completions: Arc<crate::complete::CompletionCache>,
    /// Multi-target / parameterised runs ("Run on…"), retained in memory for
    /// status polling and result fetch (see `service/multirun.rs`).
    multi_runs: Arc<std::sync::Mutex<multirun::MultiRunStore>>,
    /// Built schema graphs with single-flight builds (see [`GraphCache`]).
    graphs: Arc<GraphCache>,
    /// Short-TTL cache for raw `schema_root_with_version` results (filtered per
    /// caller on every read; invalidated on refresh and connection close).
    schema_roots: Arc<TtlCache<(Vec<SchemaNode>, Option<String>)>>,
    /// Short-TTL cache for raw `object_detail` results (filtered per caller on
    /// every read; invalidated on refresh and connection close).
    object_details: Arc<TtlCache<ObjectDetail>>,
}

/// How long an enforced connection's completion snapshot is reused. Short: it
/// reflects one user's grants, which can narrow at any time.
const ENFORCED_COMPLETION_TTL: Duration = Duration::from_secs(60);
/// Tables introspected for an enforced connection's completion snapshot.
const ENFORCED_COMPLETION_MAX_TABLES: usize = 300;
/// Short TTL for server-side metadata caches (`schema_root_with_version`,
/// `object_detail`). Refresh and connection close clear them immediately.
const METADATA_CACHE_TTL: Duration = Duration::from_secs(90);

/// Cadence of the eligibility re-check while a query runs (revocation, policy
/// switch, credential change). Each tick is one access snapshot (2 indexed
/// state reads) on a legacy connection; the full scope rebuild only runs on
/// enforced ones. Was 500 ms with 3+ reads per tick.
const ELIGIBILITY_TICK: Duration = Duration::from_secs(2);
/// Driver client handles (pools, Mongo/Redis/ClickHouse clients) not handed
/// out for this long are dropped by [`DbViewerService::reap_idle`], so an
/// abandoned connection stops heartbeating to a dead tunnel port.
const HANDLE_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a built schema graph (ERD / DB Assistant / enforced completion
/// source) is reused per (connection, credentials, schema). Refresh clears it.
const SCHEMA_GRAPH_TTL: Duration = Duration::from_secs(120);

/// The access state one request needs — the connection row and its access
/// policy — read ONCE and passed down, instead of every helper re-reading
/// them (a legacy Run used to make ~13 state reads; see perf DB-06).
#[derive(Clone)]
struct AccessSnapshot {
    conn: Connection,
    policy: otto_core::access::AccessPolicy,
}

impl AccessSnapshot {
    fn enforced(&self) -> bool {
        self.policy.mode == otto_core::access::AccessMode::Enforced
    }
}

/// How long a Run's pre-execution [`AccessSnapshot`] may stand in for the
/// eligibility check right before the driver call (DB2-06). Short on purpose:
/// it only dedupes the back-to-back read; the in-flight tick and the
/// post-execution check still read fresh.
#[cfg(not(test))]
const PRE_SNAPSHOT_REUSE: Duration = Duration::from_millis(50);
/// Tests lock the dedupe itself (the read budget), not the window: a loaded CI
/// runner must not turn the budget test into a timing test.
#[cfg(test)]
const PRE_SNAPSHOT_REUSE: Duration = Duration::from_secs(10);

/// `secret_ref` → (zeroized secret, read time); see [`DbViewerService::completion_secrets`].
type CompletionSecrets = HashMap<String, (Option<meta_cache::ZeroizedSecret>, Instant)>;

/// How long completion may reuse a secret it read (see
/// [`DbViewerService::completion_secrets`]).
const COMPLETION_SECRET_TTL: Duration = Duration::from_secs(30);

/// Which secret read a [`DbViewerService::resolve_with`] uses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SecretRead {
    /// Always read the store (every ordinary operation).
    Fresh,
    /// Reuse a completion read younger than [`COMPLETION_SECRET_TTL`].
    CompletionCached,
}

/// Removes an in-flight query from the registry when a `run` ends — on success,
/// error, or future-cancellation (the UI dropping the request). RAII so the map
/// never leaks a stale entry that a later cancel could wrongly target.
struct InFlightGuard {
    map: Arc<std::sync::Mutex<HashMap<String, InFlightQuery>>>,
    key: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.map.lock() {
            map.remove(&self.key);
        }
    }
}

/// Decide what (if anything) to cancel for a `(conn_id, query_id)` pair, given a
/// snapshot of the in-flight registry. Returns the engine-native [`QueryHandle`]
/// to KILL, or `None` when there's nothing to do — an unknown/finished query, a
/// query that belongs to a *different* connection (a cancel must not reach across
/// connections), or one whose driver hasn't captured a native handle yet (engine
/// without per-query cancel, or the query hadn't reached the capture point). Pure
/// so the decision logic is unit-testable without live repos.
#[cfg(test)]
fn cancel_handle_for(
    map: &HashMap<String, InFlightQuery>,
    conn_id: &Id,
    query_id: &str,
) -> Option<QueryHandle> {
    let target = map.get(query_id)?;
    if &target.conn_id != conn_id {
        return None;
    }
    target.token.handle()
}

use crate::export::race_import_cancel;
pub use crate::export::SharedQueryStatus;

/// What an import produced — returned to the HTTP handler for its final line.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct ImportCounts {
    pub rows: u64,
    pub batches: u64,
}

/// A driver + endpoint resolved for one operation. The `_tunnel` clone, when
/// present, keeps a reference to the (cached) SSH forward alive for at least
/// the lifetime of this struct; the cache holds the other reference, so the
/// tunnel persists after the operation completes.
struct PreparedResolve {
    conn_id: Id,
    user_id: Id,
    snap: AccessSnapshot,
    driver: Arc<dyn Driver>,
    config: ResolvedConfig,
    ssh: Option<crate::types::SshTunnelConfig>,
    engine: Engine,
    profile_id: Id,
    lifecycle: Lifecycle,
    meta_cache_key: String,
    secret_ref: Option<String>,
    secret_from_cache: bool,
}

#[derive(Clone)]
struct Resolved {
    driver: Arc<dyn Driver>,
    config: ResolvedConfig,
    /// Credential profile selected for this call. Equal to the logical
    /// connection id when the rule uses that connection's own account.
    profile_id: Id,
    /// Access snapshot loaded during resolution so post-fetch checks can reuse
    /// it instead of re-reading SQLite.
    snap: AccessSnapshot,
    /// Stable pre-tunnel cache key (`{conn_id}\0{pre_tunnel_config_key}`) used
    /// by metadata caches (`schema_roots`, `object_details`, `graphs`) so cache
    /// hits avoid SSH tunnel resolution.
    meta_cache_key: String,
    /// Whether the connection's access policy was `Enforced` in the snapshot
    /// loaded by `resolve_with` / `resolve_snap`.
    enforced: bool,
    /// Handle to evict this connection's cached SSH tunnel entry on a transport
    /// socket failure (`connection reset`, `broken pipe`, `unexpected eof`).
    tunnel_evict: Option<(Arc<ResourceCache<CachedTunnel>>, String)>,
    _tunnel: Option<Arc<SshTunnel>>,
    /// Keychain secret reference used to resolve this connection (if any).
    secret_ref: Option<String>,
    /// Whether `secret_ref` was served from the 30 s secret cache (enables 1
    /// transparent fresh-secret retry on auth failure).
    secret_from_cache: bool,
}

use meta_cache::{dead_session, is_transport_socket_failure};

impl DbViewerService {
    /// Live Database Explorer SSH tunnels a daemon restart closes (queries
    /// through them fail; the next one opens a new tunnel).
    pub fn restart_impact(&self) -> Vec<otto_core::restart::ImpactItem> {
        use otto_core::restart::ImpactItem;
        let labels = (
            "Database Explorer SSH tunnel",
            "Database Explorer SSH tunnels",
        );
        let queries = self
            .in_flight
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len();
        vec![
            ImpactItem::new(false, "db_tunnels", labels, self.tunnels.live_len(), vec![]),
            ImpactItem::new(
                false,
                "db_queries",
                ("running database query", "running database queries"),
                queries,
                vec![],
            ),
            ImpactItem::new(
                false,
                "db_multi_runs",
                ("running multi-run", "running multi-runs"),
                self.running_multi_runs(),
                vec![],
            ),
        ]
    }

    pub fn new(
        connections: ConnectionsRepo,
        secrets: Arc<dyn SecretStore>,
        repo: DbExplorerRepo,
    ) -> Self {
        Self {
            connections,
            secrets,
            repo,
            registry: Registry::new(),
            tunnels: Arc::new(ResourceCache::default()),
            tunnel_routes: Arc::new(std::sync::Mutex::new(HashMap::new())),
            lifecycles: Arc::new(std::sync::Mutex::new(HashMap::new())),
            close_phase_timeout: Duration::from_secs(5),
            in_flight: Arc::new(std::sync::Mutex::new(HashMap::new())),
            finished: Arc::new(std::sync::Mutex::new(FinishedStore::default())),
            active_keys: Arc::new(std::sync::Mutex::new(HashMap::new())),
            completion_secrets: Arc::new(std::sync::Mutex::new(HashMap::new())),
            enforced_completions: Arc::new(
                crate::complete::CompletionCache::with_ttl_and_capacity(
                    ENFORCED_COMPLETION_TTL,
                    128,
                ),
            ),
            multi_runs: Arc::new(std::sync::Mutex::new(multirun::MultiRunStore::default())),
            graphs: Arc::new(GraphCache::default()),
            schema_roots: Arc::new(TtlCache::new(METADATA_CACHE_TTL, 128)),
            object_details: Arc::new(TtlCache::new(METADATA_CACHE_TTL, 512)),
        }
    }

    /// Read a secret OFF the async runtime: a Keychain read is a synchronous
    /// XPC round-trip to `securityd` (ms, or much longer behind an ACL prompt)
    /// that would otherwise stall a tokio worker and every task queued on it.
    async fn read_secret(&self, key: &str, mode: SecretRead) -> Result<Option<String>> {
        Ok(self.read_secret_tracked(key, mode).await?.0)
    }

    /// Drop completion's cached copy of a secret. Called when a connection's
    /// credential is edited or the connection deleted, so completion can't keep
    /// connecting with the old password for up to [`COMPLETION_SECRET_TTL`]
    /// (and then negatively cache the resulting failure).
    pub fn forget_secret(&self, secret_ref: &str) {
        self.completion_secrets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(secret_ref);
    }

    /// Fetch a stored connection profile (for workspace/role resolution).
    pub async fn get_connection(&self, id: &Id) -> Result<Connection> {
        self.connections.get(id).await
    }

    /// Resource gate for trusted adapters. Resolves current feature/workspace,
    /// user/group and direct-rule state on every call.
    pub async fn authorize(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
        operation: &str,
    ) -> Result<()> {
        let conn = self.connections.get(conn_id).await?;
        let child = crate::access::child(node);
        crate::access::check(
            &self.connections.pool(),
            &conn,
            user_id,
            child.as_deref(),
            operation,
        )
        .await
    }

    /// Load the request-scoped [`AccessSnapshot`]: two indexed state reads
    /// executed concurrently over the reader pool.
    async fn access_snapshot(&self, conn_id: &Id) -> Result<AccessSnapshot> {
        crate::access::count_read();
        let pool = self.connections.pool();
        let (conn, policy) = tokio::try_join!(
            self.connections.get(conn_id),
            crate::access::policy(&pool, conn_id),
        )?;
        Ok(AccessSnapshot { conn, policy })
    }

    /// [`Self::authorize`] against an already-loaded snapshot: zero state
    /// reads on a legacy connection.
    async fn authorize_snap(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        node: Option<&str>,
        operation: &str,
    ) -> Result<()> {
        let child = crate::access::child(node);
        crate::access::check_with(
            &self.connections.pool(),
            &snap.conn,
            &snap.policy,
            user_id,
            child.as_deref(),
            operation,
        )
        .await
    }

    /// One allow flag per node (tree roots, search hits, ERD edge targets),
    /// with the caller's membership/discover state loaded once — not two state
    /// reads per node as a per-node [`Self::authorize`] loop cost.
    async fn authorize_nodes(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        nodes: &[&str],
        operation: &str,
    ) -> Result<Vec<bool>> {
        let children: Vec<Option<String>> = nodes
            .iter()
            .map(|n| crate::access::child(Some(n)))
            .collect();
        crate::access::check_many(
            &self.connections.pool(),
            &snap.conn,
            &snap.policy,
            user_id,
            &children,
            operation,
        )
        .await
    }

    pub async fn is_enforced(&self, conn_id: &Id) -> Result<bool> {
        Ok(crate::access::policy(&self.connections.pool(), conn_id)
            .await?
            .mode
            == otto_core::access::AccessMode::Enforced)
    }

    async fn execution_access(&self, conn_id: &Id, user_id: &Id, req: &QueryRequest) -> Result<()> {
        if !self.is_enforced(conn_id).await? {
            return Ok(());
        }
        let snap = self.access_snapshot(conn_id).await?;
        self.execution_access_snap(&snap, user_id, req).await
    }

    /// [`Self::execution_access`] against a loaded snapshot.
    async fn execution_access_snap(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        req: &QueryRequest,
    ) -> Result<()> {
        if !snap.enforced() {
            return Ok(());
        }
        let conn = &snap.conn;
        let engine =
            Engine::from_kind(conn.kind).ok_or_else(|| Error::Invalid("not a database".into()))?;
        let operations = match crate::access::operations(engine, &req.statement) {
            // A form restricted SQL can't prove (SHOW PROCESSLIST, KILL, a cast
            // it doesn't list…) bounds nothing for a caller whose native rights
            // are already unrestricted: fall back to the lexer classification.
            // The read-only and production checks below still apply.
            Err(Error::Forbidden(reason)) => {
                if !self.executes_unrestricted(snap, user_id, req).await? {
                    return Err(Error::Forbidden(reason));
                }
                crate::access::lexer_operations(engine, &req.statement)?
            }
            other => other?,
        };
        for operation in &operations {
            let (op, node) = crate::access::authorized_as(operation, req.node.as_deref());
            self.authorize_snap(snap, user_id, node, op).await?;
        }
        // A lexer-classified (not parser-proven) statement needs editor trust
        // even when it reads — see `access::unparsed_read_requires`.
        if let Some(extra) = crate::access::unparsed_read_requires(engine) {
            if !operations.contains(&extra) {
                self.authorize_snap(snap, user_id, req.node.as_deref(), extra)
                    .await?;
            }
        }
        if conn.read_only && !crate::access::only_reads(&operations) {
            return Err(Error::Forbidden(format!(
                "read-only connection '{}' cannot perform database mutations; \
                 turn off Read-only in the connection's settings to allow them",
                conn.name
            )));
        }
        // Production writes must use the independent reviewed-change adapter.
        // Neither root nor confirm_write can turn an approval into an access grant.
        if conn.environment == otto_core::domain::Environment::Prod
            && !crate::access::only_reads(&operations)
        {
            return Err(Error::Forbidden(format!(
                "review_required: on production connection '{}', changes require an approved \
                 immutable change — submit one in Database Explorer → ⋯ → Database changes, or set an \
                 environment other than Production in the connection's settings",
                conn.name
            )));
        }
        Ok(())
    }

    /// Root, or the owner executing as the connection's own account: the
    /// same callers [`Self::verify_native_snap`] lets through unchecked.
    async fn executes_unrestricted(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        req: &QueryRequest,
    ) -> Result<bool> {
        let pool = self.connections.pool();
        let user = crate::access::current_user(&pool, &snap.conn, user_id).await?;
        if user.is_root {
            return Ok(true);
        }
        if user.id != snap.conn.created_by {
            return Ok(false);
        }
        let child = crate::access::child(req.node.as_deref());
        let (profile, _) = crate::access::credential_profile_with(
            &pool,
            &snap.conn,
            &snap.policy,
            user_id,
            child.as_deref(),
            "db_query",
        )
        .await?;
        Ok(profile == snap.conn.id)
    }

    async fn verify_native(&self, conn_id: &Id, user_id: &Id, r: &Resolved) -> Result<()> {
        if !self.is_enforced(conn_id).await? {
            return Ok(());
        }
        let snap = self.access_snapshot(conn_id).await?;
        self.verify_native_snap(&snap, conn_id, user_id, r).await
    }

    async fn verify_native_snap(
        &self,
        snap: &AccessSnapshot,
        conn_id: &Id,
        user_id: &Id,
        r: &Resolved,
    ) -> Result<()> {
        if !snap.enforced() {
            return Ok(());
        }
        let conn = &snap.conn;
        let user = crate::access::current_user(&self.connections.pool(), conn, user_id).await?;
        if user.is_root {
            return Ok(());
        }
        // The owner executing as this connection's own account is ordinary
        // privileged execution. A different credential profile keeps the
        // native ceiling, including when the caller is the owner. A non-owner
        // whose allow rule leaves `credential_connection_id` empty still uses
        // the shared account and must fail closed on engines that cannot
        // prove a restricted ceiling. `__read_only_execution` is untouched.
        if user.id == conn.created_by && r.profile_id == conn.id {
            return Ok(());
        }
        let grants = r.with_lifecycle(r.driver.native_grants(&r.config)).await?;
        if grants.is_empty() {
            return Ok(());
        }
        let pairs = grants.iter().map(|g| (g.child.as_str(), g.operation));
        if !crate::access::verify_native_grants(&self.connections.pool(), &user, conn_id, pairs)
            .await?
        {
            return Err(crate::native_access::setup_error(
                "credential privileges exceed the caller's current database/operation scope",
            ));
        }
        Ok(())
    }

    /// Export-to-path / import-from-path name a file ON THE DAEMON HOST: an
    /// export can overwrite `~/.zshenv` or plant a LaunchAgent, an import reads
    /// `~/.ssh/id_ed25519` into a table the caller controls. That is the host
    /// owner's power, so it is root-only for EVERY connection, Legacy included
    /// (S6-302); everyone else uses the browser export / upload.
    pub async fn require_local_path_access(&self, conn_id: &Id, user_id: &Id) -> Result<()> {
        let conn = self.connections.get(conn_id).await?;
        if !crate::access::current_user(&self.connections.pool(), &conn, user_id)
            .await?
            .is_root
        {
            return Err(Error::Forbidden(
                "Only the root user can read or write files on the Otto host computer; \
                 use the browser export or file upload instead"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Carry the caller's host-file permission into MySQL's incremental script
    /// executor. SQL mode can change before a later LOCAL INFILE statement, so
    /// preflight parsing cannot determine all transfers. The driver grants only
    /// the actual statement's exact filename; saved params cannot supply this flag.
    async fn prepare_local_infile(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        config: &mut ResolvedConfig,
    ) -> Result<()> {
        if let Some(params) = config.params.as_object_mut() {
            params.remove("__mysql_local_infile_authorized");
        }
        // LOCAL is a literal SQL keyword regardless of the session's quote
        // mode. A conservative byte scan cannot miss it after SET/EXECUTE,
        // unlike preflight statement parsing. False positives only negotiate
        // capability; the driver still requires the actual LOAD filename.
        if config.engine != Engine::Mysql
            || !statement
                .as_bytes()
                .windows(5)
                .any(|w| w.eq_ignore_ascii_case(b"LOCAL"))
        {
            return Ok(());
        }
        crate::access::count_read();
        let user = otto_state::UsersRepo::new(self.connections.pool())
            .get(user_id)
            .await?;
        if user.is_root && !user.disabled {
            if !config.params.is_object() {
                config.params = serde_json::json!({});
            }
            config
                .params
                .as_object_mut()
                .unwrap()
                .insert("__mysql_local_infile_authorized".into(), Value::Bool(true));
        } else if crate::drivers::mysql::requires_local_infile(statement) {
            // Early actionable error; the driver also checks each statement.
            self.require_local_path_access(conn_id, user_id).await?;
        }
        Ok(())
    }

    /// Carry the caller's host-execution permission into MongoDB's `mongosh`
    /// fallback. `mongosh` embeds a full Node.js runtime on the Otto daemon
    /// host, so only a signed-in human root user (never an agent credential or
    /// detached task outside a person request) may invoke it; saved params can
    /// never supply `__mongosh_authorized`.
    async fn prepare_mongosh_access(
        &self,
        user_id: &Id,
        statement: &str,
        config: &mut ResolvedConfig,
    ) -> Result<()> {
        if let Some(params) = config.params.as_object_mut() {
            params.remove("__mongosh_authorized");
        }
        if config.engine != Engine::Mongodb || !crate::drivers::mongodb::requires_mongosh(statement)
        {
            return Ok(());
        }
        crate::access::count_read();
        let user = otto_state::UsersRepo::new(self.connections.pool())
            .get(user_id)
            .await?;
        if !otto_core::auth::root_authority(&user) {
            return Err(if user.is_root {
                otto_core::auth::root_refusal()
            } else {
                Error::Forbidden(
                    "mongosh script execution runs local JavaScript on the Otto daemon host and \
                     requires the root account"
                        .into(),
                )
            });
        }
        if !otto_core::auth::request_is_person() {
            return Err(Error::Forbidden(
                "mongosh script execution runs local JavaScript on the Otto daemon host and \
                 requires a person signed in to Otto"
                    .into(),
            ));
        }
        if user.disabled {
            return Err(Error::Forbidden(
                "mongosh script execution runs local JavaScript on the Otto daemon host and \
                 requires an active root account"
                    .into(),
            ));
        }
        if !config.params.is_object() {
            config.params = serde_json::json!({});
        }
        config
            .params
            .as_object_mut()
            .unwrap()
            .insert("__mongosh_authorized".into(), Value::Bool(true));
        Ok(())
    }

    /// Close only the effective caller's governed pools. Shared tunnels remain
    /// until idle; closing one tab must not close another user's database work.
    ///
    /// Returns once ownership is detached — teardown (native cancels, pool
    /// close, tunnel drop) finishes in the background. A pool close waits for
    /// its checked-out connections, so awaiting it held `POST …/db/close` for
    /// the full 5 s phase timeout (p95 5003 ms). A reopen meanwhile waits for
    /// that teardown in [`Self::resolve_with`] instead of failing.
    pub async fn close_for_user(&self, conn_id: &Id, user_id: &Id) -> Result<()> {
        self.authorize(conn_id, user_id, None, "discover").await?;
        if !self.is_enforced(conn_id).await? {
            drop(self.begin_close(conn_id));
            return Ok(());
        }
        let entries = {
            let mut keys = self
                .active_keys
                .lock()
                .map_err(|_| Error::Internal("active-keys registry poisoned".into()))?;
            let prefix = format!("{conn_id}\0{user_id}\0");
            let owners: Vec<_> = keys
                .keys()
                .filter(|key| key.starts_with(&prefix))
                .cloned()
                .collect();
            owners
                .into_iter()
                .filter_map(|key| keys.remove(&key))
                .collect::<Vec<_>>()
        };
        // Detach synchronously (a fresh open can never be handed a pool that
        // is about to close), then close the captured handles off-path.
        let mut captured = Vec::new();
        for (engine, key) in entries {
            match self.registry.get(engine).detach(&key) {
                Some(driver) => captured.push((key, driver)),
                // An engine without detach support closes in place.
                None => self.registry.get(engine).close(&key).await,
            }
        }
        if !captured.is_empty() {
            let phase_timeout = self.close_phase_timeout;
            tokio::spawn(async move {
                let _ = tokio::time::timeout(phase_timeout, async {
                    for (key, driver) in &captured {
                        driver.close(key).await;
                    }
                })
                .await;
            });
        }
        Ok(())
    }

    async fn current_scope_snap(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
    ) -> Result<Option<String>> {
        let logical = &snap.conn;
        let (profile_id, scope) = crate::access::credential_profile_with(
            &self.connections.pool(),
            logical,
            &snap.policy,
            user_id,
            child,
            operation,
        )
        .await?;
        let Some(scope) = scope else {
            return Ok(None);
        };
        let profile = if profile_id == logical.id {
            logical.clone()
        } else {
            crate::access::count_read();
            self.connections.get(&profile_id).await?
        };
        let secret = match &profile.secret_ref {
            Some(key) => self.read_secret(key, SecretRead::CompletionCached).await?,
            None => None,
        };
        let cfg = config::parse(&profile, secret)?.config;
        Ok(Some(format!(
            "{}:{}:{}:{}",
            scope,
            cfg.cache_key(),
            logical.environment.as_str(),
            logical.read_only
        )))
    }

    async fn check_resolved_scope_snap(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        node: Option<&str>,
        operation: &str,
        r: &Resolved,
    ) -> Result<()> {
        let child = crate::access::child(node);
        let current = self
            .current_scope_snap(snap, user_id, child.as_deref(), operation)
            .await?;
        if current.as_deref()
            != r.config
                .params
                .get("__access_scope")
                .and_then(Value::as_str)
        {
            return Err(Error::Forbidden(
                "connection authorization or credentials changed during execution".into(),
            ));
        }
        Ok(())
    }

    /// Is a resolved query still allowed to run / return its result? One fresh
    /// [`AccessSnapshot`] (2 state reads); on a legacy connection that is the
    /// whole check — legacy access has no scope, so the only change that can
    /// revoke it is a switch to enforced mode, which leaves the resolved
    /// (unscoped) config mismatching. Enforced connections re-run the full
    /// operation + credential-scope check against the same snapshot.
    async fn query_eligible(
        &self,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        r: &Resolved,
    ) -> Result<()> {
        let snap = self.access_snapshot(conn_id).await?;
        self.query_eligible_snap(&snap, user_id, req, r).await
    }

    /// [`Self::query_eligible`] against an already-loaded snapshot.
    async fn query_eligible_snap(
        &self,
        snap: &AccessSnapshot,
        user_id: &Id,
        req: &QueryRequest,
        r: &Resolved,
    ) -> Result<()> {
        if !snap.enforced() {
            if r.config.params.get("__access_scope").is_some() {
                return Err(Error::Forbidden(
                    "connection authorization or credentials changed during execution".into(),
                ));
            }
            return Ok(());
        }
        self.execution_access_snap(snap, user_id, req).await?;
        self.check_resolved_scope_snap(snap, user_id, req.node.as_deref(), "db_query", r)
            .await
    }

    async fn monitor_export<T>(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        r: &Resolved,
        execution: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let execution = r.with_lifecycle(execution);
        tokio::pin!(execution);
        // One snapshot per check (was ~8 state reads every 500 ms). The first
        // tick still fires at t=0: nothing checked the export scope just before.
        let eligible = || async {
            let snap = self.access_snapshot(conn_id).await?;
            self.guard_export_snap(&snap, user_id, statement, node)
                .await?;
            self.check_resolved_scope_snap(&snap, user_id, node, "db_export", r)
                .await
        };
        let mut interval = tokio::time::interval(ELIGIBILITY_TICK);
        loop {
            tokio::select! {
                result = &mut execution => {
                    eligible().await?;
                    return result;
                }
                _ = interval.tick() => {
                    // Dropping the native stream on revocation stops further
                    // response/file writes; effects already sent are not undone.
                    eligible().await?;
                }
            }
        }
    }

    /// Static capabilities for the engine behind a connection.
    pub async fn capabilities(&self, conn_id: &Id, user_id: &Id) -> Result<Capabilities> {
        self.authorize(conn_id, user_id, None, "discover").await?;
        let conn = self.connections.get(conn_id).await?;
        let engine = Engine::from_kind(conn.kind).ok_or_else(|| {
            otto_core::Error::Invalid(format!(
                "connection kind '{}' is not a browsable database",
                conn.kind.as_str()
            ))
        })?;
        Ok(self.registry.get(engine).capabilities())
    }

    async fn resolve(
        &self,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
    ) -> Result<Resolved> {
        self.resolve_with(
            conn_id,
            user_id,
            child,
            operation,
            SecretRead::CompletionCached,
        )
        .await
    }

    /// [`Self::resolve`] with a choice of secret read. Authorization (the
    /// credential profile / access policy lookups) runs on every call either way
    /// — only the Keychain read may be reused.
    async fn resolve_with(
        &self,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
        secret_read: SecretRead,
    ) -> Result<Resolved> {
        self.settle_close(conn_id).await;
        {
            let mut states = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
            states.entry(conn_id.clone()).or_default().token.check()?;
        }
        let snap = self.access_snapshot(conn_id).await?;
        self.resolve_snap(&snap, conn_id, user_id, child, operation, secret_read)
            .await
    }

    /// Pre-tunnel resolution phase: settle close, check lifecycle, authorize &
    /// load credential profile, read secret, parse config, and compute the
    /// pre-tunnel `meta_cache_key`. Metadata cache hits return before opening
    /// or probing an SSH tunnel.
    async fn prepare_resolve_snap(
        &self,
        snap: &AccessSnapshot,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
        secret_read: SecretRead,
    ) -> Result<PreparedResolve> {
        self.settle_close(conn_id).await;
        let lifecycle = {
            let mut states = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
            let state = states.entry(conn_id.clone()).or_default();
            state.token.check()?;
            state.token.clone()
        };
        let logical = &snap.conn;
        let (profile_id, scope) = crate::access::credential_profile_with(
            &self.connections.pool(),
            logical,
            &snap.policy,
            user_id,
            child,
            operation,
        )
        .await?;
        let conn = if profile_id == *conn_id {
            logical.clone()
        } else {
            crate::access::count_read();
            let profile = self.connections.get(&profile_id).await?;
            let mut logical_params = logical.params.clone();
            let mut profile_params = profile.params.clone();
            for params in [&mut logical_params, &mut profile_params] {
                if let Some(map) = params.as_object_mut() {
                    for field in ["user", "username", "password"] {
                        map.remove(field);
                    }
                }
            }
            if profile.kind != logical.kind || profile_params != logical_params {
                return Err(crate::native_access::setup_error(
                    "credential profile must match the logical engine, endpoint, database, TLS and SSH configuration",
                ));
            }
            profile
        };
        let secret_ref = conn.secret_ref.clone();
        let (secret, secret_from_cache) = match &secret_ref {
            Some(r) => self.read_secret_tracked(r, secret_read).await?,
            None => (None, false),
        };
        let parsed = config::parse(&conn, secret)?;
        let engine = parsed.config.engine;
        let driver = self.registry.get(engine);
        let mut config = parsed.config;
        config.lifecycle = Some(lifecycle.clone());
        if let Some(scope) = scope {
            let scope = format!(
                "{}:{}:{}:{}",
                scope,
                config.cache_key(),
                logical.environment.as_str(),
                logical.read_only
            );
            let map = config
                .params
                .as_object_mut()
                .ok_or_else(|| Error::Invalid("connection params must be an object".into()))?;
            map.insert("__access_scope".into(), Value::String(scope));
            // Stable pool-isolation identity included in `ResolvedConfig::cache_key()`
            // while `__access_scope` (which varies per operation/child) is stripped.
            // Keeps pools strictly isolated per (connection, user, credential profile,
            // policy revision) without spinning up a new pool per operation.
            map.insert(
                "__pool_owner".into(),
                Value::String(format!(
                    "{conn_id}\0{user_id}\0{profile_id}\0{}",
                    snap.policy.revision
                )),
            );
            if matches!(operation, "db_query" | "db_export") {
                map.insert("__read_only_execution".into(), Value::Bool(true));
            }
        }
        let meta_cache_key = format!("{conn_id}\0{}", config.cache_key());
        Ok(PreparedResolve {
            conn_id: conn_id.clone(),
            user_id: user_id.clone(),
            snap: snap.clone(),
            driver,
            config,
            ssh: parsed.ssh,
            engine,
            profile_id,
            lifecycle,
            meta_cache_key,
            secret_ref,
            secret_from_cache,
        })
    }

    async fn prepare_resolve(
        &self,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
        secret_read: SecretRead,
    ) -> Result<PreparedResolve> {
        self.settle_close(conn_id).await;
        {
            let mut states = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
            states.entry(conn_id.clone()).or_default().token.check()?;
        }
        let snap = self.access_snapshot(conn_id).await?;
        self.prepare_resolve_snap(&snap, conn_id, user_id, child, operation, secret_read)
            .await
    }

    async fn finish_resolve(&self, prep: PreparedResolve) -> Result<Resolved> {
        let PreparedResolve {
            conn_id,
            user_id,
            snap,
            driver,
            mut config,
            ssh,
            engine,
            profile_id,
            lifecycle,
            meta_cache_key,
            secret_ref,
            secret_from_cache,
        } = prep;
        let (tunnel, route_key) = match ssh {
            Some(ssh) => {
                let (t, rk) = self.tunnel_for(&conn_id, &ssh, &config, engine).await?;
                (Some(t), Some(rk))
            }
            None => (None, None),
        };
        if let Some(t) = &tunnel {
            if engine == Engine::Mongodb {
                let socks_port = t.local_port();
                if let Value::Object(map) = &mut config.params {
                    map.insert("__socks_port".into(), Value::from(socks_port));
                } else {
                    config.params = serde_json::json!({ "__socks_port": socks_port });
                }
            } else {
                let real_host = config.host.clone();
                let real_port = config.port;
                config.host = t.local_host().to_string();
                config.port = t.local_port();
                if let Value::Object(map) = &mut config.params {
                    map.insert("__tunnel_host".into(), Value::from(real_host));
                    map.insert("__tunnel_port".into(), Value::from(real_port));
                } else {
                    config.params = serde_json::json!({
                        "__tunnel_host": real_host,
                        "__tunnel_port": real_port,
                    });
                }
            }
        }
        let key = config.cache_key();
        let stale = {
            let _states = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
            lifecycle.check()?;
            let mut keys = self
                .active_keys
                .lock()
                .map_err(|_| Error::Internal("active-keys registry poisoned".into()))?;
            let owner = if config.params.get("__access_scope").is_some() {
                format!("{conn_id}\0{user_id}\0{profile_id}")
            } else {
                conn_id.clone()
            };
            match keys.insert(owner, (engine, key.clone())) {
                Some((old_engine, old_key)) if old_key != key => self
                    .registry
                    .get(old_engine)
                    .detach(&old_key)
                    .map(|captured| (old_key, captured)),
                _ => None,
            }
        };
        if let Some((old_key, captured)) = stale {
            tokio::spawn(async move {
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), captured.close(&old_key)).await;
            });
        }
        let tunnel_evict = route_key.map(|rk| (Arc::clone(&self.tunnels), rk));
        let enforced = snap.enforced();
        Ok(Resolved {
            driver,
            config,
            profile_id,
            snap,
            meta_cache_key,
            enforced,
            tunnel_evict,
            _tunnel: tunnel,
            secret_ref,
            secret_from_cache,
        })
    }

    /// [`Self::resolve_with`] against a loaded [`AccessSnapshot`] — the Run
    /// path loads it once and shares it with the access/write guards.
    async fn resolve_snap(
        &self,
        snap: &AccessSnapshot,
        conn_id: &Id,
        user_id: &Id,
        child: Option<&str>,
        operation: &str,
        secret_read: SecretRead,
    ) -> Result<Resolved> {
        let prep = self
            .prepare_resolve_snap(snap, conn_id, user_id, child, operation, secret_read)
            .await?;
        self.finish_resolve(prep).await
    }

    /// Tear down everything the daemon holds for a connection: cancel its
    /// in-flight queries (engine-native, best-effort — this must run FIRST,
    /// while the tunnel/pool are still alive), evict + close the driver's
    /// cached pool/handle, and drop the cached SSH tunnel (killing its `ssh`
    /// child). Idempotent: closing a connection with nothing cached is a no-op
    /// success. Backs `POST /connections/{id}/db/close` — without it, closing a
    /// tab was purely client-side and the warm pool made a "closed" connection
    /// reconnect instantly (and hold backend connections forever).
    pub async fn close_connection(&self, conn_id: &Id) -> Result<()> {
        let mut completion = self.begin_close(conn_id);
        loop {
            if *completion.borrow_and_update() {
                return Ok(());
            }
            if completion.changed().await.is_err() {
                return Ok(());
            }
        }
    }

    /// The synchronous half of [`Self::close_connection`]: retire the
    /// connection's generation, detach its pools/tunnels and spawn the owned
    /// teardown. The receiver turns `true` once teardown finished (or timed
    /// out). Dropping it does not cancel anything.
    fn begin_close(&self, conn_id: &Id) -> tokio::sync::watch::Receiver<bool> {
        // All admission/ownership transitions are synchronous: cancellation of
        // this caller cannot strand a retired slot between detach and cleanup.
        {
            let mut states = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
            let state = states.entry(conn_id.clone()).or_default();
            if let Some(done) = &state.closing {
                done.subscribe()
            } else {
                let queries: Vec<_> = self
                    .in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter(|q| &q.conn_id == conn_id)
                    .cloned()
                    .collect();
                state.token.retire();
                let (done, receiver) = tokio::sync::watch::channel(false);
                state.closing = Some(done.clone());
                let completion = CloseCompletion {
                    registry: self.lifecycles.clone(),
                    conn_id: conn_id.clone(),
                    token: state.token.clone(),
                    done,
                };
                let prefix = format!("{conn_id}\0");
                let entries = {
                    let mut keys = self.active_keys.lock().unwrap_or_else(|e| e.into_inner());
                    let owners: Vec<_> = keys
                        .keys()
                        .filter(|k| *k == conn_id || k.starts_with(&prefix))
                        .cloned()
                        .collect();
                    owners
                        .into_iter()
                        .filter_map(|owner| keys.remove(&owner))
                        .collect::<Vec<_>>()
                };
                let captured: Vec<_> = entries
                    .into_iter()
                    .filter_map(|(engine, key)| {
                        self.registry
                            .get(engine)
                            .detach(&key)
                            .map(|driver| (engine, key, driver))
                    })
                    .collect();
                let orphaned_route = {
                    let mut routes = self.tunnel_routes.lock().unwrap_or_else(|e| e.into_inner());
                    routes
                        .remove(conn_id)
                        .filter(|rk| !routes.values().any(|other| other == rk))
                };
                let tunnels = match orphaned_route {
                    Some(rk) => self.tunnels.remove_where(|key| key == rk),
                    None => Vec::new(),
                };
                self.schema_roots.invalidate_prefix(&prefix);
                self.object_details.invalidate_prefix(&prefix);
                self.graphs.invalidate_prefix(&prefix);
                self.enforced_completions.invalidate(conn_id.as_str());
                let phase_timeout = self.close_phase_timeout;
                tokio::spawn(async move {
                    let _completion = completion;
                    let _tunnels = tunnels;
                    let _ = tokio::time::timeout(phase_timeout, async {
                        for query in queries {
                            if let (Some(handle), Some(resolved)) =
                                (query.token.handle(), query.resolved)
                            {
                                if let Some((_, _, driver)) =
                                    captured.iter().find(|(engine, key, _)| {
                                        *engine == resolved.config.engine
                                            && *key == resolved.config.cache_key()
                                    })
                                {
                                    let _ = driver.cancel(&resolved.config, &handle).await;
                                }
                            }
                        }
                    })
                    .await;
                    let _ = tokio::time::timeout(phase_timeout, async {
                        for (_, key, driver) in &captured {
                            driver.close(key).await;
                        }
                    })
                    .await;
                    // On timeout dropping this bundle releases only retired
                    // ownership. No registry lookup can touch a fresh generation.
                    drop(captured);
                });
                receiver
            }
        }
    }

    /// Wait (bounded) for an in-progress close of `conn_id` to finish, so an
    /// open racing a just-closed tab gets a FRESH generation instead of the
    /// retired one's "Connection closed; retry" conflict. The teardown is two
    /// [`Self::close_phase_timeout`] phases, so the wait cannot outlive them.
    async fn settle_close(&self, conn_id: &Id) {
        let pending = self
            .lifecycles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(conn_id)
            .and_then(|state| state.closing.as_ref().map(|done| done.subscribe()));
        if let Some(mut done) = pending {
            let bound = self.close_phase_timeout * 2 + Duration::from_secs(1);
            let _ = tokio::time::timeout(bound, done.wait_for(|closed| *closed)).await;
        }
    }

    /// Get a live SSH tunnel for `conn_id`, reusing a cached one when it's still
    /// alive (and re-pointing at its local port), else opening a fresh tunnel.
    /// Idle tunnels are evicted on the way through, which drops their `ssh`
    /// child. Kept alive in the cache after this returns — the caller's clone is
    /// just an extra reference, not the sole owner.
    /// Evict cached SSH tunnels idle longer than [`TUNNEL_IDLE_TTL`], killing
    /// their `ssh` child (via `SshTunnel::Drop`). The lazy sweep in `tunnel_for`
    /// only fires when a DB op happens, so on an idle daemon a tunnel + its `ssh`
    /// child would otherwise linger indefinitely; a background reaper calls this
    /// on a timer. An in-flight query holds its own `Arc<SshTunnel>` clone (and
    /// refreshes `last_used`), so a live tunnel is never reaped out from under it.
    /// Returns the number of tunnels reaped.
    pub async fn reap_idle(&self) -> usize {
        let now = Instant::now();
        self.tunnels
            .remove_ready_where(|_, cached| {
                now.duration_since(*cached.last_used.lock().unwrap_or_else(|e| e.into_inner()))
                    > TUNNEL_IDLE_TTL
            })
            .len()
    }

    /// Drop driver client handles (pools / clients) unused for
    /// [`HANDLE_IDLE_TTL`] on every engine — the periodic reaper calls this
    /// next to [`Self::reap_idle`]. Mongo/Redis/ClickHouse handles were never
    /// evicted before, so a Mongo client kept heartbeating to a reaped
    /// tunnel's dead SOCKS port. Returns how many handles were dropped.
    pub async fn reap_idle_handles(&self) -> usize {
        // Expired derived caches go on the same tick (DB2-07): schema graphs
        // and the enforced-completion snapshots (drivers sweep their own in
        // `evict_idle`).
        self.graphs.sweep();
        self.schema_roots.sweep();
        self.object_details.sweep();
        self.enforced_completions.sweep();
        self.sweep_expired_secrets();
        let mut evicted = 0;
        for engine in [
            Engine::Mysql,
            Engine::Postgres,
            Engine::Redis,
            Engine::Mongodb,
            Engine::Clickhouse,
        ] {
            evicted += self.registry.get(engine).evict_idle(HANDLE_IDLE_TTL).await;
        }
        evicted
    }

    async fn tunnel_for(
        &self,
        conn_id: &Id,
        ssh: &crate::types::SshTunnelConfig,
        config: &ResolvedConfig,
        engine: Engine,
    ) -> Result<(Arc<SshTunnel>, String)> {
        use sha2::{Digest, Sha256};
        self.reap_idle().await;
        // Key by physical SSH route identity (bastion config + transport mode +
        // target host:port for TCP forwards; bastion config alone for MongoDB
        // dynamic SOCKS5). Multiple DB profiles traversing the exact same route
        // share one physical tunnel while keeping credentials, pools, and access
        // grants strictly separate.
        let fingerprint = if engine == Engine::Mongodb {
            hex::encode(Sha256::digest(format!("{ssh:?}|socks")))
        } else {
            hex::encode(Sha256::digest(format!(
                "{ssh:?}|tcp|{}|{}",
                config.host, config.port
            )))
        };
        let key = format!("route\0{fingerprint}");
        // Fingerprint changes retire the old route only if no other connection
        // still leases it; held query leases remain alive.
        {
            let _states = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(token) = config.lifecycle.as_ref() {
                token.check()?;
            }
            let orphaned = {
                let mut routes = self.tunnel_routes.lock().unwrap_or_else(|e| e.into_inner());
                let prev = routes.insert(conn_id.clone(), key.clone());
                prev.filter(|old| old != &key && !routes.values().any(|other| other == old))
            };
            if let Some(old_route) = orphaned {
                self.tunnels.remove_where(|k| k == old_route);
            }
        }
        let cached = self
            .tunnels
            .get_or_try_init(
                key.clone(),
                config.lifecycle.as_ref(),
                |c| c.tunnel.is_alive(),
                async {
                    let tunnel = if engine == Engine::Mongodb {
                        SshTunnel::open_socks(ssh).await?
                    } else {
                        SshTunnel::open(ssh, &config.host, config.port).await?
                    };
                    Ok(CachedTunnel {
                        tunnel: Arc::new(tunnel),
                        last_used: Arc::new(std::sync::Mutex::new(Instant::now())),
                    })
                },
            )
            .await?;
        *cached.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        Ok((cached.tunnel, key))
    }

    pub async fn test(&self, conn_id: &Id, user_id: &Id) -> Result<TestResult> {
        let child = crate::access::child(None);
        let r = self
            .resolve(conn_id, user_id, child.as_deref(), "configure")
            .await?;
        let first = r.with_lifecycle(r.driver.test(&r.config)).await?;
        self.test_with_auth_retry(conn_id, user_id, child.as_deref(), r, first)
            .await
    }

    /// Probe an UNSAVED connection config — kind + params + optional plaintext
    /// secret — without persisting anything (no DB row, no Keychain write). This
    /// backs the connection form's "Test" button so bad host/creds are caught
    /// BEFORE the profile (and its password) are stored. An SSH tunnel, when
    /// configured, opens ephemerally (never cached) and drops when the probe
    /// returns.
    /// Root may probe proposed edits using a saved credential. It never leaves
    /// the service. Delegated configuration rights cannot forward a credential
    /// to an attacker-chosen host.
    pub async fn test_saved_config(
        &self,
        id: &Id,
        user_id: &Id,
        kind: otto_core::domain::ConnectionKind,
        params: Value,
        secret: Option<String>,
    ) -> Result<TestResult> {
        let user = otto_state::UsersRepo::new(self.connections.pool())
            .get(user_id)
            .await?;
        if user.disabled || !user.is_root {
            return Err(Error::Forbidden(
                "testing saved credentials against proposed settings requires root".into(),
            ));
        }
        self.authorize(id, user_id, None, "configure").await?;
        let conn = self.connections.get(id).await?;
        if conn.kind != kind {
            return Err(Error::Invalid("connection kind cannot change".into()));
        }
        let secret = match secret {
            Some(value) => Some(value),
            None => match conn.secret_ref {
                Some(key) => self.read_secret(&key, SecretRead::Fresh).await?,
                None => None,
            },
        };
        self.test_config(kind, params, secret).await
    }

    pub async fn test_config(
        &self,
        kind: otto_core::domain::ConnectionKind,
        params: Value,
        secret: Option<String>,
    ) -> Result<TestResult> {
        use otto_core::domain::Connection;
        // Synthetic profile: config::parse only reads `kind` + `params` (+ the
        // secret we pass directly); everything else is inert placeholder.
        let conn = Connection {
            id: "unsaved-test".to_string(),
            workspace_id: None,
            name: "unsaved-test".to_string(),
            kind,
            params,
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Default::default(),
            read_only: false,
            created_by: "unsaved-test".to_string(),
            created_at: chrono::Utc::now(),
            last_opened_at: None,
            pinned: false,
        };
        let parsed = config::parse(&conn, secret)?;
        let engine = parsed.config.engine;
        let driver = self.registry.get(engine);
        let mut config = parsed.config;
        // Ephemeral tunnel — mirrors `resolve()`'s host/port rewrite, but is
        // held only for this probe (dropping it kills the ssh child).
        let _tunnel = match parsed.ssh {
            Some(ssh) => {
                let tunnel = if engine == Engine::Mongodb {
                    SshTunnel::open_socks(&ssh).await?
                } else {
                    SshTunnel::open(&ssh, &config.host, config.port).await?
                };
                if engine == Engine::Mongodb {
                    let socks_port = tunnel.local_port();
                    if let Value::Object(map) = &mut config.params {
                        map.insert("__socks_port".into(), Value::from(socks_port));
                    } else {
                        config.params = serde_json::json!({ "__socks_port": socks_port });
                    }
                } else {
                    let real_host = config.host.clone();
                    let real_port = config.port;
                    config.host = tunnel.local_host().to_string();
                    config.port = tunnel.local_port();
                    if let Value::Object(map) = &mut config.params {
                        map.insert("__tunnel_host".into(), Value::from(real_host));
                        map.insert("__tunnel_port".into(), Value::from(real_port));
                    } else {
                        config.params = serde_json::json!({
                            "__tunnel_host": real_host,
                            "__tunnel_port": real_port,
                        });
                    }
                }
                Some(tunnel)
            }
            None => None,
        };
        let res = driver.test(&config).await;
        // Tear down the ephemeral pool/client before dropping `_tunnel` so it
        // cannot leak or keep heartbeating to a dead local forward port.
        driver.close(&config.cache_key()).await;
        drop(_tunnel);
        res
    }

    pub async fn schema_root(&self, conn_id: &Id, user_id: &Id) -> Result<Vec<SchemaNode>> {
        Ok(self.schema_root_with_version(conn_id, user_id).await?.0)
    }

    /// Top level of the schema tree plus the server version cached by the
    /// driver (captured alongside `schema_root` or an earlier `test`, with no
    /// extra round-trip). Backs `GET /db/schema` so it can emit the
    /// `X-Otto-Server-Version` header.
    pub async fn schema_root_with_version(
        &self,
        conn_id: &Id,
        user_id: &Id,
    ) -> Result<(Vec<SchemaNode>, Option<String>)> {
        let child = crate::access::child(None);
        let prep = self
            .prepare_resolve(
                conn_id,
                user_id,
                child.as_deref(),
                "discover",
                SecretRead::CompletionCached,
            )
            .await?;
        let (nodes, server_version, snap) = match self.schema_roots.get(&prep.meta_cache_key) {
            Some((nodes, server_version)) => (nodes, server_version, prep.snap),
            None => {
                let mut r = self.finish_resolve(prep).await?;
                let nodes = self
                    .read_with_auth_retry(
                        conn_id,
                        user_id,
                        child.as_deref(),
                        "discover",
                        &mut r,
                        |r| async move { r.driver.schema_root(&r.config).await },
                    )
                    .await?;
                let server_version = r.driver.cached_server_version(&r.config);
                self.schema_roots.put(
                    r.meta_cache_key.clone(),
                    (nodes.clone(), server_version.clone()),
                );
                (nodes, server_version, r.snap)
            }
        };
        if !snap.enforced() {
            return Ok((nodes, server_version));
        }
        // Reuse the snapshot loaded during resolve — one membership load for
        // every root, zero redundant connection/policy SQLite reads.
        let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let allowed = self
            .authorize_nodes(&snap, user_id, &ids, "db_browse")
            .await?;
        let visible = nodes
            .into_iter()
            .zip(allowed)
            .filter_map(|(node, ok)| ok.then_some(node))
            .collect();
        self.authorize_snap(&snap, user_id, None, "discover")
            .await?;
        Ok((visible, server_version))
    }

    pub async fn schema_children(
        &self,
        conn_id: &Id,
        user_id: &Id,
        path: &str,
        filter: Option<&str>,
    ) -> Result<Vec<SchemaNode>> {
        self.schema_children_with_counts(conn_id, user_id, path, filter, false)
            .await
    }

    /// As above, but `counts` asks the driver to fill each node's `detail` with
    /// an engine-native ROW ESTIMATE. Opt-in: gathering that statistic is the
    /// slow part of expanding a database on a large server.
    pub async fn schema_children_with_counts(
        &self,
        conn_id: &Id,
        user_id: &Id,
        path: &str,
        filter: Option<&str>,
        counts: bool,
    ) -> Result<Vec<SchemaNode>> {
        let child = crate::access::child(Some(path));
        let mut r = self
            .resolve(conn_id, user_id, child.as_deref(), "db_browse")
            .await?;
        let node = NodePath::parse(path);
        let node_ref = &node;
        // An empty/whitespace filter is treated as "no filter".
        let filter = filter.map(str::trim).filter(|s| !s.is_empty());
        let result = self
            .read_with_auth_retry(
                conn_id,
                user_id,
                child.as_deref(),
                "db_browse",
                &mut r,
                |r| async move {
                    r.driver
                        .schema_children_with_counts(&r.config, node_ref, filter, counts)
                        .await
                },
            )
            .await?;
        if r.enforced {
            self.authorize_snap(&r.snap, user_id, Some(path), "db_browse")
                .await?;
        }
        Ok(result)
    }

    pub async fn schema_node_counts(
        &self,
        conn_id: &Id,
        user_id: &Id,
        path: &str,
        labels: &[String],
    ) -> Result<Vec<(String, String)>> {
        if labels.is_empty() {
            return Ok(Vec::new());
        }
        let child = crate::access::child(Some(path));
        let mut r = self
            .resolve(conn_id, user_id, child.as_deref(), "db_browse")
            .await?;
        let node = NodePath::parse(path);
        let node_ref = &node;
        let result = self
            .read_with_auth_retry(
                conn_id,
                user_id,
                child.as_deref(),
                "db_browse",
                &mut r,
                |r| async move {
                    r.driver
                        .schema_node_counts(&r.config, node_ref, labels)
                        .await
                },
            )
            .await?;
        if r.enforced {
            self.authorize_snap(&r.snap, user_id, Some(path), "db_browse")
                .await?;
        }
        Ok(result)
    }

    /// Find objects by name without expanding the tree. A blank needle returns
    /// nothing rather than the entire catalog.
    pub async fn search_objects(
        &self,
        conn_id: &Id,
        user_id: &Id,
        req: &ObjectSearchReq,
    ) -> Result<ObjectSearchResult> {
        if req.q.trim().is_empty() {
            return Ok(ObjectSearchResult {
                supported: true,
                ..Default::default()
            });
        }
        let child = crate::access::child(None);
        let mut r = self
            .resolve(conn_id, user_id, child.as_deref(), "discover")
            .await?;
        let mut result = self
            .read_with_auth_retry(
                conn_id,
                user_id,
                child.as_deref(),
                "discover",
                &mut r,
                |r| async move { r.driver.search_objects(&r.config, req).await },
            )
            .await?;
        if r.enforced {
            let schemas: Vec<&str> = result.hits.iter().map(|h| h.schema.as_str()).collect();
            let allowed = self
                .authorize_nodes(&r.snap, user_id, &schemas, "db_browse")
                .await?;
            result.hits = std::mem::take(&mut result.hits)
                .into_iter()
                .zip(allowed)
                .filter_map(|(hit, ok)| ok.then_some(hit))
                .collect();
            // Counts cannot reveal how many hidden databases were inspected.
            result.scanned = result
                .hits
                .iter()
                .map(|h| &h.schema)
                .collect::<std::collections::HashSet<_>>()
                .len();
            self.authorize_snap(&r.snap, user_id, None, "discover")
                .await?;
        }
        Ok(result)
    }

    /// Return the full detail for a schema object. When `approx_row_count` is
    /// true, the driver is asked to fill `ObjectDetail::row_count` from an
    /// engine-native estimate (e.g. MySQL `information_schema.table_rows`).
    /// The flag is opt-in because it adds an extra query per call.
    pub async fn object_detail(
        &self,
        conn_id: &Id,
        user_id: &Id,
        path: &str,
        approx_row_count: bool,
    ) -> Result<ObjectDetail> {
        let child = crate::access::child(Some(path));
        let prep = self
            .prepare_resolve(
                conn_id,
                user_id,
                child.as_deref(),
                "db_browse",
                SecretRead::CompletionCached,
            )
            .await?;
        let cache_key = format!(
            "{}\0{path}\0{}",
            prep.meta_cache_key,
            u8::from(approx_row_count)
        );
        let (mut result, snap, engine) = match self.object_details.get(&cache_key) {
            Some(hit) => (hit, prep.snap, prep.engine),
            None => {
                let mut r = self.finish_resolve(prep).await?;
                let node = NodePath::parse(path);
                let node_ref = &node;
                let detail = self
                    .read_with_auth_retry(
                        conn_id,
                        user_id,
                        child.as_deref(),
                        "db_browse",
                        &mut r,
                        |r| async move {
                            r.driver
                                .object_detail_with_opts(&r.config, node_ref, approx_row_count)
                                .await
                        },
                    )
                    .await?;
                let cache_key = format!(
                    "{}\0{path}\0{}",
                    r.meta_cache_key,
                    u8::from(approx_row_count)
                );
                self.object_details.put(cache_key, detail.clone());
                let engine = r.config.engine;
                (detail, r.snap, engine)
            }
        };
        if snap.enforced() {
            // Many keys usually reference the same database. Load membership
            // once and evaluate each distinct scope, not once per FK.
            let scopes: Vec<_> = result
                .foreign_keys
                .iter()
                .map(|key| crate::access::child(key.ref_schema.as_deref().or(child.as_deref())))
                .collect();
            let unique: Vec<_> = scopes
                .iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let allowed = crate::access::check_many(
                &self.connections.pool(),
                &snap.conn,
                &snap.policy,
                user_id,
                &unique,
                "db_browse",
            )
            .await?;
            let decisions: HashMap<_, _> = unique.into_iter().zip(allowed).collect();
            result.foreign_keys = result
                .foreign_keys
                .into_iter()
                .zip(scopes)
                .filter_map(|(key, scope)| {
                    decisions
                        .get(&scope)
                        .copied()
                        .unwrap_or(false)
                        .then_some(key)
                })
                .collect();
            if self
                .authorize_snap(&snap, user_id, None, "db_browse")
                .await
                .is_err()
            {
                result.ddl = None;
            }
            result.extra = if engine == Engine::Mongodb && result.kind == NodeKind::Collection {
                metadata::mongo_schema_extra(&result.extra)
            } else {
                Value::Null
            };
        }
        Ok(result)
    }

    /// Production / read-only guardrail. When a connection is `Prod` or
    /// `read_only`, a statement classified as a write/DDL is refused unless the
    /// request carries `confirm_write`. Classification is conservative (unknown
    /// counts as a write). The error is a 409 with a [`WRITE_BLOCKED_PREFIX`]-tagged
    /// message so the UI can detect it and ask for a typed confirmation.
    ///
    /// `req.explain` does NOT exempt a statement: the SQL drivers ignore the flag
    /// and execute by statement text, so `{statement:"DELETE …", explain:true}`
    /// would otherwise bypass the gate and still run the write. A genuine
    /// `EXPLAIN`-prefixed statement classifies as a read via `statement_is_write`
    /// and passes the `is_write` check below; only raw writes carrying
    /// `explain:true` are blocked.
    async fn guard_write(&self, conn_id: &Id, req: &QueryRequest) -> Result<()> {
        // Always load the row: a confirmed write still meets the Read-only refusal.
        let conn = self.connections.get(conn_id).await?;
        Self::guard_write_conn(&conn, req)
    }

    /// [`Self::guard_write`] against an already-loaded connection row. A
    /// Read-only connection refuses a write FIRST, so no confirmation lifts it.
    fn guard_write_conn(conn: &Connection, req: &QueryRequest) -> Result<()> {
        read_only_guard::refuse_write(conn, &req.statement)?;
        if person_confirmed(req.confirm_write) {
            return Ok(());
        }
        if !conn.is_write_guarded() {
            return Ok(());
        }
        // Non-browsable kinds never reach `run`, but guard defensively: if we
        // can't map to an engine we can't classify, so treat it as a write.
        let engine = Engine::from_kind(conn.kind);
        let is_write = match engine {
            Some(engine) => statement_is_write(engine, &req.statement),
            None => true,
        };
        // `KEYS` is a read that blocks the whole Redis server while it walks
        // every key: on a guarded connection it needs the same confirmation.
        let blocking_keys =
            engine == Some(Engine::Redis) && crate::types::redis_uses_keys(&req.statement);
        if !is_write && !blocking_keys {
            return Ok(());
        }
        if req.confirm_write {
            // `confirm_write` from an agent credential (S6-304): the typed
            // confirmation is a PERSON's, so it never lifts the guard here.
            return Err(Error::Forbidden(AGENT_CONFIRM_REFUSED.into()));
        }
        let reason = if conn.environment.is_production() {
            format!("production connection '{}'", conn.name)
        } else {
            format!("read-only connection '{}'", conn.name)
        };
        // An agent credential can never give the typed confirmation (S6-304),
        // so "confirm" would be a dead end: say what does lift the guard.
        let agent = otto_core::auth::request_is_agent();
        if !is_write {
            let next = if agent {
                "use SCAN with MATCH/COUNT instead"
            } else {
                "use SCAN with MATCH/COUNT, or confirm to run it"
            };
            return Err(Error::Conflict(format!(
                "{WRITE_BLOCKED_PREFIX}KEYS blocks the Redis server while it scans every key \
                 on this {reason}; {next}"
            )));
        }
        if agent {
            return Err(Error::Conflict(format!(
                "{WRITE_BLOCKED_PREFIX}this is a {reason}, so an agent cannot write to it; \
                 a person can run the write in the Database Explorer, or {} in the \
                 connection's settings",
                guard_setting_hint(conn)
            )));
        }
        Err(Error::Conflict(format!(
            "{WRITE_BLOCKED_PREFIX}this is a {reason}; confirm the write to run it"
        )))
    }

    /// Build the relationship graph (ERD) for one schema/database: the tables
    /// (with columns + PK/FK flags) and the foreign-key edges between them.
    ///
    /// Engine-agnostic by construction — it walks the same lazy schema tree the
    /// UI browses (`schema_children` + `object_detail`), so every driver gets it
    /// for free and the FK data flows through the existing `ObjectDetail`
    /// introspection (e.g. MySQL `foreign_keys_of`). Engines without FK metadata
    /// (Redis/Mongo) yield tables with no edges and `relationships = false`.
    ///
    /// `max_tables` caps how many objects are introspected (a full schema can
    /// have thousands of tables, and each is one `object_detail` round-trip);
    /// when the cap clips the list, `truncated` is set so the UI can prompt the
    /// user to pick a subset.
    pub async fn schema_graph(
        &self,
        conn_id: &Id,
        user_id: &Id,
        schema: &str,
        max_tables: usize,
    ) -> Result<SchemaGraph> {
        let child = crate::access::child(Some(schema));
        let prep = self
            .prepare_resolve(
                conn_id,
                user_id,
                child.as_deref(),
                "db_browse",
                SecretRead::CompletionCached,
            )
            .await?;
        let relationships = prep.driver.capabilities().joins;

        // Redis has no `db:`-rooted tree (its root is `kdb:<n>` keyspaces), so
        // walking it below would error ("expected a keyspace node"). It also has
        // no relationships. Return an empty graph instead of failing the diagram.
        // Mongo (also `relationships = false`) DOES use `db:` nodes, so it keeps
        // walking the tree and yields collection cards with no edges.
        if prep.engine == Engine::Redis {
            return Ok(SchemaGraph {
                schema: schema.to_string(),
                tables: Vec::new(),
                edges: Vec::new(),
                relationships: false,
                truncated: false,
            });
        }

        let key = format!("{}\0{schema}\0{max_tables}", prep.meta_cache_key);
        let (graph, snap) = match self.graphs.get(&key) {
            Some(graph) => (graph, prep.snap),
            None => {
                // Single-flight: concurrent diagram / assistant / completion
                // requests for the same schema wait for ONE build.
                let gate = self.graphs.gate(&key);
                let _built = gate.lock().await;
                match self.graphs.get(&key) {
                    Some(graph) => (graph, prep.snap),
                    None => {
                        let r = match self.finish_resolve(prep).await {
                            Ok(r) => r,
                            Err(e) => {
                                self.graphs.release_gate(&key);
                                return Err(e);
                            }
                        };
                        let built = self.build_schema_graph(&r, schema, max_tables).await;
                        let built = match built {
                            Ok(graph) => Arc::new(graph),
                            Err(e) => {
                                self.graphs.release_gate(&key);
                                return Err(e);
                            }
                        };
                        self.graphs.put(key.clone(), Arc::clone(&built));
                        self.graphs.release_gate(&key);
                        (built, r.snap)
                    }
                }
            }
        };

        let visible_edges = if snap.enforced() {
            // The cached graph is caller-independent; the edge filter is not, so
            // it runs per request — reusing the loaded snapshot with one
            // membership load for all edge targets.
            let targets: Vec<&str> = graph.edges.iter().map(|e| e.to_schema.as_str()).collect();
            let allowed = self
                .authorize_nodes(&snap, user_id, &targets, "db_browse")
                .await?;
            let edges = graph
                .edges
                .iter()
                .zip(allowed)
                .filter(|(_, ok)| *ok)
                .map(|(edge, _)| edge.clone())
                .collect();
            self.authorize_snap(&snap, user_id, Some(schema), "db_browse")
                .await?;
            edges
        } else {
            graph.edges.clone()
        };
        Ok(SchemaGraph {
            schema: graph.schema.clone(),
            tables: graph.tables.clone(),
            edges: visible_edges,
            relationships: graph.relationships && relationships,
            truncated: graph.truncated,
        })
    }

    /// Build one schema's graph (unfiltered edges): the driver's set-based
    /// [`Driver::schema_graph_bulk`] when it has one (a handful of catalog
    /// queries for the whole schema), else the per-object walk below. A bulk
    /// failure (e.g. a catalog the credentials can't read) falls back too.
    async fn build_schema_graph(
        &self,
        r: &Resolved,
        schema: &str,
        max_tables: usize,
    ) -> Result<SchemaGraph> {
        let driver = Arc::clone(&r.driver);
        let cfg = r.config.clone();
        match r
            .with_lifecycle(driver.schema_graph_bulk(&cfg, schema, max_tables))
            .await
        {
            Ok(Some(graph)) => return Ok(graph),
            Ok(None) => {}
            Err(e) => {
                if let Some(token) = cfg.lifecycle.as_ref() {
                    token.check()?;
                }
                tracing::debug!(error = %e, schema, "bulk schema read failed; walking objects");
            }
        }
        let relationships = driver.capabilities().joins;
        // Enumerate the table-like objects under the schema. We list the db
        // node's children and descend one level into any "folder" grouping
        // (MySQL exposes Tables/Views as folders); ClickHouse/Mongo list the
        // tables/collections directly.
        let db_path = NodePath::parse(&format!("db:{schema}"));
        let mut object_nodes: Vec<SchemaNode> = Vec::new();
        let mut total_seen = 0usize;
        for node in r
            .with_lifecycle(driver.schema_children(&cfg, &db_path, None))
            .await?
        {
            match node.kind {
                NodeKind::Folder => {
                    let child = NodePath::parse(&node.id);
                    for inner in r
                        .with_lifecycle(driver.schema_children(&cfg, &child, None))
                        .await?
                    {
                        // Only table-like objects belong on the ERD — skip routine
                        // folders (Procedures/Functions), whose children are
                        // stored procedures/functions, not diagrammable tables.
                        if !matches!(
                            inner.kind,
                            NodeKind::Table | NodeKind::View | NodeKind::Collection
                        ) {
                            continue;
                        }
                        total_seen += 1;
                        if object_nodes.len() < max_tables {
                            object_nodes.push(inner);
                        }
                    }
                }
                NodeKind::Table | NodeKind::View | NodeKind::Collection => {
                    total_seen += 1;
                    if object_nodes.len() < max_tables {
                        object_nodes.push(node);
                    }
                }
                _ => {}
            }
        }
        let truncated = total_seen > object_nodes.len();

        // Fetch each object's detail in parallel (capped at 8 concurrent
        // in-flight round-trips) and project it onto the graph shape. A single
        // object that fails to introspect is skipped rather than failing the
        // whole diagram (a dropped/locked table shouldn't blank the canvas).
        //
        // Over an SSH tunnel each `object_detail` is one full RTT; running them
        // sequentially on a schema with 60 tables is 60 serial RTTs. At
        // concurrency-8 that shrinks to ~8 parallel waves → ~8× faster for
        // large schemas while staying well below typical MySQL `max_connections`.
        const GRAPH_CONCURRENCY: usize = 8;
        let schema_str = schema.to_string();
        let detail_results: Vec<(SchemaNode, Option<ObjectDetail>)> = stream::iter(object_nodes)
            .map(|node| {
                let driver = Arc::clone(&driver);
                let cfg = cfg.clone();
                async move {
                    let path = NodePath::parse(&node.id);
                    let operation = driver.object_detail(&cfg, &path);
                    let detail = match cfg.lifecycle.as_ref() {
                        Some(token) => token.run(operation).await,
                        None => operation.await,
                    }
                    .ok();
                    (node, detail)
                }
            })
            .buffer_unordered(GRAPH_CONCURRENCY)
            .collect()
            .await;

        if let Some(token) = cfg.lifecycle.as_ref() {
            token.check()?;
        }
        let mut tables: Vec<GraphTable> = Vec::with_capacity(detail_results.len());
        let mut edges: Vec<GraphEdge> = Vec::new();
        for (node, maybe_detail) in detail_results {
            let detail = match maybe_detail {
                Some(d) => d,
                None => continue,
            };
            let pk: std::collections::HashSet<&str> =
                detail.primary_key.iter().map(String::as_str).collect();
            let fk_cols: std::collections::HashSet<&str> = detail
                .foreign_keys
                .iter()
                .flat_map(|fk| fk.columns.iter().map(String::as_str))
                .collect();
            let columns = detail
                .columns
                .iter()
                .map(|c| GraphColumn {
                    name: c.name.clone(),
                    data_type: c.data_type.clone(),
                    nullable: c.nullable,
                    primary_key: pk.contains(c.name.as_str()),
                    foreign_key: fk_cols.contains(c.name.as_str()),
                })
                .collect();

            for fk in &detail.foreign_keys {
                edges.push(GraphEdge {
                    name: fk.name.clone(),
                    from_table: detail.name.clone(),
                    from_columns: fk.columns.clone(),
                    // Default a missing ref schema to this object's schema (a
                    // self-schema reference); the UI matches on schema.name.
                    to_schema: fk.ref_schema.clone().unwrap_or_else(|| schema_str.clone()),
                    to_table: fk.ref_table.clone(),
                    to_columns: fk.ref_columns.clone(),
                });
            }

            tables.push(GraphTable {
                id: node.id,
                schema: schema_str.clone(),
                name: detail.name,
                kind: detail.kind,
                columns,
            });
        }

        Ok(SchemaGraph {
            schema: schema.to_string(),
            tables,
            edges,
            relationships,
            truncated,
        })
    }

    /// Run a query/command and record it in history (best-effort).
    ///
    /// `user_id` identifies the caller and is written into `db_query_history.user_id`
    /// (since migration 0042) so history can later be filtered per-user.
    ///
    /// When `req.query_id` is set, the query is registered in the in-flight map
    /// for its duration (via [`InFlightGuard`], which removes it on drop even if
    /// the driver errors or the future is cancelled), so a concurrent
    /// [`Self::cancel`] can issue engine-native cancellation against it. The
    /// driver fills the [`CancelToken`] with its native handle as it starts.
    ///
    /// With [`QueryRequest::read_only`] the statement is classified first
    /// ([`ensure_read_only_request`], refused before the driver is touched) and
    /// then runs in the engine's native read-only mode — on ANY connection, and
    /// ahead of the write-guard, so `confirm_write` cannot lift it. Unlike
    /// [`Self::run_read_only`] the caller's `mask` / `max_rows` / paging are kept.
    pub async fn run(&self, conn_id: &Id, user_id: &Id, req: &QueryRequest) -> Result<QueryResult> {
        if req.read_only {
            let conn = self.connections.get(conn_id).await?;
            let engine = Engine::from_kind(conn.kind).ok_or_else(|| {
                Error::Invalid(format!(
                    "connection '{}' is not a queryable database (kind {:?})",
                    conn.name, conn.kind
                ))
            })?;
            ensure_read_only_request(engine, &req.statement)?;
            return self.run_inner(conn_id, user_id, req, true).await;
        }
        self.run_inner(conn_id, user_id, req, false).await
    }

    /// [`Self::run`], optionally forcing the engine's NATIVE read-only mode
    /// (`read_only`, the MCP path): the driver then runs the statement inside a
    /// read-only transaction (MySQL / PostgreSQL) or with the `readonly`
    /// setting (ClickHouse HTTP), regardless of access mode.
    async fn run_inner(
        &self,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        read_only: bool,
    ) -> Result<QueryResult> {
        // The UI's `req.read_only`, not `read_only`: an agent's MCP listing stays recorded.
        let record = process_list::records_history(req.read_only, &req.statement);
        self.run_with(conn_id, user_id, req, read_only, record)
            .await
    }

    /// [`Self::run_inner`] with history recording optional — `record: false` is
    /// for callers that write ONE summary history row for many statements (the
    /// file import: one row per 500-row INSERT batch filled history with the
    /// whole file).
    async fn run_with(
        &self,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        read_only: bool,
        record: bool,
    ) -> Result<QueryResult> {
        // Normalize the scope ONCE: drivers get the canonical node (`kdb:<n>`
        // for a Redis keyspace, the plain name otherwise); authorization and
        // resolution use the bare access child derived from it below.
        let req = &QueryRequest {
            node: crate::access::canonical_node(req.node.as_deref()),
            ..req.clone()
        };
        // One access snapshot for the whole pre-execution phase (access gate,
        // write guard, resolution, native verification) — see DB-06 — and,
        // while still fresh, the pre-execution eligibility check (DB2-06).
        let snap = self.access_snapshot(conn_id).await?;
        let snap_at = Instant::now();
        self.execution_access_snap(&snap, user_id, req).await?;
        Self::guard_write_conn(&snap.conn, req)?;
        let child = crate::access::child(req.node.as_deref());
        let mut r = self
            .resolve_snap(
                &snap,
                conn_id,
                user_id,
                child.as_deref(),
                "db_query",
                SecretRead::CompletionCached,
            )
            .await?;
        // A form restricted SQL can't prove got here only for an unrestricted
        // caller (`execution_access_snap`), on the lexer's classification.
        if snap.enforced()
            && !crate::access::only_reads(
                &crate::access::operations(r.config.engine, &req.statement).or_else(|_| {
                    crate::access::lexer_operations(r.config.engine, &req.statement)
                })?,
            )
        {
            // Direct nonproduction mutations passed their separate resource gate.
            // Approved changes use another resolver operation entirely.
            r.config
                .params
                .as_object_mut()
                .unwrap()
                .remove("__read_only_execution");
        }
        if read_only || snap.conn.read_only {
            // Set AFTER the enforced-mode removal above: the MCP path is
            // read-only whatever the statement classified as. The flag is
            // server-derived (config parsing strips `__` keys from stored
            // params) and excluded from the pool cache key. A Read-only
            // connection runs every statement this way too: the classifier
            // cannot see inside a function, so `SELECT writes_rows()` passes
            // it — the engine's own READ ONLY transaction (ClickHouse
            // `readonly=2`) refuses the write.
            force_read_only_execution(&mut r.config.params);
        }
        self.verify_native_snap(&snap, conn_id, user_id, &r).await?;
        let token = CancelToken::new();
        let pre = Some((snap, snap_at));

        // Without a `query_id` there is nothing to cancel or re-attach to —
        // request-scoped execution (agents over MCP, widgets) stays inline.
        let Some(qid) = req.query_id.clone().filter(|s| !s.is_empty()) else {
            return self
                .execute_recorded(r, conn_id, user_id, req, &token, record, pre)
                .await;
        };

        let governed = r.config.params.get("__access_scope").is_some();
        let qid = if governed {
            format!("{user_id}:{qid}")
        } else {
            qid
        };
        // Register the in-flight query so a cancel can find it. The guard moves
        // into the detached task below, so the entry lives exactly as long as
        // the execution — not as long as the HTTP request.
        if let Ok(mut map) = self.in_flight.lock() {
            if map.contains_key(&qid) {
                return Err(Error::Conflict("query id is already running".into()));
            }
            map.insert(
                qid.clone(),
                InFlightQuery {
                    conn_id: conn_id.clone(),
                    user_id: user_id.clone(),
                    resolved: Some(r.clone()),
                    token: token.clone(),
                    abort: None,
                    started: Instant::now(),
                },
            );
        }
        let guard = InFlightGuard {
            map: Arc::clone(&self.in_flight),
            key: qid.clone(),
        };

        if governed {
            let _guard = guard;
            return self
                .execute_recorded(r, conn_id, user_id, req, &token, record, pre)
                .await;
        }
        // Detached execution: the query runs in its own task, so a dropped HTTP
        // request (page navigation, window close, network blip) no longer
        // cancels the database work — only an explicit `cancel` does. The task
        // hands the outcome back over a oneshot; when the waiter is already
        // gone, the outcome is parked in `finished` instead, for the client to
        // collect via [`Self::query_status`]. Outcomes are parked ONLY when
        // nobody was waiting, so the common delivered-response path retains
        // nothing.
        let (out_tx, out_rx) = tokio::sync::oneshot::channel();
        let svc = self.clone();
        let (cid, uid, req_owned) = (conn_id.clone(), user_id.clone(), req.clone());
        let abort_key = qid.clone();
        let task = tokio::spawn(otto_core::auth::carry_request_credential(async move {
            let _guard = guard;
            let result = svc
                .execute_recorded(r, &cid, &uid, &req_owned, &token, record, pre)
                .await;
            if let Err(result) = out_tx.send(result) {
                let outcome: std::result::Result<Arc<QueryResult>, String> =
                    result.map(Arc::new).map_err(|e| e.to_string());
                let now = Instant::now();
                if let Ok(mut store) = svc.finished.lock() {
                    store.park(qid, cid, outcome, now);
                }
                ensure_finished_janitor(&svc.finished);
            }
            // `_guard` drops here — AFTER parking — so `query_status` never
            // reports "unknown" in the gap between running and parked.
        }));
        // Let a cancel abort the task. If it already finished, its guard removed
        // the entry and there is nothing to attach to.
        if let Ok(mut map) = self.in_flight.lock() {
            if let Some(entry) = map.get_mut(&abort_key) {
                entry.abort = Some(task.abort_handle());
            }
        }
        out_rx
            .await
            // The task only ends without sending when a cancel aborted it.
            .map_err(|_| Error::Conflict("query was stopped before it returned a result".into()))?
    }

    /// Execute one driver attempt while periodically re-checking caller
    /// eligibility. Returns `Err(access_err)` if eligibility is revoked
    /// mid-flight (after cancelling the query), or `Ok(driver_result)` when the
    /// driver finishes.
    async fn run_with_eligibility(
        &self,
        r: &Resolved,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        token: &CancelToken,
    ) -> Result<Result<QueryResult>> {
        let execution = otto_telemetry::context::measure_result(
            "db.driver.execute",
            r.with_lifecycle(r.driver.run_tracked(&r.config, req, token)),
        );
        tokio::pin!(execution);
        // The check above just ran: the first re-check is one tick away (a
        // plain `interval` fires immediately and re-read everything at t=0).
        let mut interval = tokio::time::interval_at(
            tokio::time::Instant::now() + ELIGIBILITY_TICK,
            ELIGIBILITY_TICK,
        );
        loop {
            tokio::select! {
                result = &mut execution => return Ok(result),
                _ = interval.tick() => {
                    let eligibility = self.query_eligible(conn_id, user_id, req, r).await;
                    if let Err(error) = eligibility {
                        if let Some(handle) = token.handle() {
                            let _ = r.driver.cancel(&r.config, &handle).await;
                        }
                        return Err(error);
                    }
                }
            }
        }
    }

    /// Drive the resolved driver, apply opt-in masking, and record history —
    /// the shared tail of [`Self::run`] for both inline and detached execution.
    ///
    /// `pre` is the caller's pre-execution [`AccessSnapshot`] and when it was
    /// loaded: the eligibility check right before execution reuses it while it
    /// is younger than [`PRE_SNAPSHOT_REUSE`] instead of re-reading the same
    /// two rows back to back (DB2-06). Older (a slow keychain read or native
    /// verification in between) → a fresh read, as before.
    #[allow(clippy::too_many_arguments)]
    async fn execute_recorded(
        &self,
        mut r: Resolved,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        token: &CancelToken,
        record: bool,
        pre: Option<(AccessSnapshot, Instant)>,
    ) -> Result<QueryResult> {
        let started = Instant::now();
        match pre.filter(|(_, at)| at.elapsed() < PRE_SNAPSHOT_REUSE) {
            Some((snap, _)) => self.query_eligible_snap(&snap, user_id, req, &r).await?,
            None => {
                otto_telemetry::context::measure_result(
                    "db.access.check",
                    self.query_eligible(conn_id, user_id, req, &r),
                )
                .await?
            }
        }
        self.prepare_local_infile(conn_id, user_id, &req.statement, &mut r.config)
            .await?;
        self.prepare_mongosh_access(user_id, &req.statement, &mut r.config)
            .await?;
        let is_read_only = req.read_only
            || r.config
                .params
                .get("__read_only_execution")
                .and_then(Value::as_bool)
                == Some(true);
        let mut result = self
            .run_with_eligibility(&r, conn_id, user_id, req, token)
            .await?;
        if is_read_only && result.as_ref().is_err_and(|e| dead_session(&e.to_string())) {
            // First attempt already dropped the dead pool (and evicted the
            // cached tunnel on transport socket failure). If the tunnel died or
            // was evicted, re-resolve so the single retry gets a fresh port.
            let needs_fresh_tunnel = r._tunnel.as_ref().is_some_and(|t| {
                !t.is_alive()
                    || result
                        .as_ref()
                        .err()
                        .is_some_and(|e| is_transport_socket_failure(&e.to_string()))
            });
            if needs_fresh_tunnel {
                let child = crate::access::child(req.node.as_deref());
                if let Ok(mut fresh) = self
                    .resolve(conn_id, user_id, child.as_deref(), "db_query")
                    .await
                {
                    force_read_only_execution(&mut fresh.config.params);
                    r = fresh;
                }
            }
            result = self
                .run_with_eligibility(&r, conn_id, user_id, req, token)
                .await?;
        }
        if r.secret_from_cache
            && result
                .as_ref()
                .is_err_and(|e| meta_cache::is_auth_failure(&e.to_string()))
        {
            result = self
                .retry_query_on_auth_failure(&mut r, conn_id, user_id, req, is_read_only, token)
                .await?;
        }
        otto_telemetry::context::measure_result(
            "db.access.check",
            self.query_eligible(conn_id, user_id, req, &r),
        )
        .await?;
        let elapsed = started.elapsed().as_millis() as i64;

        // Apply server-side PII masking when the request opts in. Raw cell values
        // are passed through `otto_core::redact::redact_json` before leaving the
        // server — unmasked data never reaches the client when the flag is set.
        // Multi-statement batches carry later result sets in `more_results`, so
        // mask those too (never leak an unmasked cell just because it was the 2nd
        // statement).
        let result = result
            .map(|mut res| {
                if req.mask == Some(true) {
                    mask_result(&mut res);
                }
                res
            })
            .map_err(|e| self.with_name_suggestions(&r, conn_id, user_id, req, e));

        match &result {
            _ if !record => {}
            Ok(res) => {
                let _ = self
                    .repo
                    .add_history(
                        conn_id,
                        user_id,
                        &req.statement,
                        true,
                        elapsed,
                        res.stats.row_count as i64,
                        None,
                    )
                    .await;
            }
            Err(e) => {
                let _ = self
                    .repo
                    .add_history(
                        conn_id,
                        user_id,
                        &req.statement,
                        false,
                        elapsed,
                        0,
                        Some(&e.to_string()),
                    )
                    .await;
            }
        }
        // Whoever ran it (agent, multi-run, workflow, another tab), and even
        // when it failed part-way: the cached schema may no longer be true.
        if crate::sql_class::changes_schema(r.config.engine, &req.statement) {
            self.drop_cached_metadata(&r, conn_id).await;
        }
        result
    }

    /// On an unknown column/table error, append `SUGGEST: a, b` — the nearest
    /// names from the completion snapshot ALREADY cached for this connection
    /// (the driver's own, or the enforced path's access-scoped one). No network
    /// and no build: a cold cache just means no suggestions.
    fn with_name_suggestions(
        &self,
        r: &Resolved,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
        e: Error,
    ) -> Error {
        let Error::Upstream(msg) = &e else {
            return e;
        };
        let Some(unknown) = crate::errors::unknown_name(r.config.engine, msg) else {
            return e;
        };
        // The scope a completion snapshot is keyed on: the editor's active
        // db/schema, else the profile default; Postgres defaults to `public`.
        let mut scopes: Vec<String> = Vec::new();
        for s in [
            req.node.clone(),
            r.config.database.clone(),
            Some("public".to_string()),
            Some(String::new()),
        ]
        .into_iter()
        .flatten()
        {
            if !scopes.contains(&s) {
                scopes.push(s);
            }
        }
        let snap = scopes.iter().find_map(|scope| {
            r.driver
                .cached_completion_snapshot(&r.config, scope)
                .or_else(|| {
                    self.enforced_completions
                        .get_snapshot(conn_id.as_str(), &format!("{user_id}\u{0}{scope}"))
                })
                .filter(|snap| !snap.objects.is_empty())
        });
        let Some(snap) = snap else {
            return e;
        };
        let names = crate::errors::suggest_from_snapshot(&unknown, &snap, &req.statement);
        if names.is_empty() {
            return e;
        }
        Error::Upstream(crate::errors::with_suggestions(msg.clone(), &names))
    }

    /// Re-attach probe for a query previously submitted with `query_id`:
    /// `"running"` while its detached task executes, `"done"` (+ result/error)
    /// while its parked outcome is retained, `"unknown"` otherwise (never seen,
    /// delivered to a live waiter, or expired). Scoped to `conn_id` — a probe
    /// must not read another connection's outcome through a reused id.
    pub async fn query_status(
        &self,
        conn_id: &Id,
        user_id: &Id,
        query_id: &str,
    ) -> Result<QueryStatus> {
        let s = self.query_status_shared(conn_id, user_id, query_id).await?;
        Ok(QueryStatus {
            status: s.status,
            result: s.result.map(|a| (*a).clone()),
            error: s.error,
            elapsed_ms: s.elapsed_ms,
        })
    }

    /// Shared variant of [`Self::query_status`] returning `Arc<QueryResult>` so
    /// HTTP re-attach avoids cloning large results under the mutex (G19).
    pub async fn query_status_shared(
        &self,
        conn_id: &Id,
        user_id: &Id,
        query_id: &str,
    ) -> Result<SharedQueryStatus> {
        self.authorize(conn_id, user_id, None, "discover").await?;
        let key = if self.is_enforced(conn_id).await? {
            format!("{user_id}:{query_id}")
        } else {
            query_id.to_string()
        };
        if let Some(st) = self.in_flight.lock().ok().and_then(|m| {
            m.get(&key)
                .filter(|q| &q.conn_id == conn_id)
                .map(InFlightQuery::running_status)
        }) {
            return Ok(SharedQueryStatus::from(st));
        }
        if key != query_id {
            return Ok(SharedQueryStatus::unknown());
        }
        let outcome = self.finished.lock().ok().and_then(|mut store| {
            store
                .get(query_id, conn_id, Instant::now())
                .map(|f| match &f.outcome {
                    Ok(res) => Ok(Arc::clone(res)),
                    Err(e) => Err(e.clone()),
                })
        });
        Ok(match outcome {
            Some(Ok(shared)) => SharedQueryStatus::done_ok(shared),
            Some(Err(e)) => SharedQueryStatus::done_err(e),
            None => SharedQueryStatus::unknown(),
        })
    }

    /// Run a query on behalf of an **agent over MCP**, enforcing read-only
    /// **unconditionally** — independent of the connection's write-guard. The
    /// statement is classified *before* the driver is touched ([`ensure_read_only`]),
    /// so a write/DDL (or a statement against a non-queryable connection kind) is
    /// refused without ever connecting. Rows are hard-capped at [`MCP_MAX_ROWS`] and
    /// PII masking is forced on, since the result lands in an agent's transcript.
    ///
    /// This is the trust boundary for LLM-supplied SQL: unlike [`Self::run`] /
    /// [`Self::guard_write`] (which only block writes on *guarded* connections), no
    /// write can pass here on any connection.
    pub async fn run_read_only(
        &self,
        conn_id: &Id,
        user_id: &Id,
        req: &QueryRequest,
    ) -> Result<QueryResult> {
        let conn = self.connections.get(conn_id).await?;
        let engine = Engine::from_kind(conn.kind).ok_or_else(|| {
            Error::Invalid(format!(
                "connection '{}' is not a queryable database (kind {:?})",
                conn.name, conn.kind
            ))
        })?;
        ensure_read_only(engine, &req.statement)?;
        let max_rows = Some(req.max_rows.unwrap_or(MCP_MAX_ROWS).min(MCP_MAX_ROWS));
        let safe = QueryRequest {
            statement: req.statement.clone(),
            max_rows,
            node: req.node.clone(),
            // Always bounded (integrations-4-02): never `None` or `0`.
            timeout_ms: Some(mcp_query_timeout_ms(req.timeout_ms)),
            // Force the safe defaults: never confirm a write, never use the
            // explain/params side-channels, always mask PII for an agent.
            confirm_write: false,
            explain: false,
            params: None,
            query_id: None,
            mask: Some(true),
            offset: None,
            cursor: None,
            // This path forces native read-only itself (below).
            read_only: false,
        };
        // Second barrier: execute in the engine's native read-only mode —
        // MySQL `START TRANSACTION READ ONLY` / PostgreSQL `BEGIN READ ONLY`
        // (rolled back afterwards), ClickHouse `readonly` on either transport. MongoDB
        // and Redis have no such mode; their gate is a positive allow-list of
        // read operations (Mongo: find/count/countDocuments/distinct/getIndexes
        // and aggregations without `$out`/`$merge`; Redis: known read commands only).
        let mut res = self.run_inner(conn_id, user_id, &safe, true).await?;
        clip_cells(&mut res, MCP_CELL_CHARS);
        Ok(res)
    }

    /// Export a (potentially huge) **uncapped** read result to a local file, in
    /// the chosen `ExportFormat`, **streaming** through the driver's native
    /// cursor/stream so daemon memory stays bounded regardless of result size.
    ///
    /// Resolves the connection + SSH tunnel exactly like [`Self::run`] (the
    /// driver receives the resolved endpoint), then dispatches to
    /// [`crate::driver::Driver::export_to_path`]. The write-guard still applies —
    /// a write statement on a guarded connection is refused (export is for reads)
    /// — but here `confirm_write` is implicitly false (no UI confirmation path),
    /// so a guarded write is always blocked. Returns the rows/bytes written and
    /// the wall-clock duration.
    ///
    /// `user_id` is recorded in history like a normal run.
    /// Import a local file into an existing table/collection. Parses the file,
    /// then imports per engine — respecting the write guard + `confirm_write` on
    /// every engine:
    /// - **SQL (MySQL/ClickHouse):** builds batched `INSERT`s and runs each batch
    ///   through the guarded `run` path (so guard/history/masking all apply).
    /// - **MongoDB:** guards once (an `insertMany` is a write), coerces CSV/TSV
    ///   string cells to inferred types (Mongo is schemaless), then `insertMany`s
    ///   in batches via the driver.
    ///
    /// Redis has no bulk-load surface (documented out).
    async fn prepare_import(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
    ) -> Result<(Engine, Option<String>)> {
        let conn = self.connections.get(conn_id).await?;
        let engine = Engine::from_kind(conn.kind)
            .ok_or_else(|| Error::Invalid("connection is not a browsable database".into()))?;
        if matches!(engine, Engine::Redis) {
            return Err(Error::Invalid(
                "file import is not supported for redis".into(),
            ));
        }
        let canonical = crate::access::canonical_node(node);
        self.authorize(conn_id, user_id, canonical.as_deref(), "db_data")
            .await?;
        if self.is_enforced(conn_id).await? && !matches!(engine, Engine::Mysql | Engine::Postgres) {
            return Err(crate::native_access::setup_error(
                "restricted imports are unsupported for this engine",
            ));
        }
        Ok((engine, canonical))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn import_from_path(
        &self,
        conn_id: &Id,
        user_id: &Id,
        local_path: &str,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        batch_size: usize,
        confirm_write: bool,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts> {
        self.require_local_path_access(conn_id, user_id).await?;
        let (engine, canonical) = self.prepare_import(conn_id, user_id, node).await?;
        let node = canonical.as_deref();
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Conflict("import was canceled".into()));
        }
        if matches!(engine, Engine::Clickhouse) {
            let statement = clickhouse_insert(table, format);
            if let Some(r) = self
                .clickhouse_stream_target(conn_id, user_id, &statement, node, confirm_write)
                .await?
            {
                let file = tokio::fs::File::open(local_path)
                    .await
                    .map_err(|e| Error::Invalid(format!("read import file: {e}")))?;
                let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
                return self
                    .clickhouse_stream_import(
                        conn_id,
                        user_id,
                        &r,
                        &statement,
                        table,
                        node,
                        body,
                        cancel.as_ref(),
                    )
                    .await;
            }
            if format.is_binary() {
                return Err(Error::Invalid(
                    "Parquet, Arrow and ORC imports need the ClickHouse HTTP port (8123/8443)"
                        .into(),
                ));
            }
        }
        let meta = tokio::fs::metadata(local_path)
            .await
            .map_err(|e| Error::Invalid(format!("read import file: {e}")))?;
        if meta.len() > IMPORT_MAX_BYTES {
            return Err(Error::Invalid(format!(
                "import file is {} bytes — larger than the {} MiB import cap; split the file or load it with the engine's native bulk loader",
                meta.len(), IMPORT_MAX_BYTES / (1024 * 1024)
            )));
        }
        let bytes = tokio::fs::read(local_path)
            .await
            .map_err(|e| Error::Invalid(format!("read import file: {e}")))?;
        self.import_bytes(
            conn_id,
            user_id,
            engine,
            bytes,
            format,
            table,
            node,
            batch_size,
            confirm_write,
            cancel,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn import_upload<B>(
        &self,
        conn_id: &Id,
        user_id: &Id,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        batch_size: usize,
        confirm_write: bool,
        body: B,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts>
    where
        B: futures_util::Stream<Item = std::io::Result<bytes::Bytes>> + Send + 'static,
    {
        use futures_util::StreamExt as _;
        let (engine, canonical) = self.prepare_import(conn_id, user_id, node).await?;
        let node = canonical.as_deref();
        if matches!(engine, Engine::Clickhouse) {
            let statement = clickhouse_insert(table, format);
            if let Some(r) = self
                .clickhouse_stream_target(conn_id, user_id, &statement, node, confirm_write)
                .await?
            {
                let body = reqwest::Body::wrap_stream(body);
                return self
                    .clickhouse_stream_import(
                        conn_id,
                        user_id,
                        &r,
                        &statement,
                        table,
                        node,
                        body,
                        cancel.as_ref(),
                    )
                    .await;
            }
        }
        if format.is_binary() {
            return Err(Error::Invalid(
                "Parquet, Arrow and ORC imports are supported for ClickHouse (HTTP) only".into(),
            ));
        }
        let mut bytes = Vec::new();
        let mut body = std::pin::pin!(body);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| Error::Invalid(format!("read upload: {e}")))?;
            if (bytes.len() + chunk.len()) as u64 > IMPORT_MAX_BYTES {
                return Err(Error::Invalid(format!(
                    "upload is larger than the {} MiB import cap for this engine",
                    IMPORT_MAX_BYTES / (1024 * 1024)
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        self.import_bytes(
            conn_id,
            user_id,
            engine,
            bytes,
            format,
            table,
            node,
            batch_size,
            confirm_write,
            cancel,
        )
        .await
    }

    /// Move each serial / identity sequence among the imported `columns` past
    /// the table's largest id, so the application's next INSERT does not hit
    /// a duplicate key (an empty table's sequence stays "not yet called").
    /// Best effort, through the guarded run path; answers a history note.
    async fn advance_pg_sequences(
        &self,
        conn_id: &Id,
        user_id: &Id,
        base: &QueryRequest,
        table: &str,
        columns: &[String],
    ) -> String {
        let lit = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let flavor = crate::import::SqlFlavor::Postgres;
        let tbl = lit(&flavor.ident(table));
        let run = |statement: String| {
            let req = QueryRequest {
                statement,
                ..base.clone()
            };
            async move { self.run_with(conn_id, user_id, &req, false, false).await }
        };
        let list = columns
            .iter()
            .map(|c| lit(c))
            .collect::<Vec<_>>()
            .join(", ");
        // The search path picks the schema, as it does for the INSERTs.
        let Ok(serial) = run(format!(
            "SELECT column_name FROM information_schema.columns \
             WHERE table_name = {} AND column_name IN ({list}) \
             AND (column_default LIKE 'nextval(%' OR is_identity = 'YES')",
            lit(table)
        ))
        .await
        else {
            return String::new();
        };
        let mut note = String::new();
        for col in serial.rows.iter().filter_map(|r| r.first()?.as_str()) {
            let c = flavor.ident(col);
            let sql = format!(
                "SELECT setval(pg_get_serial_sequence({tbl}, {}), \
                 GREATEST(COALESCE(MAX({c})::bigint, 0), 1), MAX({c}) IS NOT NULL) FROM {}",
                lit(col),
                flavor.ident(table)
            );
            if let Ok(res) = run(sql).await {
                if let Some(v) = res.rows.first().and_then(|r| r.first()) {
                    note.push_str(&format!("; {col} sequence now at {v}"));
                }
            }
        }
        note
    }

    /// Which row of a failed import batch the engine rejects, and its message.
    /// A failed multi-row INSERT on InnoDB / Postgres inserted nothing, so its
    /// rows re-run one statement each inside `BEGIN … ROLLBACK`: the driver
    /// stops at the failing statement and nothing from the probe lands. A
    /// non-transactional MySQL table (MyISAM) is not probed.
    #[allow(clippy::too_many_arguments)]
    async fn failing_row(
        &self,
        conn_id: &Id,
        user_id: &Id,
        batch: &QueryRequest,
        table: &str,
        columns: &[String],
        chunk: &[Vec<Value>],
        flavor: crate::import::SqlFlavor,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Option<(usize, String)> {
        let run = |statement: String| {
            let req = QueryRequest {
                statement,
                ..batch.clone()
            };
            async move {
                race_import_cancel(cancel, self.run_with(conn_id, user_id, &req, false, false))
                    .await
            }
        };
        if matches!(flavor, crate::import::SqlFlavor::Mysql) {
            let status = run(format!(
                "SHOW TABLE STATUS LIKE '{}'",
                table.replace('\\', "\\\\").replace('\'', "''")
            ))
            .await
            .ok()?;
            let col = |name: &str| {
                status
                    .columns
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(name))
            };
            let (name, engine) = (col("Name")?, col("Engine")?);
            let row = status
                .rows
                .iter()
                .find(|r| r.get(name).and_then(Value::as_str) == Some(table))?;
            if row.get(engine)?.as_str()? != "InnoDB" {
                return None;
            }
        }
        let mut sql = String::from("BEGIN;\n");
        for i in 0..chunk.len() {
            sql.push_str(&crate::import::build_insert_batch(
                table,
                columns,
                &chunk[i..=i],
                flavor,
            ));
            sql.push_str(";\n");
        }
        sql.push_str("ROLLBACK;");
        let res = run(sql).await.ok()?;
        let failed = res.more_results.last().filter(|r| r.errored)?;
        // Entry 0 is BEGIN; the errored entry is the failing row's statement.
        Some((res.more_results.len() - 1, failed.message.clone()?))
    }

    /// Run the write gates for a streamed ClickHouse `INSERT … FORMAT X` —
    /// the same sequence as `run_with` (access snapshot + execution access,
    /// write guard with the person's confirmation, resolution, native
    /// verification) — and return the target when it speaks HTTP. `None`:
    /// a native-protocol connection, which takes the parsed-rows path.
    async fn clickhouse_stream_target(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
        confirm_write: bool,
    ) -> Result<Option<Resolved>> {
        let req = QueryRequest {
            statement: statement.to_string(),
            node: node.map(str::to_owned),
            confirm_write,
            ..QueryRequest::default()
        };
        let snap = self.access_snapshot(conn_id).await?;
        self.execution_access_snap(&snap, user_id, &req).await?;
        Self::guard_write_conn(&snap.conn, &req)?;
        let child = crate::access::child(node);
        let r = self
            .resolve_snap(
                &snap,
                conn_id,
                user_id,
                child.as_deref(),
                "db_data",
                SecretRead::CompletionCached,
            )
            .await?;
        self.verify_native_snap(&snap, conn_id, user_id, &r).await?;
        Ok(crate::drivers::clickhouse::uses_http(&r.config).then_some(r))
    }

    /// Stream `body` into `statement` and record ONE history row.
    #[allow(clippy::too_many_arguments)]
    async fn clickhouse_stream_import(
        &self,
        conn_id: &Id,
        user_id: &Id,
        r: &Resolved,
        statement: &str,
        table: &str,
        node: Option<&str>,
        body: reqwest::Body,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts> {
        let started = Instant::now();
        let fut = r.with_lifecycle(r.driver.insert_formatted(&r.config, statement, body, node));
        let result = race_import_cancel(cancel, fut).await;
        let rows = *result.as_ref().unwrap_or(&0);
        let _ = self
            .repo
            .add_history(
                conn_id,
                user_id,
                &format!("import {rows} row(s) → {table} ({statement})"),
                result.is_ok(),
                started.elapsed().as_millis() as i64,
                rows as i64,
                result.as_ref().err().map(|e| e.to_string()).as_deref(),
            )
            .await;
        result.map(|rows| ImportCounts { rows, batches: 1 })
    }

    /// The parse + batched-insert import shared by the path and upload entry
    /// points (MySQL/PostgreSQL/MongoDB, and ClickHouse over native TCP).
    #[allow(clippy::too_many_arguments)]
    async fn import_bytes(
        &self,
        conn_id: &Id,
        user_id: &Id,
        engine: Engine,
        bytes: Vec<u8>,
        format: crate::import::ImportFormat,
        table: &str,
        node: Option<&str>,
        batch_size: usize,
        confirm_write: bool,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<ImportCounts> {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Conflict("import was canceled".into()));
        }
        // Parsing up to IMPORT_MAX_BYTES of CSV/JSON is up to a second of CPU:
        // run it on the blocking pool, and let the raw bytes go with it.
        let mut parsed =
            tokio::task::spawn_blocking(move || crate::import::parse_rows(format, &bytes))
                .await
                .map_err(|e| Error::Internal(format!("import parse task failed: {e}")))??;

        match engine {
            // SQL engines import as batched INSERTs through the guarded `run`
            // path; identifier quoting AND literal escaping are engine-aware
            // (see `import::SqlFlavor`).
            Engine::Mysql | Engine::Clickhouse | Engine::Postgres => {
                let flavor = match engine {
                    Engine::Postgres => crate::import::SqlFlavor::Postgres,
                    Engine::Clickhouse => crate::import::SqlFlavor::Clickhouse,
                    _ => crate::import::SqlFlavor::Mysql,
                };
                // One batch statement at a time (never the whole file's SQL at
                // once), each through the guarded run path — but recorded as
                // ONE summary history row for the import, not a full INSERT
                // text per batch.
                let started = Instant::now();
                let mut counts = ImportCounts::default();
                let mut failure: Option<Error> = None;
                let batch_sz = batch_size.max(1);
                if !parsed.columns.is_empty() {
                    let mut rows = std::mem::take(&mut parsed.rows);
                    let mut start = 0usize;
                    while start < rows.len() {
                        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
                            failure = Some(Error::Conflict("import was canceled".into()));
                            break;
                        }
                        let end = (start + batch_sz).min(rows.len());
                        let req = QueryRequest {
                            statement: crate::import::build_insert_batch(
                                table,
                                &parsed.columns,
                                &rows[start..end],
                                flavor,
                            ),
                            node: node.map(str::to_owned),
                            confirm_write,
                            ..QueryRequest::default()
                        };
                        // Routes through guard_write. A guarded connection
                        // without confirm_write fails here with write_blocked: 409.
                        let step = self.run_with(conn_id, user_id, &req, false, false);
                        match race_import_cancel(cancel.as_ref(), step).await {
                            Ok(res) => {
                                // ClickHouse reports no affected count for a write.
                                counts.rows += res.rows_affected.unwrap_or((end - start) as u64);
                                counts.batches += 1;
                            }
                            Err(Error::Upstream(msg))
                                if matches!(engine, Engine::Mysql | Engine::Postgres) =>
                            {
                                let probe = self
                                    .failing_row(
                                        conn_id,
                                        user_id,
                                        &req,
                                        table,
                                        &parsed.columns,
                                        &rows[start..end],
                                        flavor,
                                        cancel.as_ref(),
                                    )
                                    .await;
                                failure = Some(Error::Upstream(match probe {
                                    Some((i, row_msg)) => {
                                        let n = start + i + 1;
                                        match format {
                                            crate::import::ImportFormat::Csv
                                            | crate::import::ImportFormat::Tsv => {
                                                format!("file row {}: {row_msg}", n + 1)
                                            }
                                            _ => format!("record {n}: {row_msg}"),
                                        }
                                    }
                                    None => msg,
                                }));
                                break;
                            }
                            Err(e) => {
                                failure = Some(e);
                                break;
                            }
                        }
                        // Free consumed rows in place once run so memory drops per batch.
                        for row in &mut rows[start..end] {
                            *row = Vec::new();
                        }
                        start = end;
                    }
                }
                // Best-effort summary row. A batch the write guard refused
                // never ran, so (like a guarded single statement) it isn't
                // recorded.
                let mut note = String::new();
                if failure.is_none() && counts.rows > 0 && matches!(engine, Engine::Postgres) {
                    let probe = QueryRequest {
                        node: node.map(str::to_owned),
                        confirm_write,
                        ..QueryRequest::default()
                    };
                    note = self
                        .advance_pg_sequences(conn_id, user_id, &probe, table, &parsed.columns)
                        .await;
                }
                let refused = matches!(&failure, Some(e) if [WRITE_BLOCKED_PREFIX, READ_ONLY_CONNECTION_PREFIX].iter().any(|p| e.to_string().contains(p.trim_end())));
                if counts.batches > 0 || (failure.is_some() && !refused) {
                    let _ = self
                        .repo
                        .add_history(
                            conn_id,
                            user_id,
                            &format!(
                                "import {} row(s) in {} batch(es) → {table}{note}",
                                counts.rows, counts.batches
                            ),
                            failure.is_none(),
                            started.elapsed().as_millis() as i64,
                            counts.rows as i64,
                            failure.as_ref().map(|e| e.to_string()).as_deref(),
                        )
                        .await;
                }
                match failure {
                    Some(e) => Err(e),
                    None => Ok(counts),
                }
            }
            Engine::Mongodb => {
                // An insertMany is a write — guard once (a `db.<c>.insertMany`
                // shape classifies as a write) with the caller's confirmation.
                let guard_req = QueryRequest {
                    statement: format!("db.{table}.insertMany([])"),
                    node: node.map(str::to_owned),
                    confirm_write,
                    ..QueryRequest::default()
                };
                self.guard_write(conn_id, &guard_req).await?;
                // Mongo is schemaless: coerce CSV/TSV string cells to inferred
                // types (numbers/bools/null) in place to avoid duplicating the table.
                if matches!(
                    format,
                    crate::import::ImportFormat::Csv | crate::import::ImportFormat::Tsv
                ) {
                    crate::import::coerce_rows_in_place(&mut parsed.rows);
                }
                let rows = std::mem::take(&mut parsed.rows);
                self.authorize(conn_id, user_id, node, "db_data").await?;
                let child = crate::access::child(node);
                let r = self
                    .resolve(conn_id, user_id, child.as_deref(), "db_data")
                    .await?;
                self.verify_native(conn_id, user_id, &r).await?;
                let fut = r.with_lifecycle(r.driver.import_rows(
                    &r.config,
                    table,
                    &parsed.columns,
                    &rows,
                    batch_size,
                    node,
                ));
                let (inserted, batches) = race_import_cancel(cancel.as_ref(), fut).await?;
                // Best-effort history entry (one row for the whole import).
                let _ = self
                    .repo
                    .add_history(
                        conn_id,
                        user_id,
                        &format!("import {inserted} document(s) → {table}"),
                        true,
                        0,
                        inserted as i64,
                        None,
                    )
                    .await;
                Ok(ImportCounts {
                    rows: inserted,
                    batches,
                })
            }
            Engine::Redis => unreachable!("redis rejected above"),
        }
    }

    /// Produce a structured [`DbQueryPlan`] for `statement`, dispatching to the
    /// engine's native EXPLAIN via the driver. The statement is EXPLAIN-wrapped
    /// (never executed raw), so this is read-only by construction — no write
    /// guard needed. The connection's SSH tunnel is established by `resolve`,
    /// exactly like [`Self::run`]. Redis has no plan surface (the driver default
    /// returns an `Invalid` error → 400).
    pub async fn query_plan(
        &self,
        conn_id: &Id,
        user_id: &Id,
        statement: &str,
        node: Option<&str>,
    ) -> Result<DbQueryPlan> {
        let canonical = crate::access::canonical_node(node);
        let node = canonical.as_deref();
        let child = crate::access::child(node);
        let r = self
            .resolve(conn_id, user_id, child.as_deref(), "db_query")
            .await?;
        self.execution_access(
            conn_id,
            user_id,
            &QueryRequest {
                statement: statement.into(),
                node: node.map(str::to_owned),
                ..Default::default()
            },
        )
        .await?;
        self.verify_native(conn_id, user_id, &r).await?;
        let result = r
            .with_lifecycle(r.driver.query_plan(&r.config, statement, node))
            .await?;
        self.authorize(conn_id, user_id, node, "db_query").await?;
        Ok(result)
    }

    /// Validate a candidate **read** query by asking the engine for its plan,
    /// without returning rows. SQL engines run `EXPLAIN <sql>`; Mongo runs with
    /// the `explain` flag. Returns the plan rendered as text on success, or the
    /// engine's error message on failure (so the NL loop can feed it back to the
    /// drafter). The caller has already classified `sql` as a read.
    pub async fn explain_validate(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
        sql: &str,
    ) -> std::result::Result<String, String> {
        let conn = self
            .connections
            .get(conn_id)
            .await
            .map_err(|e| e.to_string())?;
        let engine = Engine::from_kind(conn.kind)
            .ok_or_else(|| "connection is not a browsable database".to_string())?;
        let req = match engine {
            Engine::Mysql | Engine::Clickhouse | Engine::Postgres => QueryRequest {
                statement: format!("EXPLAIN {sql}"),
                node: node.map(str::to_string),
                ..QueryRequest::default()
            },
            Engine::Mongodb => QueryRequest {
                statement: sql.to_string(),
                explain: true,
                node: node.map(str::to_string),
                ..QueryRequest::default()
            },
            // Redis has no SQL/plan surface; NL→SQL is gated off for it in the UI.
            Engine::Redis => return Err("EXPLAIN is not supported for Redis".to_string()),
        };
        match self.run(conn_id, user_id, &req).await {
            Ok(res) => Ok(render_plan_text(&res)),
            Err(e) => Err(e.to_string()),
        }
    }

    /// A compact, model-grounding summary of the schema under `node` (or the
    /// connection's default): up to `max_tables` tables, each as
    /// `table(col type, col type, …)`. Built from the same lazy tree the UI
    /// browses, so it's engine-agnostic. Best-effort — an object that fails to
    /// introspect is skipped.
    pub async fn schema_summary(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
        max_tables: usize,
    ) -> Result<String> {
        let schema = node_to_schema(node);
        let graph = self
            .schema_graph(conn_id, user_id, &schema, max_tables)
            .await?;
        let mut out = String::new();
        for t in &graph.tables {
            let cols: Vec<String> = t
                .columns
                .iter()
                .map(|c| format!("{} {}", c.name, c.data_type))
                .collect();
            out.push_str(&format!("{}({})\n", t.name, cols.join(", ")));
        }
        if out.is_empty() {
            out.push_str("(no tables introspected)");
        }
        Ok(out)
    }

    /// A COMPLETE, model-grounding markdown schema for the active database — the
    /// context the DB Assistant agent reads from `SCHEMA.md` before drafting SQL.
    ///
    /// Unlike [`Self::schema_summary`] (one terse line per table) this renders one
    /// block per table with every column (`name type` + PK/FK/NOT-NULL flags) and
    /// a foreign-key section, so the agent can write correct JOINs without probing.
    /// Built from [`Self::schema_graph`] (engine-agnostic introspection) with a
    /// generous table cap; engines without FK metadata (Redis/Mongo) yield tables
    /// with no edges. See [`format_schema_context`] for the (unit-tested) layout.
    pub async fn schema_context(
        &self,
        conn_id: &Id,
        user_id: &Id,
        node: Option<&str>,
    ) -> Result<String> {
        let schema = node_to_schema(node);
        let graph = self
            .schema_graph(conn_id, user_id, &schema, SCHEMA_CONTEXT_MAX_TABLES)
            .await?;
        Ok(format_schema_context(&graph))
    }

    /// Cancel an in-flight query (issued via [`Self::run`] with the same
    /// `query_id`) using engine-native cancellation. The cancel runs on a FRESH
    /// connection re-resolved to the query's endpoint — you can't `KILL` on the
    /// blocked one. An unknown id, a query that already finished, or an engine
    /// without a captured handle is a no-op success (never an error/panic): the
    /// caller just wants the query gone, and a race with completion is benign.
    ///
    /// `conn_id` is the connection the client *thinks* the query belongs to (the
    /// route is connection-scoped for role-gating); we additionally require the
    /// registry entry to match it, so a cancel can't reach across connections.
    /// Stop an in-flight query and report what that achieved.
    ///
    /// The engine-native cancel (`KILL QUERY`, `pg_cancel_backend`, `killOp`)
    /// runs first when the driver captured a handle; the execution then gets
    /// [`CANCEL_GRACE`] to end on its own. When there is no handle (mongosh
    /// scripts, Mongo writes, Redis), or the native cancel did not end it, the
    /// detached task is ABORTED: dropping it kills a mongosh child and stops a
    /// batch before its next statement. Only a real end is reported as
    /// [`CancelStatus::Cancelled`]; an abort is [`CancelStatus::Aborted`],
    /// because a statement already on the server may still complete there.
    pub async fn cancel(
        &self,
        conn_id: &Id,
        user_id: &Id,
        query_id: &str,
    ) -> Result<CancelOutcome> {
        self.authorize(conn_id, user_id, None, "discover").await?;
        let key = if self.is_enforced(conn_id).await? {
            format!("{user_id}:{query_id}")
        } else {
            query_id.into()
        };
        let target = self
            .in_flight
            .lock()
            .map_err(|_| Error::Internal("in-flight registry poisoned".into()))?
            .get(&key)
            .filter(|q| &q.conn_id == conn_id && &q.user_id == user_id)
            .cloned();
        let Some(target) = target else {
            return Ok(CancelOutcome {
                status: CancelStatus::NotRunning,
            });
        };
        let native = match (target.token.handle(), target.resolved.as_ref()) {
            (Some(handle), Some(r)) => match r.driver.cancel(&r.config, &handle).await {
                Ok(()) => true,
                // No task to fall back on: surface the failure as before.
                Err(e) if target.abort.is_none() => return Err(e),
                Err(e) => {
                    tracing::warn!(error = %e, "native query cancel failed; aborting the task");
                    false
                }
            },
            _ => false,
        };
        let status = match target.abort {
            // Inline (governed) execution has no task to drop from here.
            None if native => CancelStatus::Cancelled,
            None => CancelStatus::NotStoppable,
            Some(abort) => {
                if native {
                    let deadline = Instant::now() + CANCEL_GRACE;
                    while !abort.is_finished() && Instant::now() < deadline {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
                if abort.is_finished() {
                    if native {
                        CancelStatus::Cancelled
                    } else {
                        CancelStatus::NotRunning
                    }
                } else {
                    abort.abort();
                    CancelStatus::Aborted
                }
            }
        };
        Ok(CancelOutcome { status })
    }
}

/// Render a plan `QueryResult` as compact text for display + drafter feedback.
fn render_plan_text(res: &crate::types::QueryResult) -> String {
    let mut out = String::new();
    for row in &res.rows {
        let line: Vec<String> = row
            .iter()
            .map(|c| match c {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect();
        out.push_str(&line.join(" | "));
        out.push('\n');
    }
    if out.is_empty() {
        out.push_str("(empty plan)");
    }
    out
}

/// Derive the schema/database name to introspect from a UI node id.
///
/// RC2 fix: the Database tree passes the *active database* node — sometimes a
/// `db:`-tagged [`NodePath`] (`db:shop/table:orders`), sometimes the bare schema
/// name (`player_details`). The old code only handled the first form and silently
/// produced `""` for the second, so the assistant got `(no tables introspected)`.
/// Now an un-tagged node falls back to its raw name. `None` → the connection's
/// default schema (empty string, resolved downstream).
fn node_to_schema(node: Option<&str>) -> String {
    crate::types::Scope::parse(node)
        .map(|scope| scope.child())
        .unwrap_or_default()
}

/// Render a [`SchemaGraph`] as a COMPLETE markdown schema for the DB Assistant —
/// one block per table (every column as `name type` with PK/FK/NOT-NULL flags)
/// plus a foreign-key section. Pure + unit-tested; never panics on an empty graph.
fn format_schema_context(graph: &SchemaGraph) -> String {
    let schema_label = if graph.schema.trim().is_empty() {
        "(default)"
    } else {
        graph.schema.as_str()
    };
    let mut out = format!(
        "# Database schema: {schema_label}\n{} table(s)/collection(s).",
        graph.tables.len()
    );
    if graph.truncated {
        out.push_str(" (list truncated — more tables exist than shown)");
    }
    if !graph.relationships {
        out.push_str(" (this engine exposes no foreign-key relationships)");
    }
    out.push_str("\n\n");

    for t in &graph.tables {
        out.push_str(&format!("## {}\n", t.name));
        if t.columns.is_empty() {
            out.push_str("(no columns introspected)\n\n");
            continue;
        }
        for c in &t.columns {
            let mut flags: Vec<&str> = Vec::new();
            if c.primary_key {
                flags.push("PK");
            }
            if c.foreign_key {
                flags.push("FK");
            }
            if !c.nullable {
                flags.push("NOT NULL");
            }
            let suffix = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            out.push_str(&format!("- {} {}{}\n", c.name, c.data_type, suffix));
        }
        out.push('\n');
    }

    if !graph.edges.is_empty() {
        out.push_str("## Foreign keys\n");
        for e in &graph.edges {
            out.push_str(&format!(
                "- {}({}) -> {}.{}({})\n",
                e.from_table,
                e.from_columns.join(", "),
                e.to_schema,
                e.to_table,
                e.to_columns.join(", "),
            ));
        }
        out.push('\n');
    }
    out
}

/// Adapts `DbViewerService::explain_validate` to the `nl::SqlValidator` trait so
/// the NL loop can validate candidates without knowing about the service.
pub struct ServiceValidator<'a> {
    pub db: &'a DbViewerService,
    pub conn_id: Id,
    pub user_id: Id,
    pub node: Option<String>,
}

#[async_trait::async_trait]
impl crate::nl::SqlValidator for ServiceValidator<'_> {
    async fn validate(&self, sql: &str) -> std::result::Result<String, String> {
        self.db
            .explain_validate(&self.conn_id, &self.user_id, self.node.as_deref(), sql)
            .await
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the in-flight cancel registry — the decision logic
    //! ([`cancel_handle_for`]) and the RAII [`InFlightGuard`] — without standing
    //! up a full `DbViewerService` (which needs a DB pool + secret store). These
    //! prove the security/robustness properties: a cancel only targets a matching
    //! connection's query, only when a native handle was captured, and a finished
    //! query leaves no stale entry a later cancel could hit.

    use super::*;

    /// C1-022: "Mask PII" keeps its 0.5.3 rule — secret shapes and secret
    /// JSON keys inside cells — so ordinary columns (`pass_rate`,
    /// `season_pass`, `pwd`) and Docker refs are not mangled; in every
    /// result set of a batch.
    #[test]
    fn mask_result_keeps_ordinary_columns_and_masks_secret_shapes() {
        use serde_json::json;
        let result = |rows: Vec<Vec<Value>>| {
            let mut r = QueryResult::empty();
            r.columns = ["pass_rate", "season_pass", "pwd", "image", "meta"]
                .iter()
                .map(|n| crate::types::Column {
                    name: n.to_string(),
                    type_hint: None,
                    binary: false,
                })
                .collect();
            r.rows = rows;
            r
        };
        let row = vec![
            json!(0.93),
            json!("gold"),
            json!("/srv/app"),
            json!("alpine:3.19@sha256:abc123"),
            json!({"password": "x", "plan": "pro"}),
        ];
        let mut res = result(vec![row.clone()]);
        res.more_results.push(result(vec![row]));
        mask_result(&mut res);
        assert!(res.masked);
        for rows in [&res.rows, &res.more_results[0].rows] {
            assert_eq!(
                rows[0][..4],
                [
                    json!(0.93),
                    json!("gold"),
                    json!("/srv/app"),
                    json!("alpine:3.19@sha256:abc123")
                ]
            );
            assert_eq!(rows[0][4], json!({"password": "[redacted]", "plan": "pro"}));
        }
    }

    /// S16-08: widgets re-run unattended, so they always run read-only and a
    /// write/DDL statement is refused when saved.
    #[test]
    fn widgets_run_read_only_and_refuse_writes_at_save() {
        assert!(widget_request("SELECT 1".into()).read_only);
        assert!(widget_request("SELECT 1".into())
            .timeout_ms
            .is_some_and(|ms| ms > 0 && ms <= 30_000));
        for sql in [
            "UPDATE counters SET n = n + 1",
            "DELETE FROM sessions WHERE expired",
            "SELECT pg_terminate_backend(1)",
            "DROP TABLE t",
        ] {
            let e = ensure_widget_statement(Engine::Postgres, sql).unwrap_err();
            assert!(e.to_string().contains("read-only"), "{sql}: {e}");
        }
        assert!(ensure_widget_statement(Engine::Redis, "DEL k").is_err());
        assert!(ensure_widget_statement(Engine::Postgres, "SELECT count(*) FROM t").is_ok());
        assert!(ensure_widget_statement(Engine::Mysql, "SHOW TABLES").is_ok());
    }

    /// S16-08: a dashboard widget re-runs unattended on every refresh, so its
    /// request is read-only — and the read-only gate refuses a saved write.
    #[test]
    fn widget_request_is_read_only_and_refuses_writes() {
        let req = widget_request("UPDATE counters SET n = n + 1".into());
        assert!(req.read_only);
        assert_eq!(req.max_rows, Some(5000));
        for (engine, write) in [
            (Engine::Mysql, "UPDATE counters SET n = n + 1"),
            (Engine::Postgres, "DELETE FROM sessions WHERE id = 1"),
            (Engine::Redis, "DEL k"),
        ] {
            let err = ensure_read_only_request(engine, write).unwrap_err();
            assert!(
                err.to_string().contains(READ_ONLY_PREFIX),
                "{engine:?} {write}: {err}"
            );
        }
        ensure_read_only_request(Engine::Postgres, "SELECT count(*) FROM orders").unwrap();
    }

    /// DB2-07: the reaper's sweep drops expired schema graphs without anyone
    /// requesting a diagram, and keeps fresh ones.
    #[test]
    fn graph_cache_sweep_drops_only_expired_graphs() {
        let cache = GraphCache::default();
        let graph = || {
            Arc::new(SchemaGraph {
                schema: "s".into(),
                tables: vec![],
                edges: vec![],
                relationships: true,
                truncated: false,
            })
        };
        cache.put("fresh".into(), graph());
        let old = Instant::now()
            .checked_sub(SCHEMA_GRAPH_TTL + Duration::from_secs(1))
            .expect("monotonic clock far enough from boot");
        cache
            .entries
            .lock()
            .unwrap()
            .insert("stale".into(), (old, graph()));
        assert_eq!(cache.sweep(), 1);
        assert!(cache.get("fresh").is_some());
        assert_eq!(cache.entries.lock().unwrap().len(), 1);
    }

    fn entry(conn_id: &str, handle: Option<QueryHandle>) -> InFlightQuery {
        let token = CancelToken::new();
        if let Some(h) = handle {
            token.set(h);
        }
        InFlightQuery {
            conn_id: conn_id.to_string(),
            user_id: "test".into(),
            resolved: None,
            token,
            abort: None,
            started: Instant::now(),
        }
    }

    #[test]
    fn running_status_reports_elapsed_time() {
        let mut q = entry("c1", None);
        q.started = Instant::now()
            .checked_sub(Duration::from_millis(3_200))
            .expect("monotonic clock past 3.2 s");
        let st = q.running_status();
        assert_eq!(st.status, "running");
        let ms = st.elapsed_ms.expect("a running query reports elapsed_ms");
        assert!((3_200..60_000).contains(&ms), "elapsed_ms = {ms}");
        let json = serde_json::to_value(&st).unwrap();
        assert!(json.get("result").is_none() && json.get("error").is_none());
        assert!(json["elapsed_ms"].as_u64().is_some());
    }

    // --- ensure_read_only: the MCP read-only policy gate (no DB needed) --------

    #[test]
    fn ensure_read_only_allows_sql_reads() {
        for stmt in [
            "SELECT * FROM users",
            "  select 1",
            "WITH t AS (SELECT 1) SELECT * FROM t",
            "SHOW TABLES",
            "DESCRIBE users",
            "EXPLAIN SELECT 1",
            "-- a comment\nSELECT 2",
        ] {
            assert!(
                ensure_read_only(Engine::Mysql, stmt).is_ok(),
                "expected read to be allowed: {stmt:?}"
            );
        }
    }

    #[test]
    fn ensure_read_only_blocks_sql_writes_and_injection() {
        for stmt in [
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET a=1",
            "DELETE FROM t",
            "DROP TABLE t",
            "ALTER TABLE t ADD c INT",
            "TRUNCATE t",
            "SELECT 1; DROP TABLE t", // injection via a trailing statement
            "SET GLOBAL x=1",
        ] {
            let err = ensure_read_only(Engine::Mysql, stmt).unwrap_err();
            assert!(
                matches!(err, Error::Forbidden(_)),
                "expected Forbidden for write {stmt:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn ensure_read_only_empty_statement_is_invalid() {
        let err = ensure_read_only(Engine::Mysql, "   ").unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got {err:?}");
    }

    #[test]
    fn ensure_read_only_redis_reads_vs_writes() {
        assert!(ensure_read_only(Engine::Redis, "GET key").is_ok());
        assert!(ensure_read_only(Engine::Redis, "SCAN 0").is_ok());
        assert!(matches!(
            ensure_read_only(Engine::Redis, "SET k v").unwrap_err(),
            Error::Forbidden(_)
        ));
        assert!(matches!(
            ensure_read_only(Engine::Redis, "DEL k").unwrap_err(),
            Error::Forbidden(_)
        ));
    }

    /// `KEYS` walks the whole keyspace in one blocking call: an agent must use
    /// SCAN instead (other reads, including SCAN, still pass).
    #[test]
    fn ensure_read_only_refuses_redis_keys_over_mcp() {
        for stmt in ["KEYS *", "keys session:*", "GET a\nKEYS *"] {
            let err = ensure_read_only(Engine::Redis, stmt).unwrap_err();
            assert!(
                matches!(&err, Error::Forbidden(m) if m.contains("SCAN")),
                "{stmt:?}: {err:?}"
            );
        }
        assert!(ensure_read_only(Engine::Redis, "SCAN 0 MATCH session:* COUNT 100").is_ok());
        assert!(ensure_read_only(Engine::Redis, "# KEYS *\nGET a").is_ok());
    }

    #[test]
    fn ensure_read_only_mongo_reads_vs_writes() {
        assert!(ensure_read_only(Engine::Mongodb, "db.users.find({})").is_ok());
        assert!(matches!(
            ensure_read_only(Engine::Mongodb, "db.users.deleteOne({})").unwrap_err(),
            Error::Forbidden(_)
        ));
    }

    // --- ensure_read_only_request: the UI's `read_only` run (agent-driven) ----

    #[test]
    fn mongo_refusal_says_unverifiable_rather_than_write() {
        let refusal = |stmt| match ensure_read_only(Engine::Mongodb, stmt).unwrap_err() {
            Error::Forbidden(m) => m,
            other => panic!("{stmt:?}: expected Forbidden, got {other:?}"),
        };
        let m = refusal("db.users.stats()");
        assert!(m.starts_with(MCP_READ_ONLY_PREFIX), "{m}");
        assert!(m.contains("unsupported method 'stats'"), "{m}");
        assert!(!m.contains("write/DDL"), "{m}");
        let m = refusal(r#"db.getSiblingDB("ams").users.find({})"#);
        assert!(
            m.contains("mongosh script") && !m.contains("write/DDL"),
            "{m}"
        );
        // Real writes keep the write wording, including a write after a read.
        for stmt in [
            "db.users.deleteOne({a: 1})",
            "db.users.find({}); db.users.deleteMany({a: 1})",
            "db.users.aggregate([{$out: 'copy'}])",
        ] {
            assert!(refusal(stmt).contains("write/DDL"), "{stmt}");
        }
    }

    #[test]
    fn read_only_request_refuses_writes_with_its_own_marker() {
        for (engine, stmt) in [
            (Engine::Mysql, "DELETE FROM t"),
            (Engine::Mysql, "SELECT 1; DROP TABLE t"),
            (Engine::Postgres, "UPDATE t SET a = 1"),
            (Engine::Clickhouse, "TRUNCATE TABLE t"),
            (Engine::Redis, "SET k v"),
            (Engine::Redis, "KEYS *"),
            (Engine::Mongodb, "db.users.deleteOne({})"),
        ] {
            match ensure_read_only_request(engine, stmt).unwrap_err() {
                // The UI keys its "ask the human" path on this marker, so it
                // must be the request marker — never the MCP one (no confirm
                // path) nor write_blocked (the typed guarded-connection confirm).
                Error::Forbidden(m) => assert!(
                    m.starts_with(READ_ONLY_PREFIX) && !m.starts_with(MCP_READ_ONLY_PREFIX),
                    "{engine:?} {stmt:?}: {m}"
                ),
                other => panic!("{engine:?} {stmt:?}: expected Forbidden, got {other:?}"),
            }
        }
    }

    #[test]
    fn read_only_request_allows_reads_and_rejects_empty() {
        assert!(ensure_read_only_request(Engine::Mysql, "SELECT * FROM t").is_ok());
        assert!(ensure_read_only_request(Engine::Postgres, "EXPLAIN SELECT 1").is_ok());
        assert!(ensure_read_only_request(Engine::Redis, "GET k").is_ok());
        assert!(ensure_read_only_request(Engine::Mongodb, "db.users.find({})").is_ok());
        assert!(matches!(
            ensure_read_only_request(Engine::Mysql, "  ").unwrap_err(),
            Error::Invalid(_)
        ));
    }

    #[test]
    fn mcp_gate_keeps_its_marker_after_the_refactor() {
        match ensure_read_only(Engine::Mysql, "DROP TABLE t").unwrap_err() {
            Error::Forbidden(m) => assert!(m.starts_with(MCP_READ_ONLY_PREFIX), "{m}"),
            other => panic!("expected Forbidden, got {other:?}"),
        }
    }

    #[test]
    fn cancel_handle_for_returns_captured_handle_on_match() {
        let mut map = HashMap::new();
        map.insert(
            "q1".to_string(),
            entry("conn-A", Some(QueryHandle::MysqlConnId(7))),
        );
        let h = cancel_handle_for(&map, &"conn-A".to_string(), "q1");
        assert!(matches!(h, Some(QueryHandle::MysqlConnId(7))));
    }

    #[test]
    fn cancel_handle_for_unknown_query_is_none() {
        let map: HashMap<String, InFlightQuery> = HashMap::new();
        assert!(cancel_handle_for(&map, &"conn-A".to_string(), "nope").is_none());
    }

    #[test]
    fn cancel_handle_for_wrong_connection_is_none() {
        // The query exists but under a different connection — a cancel must not
        // reach across connections.
        let mut map = HashMap::new();
        map.insert(
            "q1".to_string(),
            entry("conn-A", Some(QueryHandle::MysqlConnId(7))),
        );
        assert!(cancel_handle_for(&map, &"conn-B".to_string(), "q1").is_none());
    }

    #[test]
    fn cancel_handle_for_no_captured_handle_is_none() {
        // Right connection + known id, but the driver never set a native handle
        // (e.g. Redis/Mongo, or the query hadn't reached the capture point).
        let mut map = HashMap::new();
        map.insert("q1".to_string(), entry("conn-A", None));
        assert!(cancel_handle_for(&map, &"conn-A".to_string(), "q1").is_none());
    }

    // ---- FinishedStore: parked outcomes for detached-query re-attach ------

    fn ok_result() -> Arc<QueryResult> {
        Arc::new(QueryResult::empty())
    }

    #[test]
    fn finished_store_parks_and_serves_scoped_to_connection() {
        let mut store = FinishedStore::default();
        let now = Instant::now();
        store.park("q1".into(), "conn-A".into(), Ok(ok_result()), now);
        // Same connection → served; other connection → invisible.
        assert!(store.get("q1", &"conn-A".to_string(), now).is_some());
        assert!(store.get("q1", &"conn-B".to_string(), now).is_none());
        assert!(store.get("q2", &"conn-A".to_string(), now).is_none());
    }

    #[test]
    fn finished_store_expires_entries_past_ttl() {
        let mut store = FinishedStore::default();
        let now = Instant::now();
        store.park("q1".into(), "conn-A".into(), Err("boom".into()), now);
        assert!(store.get("q1", &"conn-A".to_string(), now).is_some());
        let later = now + FINISHED_TTL + Duration::from_secs(1);
        assert!(
            store.get("q1", &"conn-A".to_string(), later).is_none(),
            "entry must expire after the TTL"
        );
    }

    #[test]
    fn finished_store_evicts_oldest_beyond_cap() {
        let mut store = FinishedStore::default();
        let base = Instant::now();
        for i in 0..FINISHED_MAX {
            store.park(
                format!("q{i}"),
                "conn-A".into(),
                Ok(ok_result()),
                base + Duration::from_millis(i as u64),
            );
        }
        // One over the cap evicts the OLDEST (q0), keeps everything newer.
        store.park(
            "q-new".into(),
            "conn-A".into(),
            Ok(ok_result()),
            base + Duration::from_secs(1),
        );
        let now = base + Duration::from_secs(1);
        assert!(store.get("q0", &"conn-A".to_string(), now).is_none());
        assert!(store.get("q1", &"conn-A".to_string(), now).is_some());
        assert!(store.get("q-new", &"conn-A".to_string(), now).is_some());
    }

    #[test]
    fn finished_store_is_bounded_by_bytes_and_prune_frees_them() {
        let big = |cells: usize| {
            let mut r = QueryResult::empty();
            r.rows = vec![vec![
                serde_json::Value::String("x".repeat(1024 * 1024));
                cells
            ]];
            Arc::new(r)
        };
        let mut store = FinishedStore::default();
        let base = Instant::now();
        let arc0 = big(16);
        let weak0 = Arc::downgrade(&arc0);
        store.park("q0".into(), "c".into(), Ok(arc0), base);
        // 3 × ~16 MB > 32 MB: the oldest goes even though the count cap is far.
        for i in 1..3u64 {
            store.park(
                format!("q{i}"),
                "c".into(),
                Ok(big(16)),
                base + Duration::from_millis(i),
            );
        }
        let now = base + Duration::from_secs(1);
        assert!(store.get("q0", &"c".to_string(), now).is_none());
        assert!(weak0.upgrade().is_none(), "evicted body must be dropped");
        let q2_weak = match store.get("q2", &"c".to_string(), now).map(|f| &f.outcome) {
            Some(Ok(arc)) => Arc::downgrade(arc),
            _ => panic!("expected q2"),
        };
        assert!(store.total <= FINISHED_MAX_BYTES);
        // A sweep past the TTL frees everything (including Arc bodies) without a status probe.
        store.prune(base + FINISHED_TTL + Duration::from_secs(1));
        assert!(store.map.is_empty());
        assert_eq!(store.total, 0);
        assert!(
            q2_weak.upgrade().is_none(),
            "expired body must be dropped on prune"
        );
    }

    // ---- RC2: node → schema derivation -----------------------------------

    #[test]
    fn node_to_schema_handles_tagged_bare_and_none() {
        // A `db:`-tagged NodePath → the db segment.
        assert_eq!(node_to_schema(Some("db:shop/table:orders")), "shop");
        assert_eq!(node_to_schema(Some("db:player_details")), "player_details");
        // RC2: a bare active-db node (no `db:` tag) → its raw name (was "" before).
        assert_eq!(node_to_schema(Some("player_details")), "player_details");
        // No node → the connection default (empty schema, resolved downstream).
        assert_eq!(node_to_schema(None), "");
    }

    // ---- schema_context formatting ---------------------------------------

    fn graph_col(name: &str, ty: &str, pk: bool, fk: bool, nullable: bool) -> GraphColumn {
        GraphColumn {
            name: name.into(),
            data_type: ty.into(),
            nullable,
            primary_key: pk,
            foreign_key: fk,
        }
    }

    #[test]
    fn format_schema_context_renders_tables_columns_flags_and_fks() {
        let graph = SchemaGraph {
            schema: "shop".into(),
            tables: vec![
                GraphTable {
                    id: "db:shop/table:orders".into(),
                    schema: "shop".into(),
                    name: "orders".into(),
                    kind: NodeKind::Table,
                    columns: vec![
                        graph_col("id", "int", true, false, false),
                        graph_col("customer_id", "int", false, true, false),
                        graph_col("note", "text", false, false, true),
                    ],
                },
                GraphTable {
                    id: "db:shop/table:customers".into(),
                    schema: "shop".into(),
                    name: "customers".into(),
                    kind: NodeKind::Table,
                    columns: vec![graph_col("id", "int", true, false, false)],
                },
            ],
            edges: vec![GraphEdge {
                name: "fk_customer".into(),
                from_table: "orders".into(),
                from_columns: vec!["customer_id".into()],
                to_schema: "shop".into(),
                to_table: "customers".into(),
                to_columns: vec!["id".into()],
            }],
            relationships: true,
            truncated: false,
        };
        let md = format_schema_context(&graph);
        assert!(md.contains("# Database schema: shop"));
        assert!(md.contains("2 table(s)"));
        assert!(md.contains("## orders"));
        assert!(md.contains("## customers"));
        // Column lines carry type + the right flags.
        assert!(md.contains("- id int [PK, NOT NULL]"));
        assert!(md.contains("- customer_id int [FK, NOT NULL]"));
        assert!(md.contains("- note text\n")); // nullable, no flags
                                               // FK section resolves to schema.table(cols).
        assert!(md.contains("## Foreign keys"));
        assert!(md.contains("orders(customer_id) -> shop.customers(id)"));
    }

    #[test]
    fn format_schema_context_empty_and_no_relationships() {
        let graph = SchemaGraph {
            schema: String::new(),
            tables: Vec::new(),
            edges: Vec::new(),
            relationships: false,
            truncated: true,
        };
        let md = format_schema_context(&graph);
        assert!(md.contains("# Database schema: (default)"));
        assert!(md.contains("0 table(s)"));
        assert!(md.contains("truncated"));
        assert!(md.contains("no foreign-key relationships"));
        // No FK section when there are no edges.
        assert!(!md.contains("## Foreign keys"));
    }

    #[test]
    fn in_flight_guard_removes_its_entry_on_drop() {
        let map: Arc<std::sync::Mutex<HashMap<String, InFlightQuery>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        map.lock()
            .unwrap()
            .insert("q1".to_string(), entry("conn-A", None));
        {
            let _guard = InFlightGuard {
                map: Arc::clone(&map),
                key: "q1".to_string(),
            };
            assert!(map.lock().unwrap().contains_key("q1"));
        }
        // Guard dropped → entry gone, so a later cancel can't target it.
        assert!(map.lock().unwrap().is_empty());
    }
}

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod native_owner_tests;
#[cfg(test)]
mod perf_budget_tests;
#[cfg(test)]
mod read_only_execution_tests;
#[cfg(test)]
mod scoped_metadata_tests;
#[cfg(test)]
mod stub_run_tests;
