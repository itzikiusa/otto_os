//! otto-dbviewer — native data-access layer for the DB Explorer.
//!
//! A TablePlus/Navicat-class viewer for MySQL, Redis, MongoDB and ClickHouse
//! built on top of the existing `otto-connections` profiles. This crate owns:
//!
//! - [`types`] — the engine-agnostic contract (config, schema tree, results,
//!   autocomplete, capabilities).
//! - [`driver::Driver`] — the per-engine trait, implemented in [`drivers`].
//! - [`service::DbViewerService`] — resolves a profile + secret, opens any SSH
//!   tunnel, dispatches to the driver, records history.
//! - [`http`] — the REST router (`api_router`) + [`http::DbViewerCtx`].

mod access;
pub mod bounded;
pub mod complete;
pub mod config;
pub mod driver;
pub mod drivers;
pub mod errors;
pub mod export;
pub mod http;
pub mod import;
pub mod multirun;
pub mod native_access;
pub mod nl;
pub mod plan;
pub mod registry;
mod resource_cache;
pub mod service;
pub mod split;
mod sql_class;
pub mod tls;
pub mod types;

pub use driver::Driver;
pub use export::{ExportCounts, ExportFormat};
pub use http::{api_router, DbViewerCtx, McpDbEvent};
pub use import::{
    build_insert_statements, coerce_scalar, parse_rows, sql_string_literal, ImportFormat,
    ParsedTable, SqlFlavor,
};
pub use nl::{
    drive_nl_to_sql, extract_sql, DraftContext, FailedAttempt, NlToSqlOutcome, SqlDrafter,
    SqlValidator,
};
pub use registry::Registry;
#[doc(hidden)]
pub use resource_cache::Lifecycle;
pub use service::ide_watch::{
    SavedWatchTarget, WatchEndpoint, WatchExecOutcome, WatchExecReq, WatchOp,
};
pub use service::{DbChange, DbViewerService};
pub use split::{split_statements, SqlDialect, StatementSpan};
pub use types::{
    Capabilities, Column, ColumnDef, CompletionContext, CompletionItem, CompletionKind,
    CompletionResponse, DbQueryPlan, Engine, ForeignKey, GraphColumn, GraphEdge, GraphTable,
    IndexDef, NodeKind, NodePath, ObjectDetail, PlanNode, QueryRequest, QueryResult, QueryStats,
    ResolvedConfig, SchemaGraph, SchemaNode, Scope, SshTunnelConfig, TestResult, TlsConfig,
    TlsMode,
};
