//! Shared types for the DB Explorer: connection config (TLS/SSH), the lazy
//! schema tree, query requests/results, object detail, autocomplete, and
//! per-engine capabilities. These form the stable contract every driver
//! implements — keep them engine-agnostic.

use crate::split::{split_statements, SqlDialect};
use crate::sql_class::{
    first_keyword as sql_first_keyword, gate_engine_extra_read,
    gate_keyword_is_read as sql_first_keyword_is_read, strip_leading_comments, GATE_PROVEN_READS,
};
use otto_core::domain::ConnectionKind;
use otto_core::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The four supported engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Mysql,
    Redis,
    Mongodb,
    Clickhouse,
    Postgres,
}

impl Engine {
    pub fn as_str(&self) -> &'static str {
        match self {
            Engine::Mysql => "mysql",
            Engine::Redis => "redis",
            Engine::Mongodb => "mongodb",
            Engine::Clickhouse => "clickhouse",
            Engine::Postgres => "postgres",
        }
    }

    /// Map a stored connection kind to a DB-explorer engine (None for
    /// ssh/custom kinds, which aren't browsable data sources).
    pub fn from_kind(kind: ConnectionKind) -> Option<Engine> {
        match kind {
            ConnectionKind::Mysql => Some(Engine::Mysql),
            ConnectionKind::Redis => Some(Engine::Redis),
            ConnectionKind::Mongodb => Some(Engine::Mongodb),
            ConnectionKind::Clickhouse => Some(Engine::Clickhouse),
            ConnectionKind::Postgres => Some(Engine::Postgres),
            ConnectionKind::Ssh | ConnectionKind::Custom => None,
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            Engine::Mysql => 3306,
            Engine::Redis => 6379,
            Engine::Mongodb => 27017,
            Engine::Clickhouse => 8123,
            Engine::Postgres => 5432,
        }
    }
}

// --- TLS --------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
    /// No TLS (default).
    #[default]
    #[serde(alias = "disable")]
    Disabled,
    /// Use TLS if the server offers it; don't fail if it doesn't.
    #[serde(alias = "prefer")]
    Preferred,
    /// TLS is mandatory. `require` is accepted as an alias (the Postgres/JDBC
    /// spelling, and what older imports wrote) so a connection imported before the
    /// importer was fixed still loads instead of failing with "unknown variant".
    #[serde(alias = "require")]
    Required,
}

/// TLS material for a connection. PEM strings are inline (the UI may also keep
/// the client key in the keychain and inject it here at resolve time).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TlsConfig {
    #[serde(default)]
    pub mode: TlsMode,
    /// Verify the server certificate against `ca_cert` / the system roots.
    #[serde(default = "default_true")]
    pub verify: bool,
    /// Inline CA certificate PEM (for private CAs / RDS bundles).
    #[serde(default)]
    pub ca_cert: Option<String>,
    /// Inline client certificate PEM (mutual TLS / X.509 auth).
    #[serde(default)]
    pub client_cert: Option<String>,
    /// Inline client private key PEM.
    #[serde(default)]
    pub client_key: Option<String>,
    /// Override the SNI / hostname used for verification.
    #[serde(default)]
    pub server_name: Option<String>,
}

fn default_true() -> bool {
    true
}

impl TlsConfig {
    pub fn enabled(&self) -> bool {
        !matches!(self.mode, TlsMode::Disabled)
    }
    pub fn required(&self) -> bool {
        matches!(self.mode, TlsMode::Required)
    }
}

// --- SSH tunnel -------------------------------------------------------------

/// SSH tunnel config now lives in the shared `otto-ssh` crate (reused by the
/// Kafka brokers proxy). Re-exported here so existing `crate::types` /
/// `otto_dbviewer::SshTunnelConfig` paths keep resolving.
pub use otto_ssh::SshTunnelConfig;

// --- Resolved config (what a driver receives) -------------------------------

/// A connection profile fully resolved for a driver: the SSH tunnel (if any)
/// is already established by the service, so `host`/`port` are reachable
/// directly. `params` carries the original profile params for engine extras
/// (mongo conn_string/srv/replica_set, redis cluster, clickhouse http scheme…).
#[derive(Clone)]
pub struct ResolvedConfig {
    /// Internal cancellation fence; never serialized or included in credentials.
    pub lifecycle: Option<crate::Lifecycle>,
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
    pub tls: TlsConfig,
    pub params: Value,
}

/// Manual `Debug`: this struct carries the PLAINTEXT password (and `params` may
/// embed a credential-bearing `conn_string`; `tls` may hold a client private
/// key), so a derived Debug one stray `{:?}` away from a log line would leak
/// the secret wholesale. Only non-sensitive facets are printed.
impl std::fmt::Debug for ResolvedConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedConfig")
            .field("engine", &self.engine)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("database", &self.database)
            .field("tls_mode", &self.tls.mode)
            .field("tls_verify", &self.tls.verify)
            .field("params", &"<redacted>")
            .finish()
    }
}

impl ResolvedConfig {
    /// Read a string field from the original profile params.
    pub fn param_str(&self, key: &str) -> Option<String> {
        self.params
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// A stable key identifying every session-affecting facet of this config,
    /// so a driver's connection cache reuses a handle only for a *truly*
    /// equivalent connection. Two configs that differ in anything that changes
    /// the wire session — endpoint, credentials, database, TLS material, or any
    /// param (which includes the session `timezone`) — get different keys, and
    /// thus separate cached handles. (The endpoint is the *resolved* host:port,
    /// so a re-opened SSH tunnel on a new local port naturally rekeys to a fresh
    /// handle.)
    ///
    /// The composed facet string is folded through SHA-256 rather than kept raw,
    /// so the long-lived cache-key strings the drivers hold as map keys never
    /// carry the TLS material; the engine prefix stays readable for debugging.
    /// The password itself is NOT part of the digest (a fast hash over a
    /// secret is an offline-guessing target): only its length is — two
    /// profiles that differ solely by a same-length password share a key,
    /// which is harmless because the key is already scoped by the access
    /// profile (see `service::current_scope`) and a session is only ever
    /// handed back to the profile that opened it.
    pub fn cache_key(&self) -> String {
        use sha2::{Digest, Sha256};
        // Read-only is scoped by a rollback-on-drop native transaction, not a
        // pool/session setting. It must not orphan the tracked pool key when a
        // separately authorized development mutation chooses writable execution.
        // `__access_scope` carries the per-call `{operation}:{child}:{rules}`
        // verified by `check_resolved_scope_snap` and must not fragment the
        // driver pool across `discover` / `configure` / `db_browse` / `db_query`
        // for the same user, credential profile, and policy revision — enforced
        // pool isolation is carried by `__pool_owner` instead.
        let mut cache_params = self.params.clone();
        if let Some(map) = cache_params.as_object_mut() {
            map.remove("__read_only_execution");
            map.remove("__mysql_local_infile_authorized");
            map.remove("__mongosh_authorized");
            map.remove("__access_scope");
            // Transient ClickHouse batch session markers are per-request HTTP
            // params and must never bust the cached `reqwest::Client` or
            // `map_arrays` negotiation across statements in a batch.
            map.remove("__ch_session");
            map.remove("__ch_session_continued");
            map.remove("__ch_session_id");
        }
        let raw = format!(
            "{engine}|{host}|{port}|{user}|pw{password_len}|{database}|\
             {tls_mode:?}|{verify}|{ca}|{cert}|{key}|{server_name}|{params}",
            engine = self.engine.as_str(),
            host = self.host,
            port = self.port,
            user = self.user.as_deref().unwrap_or(""),
            password_len = self.password.as_deref().map(str::len).unwrap_or(0),
            database = self.database.as_deref().unwrap_or(""),
            tls_mode = self.tls.mode,
            verify = self.tls.verify,
            ca = self.tls.ca_cert.as_deref().unwrap_or(""),
            cert = self.tls.client_cert.as_deref().unwrap_or(""),
            key = self.tls.client_key.as_deref().unwrap_or(""),
            server_name = self.tls.server_name.as_deref().unwrap_or(""),
            // The full params blob carries engine extras AND the session
            // timezone — including it keeps two otherwise-identical configs that
            // differ only by timezone on separate cached sessions.
            params = serde_json::to_string(&cache_params).unwrap_or_default(),
        );
        format!(
            "{}|{}",
            self.engine.as_str(),
            hex::encode(Sha256::digest(raw.as_bytes()))
        )
    }
}

// --- Schema tree ------------------------------------------------------------

/// Kind of a node in the lazy schema tree. Engine-agnostic; not every engine
/// uses every variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Database,
    Schema,
    Table,
    View,
    /// A stored procedure (SQL routine; no result columns — carries its DDL and
    /// its parameter list, surfaced as the object's "columns").
    Procedure,
    /// A stored function (SQL routine returning a value — carries its DDL and
    /// parameters, including the return type).
    Function,
    /// A table trigger (SQL). Detail carries its event/timing/table + the
    /// `SHOW CREATE TRIGGER` DDL; no result columns.
    Trigger,
    Column,
    Index,
    Collection,
    Field,
    /// A logical Redis DB (index 0..N).
    Keyspace,
    /// A grouping of Redis keys by prefix (e.g. `session:`).
    KeyNamespace,
    /// A single Redis key.
    Key,
    /// A folder grouping (e.g. "Tables", "Views").
    Folder,
}

/// A node in the lazily-loaded object tree. `id` is an opaque [`NodePath`]
/// string the driver knows how to parse on expansion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaNode {
    pub id: String,
    pub label: String,
    pub kind: NodeKind,
    /// Optional short detail shown dimmed next to the label (row count, type…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Whether this node can be expanded (has lazy children).
    pub has_children: bool,
}

impl SchemaNode {
    pub fn new(id: impl Into<String>, label: impl Into<String>, kind: NodeKind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind,
            detail: None,
            has_children: false,
        }
    }
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    pub fn expandable(mut self) -> Self {
        self.has_children = true;
        self
    }
}

/// Find an object by NAME without expanding the tree. The tree's own filter is
/// client-side over already-loaded nodes, which cannot find a table inside a
/// schema you have never opened — this is the server-side answer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ObjectSearchReq {
    /// Case-insensitive substring to match against the object name.
    pub q: String,
    /// Restrict to one database/schema. Required in practice for `scope=schema`.
    pub schema: Option<String>,
    /// `schema` (default — only `schema`) | `all` (everything reachable).
    pub scope: String,
    /// Object kinds to match. Empty = the browsable objects (table/view/
    /// collection). Present from day one so column search can land later
    /// without a contract change.
    pub kinds: Vec<String>,
    /// Hit cap; 0 = the driver's default.
    pub limit: usize,
}

impl ObjectSearchReq {
    /// `true` when the caller asked to sweep every schema (the expensive mode
    /// on engines without a catalog table).
    pub fn all_schemas(&self) -> bool {
        self.scope.eq_ignore_ascii_case("all")
    }
    /// Hit cap, clamped so a wide search can never stream an unbounded list.
    pub fn capped(&self) -> usize {
        if self.limit == 0 {
            DEFAULT_SEARCH_LIMIT
        } else {
            self.limit.min(MAX_SEARCH_LIMIT)
        }
    }
    /// `true` when this kind should be returned (empty `kinds` = all objects).
    pub fn wants(&self, kind: &str) -> bool {
        self.kinds.is_empty() || self.kinds.iter().any(|k| k.eq_ignore_ascii_case(kind))
    }
}

pub const DEFAULT_SEARCH_LIMIT: usize = 200;
pub const MAX_SEARCH_LIMIT: usize = 1000;

/// Human-short row count for a tree node's dimmed detail (`1.3K`, `20.7K`,
/// `1.2M`) — the NoSQL-Booster idiom. These are ESTIMATES; the compact form
/// keeps that honest, since a spuriously exact `1,302` would read as a fact.
pub fn compact_count(n: i64) -> String {
    match n {
        n if n < 0 => "0".into(),
        n if n < 1_000 => n.to_string(),
        n if n < 1_000_000 => format!("{:.1}K", n as f64 / 1_000.0),
        n if n < 1_000_000_000 => format!("{:.1}M", n as f64 / 1_000_000.0),
        n => format!("{:.1}B", n as f64 / 1_000_000_000.0),
    }
}

/// One object-search match. `path` is a real [`NodePath`] id, so revealing a hit
/// in the tree is the same navigation a browsed node uses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectHit {
    pub schema: String,
    pub name: String,
    pub kind: NodeKind,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObjectSearchResult {
    pub hits: Vec<ObjectHit>,
    /// The cap was reached — more matches exist.
    pub truncated: bool,
    /// How many schemas/databases were actually inspected. Meaningful on
    /// MongoDB, where an all-schemas sweep is one round trip PER database.
    pub scanned: usize,
    /// `false` when the engine has no object namespace to search (Redis).
    pub supported: bool,
}

/// A parsed node id. Segments are `kind:value` joined by `/`, e.g.
/// `db:shopdb/table:orders`. Drivers build/parse these freely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePath {
    pub segments: Vec<(String, String)>,
}

impl NodePath {
    pub fn parse(raw: &str) -> NodePath {
        let mut segments = Vec::new();
        let mut rest = raw;
        while !rest.is_empty() {
            // A Redis key or namespace may contain `/`: it runs to the end of the id.
            let (seg, tail) = match rest.split_once('/') {
                Some((s, t)) if !s.starts_with("key:") && !s.starts_with("ns:") => (s, t),
                _ => (rest, ""),
            };
            rest = tail;
            if !seg.is_empty() {
                segments.push(match seg.split_once(':') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => (seg.to_string(), String::new()),
                });
            }
        }
        NodePath { segments }
    }

    pub fn to_id(&self) -> String {
        self.segments
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Value of the first segment with the given kind.
    pub fn get(&self, kind: &str) -> Option<&str> {
        self.segments
            .iter()
            .find(|(k, _)| k == kind)
            .map(|(_, v)| v.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn child(&self, kind: &str, value: &str) -> NodePath {
        let mut segments = self.segments.clone();
        segments.push((kind.to_string(), value.to_string()));
        NodePath { segments }
    }
}

/// The execution scope a request's `node` names, parsed ONCE from the
/// overloaded wire string and read by the service (authorization child,
/// canonical node) and by every driver.
///
/// `node` arrives in three shapes: a plain database/schema name (the UI's
/// active-DB selector), a `db:<name>[/…]` tree path (MCP, assistant, tree
/// actions) and a Redis `kdb:<n>[/…]` keyspace path. Only a value that STARTS
/// with one of those two tags is read as a path; anything else is a plain name
/// taken verbatim, so a database literally named `db` or `kdb`, or one whose
/// name contains `:` or `/`, keeps its scope instead of collapsing to "no
/// database".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// A database (MySQL / ClickHouse / MongoDB) or schema (PostgreSQL), by name.
    Database(String),
    /// A Redis logical database index.
    Keyspace(i64),
}

impl Scope {
    /// Parse a wire `node`. `None` for an absent/blank node or a tagged path
    /// with an empty name — the profile's default then applies.
    pub fn parse(node: Option<&str>) -> Option<Scope> {
        let raw = node.map(str::trim).filter(|s| !s.is_empty())?;
        if raw.starts_with("kdb:") {
            let path = NodePath::parse(raw);
            let value = path.get("kdb").map(str::trim).unwrap_or("");
            if value.is_empty() {
                return None;
            }
            // A non-numeric keyspace is kept as a name so the Redis driver can
            // REFUSE it rather than silently falling back to db0.
            return Some(match value.parse::<i64>() {
                Ok(n) => Scope::Keyspace(n),
                Err(_) => Scope::Database(raw.to_string()),
            });
        }
        if raw.starts_with("db:") {
            let path = NodePath::parse(raw);
            return path
                .get("db")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Scope::Database(s.to_string()));
        }
        Some(Scope::Database(raw.to_string()))
    }

    /// The canonical wire form a driver receives: `kdb:<n>` for a keyspace, the
    /// plain name for a database. A name that itself begins with a path tag is
    /// re-wrapped as `db:<name>` so parsing the canonical form is idempotent.
    pub fn to_node(&self) -> String {
        match self {
            Scope::Keyspace(n) => format!("kdb:{n}"),
            Scope::Database(name) if name.starts_with("db:") || name.starts_with("kdb:") => {
                format!("db:{name}")
            }
            Scope::Database(name) => name.clone(),
        }
    }

    /// The resource-access child: access rules name databases and Redis
    /// keyspaces bare (`shop`, `3`).
    pub fn child(&self) -> String {
        match self {
            Scope::Keyspace(n) => n.to_string(),
            Scope::Database(name) => name.clone(),
        }
    }

    /// The database/schema name, for engines scoped by name.
    pub fn database(&self) -> Option<&str> {
        match self {
            Scope::Database(name) => Some(name.as_str()),
            Scope::Keyspace(_) => None,
        }
    }

    /// The Redis logical database: a keyspace, a bare integer name (callers
    /// that already stripped the `kdb:` tag) or the tree label `db<n>`. `None`
    /// for anything else.
    pub fn keyspace(&self) -> Option<i64> {
        match self {
            Scope::Keyspace(n) => Some(*n),
            Scope::Database(name) => {
                let name = name.trim();
                name.strip_prefix("db")
                    .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or(name)
                    .parse::<i64>()
                    .ok()
            }
        }
    }
}

// --- Object detail (Structure tab) ------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// e.g. "PRI", "UNI", "MUL" for SQL engines; free-form otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// The column's collation when the engine reports one per column (MySQL
    /// string columns: `information_schema.columns.collation_name`). The Table
    /// Designer re-states it, because MySQL's `CHANGE COLUMN` restates the
    /// whole column and would otherwise silently re-collate it to the table
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexDef {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Full engine-native definition when available: Mongo = the raw
    /// `listIndexes` document (partialFilterExpression, collation, TTL…),
    /// Postgres = the `pg_get_indexdef` DDL string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<Value>,
}

/// A foreign-key relationship — the basis for the visual JOIN builder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_schema: Option<String>,
}

/// Full structure of a selected object (table/view/collection/key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectDetail {
    pub name: String,
    pub kind: NodeKind,
    #[serde(default)]
    pub columns: Vec<ColumnDef>,
    #[serde(default)]
    pub primary_key: Vec<String>,
    #[serde(default)]
    pub indexes: Vec<IndexDef>,
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKey>,
    /// DDL / definition (SHOW CREATE TABLE, collection validator, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl: Option<String>,
    /// Estimated row/document count when cheaply available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<i64>,
    /// Engine-specific extras (Redis TTL/type, Mongo sampled types, CH engine…).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
}

impl ObjectDetail {
    pub fn new(name: impl Into<String>, kind: NodeKind) -> Self {
        Self {
            name: name.into(),
            kind,
            columns: Vec::new(),
            primary_key: Vec::new(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
            ddl: None,
            row_count: None,
            extra: Value::Null,
        }
    }
}

// --- Schema graph (ERD / relationship diagram) ------------------------------

/// One column on a diagram table card. A trimmed [`ColumnDef`] carrying just
/// what the ERD draws: name, type, and PK/FK flags.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    /// Part of the table's primary key.
    #[serde(default)]
    pub primary_key: bool,
    /// References another table (the source side of a foreign key).
    #[serde(default)]
    pub foreign_key: bool,
}

/// A table/view/collection node in the schema graph — a card on the ERD canvas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphTable {
    /// The opaque [`NodePath`] id (e.g. `db:shop/table:orders`), so the UI can
    /// open the same object in Structure/Query without re-deriving the path.
    pub id: String,
    /// Schema/database the table lives in.
    pub schema: String,
    /// Bare object name (the card title).
    pub name: String,
    pub kind: NodeKind,
    #[serde(default)]
    pub columns: Vec<GraphColumn>,
}

/// A foreign-key relationship between two graph tables — an ERD edge. Resolved
/// to the referenced table's `schema.name` so the UI can match it to a card.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    pub name: String,
    pub from_table: String,
    pub from_columns: Vec<String>,
    pub to_schema: String,
    pub to_table: String,
    pub to_columns: Vec<String>,
}

/// The relationship graph for a single schema/database: the tables (cards) and
/// the FK edges between them. Engines without FK metadata (Redis/Mongo) return
/// tables with an empty `edges` list and `relationships = false`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaGraph {
    /// The schema/database this graph covers.
    pub schema: String,
    pub tables: Vec<GraphTable>,
    pub edges: Vec<GraphEdge>,
    /// Whether this engine exposes FK relationships at all (false for
    /// Redis/Mongo — drives the UI's "no relationships" hint).
    pub relationships: bool,
    /// True when the table list was capped (the schema has more tables than the
    /// diagram fetched — the UI surfaces this so the user can pick a subset).
    #[serde(default)]
    pub truncated: bool,
}

// --- Query request / result -------------------------------------------------

/// A query/command to run. SQL engines: `statement` is SQL. Redis: one command
/// per line. Mongo: a JSON command or `db.coll.find(...)` shorthand.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryRequest {
    pub statement: String,
    /// Soft cap on returned rows (the driver should apply or enforce it).
    #[serde(default)]
    pub max_rows: Option<usize>,
    /// Optional positional/named params (engine-specific; usually unused here).
    #[serde(default)]
    pub params: Option<Value>,
    /// Optional node context (e.g. the selected database) to scope execution.
    #[serde(default)]
    pub node: Option<String>,
    /// Return the query plan instead of running (Mongo: server `explain`).
    #[serde(default)]
    pub explain: bool,
    /// Explicit acknowledgement that the caller intends to run a write/DDL on a
    /// guarded (production / read-only) connection. The UI sets this only after
    /// a typed confirmation. Without it, the write-gate rejects the statement.
    #[serde(default)]
    pub confirm_write: bool,
    /// Client-supplied id for this execution. When set, the service registers the
    /// in-flight query under this key so a later cancel request (same id) can
    /// issue engine-native cancellation (`KILL QUERY`, etc.). Opaque to drivers.
    #[serde(default)]
    pub query_id: Option<String>,
    /// Optional per-statement wall-clock timeout in milliseconds. When set, the
    /// driver applies it engine-natively (MySQL: `MAX_EXECUTION_TIME(ms)` hint on
    /// SELECTs; other engines: context deadline). 0 means no limit (same as absent).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// When `true`, the driver runs the result rows through `otto_core::redact`
    /// server-side before returning — raw data never leaves unmasked when set.
    /// No migration needed; this is a request-level flag only.
    #[serde(default)]
    pub mask: Option<bool>,
    /// A multi-statement run keeps going after a failed statement, listing each
    /// failure, instead of stopping at the first (C-102). Default false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continue_on_error: bool,
    /// Zero-based row offset for server-side pagination. Applied only to an
    /// auto-limited *single* SELECT (SQL engines append `OFFSET`; Mongo `find`
    /// maps it to `skip`). Ignored for multi-statement batches and for
    /// statements the auto-limiter leaves alone (an explicit user `LIMIT`/`OFFSET`),
    /// so the client's pager and the server's paging never disagree.
    /// `#[serde(default)]` so a client that omits it still deserializes.
    #[serde(default)]
    pub offset: Option<u64>,
    /// Keyset-pagination cursor: the Extended-JSON `_id` of the LAST row of the
    /// previous page (a [`QueryResult::next_cursor`] echoed back). Applied only
    /// to a keyset-eligible MongoDB `find` — no explicit `.limit(n)`, no `_id`
    /// in the filter, sort absent or `{_id: 1}` — where it replaces `skip` with
    /// `{_id: {$gt: cursor}}` so deep pages don't re-scan everything before
    /// them. Ignored (offset paging applies) everywhere else, so a client may
    /// always send it alongside `offset`.
    #[serde(default)]
    pub cursor: Option<Value>,
    /// Run this statement read-only, whatever the connection's write-guard:
    /// the service classifies it first ([`crate::service::ensure_read_only_request`]
    /// refuses a write/DDL with a [`crate::service::READ_ONLY_PREFIX`]-tagged 403,
    /// before the driver is touched) and then executes it in the engine's native
    /// read-only mode — the same two barriers as the MCP path, but WITHOUT its
    /// forced PII mask or 200-row cap, so a human watching the grid sees the full
    /// result. Set by the UI when an agent drives the Database Explorer; a refusal
    /// is the UI's cue to ask the human before re-running without it (where the
    /// guarded-connection typed confirm still applies). Wins over `confirm_write`.
    #[serde(default)]
    pub read_only: bool,
}

impl QueryRequest {
    /// The typed scope of this request (see [`Scope`]).
    pub fn scope(&self) -> Option<Scope> {
        Scope::parse(self.node.as_deref())
    }

    /// The database/schema this request is scoped to; `None` = the profile's
    /// default. A Redis keyspace scope is never a database name.
    pub fn scope_database(&self) -> Option<String> {
        self.scope().and_then(|s| s.database().map(str::to_string))
    }
}

/// An engine-native handle the driver captured for an executing query, so the
/// service can cancel it on a *separate* connection (you can't `KILL` on the
/// blocked one). Drivers fill this in via the [`CancelToken`] passed to
/// [`crate::driver::Driver::run_tracked`]; [`crate::driver::Driver::cancel`]
/// interprets it. Engines without a native cancel never set one (no-op cancel).
#[derive(Debug, Clone)]
pub enum QueryHandle {
    /// MySQL backend connection id (from `CONNECTION_ID()`) → `KILL QUERY <id>`.
    MysqlConnId(u64),
    /// ClickHouse `query_id` set on the request → `KILL QUERY WHERE query_id=…`.
    ClickhouseQueryId(String),
    /// PostgreSQL backend PID (from `pg_backend_pid()`) → `pg_cancel_backend(pid)`.
    PostgresBackendPid(i32),
    /// MongoDB `comment` tag (`otto:<query_id>`) stamped on the running
    /// find/aggregate/count → `$currentOp` matched on `command.comment`, then
    /// `killOp` per opid.
    MongoComment(String),
}

/// A slot a driver fills with the [`QueryHandle`] for an in-flight query as soon
/// as it knows the engine-native identifier. Shared with the service's in-flight
/// registry so a concurrent cancel can read the handle the moment it's set.
/// Cheaply cloneable (`Arc`); a clone is handed to the driver, the registry
/// keeps the other.
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: std::sync::Arc<std::sync::Mutex<Option<QueryHandle>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record the engine-native handle for this query (driver side).
    pub fn set(&self, handle: QueryHandle) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Read the handle, if a driver has captured one (cancel side).
    pub fn handle(&self) -> Option<QueryHandle> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Re-attach status for a previously-submitted `query_id` (see
/// `POST /connections/{id}/db/query-status`). A detached execution outlives the
/// HTTP request that started it; a client that navigated away polls this to
/// find out whether the query is still running and to collect the parked
/// outcome once it finished.
#[derive(Debug, Clone, Serialize)]
pub struct QueryStatus {
    /// `"running"` | `"done"` | `"unknown"` (never seen, already delivered to a
    /// live waiter, or expired past the park TTL).
    pub status: &'static str,
    /// The successful result, when `status == "done"` and the query succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<QueryResult>,
    /// The failure message, when `status == "done"` and the query errored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Milliseconds since the query started, when `status == "running"` — so a
    /// client that did not start the run (an agent, another window, a reload)
    /// shows the real running time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    /// A human/engine type hint for the column (e.g. "int", "varchar", "json").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_hint: Option<String>,
    /// The cells are raw bytes sent as base64 TEXT (MySQL BINARY / VARBINARY /
    /// BLOB, Postgres BYTEA). A client must not treat them as strings: an
    /// edit, INSERT or key predicate needs the decoded bytes (`FROM_BASE64` /
    /// `decode(…, 'base64')`), never the base64 text. Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

/// Engine type names (sqlx `type_info().name()`) whose cells the drivers send
/// as base64: exactly the MySQL `CellDecoder::Bytes` set and `GEOMETRY`
/// (internal format, `CellDecoder::Geometry`) plus Postgres `BYTEA`. MySQL
/// `BIT` is not here: sqlx decodes it as an unsigned integer.
pub fn is_binary_type_name(type_name: &str) -> bool {
    matches!(
        type_name,
        "BINARY"
            | "VARBINARY"
            | "TINYBLOB"
            | "BLOB"
            | "MEDIUMBLOB"
            | "LONGBLOB"
            | "GEOMETRY"
            | "BYTEA"
    )
}

impl Column {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            type_hint: None,
            binary: false,
        }
    }
    pub fn typed(name: impl Into<String>, type_hint: impl Into<String>) -> Self {
        let type_hint = type_hint.into();
        Self {
            name: name.into(),
            binary: is_binary_type_name(&type_hint),
            type_hint: Some(type_hint),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryStats {
    pub duration_ms: u64,
    pub row_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_read: Option<u64>,
}

/// Explicit editor-only PostgreSQL actions. Control never travels in SQL.
#[derive(Deserialize)]
pub struct PgWorkspaceRequest {
    pub node: Option<String>,
    #[serde(flatten)]
    pub action: PgWorkspaceAction,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PgWorkspaceAction {
    Measure {
        statement: String,
    },
    Begin,
    Run {
        transaction: String,
        statement: String,
    },
    Rollback {
        transaction: String,
    },
    Commit {
        transaction: String,
    },
}

/// A tabular result. Non-tabular replies (a Redis OK, a Mongo insert) still use
/// this shape: one column ("result") and one row, with `message` set.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows_affected: Option<u64>,
    pub stats: QueryStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// True when `max_rows` clipped the result.
    #[serde(default)]
    pub truncated: bool,
    /// Why the result was clipped when it was NOT the row cap: `bytes` = the
    /// response hit [`RESULT_BYTE_BUDGET`] (estimated JSON size) first. Absent
    /// for an unclipped result or a row-cap clip (and then omitted on the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated_reason: Option<TruncatedReason>,
    /// Set when the result cells were run through `otto_core::redact` server-side
    /// (because `QueryRequest::mask` was `true`). The UI surfaces this as a badge.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub masked: bool,
    /// One or more stored cell values were shortened for display. Such values
    /// are not lossless mutation inputs, independently of row pagination.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cells_truncated: bool,
    /// Later result sets from a multi-statement batch, in execution order. The
    /// **top-level** fields of this `QueryResult` describe the FIRST statement's
    /// result; each entry here is one subsequent statement. Empty for the common
    /// single-statement case, and then omitted from the wire entirely — so a
    /// single-statement response is byte-for-byte unchanged (back-compat).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_results: Vec<QueryResult>,
    /// A short (≤80-char, single-line) preview of the statement that produced
    /// THIS result. Set only for the entries of a multi-statement batch, so the
    /// UI's result-set switcher can label each set; `None` for a single-statement
    /// run (and thus omitted from the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    /// The whole statement of a batch entry that returned a result set, so its
    /// grid can be edited and refreshed like a single run's (C-290).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_statement: Option<String>,
    /// True when this batch entry is the statement that FAILED: batch execution
    /// stops here and `message` carries the engine error text. A **single**-statement
    /// failure is still surfaced as an HTTP error (unchanged), never this flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errored: bool,
    /// The effective `LIMIT` the server auto-injected because the statement was
    /// an unconstrained *single* row-returning SELECT (Mongo: an unconstrained
    /// `find`). Present ⇔ the result was server-paginated, so the UI shows its
    /// pager exactly then — without re-deriving the injector's bail heuristics.
    /// Absent when the user wrote their own `LIMIT`/`OFFSET`, the statement isn't
    /// paginatable, or it was part of a multi-statement batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_limited: Option<u64>,
    /// Keyset-pagination cursor for the NEXT page: the Extended-JSON `_id` of
    /// the last row returned. Present only when the page was keyset-eligible
    /// (MongoDB `find`, see [`QueryRequest::cursor`]) AND the auto-limit
    /// truncated it (more rows exist); the client echoes it back as `cursor`
    /// on "Next". Absent everywhere else (and then omitted from the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<Value>,
}

impl QueryResult {
    pub fn empty() -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            rows_affected: None,
            stats: QueryStats::default(),
            message: None,
            truncated: false,
            truncated_reason: None,
            masked: false,
            cells_truncated: false,
            more_results: Vec::new(),
            statement: None,
            full_statement: None,
            errored: false,
            auto_limited: None,
            next_cursor: None,
        }
    }

    /// A single-cell status result (e.g. "OK", "3 rows affected").
    pub fn message(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            columns: vec![Column::new("result")],
            rows: vec![vec![Value::String(text.clone())]],
            message: Some(text),
            ..Self::empty()
        }
    }
}

/// Assemble a multi-statement batch's per-statement results into the wire shape:
/// the first result becomes the top-level [`QueryResult`] and the remaining ones
/// move into its [`QueryResult::more_results`] (preserving execution order). An
/// empty input yields an empty result. Defined here so first-on-top ordering
/// lives in exactly one place — every SQL driver's batch path and Mongo's
/// `run_many` fold through it identically.
pub fn fold_batch_results(mut results: Vec<QueryResult>) -> QueryResult {
    if results.is_empty() {
        return QueryResult::empty();
    }
    let mut first = results.remove(0);
    first.more_results = results;
    first
}

/// The terminal entry for a batch statement that failed: an empty result flagged
/// [`QueryResult::errored`], carrying the engine error text in `message` and the
/// statement's preview. Batch execution stops at the first such entry, so the
/// response is a `200` with the completed results plus this one.
pub fn errored_batch_entry(statement_preview: String, message: impl Into<String>) -> QueryResult {
    QueryResult {
        errored: true,
        statement: Some(statement_preview),
        message: Some(message.into()),
        ..QueryResult::empty()
    }
}

/// Label a successful batch entry: the switcher preview and, for a result
/// set, the full statement (C-290).
pub fn label_batch_entry(result: &mut QueryResult, statement: &str) {
    result.statement = Some(statement_preview(statement));
    if !result.columns.is_empty() {
        result.full_statement = Some(statement.to_owned());
    }
}

/// A trimmed, single-line, ≤80-char preview of a batch statement — the label the
/// multi-result switcher shows per set. Collapses runs of whitespace/newlines to
/// single spaces and appends `…` (keeping the whole string ≤80 chars) when clipped.
pub fn statement_preview(statement: &str) -> String {
    const MAX: usize = 80;
    let mut out = String::with_capacity(MAX + 4);
    let mut chars = 0usize;
    let mut first_word = true;
    for word in statement.split_whitespace() {
        if !first_word {
            if chars == MAX {
                out.pop();
                out.push('…');
                return out;
            }
            out.push(' ');
            chars += 1;
        }
        first_word = false;
        for ch in word.chars() {
            if chars == MAX {
                out.pop();
                out.push('…');
                return out;
            }
            out.push(ch);
            chars += 1;
        }
    }
    out
}

// --- Autocomplete -----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompletionKind {
    Keyword,
    Function,
    Table,
    View,
    Column,
    Database,
    Collection,
    Field,
    Command,
    Operator,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionItem {
    pub label: String,
    pub kind: CompletionKind,
    /// Short one-line description (signature / summary).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Text inserted if different from `label` (e.g. `func()` with cursor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert_text: Option<String>,
    /// Relative ranking hint (maps to CodeMirror's `boost`). Higher sorts
    /// earlier among equally-matching options — this is what puts index columns
    /// ahead of plain ones and tables/collections ahead of keywords in a clause
    /// where they're expected. `None` ≡ neutral (0). See [`crate::complete`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<i32>,
}

impl CompletionItem {
    pub fn new(label: impl Into<String>, kind: CompletionKind) -> Self {
        Self {
            label: label.into(),
            kind,
            detail: None,
            insert_text: None,
            score: None,
        }
    }
    pub fn detailed(
        label: impl Into<String>,
        kind: CompletionKind,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            kind,
            detail: Some(detail.into()),
            insert_text: None,
            score: None,
        }
    }
    /// Set the ranking hint (CodeMirror `boost`) and return self.
    pub fn scored(mut self, score: i32) -> Self {
        self.score = Some(score);
        self
    }
}

/// Context the editor sends to scope completions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompletionContext {
    /// The text up to the cursor (the driver parses the clause / scope / qualifier).
    #[serde(default)]
    pub prefix: String,
    /// The text from the cursor to the end of the current statement. Lets the
    /// analyzer resolve the `FROM` table list even when the cursor sits in the
    /// `SELECT` list *before* it (e.g. `SELECT |col FROM users`).
    #[serde(default)]
    pub suffix: String,
    /// Currently-selected database/keyspace, if any.
    #[serde(default)]
    pub database: Option<String>,
    /// The node id currently selected in the tree (e.g. a table), if any.
    #[serde(default)]
    pub node: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub items: Vec<CompletionItem>,
    /// Set when the item list was capped (`complete::MAX_COMPLETION_ITEMS`)
    /// for the word being typed — the editor must re-ask on the next keystroke
    /// rather than keep filtering this clipped list. Omitted when `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

// --- Test result & capabilities ---------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    pub message: String,
    /// e.g. server version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
}

/// What an engine supports — drives UI affordances (JOIN builder, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    pub engine: Engine,
    pub sql: bool,
    pub joins: bool,
    /// Whether the explorer can pin a session-scoped transaction (BEGIN…COMMIT)
    /// across calls. False for the pooled engines: each `run` independently
    /// acquires a connection from a pool, so there is no session to hold a
    /// transaction open on — we advertise `false` rather than pretend to support it.
    pub transactions: bool,
    pub multi_statement: bool,
    /// Whether an in-flight query can be cancelled **server-side** (not just the
    /// client's HTTP wait). MySQL (`KILL QUERY`), ClickHouse (`KILL QUERY WHERE
    /// query_id=…`, HTTP transport), PostgreSQL (`pg_cancel_backend`) and MongoDB
    /// (the run is stamped with a `comment: "otto:<query_id>"` tag, cancel finds
    /// it via `$currentOp` and issues `killOp`; a server that denies `inprog`/
    /// `killop` degrades to a logged no-op) can; Redis cannot, so the UI labels
    /// Stop as client-side-only there.
    pub cancel: bool,
    /// Whether the engine can produce a query plan (drives the Explain button —
    /// hidden for Redis, which has no plan surface).
    pub explain: bool,
    pub default_port: u16,
    /// Human labels for the tree levels (e.g. ["Database","Table","Column"]).
    pub schema_levels: Vec<String>,
    /// Hint for the editor language mode: "sql" | "redis" | "mongo".
    pub query_language: String,
    /// MySQL only: the connection's session runs with `NO_BACKSLASH_ESCAPES`, so
    /// a literal must not double `\` (C-269). Absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_backslash_escapes: Option<bool>,
}

// --- Query plan (structured EXPLAIN) ----------------------------------------

/// A normalized query plan — the engine-agnostic shape the UI's plan tree renders,
/// distilled from each engine's native EXPLAIN output. `raw` preserves the
/// engine's own JSON so a "raw" toggle can show the untouched plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbQueryPlan {
    /// Engine that produced the plan (`mysql`/`postgres`/`clickhouse`/`mongodb`).
    pub engine: String,
    /// The plan tree root.
    pub root: PlanNode,
    /// The engine's untouched EXPLAIN JSON (for the "raw JSON" toggle).
    pub raw: Value,
}

/// One node in a normalized query plan. `warnings` flags costly access patterns
/// (full scans, filesort, temporary tables) the UI badges in red.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanNode {
    /// The operation (`Seq Scan`, `table`, `IXSCAN`, `ReadFromMergeTree`, …).
    pub op: String,
    /// The object it touches (table / collection / index), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// A short human detail line (access type, filter, condition), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Estimated rows for this node, when the engine reports one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub est_rows: Option<f64>,
    /// Costly-pattern flags (e.g. "full table scan", "Using filesort").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Child plan nodes (sub-operations).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PlanNode>,
}

impl PlanNode {
    /// A leaf node with just an operation label.
    pub fn op(op: impl Into<String>) -> Self {
        Self {
            op: op.into(),
            object: None,
            detail: None,
            est_rows: None,
            warnings: Vec::new(),
            children: Vec::new(),
        }
    }
}

// --- Helpers ----------------------------------------------------------------

/// Convenience: turn any driver-level error into [`otto_core::Error::Upstream`]
/// (a 502 — the failure is the database's, not the request's). Engine errors
/// this crate knows (sqlx, Mongo, klickhouse) keep their structure as tagged
/// trailer lines instead of a lossy `Display` — see [`crate::errors`].
pub fn upstream<E: std::fmt::Display + 'static>(e: E) -> Error {
    crate::errors::upstream_any(e)
}

/// Convenience: an invalid-request error (400).
pub fn invalid(msg: impl Into<String>) -> Error {
    Error::Invalid(msg.into())
}

/// Outcome of [`inject_row_limit`]: the statement to execute plus whether a
/// `LIMIT` was actually injected. `limited` is `true` only when the statement
/// was an unconstrained single row-returning SELECT that we capped — the driver
/// reports it back as [`QueryResult::auto_limited`] so the UI's pager appears
/// exactly when the server paginated, with no re-derivation of the bail rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLimit {
    /// The (possibly-rewritten) statement to run.
    pub sql: String,
    /// `true` when a `LIMIT` (and any requested `OFFSET`) was injected.
    pub limited: bool,
}

/// Append `LIMIT n` (and, when `offset` > 0, `OFFSET m`) to a single read
/// statement that doesn't already constrain its row count, so a huge table isn't
/// fully scanned/streamed before we clip it. Conservative: returns the statement
/// UNCHANGED (with `limited: false`) when it already has a `LIMIT`, spans
/// multiple statements, or uses a clause where a trailing LIMIT would be
/// invalid/ambiguous (explicit LIMIT/FETCH/OFFSET, FORMAT/SETTINGS, INTO,
/// locking clauses, or set operations). Callers should pass this only for statements
/// they've already classified as row-returning reads. `offset` is honoured only
/// alongside an injected `LIMIT` — never on a statement that bails (the pager is
/// disabled for those anyway), so `OFFSET` can't land on an explicit user LIMIT.
pub fn inject_row_limit(statement: &str, limit: usize, offset: Option<u64>) -> RowLimit {
    let unchanged = || RowLimit {
        sql: statement.to_string(),
        limited: false,
    };
    let trimmed = statement.trim().trim_end_matches(';').trim_end();
    // Only SELECT (incl. `WITH … SELECT` and a parenthesized `(SELECT …)`)
    // accepts a trailing LIMIT. Statements like SHOW / DESCRIBE / DESC / EXISTS
    // / EXPLAIN are row-returning but REJECT a trailing LIMIT, so never touch
    // them — appending `LIMIT n` there is a syntax error.
    let head = strip_leading_comments(trimmed);
    let first_len = head.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    let first_word = &head[..first_len];
    if !first_word.eq_ignore_ascii_case("select")
        && !first_word.eq_ignore_ascii_case("with")
        && !head.starts_with('(')
    {
        return unchanged();
    }
    // Multiple statements — too risky to rewrite. (Drivers split first, so the
    // single-statement path never hits this; kept as a defensive guard.)
    if trimmed.contains(';') {
        return unchanged();
    }
    // Look at real SQL tokens, not a digit after an ASCII space: LIMIT ALL,
    // LIMIT (expr), placeholders, comments and newlines are all explicit
    // limits. Quoted identifiers/literals and comments are not clauses.
    use sqlparser::dialect::GenericDialect;
    use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};
    let Ok(tokens) = Tokenizer::new(&GenericDialect {}, trimmed).tokenize() else {
        return unchanged(); // Unknown quoting cannot prove a safe rewrite.
    };
    const SKIP: &[&str] = &[
        "LIMIT",
        "FETCH",
        "OFFSET",
        "FORMAT",
        "SETTINGS",
        "INTO",
        "FOR",
        "UNION",
        "INTERSECT",
        "EXCEPT",
        "LOCK",
        // A data-modifying CTE (`WITH t AS (…) UPDATE/DELETE/INSERT/MERGE …`)
        // stays on Postgres's read path because it may RETURN rows, but those
        // statements reject a trailing LIMIT — leave them unrewritten.
        "UPDATE",
        "DELETE",
        "INSERT",
        "MERGE",
    ];
    if tokens.iter().any(|token| match token {
        Token::Word(word) if word.quote_style.is_none() => {
            // Generic treats # as an identifier; in MySQL it can start a
            // trailing comment which would swallow an appended clause.
            word.value.contains('#') || SKIP.iter().any(|kw| word.value.eq_ignore_ascii_case(kw))
        }
        _ => false,
    }) {
        return unchanged();
    }
    let separator = if matches!(
        tokens.last(),
        Some(Token::Whitespace(Whitespace::SingleLineComment { .. }))
    ) {
        "\n" // A trailing line comment must not swallow the injected LIMIT.
    } else {
        " "
    };
    // `LIMIT n [OFFSET m]` — the standard form ClickHouse, MySQL and Postgres all
    // accept. Offset 0 (the first page) is elided so a non-paged run is unchanged.
    let sql = match offset.filter(|&m| m > 0) {
        Some(m) => format!("{trimmed}{separator}LIMIT {limit} OFFSET {m}"),
        None => format!("{trimmed}{separator}LIMIT {limit}"),
    };
    RowLimit { sql, limited: true }
}

// --- Write-gate classification ----------------------------------------------

/// Conservatively classify whether `statement` performs a write / DDL on the
/// given `engine`. Used by the production / read-only guardrail: a guarded
/// connection rejects anything classified as a write unless the request carries
/// an explicit confirm flag.
///
/// The rule is deliberately **conservative — unknown is treated as a write** —
/// so a novel or unparseable statement errs on the side of refusing rather than
/// silently mutating a production database. Only statements we can positively
/// recognise as pure reads are allowed through unconfirmed. Multi-statement
/// input is a write if *any* part is a write (or unrecognised).
pub fn statement_is_write(engine: Engine, statement: &str) -> bool {
    match engine {
        Engine::Mysql | Engine::Clickhouse | Engine::Postgres => {
            sql_is_write_for(engine, statement)
        }
        Engine::Redis => redis_is_write(statement),
        // Mongo's `run` accepts JSON commands / `db.coll.op(...)` shorthand whose
        // surface is large and easy to mis-parse; treat everything except a
        // clearly read-only op as a write.
        Engine::Mongodb => mongo_is_write(statement),
    }
}

/// True when a Mongo `statement` is a mongosh SCRIPT — real JavaScript
/// (variable/function declarations, control flow, `getSiblingDB`, `print`)
/// rather than the single `db.<collection>.<method>(...)` / JSON-command
/// surface the explorer parses natively. Shared by two callers that must
/// agree: [`mongo_is_write`] (a script is ALWAYS a write — it cannot be
/// statically proven read-only, and a `db.getSiblingDB(...).find(...)` opener
/// must not make a mutating script look like a read) and the mongodb driver,
/// which executes a detected script through a real `mongosh --file` run.
///
/// Detection is line-anchored and comment-aware so it can never hijack input
/// the native parser handles: a multi-line `insertOne({...})` body, a JSON
/// command document or translated SQL contains none of these openers.
pub fn looks_like_mongosh_script(statement: &str) -> bool {
    // Keep this token/boundary recognizer aligned with the editor. Strip only
    // leading comments: keywords inside native document values are not code.
    fn strip_prefix_comments<'a>(mut text: &'a str, in_block: &mut bool) -> &'a str {
        loop {
            text = text.trim_start();
            if *in_block {
                let Some(end) = text.find("*/") else {
                    return "";
                };
                text = &text[end + 2..];
                *in_block = false;
            } else if let Some(rest) = text.strip_prefix("/*") {
                text = rest;
                *in_block = true;
            } else if text.starts_with("//") {
                return "";
            } else {
                return text;
            }
        }
    }
    let mut in_block_comment = false;
    for raw in statement.lines() {
        let line = strip_prefix_comments(raw, &mut in_block_comment);
        let end = line
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
            .count();
        let keyword = &line[..end];
        let mut tail_comment = false;
        let tail = strip_prefix_comments(&line[end..], &mut tail_comment);
        // Reserved words can be unquoted BSON keys; never hijack `do: 1`.
        if !tail.starts_with(':')
            && matches!(
                keyword,
                "const"
                    | "let"
                    | "var"
                    | "function"
                    | "async"
                    | "class"
                    | "if"
                    | "for"
                    | "while"
                    | "do"
                    | "switch"
                    | "try"
                    | "throw"
                    | "return"
                    | "break"
                    | "continue"
                    | "debugger"
            )
            || keyword == "print" && tail.starts_with('(')
            || line.starts_with("db.getSiblingDB(")
            || line.starts_with("process.env")
        {
            return true;
        }
    }
    false
}

/// SQL: a write unless every (non-empty) statement starts with a read keyword.
/// An empty / comment-only statement isn't a write.
fn sql_is_write(statement: &str) -> bool {
    // Use the shared string/comment-aware splitter (Generic dialect: the
    // conservative common denominator) rather than a naive `text.split(';')`, so
    // a `;` sitting inside a string literal or a comment stops faking a phantom
    // statement boundary. This can only ever *relax* the guard, and only for
    // that provable in-literal/in-comment class — every genuine batched
    // statement is still classified per-part. The `split::tests` parity corpus
    // proves the guard never classifies fewer writes than the old naive split
    // outside that class. Blank / comment-only segments produce no spans, so
    // input that executes nothing is (correctly) not a write.
    for span in split_statements(statement, SqlDialect::Generic) {
        if !sql_first_keyword_is_read(&span.text) {
            return true;
        }
    }
    false
}

/// The engine-aware SQL write classifier behind [`statement_is_write`].
/// Split with the exact dialect the executor uses. A second Generic split can
/// invent statements inside backtick identifiers or PostgreSQL dollar strings.
/// MySQL/PostgreSQL read-looking forms must also parse as a provable read;
/// ClickHouse uses its native read forms because sqlparser coverage is partial.
fn sql_is_write_for(engine: Engine, statement: &str) -> bool {
    let dialect = match engine {
        Engine::Mysql => SqlDialect::Mysql,
        Engine::Postgres => SqlDialect::Postgres,
        Engine::Clickhouse => SqlDialect::Clickhouse,
        Engine::Redis | Engine::Mongodb => SqlDialect::Generic,
    };
    // MySQL runs the body of an executable comment (`/*!50000 DROP … */`,
    // MariaDB `/*M! … */`) while the splitter sees only a comment.
    if engine == Engine::Mysql && mysql_executable_comment(statement) {
        return true;
    }
    let spans = split_statements(statement, dialect);
    if spans.iter().any(|span| {
        !sql_first_keyword_is_read(&span.text) && !gate_engine_extra_read(engine, &span.text)
    }) {
        return true;
    }
    if matches!(engine, Engine::Mysql | Engine::Postgres) {
        return spans.iter().any(|span| {
            // DESC / DESCRIBE are MySQL synonyms of EXPLAIN (including its
            // executing ANALYZE form), so they are proven too.
            GATE_PROVEN_READS.contains(&sql_first_keyword(&span.text).as_str())
                && !crate::access::read_is_provable(engine, &span.text)
        });
    }
    false
}

/// True when `statement` holds a MySQL/MariaDB executable comment, whose
/// body the server runs as code.
fn mysql_executable_comment(statement: &str) -> bool {
    statement.contains("/*!") || statement.contains("/*M!")
}

/// True when a user SQL statement can leave state on its SESSION — a default
/// database or `search_path`, session variables, an open transaction, locks,
/// temporary tables, prepared statements, a changed role. The MySQL and
/// PostgreSQL drivers run on POOLED connections, so a session that ran such a
/// statement is closed instead of being returned to the pool, where the next
/// (unrelated) request — another tab, a widget, an agent — would inherit it.
/// Conservative: routines (`CALL`, `DO`) may do any of these.
pub(crate) fn sql_leaves_session_state(statement: &str) -> bool {
    if mysql_executable_comment(statement) {
        return true;
    }
    let kw = sql_first_keyword(statement);
    if matches!(
        kw.as_str(),
        "SET"
            | "USE"
            | "BEGIN"
            | "START"
            | "LOCK"
            | "UNLOCK"
            | "XA"
            | "SAVEPOINT"
            | "PREPARE"
            | "EXECUTE"
            | "DEALLOCATE"
            | "COMMIT"
            | "ROLLBACK"
            | "END"
            | "HANDLER"
            | "DECLARE"
            | "CALL"
            | "DO"
            | "LISTEN"
            | "DISCARD"
            | "RESET"
    ) {
        return true;
    }
    let is_select = matches!(kw.as_str(), "SELECT" | "WITH" | "TABLE" | "VALUES");
    let is_create = kw == "CREATE";
    if is_select && statement.contains(":=") {
        return true;
    }
    // Single-pass zero-allocation token scan over the statement.
    for word in statement
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .filter(|w| !w.is_empty())
    {
        if (is_select && word.eq_ignore_ascii_case("INTO"))
            || (is_create
                && (word.eq_ignore_ascii_case("TEMPORARY") || word.eq_ignore_ascii_case("TEMP")))
            || word.eq_ignore_ascii_case("GET_LOCK")
            || word.eq_ignore_ascii_case("SET_CONFIG")
            || (word.len() >= 13
                && word
                    .as_bytes()
                    .windows(13)
                    .any(|w| w.eq_ignore_ascii_case(b"ADVISORY_LOCK")))
        {
            return true;
        }
    }
    false
}

/// Redis: a write unless every command on its own line is a known read-only
/// command. The console runs one command per line (`#` comments ignored).
fn redis_is_write(statement: &str) -> bool {
    !crate::drivers::redis::statement_is_read_only(statement)
}

/// True when any command line is `KEYS`. It is a read, but it walks the whole
/// keyspace in one blocking call — a classic cause of production outages — so
/// guarded connections ask for confirmation and the MCP path refuses it in
/// favour of `SCAN`.
pub fn redis_uses_keys(statement: &str) -> bool {
    crate::drivers::redis::statement_uses_keys(statement)
}

/// Mongo: read-only only when EVERY statement the driver would execute parses
/// to a read-only op; anything else is treated as a write.
///
/// The classifier must agree with the executor, so it (a) splits the input on
/// top-level `;` with the SAME splitter the driver runs
/// ([`crate::drivers::mongodb::split_statements`]) — judging the whole paste
/// while the driver runs each piece let `db.a.find({}); db.b.deleteMany({})`
/// classify as a read — and (b) anchors each piece to the parsed `MongoOp`
/// ([`crate::drivers::mongodb::statement_is_read_only`]) instead of a substring
/// scan, which a `.find(` inside a string literal could spoof. Parse failure ⇒
/// write (conservative default).
fn mongo_is_write(statement: &str) -> bool {
    let s = statement.trim();
    // A mongosh SCRIPT is always a write: arbitrary JavaScript cannot be
    // proven read-only, and this must be decided BEFORE any per-statement
    // parse — a script opening with `db.getSiblingDB(...).find(...)` would
    // otherwise pattern-match as a read while its body mutates.
    if looks_like_mongosh_script(s) {
        return true;
    }
    // Split exactly like the executor, then classify each piece. Blank /
    // comment-only input executes nothing, so it isn't a write.
    crate::drivers::mongodb::split_statements(s)
        .iter()
        .any(|stmt| {
            // A Mongo connection also accepts SQL: `run` translates a `SELECT`
            // into a find/aggregate via `mongo_sql`. `looks_like_sql` only matches
            // a leading `SELECT` (and `translate` rejects anything that isn't a
            // single SELECT), so no mutating SQL can enter through here;
            // `sql_is_write` still decides.
            if crate::drivers::mongo_sql::looks_like_sql(stmt) {
                sql_is_write(stmt)
            } else {
                !crate::drivers::mongodb::statement_is_read_only(stmt)
            }
        })
}

/// Why [`mongo_is_write`] could not vet `statement`, for a refusal that says so
/// instead of calling a harmless but unreadable statement a write. `None` when
/// Otto recognised a real write. Such a statement stays refused: past the gate
/// it would run through `mongosh` as arbitrary JavaScript.
pub(crate) fn mongo_unverified_reason(statement: &str) -> Option<String> {
    let s = statement.trim();
    if looks_like_mongosh_script(s) {
        return Some(
            "this is a mongosh script (variables, functions, print or getSiblingDB), which \
             can't be verified as read-only; run a single statement and select the database \
             instead of using getSiblingDB"
                .into(),
        );
    }
    crate::drivers::mongodb::split_statements(s)
        .iter()
        .filter(|stmt| !crate::drivers::mongo_sql::looks_like_sql(stmt))
        .find_map(|stmt| crate::drivers::mongodb::statement_parse_error(stmt))
        .map(|why| {
            format!(
                "Otto can't verify this Mongo statement is read-only ({why}); verifiable reads \
                 are find (with sort, limit, skip, projection), findOne, count, countDocuments, \
                 estimatedDocumentCount, distinct, getIndexes and aggregate without options"
            )
        })
}

/// `GET /db/mongosh` response: whether the `mongosh` CLI — used to execute
/// pasted mongosh SCRIPTS (see [`looks_like_mongosh_script`]) and by Mongo
/// terminal sessions — is on the daemon's PATH, and its version when it is.
/// Lets the editor tell the user BEFORE a run instead of failing at run time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MongoshInfo {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// The largest integer an IEEE-754 double — what the UI's `JSON.parse` turns
/// every JSON number into — represents exactly: 2^53 − 1.
pub const MAX_SAFE_JSON_INTEGER: i64 = 9_007_199_254_740_991;

/// A 64-bit integer cell as JSON without losing precision on the way to the
/// UI: a number while a double holds it exactly, else its exact decimal
/// STRING. A rounded snowflake id displayed the wrong value, and an edit or
/// delete keyed on it targeted a neighbouring row (or silently none). The UI
/// emits an integer column's digit string back unquoted, so the round trip is
/// exact. (ClickHouse already quotes 64-bit integers; Mongo uses `$numberLong`.)
pub fn i64_to_json(n: i64) -> Value {
    if (-MAX_SAFE_JSON_INTEGER..=MAX_SAFE_JSON_INTEGER).contains(&n) {
        Value::from(n)
    } else {
        Value::String(n.to_string())
    }
}

/// [`i64_to_json`] for unsigned 64-bit integers (MySQL `BIGINT UNSIGNED`).
pub fn u64_to_json(n: u64) -> Value {
    if n <= MAX_SAFE_JSON_INTEGER as u64 {
        Value::from(n)
    } else {
        Value::String(n.to_string())
    }
}

/// Hard per-cell size cap. A single LONGTEXT/bytea/JSON cell larger than this
/// would freeze the webview grid and bloat the WS payload; such a cell is
/// truncated with a marker while the query still succeeds. Shared by every SQL
/// driver (MySQL, Postgres, ClickHouse) so oversized cells behave identically.
pub const MAX_CELL_CHARS: usize = 1_048_576;

/// Why a result was clipped before its row cap (see [`QueryResult::truncated_reason`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TruncatedReason {
    /// The response reached [`RESULT_BYTE_BUDGET`].
    Bytes,
}

/// Soft cap on one query response's estimated JSON size, across every result
/// set of a batch. The row cap alone didn't bound it: "All" is 1,000,000 rows
/// and a cell may hold up to [`MAX_CELL_CHARS`], so a wide or text-heavy result
/// reached ~0.5 GB of JSON (and GBs of daemon RAM) — enough to OOM the webview
/// that parses it. Past the budget the read stops, flagged `truncated` with
/// reason `bytes`; "Export all rows…" still streams everything to a file.
pub const RESULT_BYTE_BUDGET: usize = 32 * 1024 * 1024;

/// Running estimate of a response's JSON size against [`RESULT_BYTE_BUDGET`].
#[derive(Debug, Clone)]
pub struct ByteBudget {
    used: usize,
    limit: usize,
    has_kept_row: bool,
}

impl Default for ByteBudget {
    fn default() -> Self {
        Self::new(RESULT_BYTE_BUDGET)
    }
}

impl ByteBudget {
    pub fn new(limit: usize) -> Self {
        Self {
            used: 0,
            limit,
            has_kept_row: false,
        }
    }

    /// Charge `bytes`; `false` once the total is past the limit.
    pub fn charge(&mut self, bytes: usize) -> bool {
        self.used = self.used.saturating_add(bytes);
        self.used <= self.limit
    }

    /// Charge `bytes` for one row, granting the "keep at least one huge row"
    /// exception ONCE per response rather than once per result set in a batch.
    pub fn charge_row(&mut self, bytes: usize) -> bool {
        if !self.has_kept_row {
            self.has_kept_row = true;
            self.used = self.used.saturating_add(bytes);
            return true;
        }
        self.charge(bytes)
    }

    pub fn used(&self) -> usize {
        self.used
    }
}

/// Leftover rows a capped read may still pull (and discard) so the server can
/// finish the result and the pooled session stays reusable (DB2-01). Only used
/// when the SERVER bounded the statement (an injected `LIMIT max_rows+1`): the
/// probe row is then the last one, so the rest is just the OK/EOF packet that
/// is already in the socket buffer — no waiting on a slow scan.
pub const LEFTOVER_DRAIN_ROWS: usize = 4;

/// Finish a capped row stream: pull and discard at most `allowance` more rows.
/// `true` when the stream ended inside the allowance — nothing is left on the
/// wire, so the session can go back to the pool instead of being closed (a
/// closed session costs the next Run a full reconnect: TCP + TLS + auth +
/// session setup, ~4–6 RTT — 200–300 ms through a tunnel). `false` (more rows,
/// or an error mid-drain) → the caller keeps its close-on-drop.
pub async fn drain_leftover<S>(stream: &mut S, allowance: usize) -> bool
where
    S: futures_util::TryStream + Unpin,
{
    use futures_util::TryStreamExt as _;
    for _ in 0..=allowance {
        match stream.try_next().await {
            Ok(None) => return true,
            Ok(Some(_)) => {}
            Err(_) => return false,
        }
    }
    false
}

/// Cheap upper-ish estimate of a value's serialized JSON length (no escaping
/// accounted for; numbers counted at their typical width). Used for the
/// response byte budget — never for anything that must be exact.
pub fn approx_json_len(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    match v {
        Value::Null => 4,
        Value::Bool(_) => 5,
        Value::Number(_) => 12,
        Value::String(s) => s.len().saturating_add(2),
        Value::Array(a) => a.iter().fold(2usize, |acc, x| {
            acc.saturating_add(approx_json_len(x).saturating_add(1))
        }),
        Value::Object(o) => o.iter().fold(2usize, |acc, (k, x)| {
            acc.saturating_add(k.len().saturating_add(4).saturating_add(approx_json_len(x)))
        }),
    }
}

/// Recursively cap oversized string values in a result cell (covers nested
/// Array/Tuple/Map columns too). Non-strings pass through unchanged.
pub fn cap_cell(v: serde_json::Value) -> serde_json::Value {
    cap_cell_tracked(v, &mut false)
}

/// Cap a borrowed string BEFORE allocating a full owned copy for oversized cells.
pub fn cap_str_borrowed(s: &str, truncated: &mut bool) -> serde_json::Value {
    cap_str_limited(s, MAX_CELL_CHARS, truncated)
}

/// [`cap_str_borrowed`] with an explicit char `limit`. Exports pass
/// `usize::MAX` (no cap): a streamed export must carry every byte of a cell,
/// only interactive results are clipped to [`MAX_CELL_CHARS`].
pub fn cap_str_limited(s: &str, limit: usize, truncated: &mut bool) -> serde_json::Value {
    if s.len() <= limit {
        return serde_json::Value::String(s.to_owned());
    }
    if s.is_ascii() {
        *truncated = true;
        let rest_chars = s.len() - limit;
        let mut out = String::with_capacity(limit + 32);
        out.push_str(&s[..limit]);
        let _ =
            std::fmt::Write::write_fmt(&mut out, format_args!("…[truncated {rest_chars} chars]"));
        return serde_json::Value::String(out);
    }
    if let Some((at, _)) = s.char_indices().nth(limit) {
        *truncated = true;
        let rest_chars = s[at..].chars().count();
        let mut out = String::with_capacity(at + 32);
        out.push_str(&s[..at]);
        let _ =
            std::fmt::Write::write_fmt(&mut out, format_args!("…[truncated {rest_chars} chars]"));
        serde_json::Value::String(out)
    } else {
        serde_json::Value::String(s.to_owned())
    }
}

/// Base64-encode a borrowed byte slice, clipping to `MAX_CELL_CHARS` base64
/// characters BEFORE encoding the full payload.
pub fn cap_bytes_b64_borrowed(bytes: &[u8], truncated: &mut bool) -> serde_json::Value {
    cap_bytes_b64_limited(bytes, MAX_CELL_CHARS, truncated)
}

/// [`cap_bytes_b64_borrowed`] with an explicit base64-char `limit` (rounded
/// down to a multiple of 4 so the kept prefix carries no `=` padding).
/// Exports pass `usize::MAX` (no cap).
pub fn cap_bytes_b64_limited(
    bytes: &[u8],
    limit: usize,
    truncated: &mut bool,
) -> serde_json::Value {
    use base64::Engine as _;
    let b64_len = bytes.len().div_ceil(3) * 4;
    if b64_len <= limit {
        return serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
    }
    *truncated = true;
    // MAX_CELL_CHARS (1_048_576) is divisible by 4, so prefix_bytes is an exact
    // multiple of 3 and encodes without trailing `=` padding.
    let prefix_bytes = (limit / 4) * 3;
    let kept = base64::engine::general_purpose::STANDARD.encode(&bytes[..prefix_bytes]);
    serde_json::Value::String(format!("{kept}…[truncated {} chars]", b64_len - limit))
}

/// Cap a cell and retain explicit provenance for result mutation guards.
pub fn cap_cell_tracked(v: serde_json::Value, truncated: &mut bool) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => {
            if s.len() <= MAX_CELL_CHARS {
                return Value::String(s);
            }
            if s.is_ascii() {
                *truncated = true;
                let rest = s.len() - MAX_CELL_CHARS;
                let mut out = String::with_capacity(MAX_CELL_CHARS + 32);
                out.push_str(&s[..MAX_CELL_CHARS]);
                let _ =
                    std::fmt::Write::write_fmt(&mut out, format_args!("…[truncated {rest} chars]"));
                return Value::String(out);
            }
            if let Some((at, _)) = s.char_indices().nth(MAX_CELL_CHARS) {
                *truncated = true;
                let rest = s[at..].chars().count();
                let mut out = String::with_capacity(at + 32);
                out.push_str(&s[..at]);
                let _ =
                    std::fmt::Write::write_fmt(&mut out, format_args!("…[truncated {rest} chars]"));
                Value::String(out)
            } else {
                Value::String(s)
            }
        }
        Value::Array(a) => Value::Array(
            a.into_iter()
                .map(|v| cap_cell_tracked(v, truncated))
                .collect(),
        ),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, val)| (k, cap_cell_tracked(val, truncated)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt as _;

    /// A row stream that counts how many items were pulled from it.
    fn counted(
        items: Vec<std::result::Result<u32, &'static str>>,
        pulled: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> impl futures_util::Stream<Item = std::result::Result<u32, &'static str>> + Unpin {
        futures_util::stream::iter(items).inspect(move |_| {
            pulled.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        })
    }

    /// Binary columns (base64 cells) carry `binary: true` on the wire; every
    /// other column omits the field so existing payloads stay byte-identical.
    #[test]
    fn binary_columns_are_marked_on_the_wire() {
        for name in [
            "BINARY",
            "VARBINARY",
            "BLOB",
            "LONGBLOB",
            "GEOMETRY",
            "BYTEA",
        ] {
            assert!(Column::typed("c", name).binary, "{name}");
        }
        for name in [
            "VARCHAR", "TEXT", "String", "JSON", "BYTEA[]", "BIT", "geometry",
        ] {
            assert!(!Column::typed("c", name).binary, "{name}");
        }
        let json = serde_json::to_value(Column::typed("id", "BINARY")).unwrap();
        assert_eq!(json["binary"], serde_json::json!(true));
        let plain = serde_json::to_value(Column::typed("n", "INT")).unwrap();
        assert!(plain.get("binary").is_none());
    }

    /// DB2-01: a server-bounded truncated read (LIMIT max_rows+1 → the probe
    /// row was the last one) drains cleanly, so the session is KEPT.
    #[tokio::test]
    async fn truncated_bounded_read_keeps_its_session() {
        let pulled = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // The probe row was already consumed by the reader; only EOF remains.
        let mut s = counted(vec![], pulled.clone());
        assert!(drain_leftover(&mut s, LEFTOVER_DRAIN_ROWS).await);
        // A couple of leftovers (e.g. OFFSET quirks) still fit the allowance.
        let mut s = counted(vec![Ok(1), Ok(2)], pulled.clone());
        assert!(drain_leftover(&mut s, LEFTOVER_DRAIN_ROWS).await);
        assert_eq!(pulled.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    /// An unbounded remainder is NOT drained (pulls stop at the allowance), and
    /// an error mid-drain discards the session rather than failing the read.
    #[tokio::test]
    async fn unbounded_remainder_or_error_discards_the_session() {
        let pulled = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut s = counted((0..10_000).map(Ok).collect(), pulled.clone());
        assert!(!drain_leftover(&mut s, LEFTOVER_DRAIN_ROWS).await);
        assert_eq!(
            pulled.load(std::sync::atomic::Ordering::Relaxed),
            LEFTOVER_DRAIN_ROWS + 1,
            "the drain must stop at the allowance, not read the whole result"
        );
        let mut s = counted(vec![Ok(1), Err("boom")], pulled);
        assert!(!drain_leftover(&mut s, LEFTOVER_DRAIN_ROWS).await);
    }

    #[test]
    fn big_integers_keep_every_digit() {
        assert_eq!(i64_to_json(42), serde_json::json!(42));
        assert_eq!(
            i64_to_json(MAX_SAFE_JSON_INTEGER),
            serde_json::json!(9_007_199_254_740_991_i64)
        );
        assert_eq!(
            i64_to_json(9_007_199_254_740_993),
            Value::String("9007199254740993".into())
        );
        assert_eq!(
            i64_to_json(-9_007_199_254_740_993),
            Value::String("-9007199254740993".into())
        );
        assert_eq!(i64_to_json(i64::MIN), Value::String(i64::MIN.to_string()));
        assert_eq!(u64_to_json(7), serde_json::json!(7));
        assert_eq!(u64_to_json(u64::MAX), Value::String(u64::MAX.to_string()));
    }

    /// One parse of the overloaded `node`: tagged paths are read as paths,
    /// anything else is a plain name — including names the old path parser
    /// swallowed (`db`, `kdb`, names with `:` or `/`).
    #[test]
    fn scope_parses_every_node_shape() {
        assert_eq!(Scope::parse(None), None);
        assert_eq!(Scope::parse(Some("  ")), None);
        assert_eq!(Scope::parse(Some("kdb:3")), Some(Scope::Keyspace(3)));
        assert_eq!(
            Scope::parse(Some("kdb:3/key:session:42")),
            Some(Scope::Keyspace(3))
        );
        assert_eq!(
            Scope::parse(Some("db:shop/table:orders")),
            Some(Scope::Database("shop".into()))
        );
        assert_eq!(Scope::parse(Some("db:")), None);
        assert_eq!(
            Scope::parse(Some(" shop ")),
            Some(Scope::Database("shop".into()))
        );
        // Databases literally named like a path tag keep their scope.
        for name in ["db", "kdb", "a:b", "a/b", "games:v2"] {
            assert_eq!(
                Scope::parse(Some(name)),
                Some(Scope::Database(name.into())),
                "{name}"
            );
        }
        // A non-numeric keyspace is kept (so Redis can refuse it), not dropped.
        assert_eq!(Scope::parse(Some("kdb:x")).and_then(|s| s.keyspace()), None);
        assert!(Scope::parse(Some("kdb:x")).is_some());
    }

    #[test]
    fn scope_canonical_node_round_trips() {
        for node in ["kdb:0", "kdb:15", "shop", "db", "kdb", "a:b", "a/b"] {
            let scope = Scope::parse(Some(node)).unwrap();
            assert_eq!(
                Scope::parse(Some(scope.to_node().as_str())),
                Some(scope),
                "{node}"
            );
        }
        // A name that itself starts with a tag is re-wrapped, so the canonical
        // form re-parses to the same name.
        let odd = Scope::Database("db:x".into());
        assert_eq!(odd.to_node(), "db:db:x");
        assert_eq!(Scope::parse(Some(odd.to_node().as_str())), Some(odd));
        // Access rules name keyspaces bare.
        assert_eq!(Scope::Keyspace(3).child(), "3");
        assert_eq!(Scope::Database("shop".into()).child(), "shop");
        // A bare integer (pre-stripped `kdb:`) still names a Redis keyspace.
        assert_eq!(Scope::Database("3".into()).keyspace(), Some(3));
        assert_eq!(Scope::Database("db3".into()).keyspace(), Some(3));
        assert_eq!(Scope::Database("db".into()).keyspace(), None);
        assert_eq!(Scope::Database("shop".into()).keyspace(), None);
        assert_eq!(Scope::Keyspace(3).database(), None);
    }

    #[test]
    fn query_request_scope_database_ignores_keyspaces() {
        let req = |node: &str| QueryRequest {
            node: Some(node.into()),
            ..Default::default()
        };
        assert_eq!(req("db:shop").scope_database().as_deref(), Some("shop"));
        assert_eq!(req("shop").scope_database().as_deref(), Some("shop"));
        assert_eq!(req("kdb:3").scope_database(), None);
        assert_eq!(QueryRequest::default().scope_database(), None);
    }

    /// The mongosh-script detector must catch real scripts (a seed/bootstrap
    /// file with comments, consts, functions, getSiblingDB) and must NEVER
    /// hijack input the native parser handles — including multi-line command
    /// bodies whose inner lines look nothing like the single-line forms.
    #[test]
    fn mongosh_script_detection_is_line_anchored_and_comment_aware() {
        // Real scripts → detected.
        assert!(looks_like_mongosh_script(
            "// bootstrap\nconst brandId = 1501;\ndb.lookups.insertOne({ brand_id: brandId })"
        ));
        assert!(looks_like_mongosh_script(
            "/* header\n multi-line */\nfunction seed(x) { return x; }\nseed(1)"
        ));
        assert!(looks_like_mongosh_script(
            "const d = db.getSiblingDB(\"promotions\");"
        ));
        assert!(looks_like_mongosh_script("print(\"hello\")"));
        assert!(looks_like_mongosh_script(
            "db.getSiblingDB(\"promotions\").achievements.find({})"
        ));

        // Native command surface → NOT a script.
        assert!(!looks_like_mongosh_script(
            "db.customers.find({ city: \"Rome\" })"
        ));
        assert!(!looks_like_mongosh_script(
            "db.orders.insertOne({\n  status: \"pending\",\n  items: [{ qty: 1 }]\n})"
        ));
        assert!(!looks_like_mongosh_script(
            "db.a.deleteOne({ _id: 1 });\ndb.b.insertOne({ _id: 1 })"
        ));
        assert!(!looks_like_mongosh_script(
            "{ \"find\": \"customers\", \"limit\": 5 }"
        ));
        assert!(!looks_like_mongosh_script(
            "SELECT * FROM customers WHERE id = 1"
        ));
        // A commented-out const does not make a plain command a script.
        assert!(!looks_like_mongosh_script("// const x = 1;\ndb.c.find({})"));
    }

    #[test]
    fn mongosh_statement_keywords_and_document_keys() {
        for script in [
            "do { print('42'); } while(false)",
            "switch(1) { case 1: print('42'); break; }",
            "for await (const x of [42]) { print(x); }",
            "if\t(true) { print('42'); }",
            "/* leading */ const x=42; print(x);",
            "/* multi\nline */ /* second */ do { print('42'); } while(false)",
            "async function answer() { return 42; }\nprint(await answer());",
        ] {
            assert!(looks_like_mongosh_script(script), "{script}");
            assert!(statement_is_write(Engine::Mongodb, script));
        }
        for key in ["if", "do", "switch", "const", "async", "print"] {
            let query = format!("db.c.find({{\n {key} /* key */ : 1\n}})");
            assert!(!looks_like_mongosh_script(&query), "{query}");
        }
    }

    #[test]
    fn mongosh_markers_in_native_values_are_not_scripts() {
        for query in [
            "db.c.find({note:'process.env'})",
            "db.c.find({note:'db.getSiblingDB('})",
            "db.c.find({}) // process.env db.getSiblingDB(",
        ] {
            assert!(!looks_like_mongosh_script(query), "{query}");
            assert!(!statement_is_write(Engine::Mongodb, query), "{query}");
        }
    }

    /// A script is ALWAYS classified as a write — even when it opens with a
    /// read-shaped `db.getSiblingDB(...).find(...)` — so the production /
    /// read-only confirmation gates always apply before it can run.
    #[test]
    fn mongosh_scripts_always_classify_as_writes() {
        for script in [
            "const n = 1;\ndb.stats.find({})",
            "db.getSiblingDB(\"promotions\").achievements.find({})",
            "print(db.customers.find({}).toArray())",
        ] {
            assert!(
                statement_is_write(Engine::Mongodb, script),
                "script must classify as write: {script}"
            );
        }
        // Plain reads stay reads.
        assert!(!statement_is_write(
            Engine::Mongodb,
            "db.customers.find({})"
        ));
    }

    /// The classifier splits and parses like the EXECUTOR: a write hidden in a
    /// multi-statement paste behind a read, or a `.find(` spelled inside a
    /// string literal, must still classify as a write; genuine multi-reads and
    /// JSON command reads stay reads.
    #[test]
    fn mongo_classifier_is_per_statement_and_parse_anchored() {
        // Write bypass via a trailing statement — each piece is judged alone.
        assert!(statement_is_write(
            Engine::Mongodb,
            "db.a.find({}); db.b.deleteMany({})"
        ));
        // `.find(` inside a string literal must not make a delete look read.
        assert!(statement_is_write(
            Engine::Mongodb,
            r#"db.users.deleteMany({note: "x.find(y"})"#
        ));
        // Aggregations that WRITE via a top-level stage are writes.
        assert!(statement_is_write(
            Engine::Mongodb,
            r#"db.a.aggregate([{"$match":{}},{"$out":"b"}])"#
        ));
        // Genuine multi-statement reads stay reads.
        assert!(!statement_is_write(
            Engine::Mongodb,
            "db.a.find({}); db.b.countDocuments({})"
        ));
        // JSON command form + getIndexes + aggregate reads stay reads.
        assert!(!statement_is_write(
            Engine::Mongodb,
            r#"{"collection":"c","op":"find","filter":{}}"#
        ));
        assert!(!statement_is_write(Engine::Mongodb, "db.c.getIndexes()"));
        assert!(!statement_is_write(
            Engine::Mongodb,
            r#"db.a.aggregate([{"$match":{"k":1}},{"$count":"n"}])"#
        ));
        // Unparseable input fails closed.
        assert!(statement_is_write(
            Engine::Mongodb,
            "db.c.unknownMethod({})"
        ));
    }

    #[test]
    fn search_req_defaults_scope_to_this_schema() {
        // An unset scope must NEVER mean "sweep the whole server": on MongoDB
        // that is one round trip per database.
        let req = ObjectSearchReq::default();
        assert!(!req.all_schemas());
        assert!(ObjectSearchReq {
            scope: "all".into(),
            ..Default::default()
        }
        .all_schemas());
        assert!(ObjectSearchReq {
            scope: "ALL".into(),
            ..Default::default()
        }
        .all_schemas());
        assert!(!ObjectSearchReq {
            scope: "schema".into(),
            ..Default::default()
        }
        .all_schemas());
    }

    #[test]
    fn search_limit_is_defaulted_and_capped() {
        assert_eq!(ObjectSearchReq::default().capped(), DEFAULT_SEARCH_LIMIT);
        assert_eq!(
            ObjectSearchReq {
                limit: 25,
                ..Default::default()
            }
            .capped(),
            25
        );
        // A caller asking for a million hits gets the ceiling, not a firehose.
        assert_eq!(
            ObjectSearchReq {
                limit: 1_000_000,
                ..Default::default()
            }
            .capped(),
            MAX_SEARCH_LIMIT
        );
    }

    #[test]
    fn empty_kinds_matches_every_object_kind() {
        let any = ObjectSearchReq::default();
        assert!(any.wants("table"));
        assert!(any.wants("view"));
        assert!(any.wants("collection"));
        let only_views = ObjectSearchReq {
            kinds: vec!["view".into()],
            ..Default::default()
        };
        assert!(only_views.wants("view"));
        assert!(only_views.wants("VIEW")); // kind matching is case-insensitive
        assert!(!only_views.wants("table"));
    }

    #[test]
    fn compact_count_reads_as_an_estimate() {
        assert_eq!(compact_count(0), "0");
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1_302), "1.3K");
        assert_eq!(compact_count(20_700), "20.7K");
        assert_eq!(compact_count(1_200_000), "1.2M");
        assert_eq!(compact_count(3_400_000_000), "3.4B");
        // A negative estimate (some engines report -1 for "unknown") is not a
        // count — it must not render as one.
        assert_eq!(compact_count(-1), "0");
    }

    #[test]
    fn unsupported_search_result_is_empty_not_an_error() {
        let r = ObjectSearchResult::default();
        assert!(!r.supported);
        assert!(r.hits.is_empty());
        assert!(!r.truncated);
        assert_eq!(r.scanned, 0);
    }

    #[test]
    fn byte_budget_trips_past_its_limit() {
        let mut b = ByteBudget::new(10);
        assert!(b.charge(6));
        assert!(b.charge(4)); // exactly at the limit is still within
        assert!(!b.charge(1));
        assert_eq!(b.used(), 11);
        assert_eq!(ByteBudget::default().used(), 0);
    }

    #[test]
    fn byte_budget_charge_row_grants_first_row_exception_once_per_response() {
        let mut b = ByteBudget::new(10);
        assert!(b.charge_row(20)); // first row in response always admitted
        assert!(!b.charge_row(1)); // second row / later result set must not exceed exhausted budget
    }

    #[test]
    fn cap_borrowed_matches_cap_cell_tracked() {
        let long_text = "a".repeat(MAX_CELL_CHARS + 25);
        let mut t1 = false;
        let mut t2 = false;
        assert_eq!(
            cap_str_borrowed(&long_text, &mut t1),
            cap_cell_tracked(serde_json::Value::String(long_text), &mut t2)
        );
        assert!(t1 && t2);

        let raw_bytes = vec![0xAB; MAX_CELL_CHARS + 100];
        let mut bt1 = false;
        let mut bt2 = false;
        use base64::Engine as _;
        let expected = cap_cell_tracked(
            serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode(&raw_bytes)),
            &mut bt2,
        );
        assert_eq!(cap_bytes_b64_borrowed(&raw_bytes, &mut bt1), expected);
        assert!(bt1 && bt2);
    }

    #[test]
    fn approx_json_len_tracks_the_serialized_size() {
        use serde_json::json;
        for v in [
            json!(null),
            json!("hello"),
            json!(["a", "bb", null]),
            json!({"key": "value", "n": [1, 2]}),
        ] {
            let real = serde_json::to_string(&v).unwrap().len();
            let est = approx_json_len(&v);
            // Within a small constant of the real size (numbers are counted wide).
            assert!(
                est + 4 >= real && est <= real + 40,
                "{v}: est {est} vs {real}"
            );
        }
        let big = serde_json::Value::String("x".repeat(1_000_000));
        assert_eq!(approx_json_len(&big), 1_000_002);
    }

    #[test]
    fn truncated_reason_is_omitted_unless_set() {
        let plain = serde_json::to_value(QueryResult::empty()).unwrap();
        assert!(plain.get("truncated_reason").is_none());
        let clipped = QueryResult {
            truncated: true,
            truncated_reason: Some(TruncatedReason::Bytes),
            ..QueryResult::empty()
        };
        let v = serde_json::to_value(clipped).unwrap();
        assert_eq!(v["truncated_reason"], "bytes");
    }

    #[test]
    fn limited_cap_helpers_with_no_limit_keep_every_byte_of_a_2_mib_cell() {
        // Streamed exports decode with `usize::MAX`: a 2 MiB text cell and a
        // 2 MiB blob must come through whole, with no truncation marker.
        let text = "é".repeat(2 * 1024 * 1024 / 2);
        let mut truncated = false;
        let v = cap_str_limited(&text, usize::MAX, &mut truncated);
        assert!(!truncated);
        assert_eq!(v.as_str().unwrap(), text);

        let blob = vec![0xABu8; 2 * 1024 * 1024];
        let v = cap_bytes_b64_limited(&blob, usize::MAX, &mut truncated);
        assert!(!truncated);
        let s = v.as_str().unwrap();
        assert!(!s.contains("truncated"));
        use base64::Engine as _;
        assert_eq!(
            base64::engine::general_purpose::STANDARD.decode(s).unwrap(),
            blob
        );

        // The interactive (capped) path is unchanged.
        let mut capped = false;
        let v = cap_bytes_b64_borrowed(&blob, &mut capped);
        assert!(capped && v.as_str().unwrap().contains("…[truncated"));
        let mut capped = false;
        let big = "x".repeat(MAX_CELL_CHARS + 3);
        let v = cap_str_borrowed(&big, &mut capped);
        assert!(capped && v.as_str().unwrap().ends_with("…[truncated 3 chars]"));
    }

    #[test]
    fn cap_cell_truncates_only_oversized_strings() {
        use serde_json::json;
        let small = cap_cell(json!("hello"));
        assert_eq!(small, json!("hello"));
        let big: String = "x".repeat(MAX_CELL_CHARS + 10);
        let capped = cap_cell(serde_json::Value::String(big));
        let s = capped.as_str().unwrap();
        assert!(s.ends_with("…[truncated 10 chars]"));
        // Recurses into arrays/objects; non-strings pass through.
        let nested = cap_cell(json!({ "a": [1, "y"], "n": 5 }));
        assert_eq!(nested, json!({ "a": [1, "y"], "n": 5 }));
    }

    #[test]
    fn tls_mode_canonical_spellings_parse() {
        for (s, want) in [
            ("disabled", TlsMode::Disabled),
            ("preferred", TlsMode::Preferred),
            ("required", TlsMode::Required),
        ] {
            let m: TlsMode = serde_json::from_value(serde_json::json!(s)).unwrap();
            assert_eq!(m, want, "{s}");
        }
    }

    #[test]
    fn tls_mode_accepts_legacy_aliases() {
        // The importer used to emit "require" (and Postgres/JDBC uses these short
        // spellings); a connection stored that way must still load, not fail with
        // "unknown variant". This is what heals already-imported broken configs.
        for (s, want) in [
            ("require", TlsMode::Required),
            ("prefer", TlsMode::Preferred),
            ("disable", TlsMode::Disabled),
        ] {
            let m: TlsMode = serde_json::from_value(serde_json::json!(s)).unwrap();
            assert_eq!(m, want, "{s}");
        }
        // A full TlsConfig with the legacy mode round-trips.
        let cfg: TlsConfig =
            serde_json::from_value(serde_json::json!({"mode":"require","verify":false})).unwrap();
        assert_eq!(cfg.mode, TlsMode::Required);
        assert!(!cfg.verify);
    }

    #[test]
    fn tls_verify_defaults_true_only_when_absent() {
        // Absent → defaults true (a hand-written secure config); explicit false is
        // honoured (what the importer now writes so it doesn't force verification).
        let absent: TlsConfig =
            serde_json::from_value(serde_json::json!({"mode":"required"})).unwrap();
        assert!(absent.verify);
        let explicit: TlsConfig =
            serde_json::from_value(serde_json::json!({"mode":"required","verify":false})).unwrap();
        assert!(!explicit.verify);
    }

    #[test]
    fn cancel_token_round_trips_a_handle() {
        let token = CancelToken::new();
        // Empty before a driver captures anything.
        assert!(token.handle().is_none());

        token.set(QueryHandle::MysqlConnId(4242));
        match token.handle() {
            Some(QueryHandle::MysqlConnId(id)) => assert_eq!(id, 4242),
            other => panic!("expected MysqlConnId, got {other:?}"),
        }
    }

    #[test]
    fn cancel_token_is_shared_across_clones() {
        // The driver gets one clone, the registry keeps the other — a set on the
        // driver clone must be visible through the registry clone.
        let driver_side = CancelToken::new();
        let registry_side = driver_side.clone();
        assert!(registry_side.handle().is_none());

        driver_side.set(QueryHandle::ClickhouseQueryId("otto-XYZ".into()));
        match registry_side.handle() {
            Some(QueryHandle::ClickhouseQueryId(id)) => assert_eq!(id, "otto-XYZ"),
            other => panic!("expected ClickhouseQueryId, got {other:?}"),
        }
    }

    #[test]
    fn cancel_token_last_set_wins() {
        let token = CancelToken::new();
        token.set(QueryHandle::MysqlConnId(1));
        token.set(QueryHandle::MysqlConnId(2));
        assert!(matches!(token.handle(), Some(QueryHandle::MysqlConnId(2))));
    }

    #[test]
    fn query_id_deserializes_default_none() {
        // An old client that omits query_id still deserializes (no cancel
        // tracking for that run).
        let req: QueryRequest = serde_json::from_str(r#"{"statement":"SELECT 1"}"#).unwrap();
        assert!(req.query_id.is_none());

        let req: QueryRequest =
            serde_json::from_str(r#"{"statement":"SELECT 1","query_id":"abc"}"#).unwrap();
        assert_eq!(req.query_id.as_deref(), Some("abc"));
    }

    #[test]
    fn cursor_deserializes_default_none() {
        // Offset-only clients (and every non-Mongo caller) omit `cursor`.
        let req: QueryRequest = serde_json::from_str(r#"{"statement":"db.c.find({})"}"#).unwrap();
        assert!(req.cursor.is_none());

        // An echoed-back `next_cursor` arrives as an arbitrary EJSON value.
        let req: QueryRequest = serde_json::from_str(
            r#"{"statement":"db.c.find({})","offset":1000,"cursor":{"$oid":"5f1d7f3e2c4b1a0001234567"}}"#,
        )
        .unwrap();
        assert_eq!(req.offset, Some(1000));
        assert_eq!(
            req.cursor,
            Some(serde_json::json!({ "$oid": "5f1d7f3e2c4b1a0001234567" }))
        );
    }

    #[test]
    fn next_cursor_is_omitted_from_json_when_none() {
        // Back-compat: a non-keyset result serializes exactly as before.
        let wire = serde_json::to_value(QueryResult::empty()).unwrap();
        assert!(wire.get("next_cursor").is_none(), "wire: {wire}");

        let paged = QueryResult {
            next_cursor: Some(serde_json::json!({ "$oid": "5f1d7f3e2c4b1a0001234567" })),
            ..QueryResult::empty()
        };
        let wire = serde_json::to_value(&paged).unwrap();
        assert_eq!(wire["next_cursor"]["$oid"], "5f1d7f3e2c4b1a0001234567");
        // …and round-trips through deserialization (defaults to None when absent).
        let back: QueryResult = serde_json::from_value(wire).unwrap();
        assert_eq!(back.next_cursor, paged.next_cursor);
        let plain: QueryResult = serde_json::from_str(
            r#"{"columns":[],"rows":[],"stats":{"duration_ms":0,"row_count":0},"truncated":false}"#,
        )
        .unwrap();
        assert!(plain.next_cursor.is_none());
    }

    #[test]
    fn cancel_token_carries_a_mongo_comment_tag() {
        let token = CancelToken::new();
        token.set(QueryHandle::MongoComment("otto:q-1".into()));
        match token.handle() {
            Some(QueryHandle::MongoComment(tag)) => assert_eq!(tag, "otto:q-1"),
            other => panic!("expected MongoComment, got {other:?}"),
        }
    }

    #[test]
    fn injects_limit_on_plain_select() {
        let r = inject_row_limit("SELECT * FROM t", 1000, None);
        assert_eq!(r.sql, "SELECT * FROM t LIMIT 1000");
        assert!(r.limited, "a plain SELECT is auto-limited");
    }

    #[test]
    fn strips_trailing_semicolon_before_appending() {
        assert_eq!(
            inject_row_limit("SELECT * FROM t;", 1000, None).sql,
            "SELECT * FROM t LIMIT 1000"
        );
    }

    #[test]
    fn existing_limit_forms_and_fetch_locking_are_never_rewritten() {
        for sql in [
            "SELECT id FROM t LIMIT ALL",
            "SELECT id FROM t LIMIT (2)",
            "SELECT id FROM t LIMIT\n2",
            "SELECT id FROM t LIMIT /* rows */ 2",
            "SELECT id FROM t FETCH FIRST 2 ROWS ONLY",
            "SELECT id FROM t FOR NO KEY UPDATE",
            "SELECT id FROM t FOR KEY SHARE",
            "SELECT id FROM t FOR\nUPDATE",
        ] {
            let out = inject_row_limit(sql, 3, None);
            assert_eq!(out.sql, sql, "{sql}");
            assert!(!out.limited, "{sql}");
        }
    }

    #[test]
    fn injected_limit_is_not_swallowed_by_trailing_comment() {
        let out = inject_row_limit("SELECT id FROM t -- comment", 3, None);
        assert_eq!(out.sql, "SELECT id FROM t -- comment\nLIMIT 3");
        assert!(out.limited);
    }

    #[test]
    fn quoted_or_commented_limit_tokens_do_not_disable_plain_preview() {
        for sql in [
            "SELECT 'LIMIT ALL' AS note FROM t",
            "SELECT `limit` FROM t",
            "SELECT id /* LIMIT (2) */ FROM t",
        ] {
            let out = inject_row_limit(sql, 3, None);
            assert!(out.limited, "{sql}");
            assert_eq!(out.sql, format!("{sql} LIMIT 3"));
        }
    }

    #[test]
    fn leaves_existing_limit_untouched() {
        let r = inject_row_limit("SELECT * FROM t LIMIT 5", 1000, None);
        assert_eq!(r.sql, "SELECT * FROM t LIMIT 5");
        assert!(
            !r.limited,
            "an explicit user LIMIT bails ⇒ no auto_limit / pager"
        );
    }

    #[test]
    fn appends_after_order_by() {
        assert!(inject_row_limit("select a from t order by a", 50, None)
            .sql
            .ends_with(" LIMIT 50"));
    }

    #[test]
    fn rate_limit_identifier_is_not_a_limit_clause() {
        assert_eq!(
            inject_row_limit("SELECT rate_limit FROM t", 10, None).sql,
            "SELECT rate_limit FROM t LIMIT 10"
        );
    }

    #[test]
    fn union_is_left_untouched() {
        let r = inject_row_limit("SELECT * FROM a UNION SELECT * FROM b", 10, None);
        assert_eq!(r.sql, "SELECT * FROM a UNION SELECT * FROM b");
        assert!(!r.limited);
    }

    #[test]
    fn format_clause_is_left_untouched() {
        assert_eq!(
            inject_row_limit("SELECT * FROM t FORMAT JSON", 10, None).sql,
            "SELECT * FROM t FORMAT JSON"
        );
    }

    #[test]
    fn multi_statement_is_left_untouched() {
        let r = inject_row_limit("SELECT 1; SELECT 2", 10, None);
        assert_eq!(r.sql, "SELECT 1; SELECT 2");
        assert!(!r.limited);
    }

    #[test]
    fn non_select_row_returning_statements_are_left_untouched() {
        // These return rows but REJECT a trailing LIMIT — must never be rewritten.
        for sql in [
            "SHOW CREATE TABLE etl_aws.daily",
            "show tables",
            "DESCRIBE etl_aws.daily",
            "DESC t",
            "EXPLAIN SELECT * FROM t",
            "EXISTS TABLE t",
        ] {
            let r = inject_row_limit(sql, 1000, None);
            assert_eq!(r.sql, sql, "must not touch: {sql}");
            assert!(
                !r.limited,
                "non-paginatable read must not be flagged auto-limited: {sql}"
            );
        }
    }

    #[test]
    fn data_modifying_cte_is_never_auto_limited() {
        // Postgres keeps `WITH` on the read path (a data-modifying CTE can
        // RETURN rows), but UPDATE/DELETE/INSERT/MERGE reject a trailing LIMIT.
        for sql in [
            "WITH t AS (SELECT id FROM x WHERE a > 1) UPDATE y SET a = 1 FROM t WHERE y.id = t.id",
            "WITH t AS (SELECT id FROM x) DELETE FROM y USING t WHERE y.id = t.id",
            "WITH t AS (SELECT 1 AS id) INSERT INTO y SELECT id FROM t",
            "with t as (select 1 as id) merge into y using t on y.id = t.id when matched then delete",
        ] {
            let r = inject_row_limit(sql, 1001, None);
            assert!(!r.limited, "data-modifying CTE must not be limited: {sql}");
            assert_eq!(r.sql, sql);
        }
    }

    #[test]
    fn injects_after_leading_comment_and_for_cte_and_paren() {
        assert!(inject_row_limit("-- pick\nSELECT * FROM t", 10, None)
            .sql
            .ends_with(" LIMIT 10"));
        assert!(
            inject_row_limit("WITH c AS (SELECT 1) SELECT * FROM c", 10, None)
                .sql
                .ends_with(" LIMIT 10")
        );
        assert!(inject_row_limit("(SELECT * FROM t)", 10, None)
            .sql
            .ends_with(" LIMIT 10"));
    }

    #[test]
    fn offset_is_appended_after_the_injected_limit() {
        let r = inject_row_limit("SELECT * FROM t", 25, Some(50));
        assert_eq!(r.sql, "SELECT * FROM t LIMIT 25 OFFSET 50");
        assert!(r.limited);
    }

    #[test]
    fn offset_zero_is_elided() {
        // Page 0 must produce the same SQL as no offset — the first page isn't a
        // special OFFSET 0 form.
        let r = inject_row_limit("SELECT * FROM t", 25, Some(0));
        assert_eq!(r.sql, "SELECT * FROM t LIMIT 25");
        assert!(r.limited);
    }

    #[test]
    fn offset_never_lands_on_a_bailed_statement() {
        // Parity with the pager contract: OFFSET is honoured ONLY alongside an
        // injected LIMIT, so a user's explicit LIMIT (which bails) can never gain
        // a server OFFSET, and a non-paginatable read stays byte-identical.
        for sql in [
            "SELECT * FROM t LIMIT 5",
            "SHOW TABLES",
            "SELECT 1; SELECT 2",
        ] {
            let r = inject_row_limit(sql, 25, Some(100));
            assert_eq!(
                r.sql, sql,
                "bailed statement must be unchanged even with offset: {sql}"
            );
            assert!(!r.limited);
        }
    }

    // --- batch helpers ---------------------------------------------------------

    /// C-290: a result set of a batch carries its whole statement; a write's
    /// entry only the preview.
    #[test]
    fn batch_result_sets_carry_their_full_statement() {
        let long = format!("SELECT a\nFROM t WHERE x = '{}'", "y".repeat(100));
        let mut set = QueryResult {
            columns: vec![Column::new("a")],
            ..QueryResult::empty()
        };
        label_batch_entry(&mut set, &long);
        assert_eq!(set.full_statement.as_deref(), Some(long.as_str()));
        assert!(set.statement.unwrap().chars().count() <= 80);
        let mut write = QueryResult::empty();
        label_batch_entry(&mut write, "UPDATE t SET a = 1");
        assert!(write.full_statement.is_none());
    }

    #[test]
    fn statement_preview_collapses_and_clips() {
        assert_eq!(statement_preview("  SELECT\n  1  "), "SELECT 1");
        let long = "SELECT ".to_string() + &"a,".repeat(100);
        let p = statement_preview(&long);
        assert!(
            p.chars().count() <= 80,
            "preview must be ≤80 chars, got {}",
            p.chars().count()
        );
        assert!(p.ends_with('…'), "clipped preview ends with an ellipsis");
    }

    #[test]
    fn fold_batch_results_puts_first_on_top_rest_in_more_results() {
        let mk = |label: &str| {
            let mut r = QueryResult::empty();
            r.statement = Some(label.to_string());
            r
        };
        // Empty → empty.
        let empty = fold_batch_results(vec![]);
        assert!(empty.more_results.is_empty() && empty.statement.is_none());
        // Single → no more_results (single-statement shape preserved).
        let one = fold_batch_results(vec![mk("a")]);
        assert_eq!(one.statement.as_deref(), Some("a"));
        assert!(one.more_results.is_empty());
        // Three → first on top, order preserved in more_results.
        let three = fold_batch_results(vec![mk("a"), mk("b"), mk("c")]);
        assert_eq!(three.statement.as_deref(), Some("a"));
        let rest: Vec<_> = three
            .more_results
            .iter()
            .map(|r| r.statement.as_deref())
            .collect();
        assert_eq!(rest, vec![Some("b"), Some("c")]);
    }

    #[test]
    fn errored_batch_entry_flags_and_carries_the_message() {
        let e = errored_batch_entry("DROP TABLE t".into(), "boom");
        assert!(e.errored);
        assert_eq!(e.message.as_deref(), Some("boom"));
        assert_eq!(e.statement.as_deref(), Some("DROP TABLE t"));
        assert!(e.rows.is_empty() && e.columns.is_empty());
    }

    // --- Write-gate classification --------------------------------------------

    #[test]
    fn sql_reads_are_not_writes() {
        for sql in [
            "SELECT * FROM t",
            "  select 1",
            "WITH c AS (SELECT 1) SELECT * FROM c",
            "SHOW TABLES",
            "DESCRIBE t",
            "EXPLAIN SELECT 1",
            "-- comment\nSELECT 1",
            "SELECT 1; SELECT 2;",
        ] {
            assert!(
                !statement_is_write(Engine::Mysql, sql),
                "read misread as write: {sql}"
            );
            assert!(
                !statement_is_write(Engine::Clickhouse, sql),
                "read misread as write: {sql}"
            );
        }
    }

    #[test]
    fn sql_writes_and_ddl_are_writes() {
        for sql in [
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET a = 1",
            "DELETE FROM t",
            "DROP TABLE t",
            "TRUNCATE t",
            "CREATE TABLE t (id INT)",
            "ALTER TABLE t ADD COLUMN c INT",
            "GRANT ALL ON db.* TO u",
            "SELECT 1; DROP TABLE t",
            // `SET` mutates server/session state (SET GLOBAL / SET PASSWORD) —
            // it must NOT be a free read on a guarded connection.
            "SET GLOBAL max_connections = 1000",
            "SET PASSWORD FOR u = 'x'",
            "set autocommit = 0",
            "totally unknown statement",
        ] {
            assert!(
                statement_is_write(Engine::Mysql, sql),
                "write missed: {sql}"
            );
        }
    }

    /// Read-looking statements that write (or execute) are writes: the parser
    /// check sees what the first keyword cannot. Plain reads stay reads.
    #[test]
    fn read_looking_writes_are_writes_for_mysql_and_postgres() {
        for (engine, sql) in [
            (
                Engine::Postgres,
                "WITH gone AS (DELETE FROM t RETURNING *) SELECT * FROM gone",
            ),
            (Engine::Postgres, "SELECT 1 INTO new_table"),
            (Engine::Postgres, "EXPLAIN ANALYZE DELETE FROM t"),
            (Engine::Postgres, "EXPLAIN (ANALYZE) SELECT * FROM t"),
            (Engine::Mysql, "EXPLAIN ANALYZE DELETE FROM t"),
            (Engine::Mysql, "/*!50000 DROP TABLE t */"),
            (Engine::Mysql, "/*M!100100 DROP TABLE t */"),
            (Engine::Mysql, "SELECT 1 /*!50000 INTO OUTFILE '/tmp/x' */"),
        ] {
            assert!(statement_is_write(engine, sql), "{engine:?}: {sql}");
        }
        for (engine, sql) in [
            (Engine::Postgres, "SELECT * FROM t WHERE a = 1"),
            (Engine::Postgres, "WITH c AS (SELECT 1) SELECT * FROM c"),
            (Engine::Postgres, "EXPLAIN SELECT * FROM t"),
            (Engine::Mysql, "SELECT a, b FROM shop.orders WHERE id = 3"),
            (Engine::Mysql, "EXPLAIN SELECT 1"),
            (Engine::Mysql, "DESCRIBE t"),
            (Engine::Mysql, "SHOW TABLES"),
        ] {
            assert!(!statement_is_write(engine, sql), "{engine:?}: {sql}");
        }
    }

    #[test]
    fn write_classifier_uses_executor_quoting() {
        for (engine, sql) in [
            (Engine::Mysql, "SELECT `a;b` FROM t"),
            (Engine::Clickhouse, "SELECT `a;b` FROM t"),
            (Engine::Postgres, "SELECT $$a;b$$"),
        ] {
            assert!(!statement_is_write(engine, sql), "{engine:?}: {sql}");
            assert!(statement_is_write(engine, &format!("{sql}; DROP TABLE t")));
        }
    }

    #[test]
    fn session_state_detection_accepts_sql_whitespace_and_comments() {
        for sql in [
            "SELECT GET_LOCK ('lock', 0)",
            "SELECT GET_LOCK/* spacing */('lock', 0)",
            "SELECT set_config /* spacing */ ('search_path', 'private', false)",
            "CREATE\nTEMPORARY TABLE t (id int)",
            "CREATE/* spacing */TEMP TABLE t (id int)",
            "EXECUTE prepared_statement",
            "COMMIT AND CHAIN",
            "ROLLBACK AND CHAIN",
            "/*!50000 SET autocommit=0 */",
        ] {
            assert!(sql_leaves_session_state(sql), "{sql}");
        }
        assert!(!sql_leaves_session_state("SELECT id FROM ordinary_table"));
    }

    /// The guard never classifies fewer writes than the engine's own split —
    /// the statements the driver will actually execute.
    #[test]
    fn write_guard_covers_every_engine_split() {
        let corpus = [
            "SELECT 1; DELETE FROM t",
            "SELECT 1 # note\n; UPDATE t SET a = 1",
            "SELECT `a;b` FROM t; DROP TABLE t",
            "SELECT 1; SELECT 2",
            "SELECT 'x'",
        ];
        for (engine, dialect) in [
            (Engine::Mysql, SqlDialect::Mysql),
            (Engine::Postgres, SqlDialect::Postgres),
            (Engine::Clickhouse, SqlDialect::Clickhouse),
        ] {
            for sql in corpus {
                let executor_sees_write = split_statements(sql, dialect)
                    .iter()
                    .any(|s| !sql_first_keyword_is_read(&s.text));
                if executor_sees_write {
                    assert!(statement_is_write(engine, sql), "{engine:?}: {sql}");
                }
            }
        }
    }

    /// The pre-splitter guard: naive `text.split(';')`, kept verbatim here as the
    /// parity baseline the string-aware guard must never regress against.
    fn naive_sql_is_write(statement: &str) -> bool {
        for part in statement.split(';') {
            if part.trim().is_empty() {
                continue;
            }
            if !sql_first_keyword_is_read(part) {
                return true;
            }
        }
        false
    }

    /// Security-critical parity: the string-aware guard must classify **at least
    /// as many writes** as the naive `;`-split for every input, EXCEPT the one
    /// sanctioned relaxation class — a `;` that is provably inside a string
    /// literal or a comment (plus comment/blank-only input, which executes
    /// nothing). For each `relaxation` case the naive split over-counts a phantom
    /// write and the new guard correctly reads it; everywhere else the two agree.
    #[test]
    fn write_guard_parity_never_drops_a_write_outside_literals_and_comments() {
        // (sql, is_relaxation)
        let cases: &[(&str, bool)] = &[
            // --- genuine batched writes: MUST stay writes (no relaxation) ---
            ("SELECT 1; DROP TABLE t", false),
            ("INSERT INTO x VALUES (1); SELECT 1", false),
            ("SELECT 1; UPDATE t SET a = 1", false),
            ("DROP TABLE t", false),
            // pure reads: both agree it is not a write
            ("SELECT 1", false),
            ("SELECT 1; SELECT 2", false),
            ("   ", false),
            // a real DROP with comments *around* it — the comment must NOT hide it
            ("SELECT 1; /* note */ DROP TABLE t", false),
            ("SELECT 1;\n-- note\nDROP TABLE t", false),
            ("/* lead */ DROP TABLE t", false),
            // `;` *after* a block comment is still a real separator
            ("SELECT 1 /* c */; DROP TABLE t", false),
            // --- relaxations: `;` provably inside a string literal ---
            ("SELECT 'x; DROP TABLE t'", true),
            ("SELECT \"x; DROP TABLE t\"", true),
            ("SELECT 'a' , 'b; DROP TABLE t'", true),
            // --- relaxations: `;` provably inside a comment ---
            ("SELECT 1 -- x; DROP TABLE t", true),
            ("SELECT 1 /* ; DROP TABLE t */ FROM t", true),
            // --- relaxations: input executes nothing (comment/blank-only) ---
            ("-- just a comment", true),
            ("/* block only */", true),
        ];
        for (sql, is_relaxation) in cases {
            let naive = naive_sql_is_write(sql);
            let guarded = sql_is_write(sql);
            if *is_relaxation {
                assert!(
                    naive,
                    "corpus bug: relaxation case must be one the naive split over-counted: {sql:?}"
                );
                assert!(
                    !guarded,
                    "relaxation case must now classify as read (the `;` is inside a literal/comment, or nothing executes): {sql:?}"
                );
            } else {
                // Never fewer writes than naive, and reads stay reads.
                assert_eq!(guarded, naive, "guard diverged from naive for {sql:?}");
                assert!(
                    guarded || !naive,
                    "SECURITY REGRESSION: new guard dropped a write the naive split caught: {sql:?}"
                );
            }
        }
    }

    #[test]
    fn batch_write_gate_catches_a_write_anywhere_in_the_batch() {
        // The service runs `statement_is_write` on the WHOLE batch text before
        // dispatch (service::guard_write). Prove a write is caught wherever it
        // sits — first, middle, last — for both SQL engines, so true
        // multi-statement batches can never smuggle a write past a guarded conn.
        for sql in [
            "DELETE FROM t; SELECT 1",           // write first
            "SELECT 1; DELETE FROM t; SELECT 2", // write in the middle
            "SELECT 1; SELECT 2; DROP TABLE t",  // write last
        ] {
            assert!(
                statement_is_write(Engine::Mysql, sql),
                "mysql missed batch write: {sql}"
            );
            assert!(
                statement_is_write(Engine::Clickhouse, sql),
                "ch missed batch write: {sql}"
            );
        }
        // An all-read batch stays a read (passes the gate unconfirmed).
        assert!(!statement_is_write(
            Engine::Mysql,
            "SELECT 1; SHOW TABLES; SELECT 2"
        ));
    }

    #[test]
    fn redis_reads_vs_writes() {
        let is_write = |s: &str| statement_is_write(Engine::Redis, s);
        assert!(!is_write("GET k"));
        assert!(!is_write("HGETALL h\n# note\nLRANGE l 0 -1"));
        assert!(is_write("SET k v"));
        assert!(is_write("GET k\nDEL k"));
        assert!(is_write("FLUSHALL"));
        // EVAL can write — must be conservatively a write.
        assert!(is_write("EVAL \"return 1\" 0"));
        // Read/write policy follows the subcommand; native ACLs still apply.
        assert!(is_write("CONFIG SET maxmemory 100mb"));
        assert!(!is_write("CONFIG GET maxmemory"));
        assert!(is_write("CLIENT KILL ID 5"));
        assert!(!is_write("CLIENT LIST"));
    }

    #[test]
    fn mongo_reads_vs_writes() {
        let is_write = |s: &str| statement_is_write(Engine::Mongodb, s);
        assert!(!is_write("db.users.find({})"));
        assert!(!is_write("db.users.aggregate([{$match:{a:1}}])"));
        // The explorer's JSON command form ({collection, op, …}) classifies by
        // its parsed op; a raw server command doc without "collection" is NOT
        // executable by the runner (parse error) and so fails closed as a write
        // — the parse-anchored classifier judges exactly what would run.
        assert!(!is_write("{ \"collection\": \"users\", \"op\": \"find\" }"));
        assert!(is_write("{ \"find\": \"users\" }"));
        assert!(is_write("db.users.insertOne({a:1})"));
        assert!(is_write("db.users.deleteMany({})"));
        assert!(is_write("db.users.drop()"));
        // Aggregation that writes via $out / $merge is a write.
        assert!(is_write("db.users.aggregate([{$out:\"copy\"}])"));
        assert!(is_write("anything unrecognised"));
        // Index INTROSPECTION is a read — it used to fall through to
        // "unrecognised ⇒ write" and get refused on a read-only/MCP connection,
        // leaving the structure tab as the only way to see a collection's indexes.
        assert!(!is_write("db.users.getIndexes()"));
        assert!(!is_write("db.users.getIndices()"));
        // Same collection-less raw command doc rule as above: not executable ⇒
        // fails closed. The runnable JSON spelling stays a read.
        assert!(!is_write(
            "{ \"collection\": \"users\", \"op\": \"listIndexes\" }"
        ));
        assert!(is_write("{ \"listIndexes\": \"users\" }"));
        // Mutating the indexes is still a write.
        assert!(is_write("db.users.createIndex({a:1})"));
        assert!(is_write("db.users.dropIndex(\"a_1\")"));
    }

    #[test]
    fn mongo_sql_selects_are_reads_not_writes() {
        // A Mongo connection accepts SQL — `run` translates a SELECT into a
        // find/aggregate. The classifier must recognise that spelling, or the
        // production / read-only guard refuses the very queries the SQL→Mongo
        // translation exists to serve (it did: every SELECT came back
        // `write_blocked` on a guarded connection).
        let is_write = |s: &str| statement_is_write(Engine::Mongodb, s);
        assert!(!is_write("SELECT * FROM users"));
        assert!(!is_write(
            "select name, age from users where age > 21 limit 10"
        ));
        assert!(!is_write("  SELECT count(*) FROM orders  "));
        // Mutating SQL never matches `looks_like_sql` (it only accepts a leading
        // SELECT), so it still falls through to "unrecognised ⇒ write".
        assert!(is_write("DELETE FROM users"));
        assert!(is_write("UPDATE users SET a = 1"));
        assert!(is_write("DROP TABLE users"));
        assert!(is_write("INSERT INTO users VALUES (1)"));
    }

    /// The per-column collation (S16-302) is on the wire only when the engine
    /// reported one — the Table Designer re-states it on MySQL CHANGE COLUMN.
    #[test]
    fn column_def_collation_serializes_only_when_known() {
        let mut c = ColumnDef {
            name: "code".into(),
            data_type: "varchar(10)".into(),
            nullable: true,
            default: None,
            key: None,
            extra: None,
            comment: None,
            collation: None,
        };
        let v = serde_json::to_value(&c).unwrap();
        assert!(v.get("collation").is_none());
        c.collation = Some("utf8mb4_bin".into());
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["collation"], "utf8mb4_bin");
        // Older payloads without the field still deserialize.
        let back: ColumnDef =
            serde_json::from_str(r#"{"name":"a","data_type":"int","nullable":false}"#).unwrap();
        assert_eq!(back.collation, None);
    }

    #[test]
    fn cache_key_reuses_pool_across_access_scope_operations_and_isolates_owner() {
        let base = |access_scope: Option<&str>, pool_owner: Option<&str>| {
            let mut params = serde_json::json!({ "host": "127.0.0.1", "port": 3306 });
            let map = params.as_object_mut().unwrap();
            if let Some(scope) = access_scope {
                map.insert("__access_scope".into(), Value::String(scope.into()));
            }
            if let Some(owner) = pool_owner {
                map.insert("__pool_owner".into(), Value::String(owner.into()));
            }
            ResolvedConfig {
                lifecycle: None,
                engine: Engine::Mysql,
                host: "127.0.0.1".into(),
                port: 3306,
                user: Some("app".into()),
                password: Some("secret".into()),
                database: Some("shopdb".into()),
                tls: TlsConfig::default(),
                params,
            }
        };

        let owner = "conn1\0user1\0prof1\x001";
        let discover = base(Some("user1:1:discover::r1:k:dev:false"), Some(owner)).cache_key();
        let configure = base(Some("user1:1:configure::r1:k:dev:false"), Some(owner)).cache_key();
        let browse = base(Some("user1:1:db_browse:shopdb:r2:k:dev:false"), Some(owner)).cache_key();
        let query = base(Some("user1:1:db_query:shopdb:r3:k:dev:false"), Some(owner)).cache_key();
        assert_eq!(discover, configure);
        assert_eq!(discover, browse);
        assert_eq!(discover, query);

        // Isolation: different user_id, profile_id, policy.revision, or legacy mode.
        let other_user = base(
            Some("user2:1:db_query:shopdb:r3:k:dev:false"),
            Some("conn1\0user2\0prof1\x001"),
        )
        .cache_key();
        let other_profile = base(
            Some("user1:1:db_query:shopdb:r3:k:dev:false"),
            Some("conn1\0user1\0prof2\x001"),
        )
        .cache_key();
        let other_revision = base(
            Some("user1:2:db_query:shopdb:r3:k:dev:false"),
            Some("conn1\0user1\0prof1\x002"),
        )
        .cache_key();
        let legacy = base(None, None).cache_key();

        assert_ne!(discover, other_user, "different user must isolate pool");
        assert_ne!(
            discover, other_profile,
            "different profile must isolate pool"
        );
        assert_ne!(
            discover, other_revision,
            "different policy revision must isolate pool"
        );
        assert_ne!(discover, legacy, "enforced vs legacy must isolate pool");
    }

    #[test]
    fn cache_key_strips_transient_clickhouse_session_params() {
        let mut base = ResolvedConfig {
            lifecycle: None,
            engine: Engine::Clickhouse,
            host: "127.0.0.1".into(),
            port: 8443,
            user: Some("default".into()),
            password: Some("secret".into()),
            database: Some("analytics".into()),
            tls: TlsConfig::default(),
            params: serde_json::json!({ "transport": "http", "timezone": "UTC" }),
        };
        let warm_key = base.cache_key();

        base.params["__ch_session"] = Value::String("batch-session-1".into());
        base.params["__ch_session_continued"] = Value::Bool(false);
        assert_eq!(
            base.cache_key(),
            warm_key,
            "statement 0 of ClickHouse batch must reuse warm cache_key"
        );

        base.params["__ch_session_continued"] = Value::Bool(true);
        assert_eq!(
            base.cache_key(),
            warm_key,
            "continued statements of ClickHouse batch must reuse warm cache_key"
        );

        base.params["__ch_session_id"] = Value::String("batch-session-2".into());
        assert_eq!(
            base.cache_key(),
            warm_key,
            "__ch_session_id must not fragment ClickHouse cache_key"
        );
    }

    #[test]
    fn perf_guard_clickhouse_cache_key_invariant_across_session_params() {
        let mut cfg = ResolvedConfig {
            lifecycle: None,
            engine: Engine::Clickhouse,
            host: "127.0.0.1".into(),
            port: 8123,
            user: Some("default".into()),
            password: None,
            database: Some("analytics".into()),
            tls: Default::default(),
            params: serde_json::json!({}),
        };
        let baseline = cfg.cache_key();
        cfg.params = serde_json::json!({
            "__ch_session": "s-1",
            "__ch_session_continued": true,
            "__ch_session_id": "id-1",
        });
        assert_eq!(
            cfg.cache_key(),
            baseline,
            "transient ClickHouse session params must not invalidate cache_key"
        );
    }

    #[test]
    fn perf_guard_statement_preview_bounded_streaming_parity() {
        assert_eq!(
            statement_preview("  SELECT\n\t1  FROM   t  "),
            "SELECT 1 FROM t"
        );
        // Exact 80-char boundary (no ellipsis)
        let exact_80 = format!("{} a", "x".repeat(78));
        assert_eq!(statement_preview(&exact_80), exact_80);
        // 81 chars across space boundary -> 79 chars + ellipsis
        let over_80_space = format!("{} a", "x".repeat(79));
        assert_eq!(
            statement_preview(&over_80_space),
            format!("{}…", "x".repeat(79))
        );
        // 82 chars where first word is 80 chars -> 79 chars + ellipsis
        let over_80_word = format!("{} a", "x".repeat(80));
        assert_eq!(
            statement_preview(&over_80_word),
            format!("{}…", "x".repeat(79))
        );
        // 1 MiB bulk statement stops in O(80)
        let huge = format!("INSERT INTO t VALUES {}", "(1,2,3),".repeat(130_000));
        let preview = statement_preview(&huge);
        assert_eq!(preview.chars().count(), 80);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn perf_guard_cap_cell_tracked_parity() {
        let mut trunc = false;
        let short = cap_cell_tracked(serde_json::Value::String("café".into()), &mut trunc);
        assert!(!trunc);
        assert_eq!(short, serde_json::Value::String("café".into()));

        // Multi-byte UTF-8 string whose byte length exceeds MAX_CELL_CHARS but char count does not.
        let exact_chars = "é".repeat(MAX_CELL_CHARS);
        assert!(exact_chars.len() > MAX_CELL_CHARS);
        let kept = cap_cell_tracked(serde_json::Value::String(exact_chars.clone()), &mut trunc);
        assert!(!trunc);
        assert_eq!(kept, serde_json::Value::String(exact_chars));

        // 3 chars over the cap must truncate with exact remaining char count.
        let over = format!("{}xyz", "é".repeat(MAX_CELL_CHARS));
        let capped = cap_cell_tracked(serde_json::Value::String(over), &mut trunc);
        assert!(trunc);
        assert!(capped.as_str().unwrap().ends_with("…[truncated 3 chars]"));
    }
}
