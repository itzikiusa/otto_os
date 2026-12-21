//! Axum REST & SSE routers for `otto-ide` (`/ide/*` and `/ide/collab/guest/*`).
//!
//! - [`api_router`]: protected `/ide/*` routes nested under `/api/v1` (enforced by
//!   `auth_middleware` + `otto-server/src/policy.rs`).
//! - [`public_router`]: capability-token `/ide/collab/guest/*` routes nested under
//!   `/api/v1` for "Share with Friends" live collaborative editing and co-debugging.

#[path = "http/collab_sse.rs"]
mod collab_sse;
#[path = "http/db_watch.rs"]
mod db_watch;
#[path = "http/go_opt.rs"]
mod go_opt;
#[path = "http/intelligence.rs"]
mod intelligence;
#[path = "http/notebooks.rs"]
mod notebooks;
#[path = "http/projects_deps.rs"]
mod projects_deps;
#[path = "http/review_policy.rs"]
mod review_policy;
#[path = "http/review_tasks.rs"]
pub mod review_tasks;
#[path = "http/runtime_debug.rs"]
mod runtime_debug;
#[path = "http/security.rs"]
pub mod security;
#[path = "http/security_active.rs"]
mod security_active;
#[path = "http/security_dast.rs"]
mod security_dast;
#[path = "http/security_edge.rs"]
mod security_edge;
#[path = "http/security_targets.rs"]
pub mod security_targets;
#[path = "http/spring_boot.rs"]
mod spring_boot;
#[path = "http/sse_framing.rs"]
pub(crate) mod sse_framing;
#[path = "http/test_runs.rs"]
mod test_runs;
#[path = "http/toolchains_env.rs"]
mod toolchains_env;
#[path = "http/tree_watch.rs"]
mod tree_watch;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use otto_core::api::Problem;
use otto_core::auth::AuthUser;
use otto_core::{Error, Result};

use self::collab_sse::{
    close_collab_room, collab_guest_cursor, collab_guest_debug_action, collab_guest_edit,
    collab_guest_events, collab_guest_join, collab_guest_state, create_collab_room, install_plugin,
    list_collab_rooms, list_plugins, set_collab_role, toggle_plugin, uninstall_plugin,
};
use self::db_watch::{
    db_watch_delete, db_watch_detect, db_watch_list, db_watch_objects, db_watch_read,
    db_watch_snapshot_now, db_watch_start, db_watch_update,
};
use self::intelligence::{
    fs_complete, history_entry, history_list, history_recover_folder, history_restore,
    history_snapshot, lsp_check_root, lsp_code_actions, lsp_definition, lsp_diagnostics,
    lsp_format, lsp_format_config, lsp_hover, lsp_implementation, lsp_references, lsp_rename,
    lsp_status, lsp_symbols,
};
use self::notebooks::{
    notebook_active_kernels, notebook_execute, notebook_input, notebook_interrupt,
    notebook_kernels, notebook_restart, notebook_shutdown, notebook_stream, notebook_variables,
    notebook_verify_reproducibility,
};
use self::projects_deps::{
    add_project_folders_bulk, build_tools_model, delete_project, deps_action, deps_inspect,
    list_projects, module_languages, scan_repos, upsert_project,
};
use self::runtime_debug::{
    create_python_venv, debug_ack_source_binding, debug_command, debug_disassemble, debug_evaluate,
    debug_port, debug_processes, debug_read_memory, debug_set_variable, debug_source_binding,
    debug_source_revision, debug_variables, delete_run_config, get_debug_session, get_run,
    list_debug_sessions, list_run_configs, list_runs, plan_ci_repro, save_ci_repro,
    set_debug_breakpoints, start_debug_session, start_run, stop_run, stream_debug_events,
    stream_run_events, stream_runs, unity_instances, upsert_run_config,
};
use self::spring_boot::{spring_actuator, spring_devtools_restart};
use self::test_runs::{get_run_coverage, get_run_history, get_run_history_detail};
use self::toolchains_env::{
    add_project_folder, delete_local_sdk, get_environments, get_shell_env, get_toolchain_job,
    install_toolchain, list_toolchains, put_environments, register_local_sdk, reload_shell_env,
    remove_project_folder, test_network_bridge, toolchain_python_venv,
};
use crate::types::{
    IdeFileQuery, IdeFileReadResp, IdeFileWriteReq, IdeFileWriteResp, IdeFsEntryKind,
    IdeFsMutateReq, IdeFsMutateResp, IdeFsTreeQuery, IdeFsTreeResp, IdeGitBaseQuery,
    IdeGitBaseResp, IdeGutterReq, IdeGutterResp, IdeReplaceReq, IdeReplaceResp, IdeSearchReq,
    IdeSearchResp,
};
use crate::IdeCtx;

/// Body cap for the routes that carry a whole editor buffer as JSON: the
/// 4 MiB file the editor opens writable or the 8 MiB a shared collab buffer
/// may reach, plus JSON-escaping headroom. Every other route keeps axum's
/// 2 MB default.
pub const IDE_BUFFER_BODY_LIMIT: usize = 16 * 1024 * 1024;

fn buffer_body() -> DefaultBodyLimit {
    DefaultBodyLimit::max(IDE_BUFFER_BODY_LIMIT)
}

pub(super) fn require_root_user(user: &otto_core::domain::User) -> Result<()> {
    if otto_core::auth::root_authority(user) {
        Ok(())
    } else {
        Err(otto_core::auth::root_refusal())
    }
}

/// Problem-details error wrapper mapping [`otto_core::Error`] to HTTP status codes.
pub(crate) struct ApiErr(pub Error);

impl From<Error> for ApiErr {
    fn from(err: Error) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::NotFound(_) => StatusCode::NOT_FOUND,
            Error::Unauthorized => StatusCode::UNAUTHORIZED,
            Error::Forbidden(_) => StatusCode::FORBIDDEN,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Error::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Error::Upstream(_) => StatusCode::BAD_GATEWAY,
            Error::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!("ide internal error: {}", self.0);
        }
        let problem = Problem {
            code: self.0.code().to_string(),
            message: self.0.public_message(),
        };
        (status, Json(problem)).into_response()
    }
}

pub(crate) type ApiResult<T> = std::result::Result<T, ApiErr>;

/// Protected `/ide/*` REST & SSE routes (nested under `/api/v1`).
pub fn api_router(ctx: Arc<dyn IdeCtx>) -> Router {
    // A + A2 carry whole editor buffers (`content` on save, replace, gutter,
    // format, diagnostics, hover, definition, completion, code actions,
    // history snapshot): one bounded limit for the group.
    let buffer_routes = Router::new()
        // A. Target Filesystem, Search, Gutter, Completion & Extended LSP
        .route("/ide/fs/tree", get(fs_tree))
        .route("/ide/fs/file", get(fs_read_file).put(fs_write_file))
        .route("/ide/fs/file-range", get(fs_read_file_range))
        .route("/ide/fs/git-base", get(fs_git_base))
        .route("/ide/fs/mutate", post(fs_mutate))
        .route("/ide/fs/watch", post(tree_watch::fs_watch))
        .route("/ide/fs/complete", post(fs_complete))
        .route("/ide/search", post(search_workspace))
        .route("/ide/replace", post(replace_workspace))
        .route("/ide/gutter", post(detect_gutter))
        .route("/ide/lsp/status", get(lsp_status))
        .route("/ide/lsp/check-root", post(lsp_check_root))
        .route("/ide/lsp/format-config", post(lsp_format_config))
        .route("/ide/lsp/symbols", post(lsp_symbols))
        .route("/ide/lsp/definition", post(lsp_definition))
        .route("/ide/lsp/implementation", post(lsp_implementation))
        .route("/ide/lsp/references", post(lsp_references))
        .route("/ide/lsp/rename", post(lsp_rename))
        .route("/ide/lsp/format", post(lsp_format))
        .route("/ide/lsp/code-actions", post(lsp_code_actions))
        .route("/ide/lsp/diagnostics", post(lsp_diagnostics))
        .route("/ide/lsp/hover", post(lsp_hover))
        // A2. Backend Local History & Deleted-File Recovery
        .route("/ide/history/list", get(history_list))
        .route("/ide/history/entry", get(history_entry))
        .route("/ide/history/restore", post(history_restore))
        .route("/ide/history/recover-folder", post(history_recover_folder))
        .route("/ide/history/snapshot", post(history_snapshot))
        .route(
            "/ide/notebooks/verify-reproducibility",
            post(notebook_verify_reproducibility),
        )
        .layer(buffer_body());
    buffer_routes
        .merge(crate::scratches::mockups::routes())
        .merge(
            Router::new()
                // B. OS/Arch Toolchains, Detected SDKs, Custom Local SDKs & SDK Downloader
                .route("/ide/toolchains", get(list_toolchains))
                .route("/ide/toolchains/install", post(install_toolchain))
                .route(
                    "/ide/toolchains/local",
                    post(register_local_sdk).delete(delete_local_sdk),
                )
                .route("/ide/toolchains/jobs/{job_id}", get(get_toolchain_job))
                .route("/ide/toolchains/python-venv", post(toolchain_python_venv))
                // C. Shell Env, Named Projects, Dependencies, Build Tools & Run Configs
                .route("/ide/shell-env", get(get_shell_env))
                .route("/ide/shell-env/reload", post(reload_shell_env))
                .route("/ide/projects", get(list_projects).post(upsert_project))
                .route("/ide/projects/{id}", delete(delete_project))
                .route(
                    "/ide/projects/{id}/security",
                    get(security::project).put(security::configure),
                )
                .route(
                    "/ide/projects/{id}/security/review-policy",
                    get(review_policy::get).post(review_policy::change),
                )
                .route("/ide/projects/{id}/security/scans", post(security::start))
                .route(
                    "/ide/projects/{id}/security/scans/{scan_id}",
                    get(security::detail).delete(security::cancel),
                )
                .route(
                    "/ide/projects/{id}/security/scans/{scan_id}/review-task",
                    get(review_tasks::read).put(review_tasks::update),
                )
                .route(
                    "/ide/security/review-tasks/{task_id}",
                    get(review_tasks::target),
                )
                .route(
                    "/ide/projects/{id}/security/scans/{scan_id}/review-history",
                    get(security::review_history),
                )
                .route(
                    "/ide/projects/{id}/security/scans/{scan_id}/review-status",
                    get(security::review_status),
                )
                .route(
                    "/ide/projects/{id}/security/manage",
                    post(security::manage).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
                )
                .route(
                    "/ide/projects/{id}/security/scans/{scan_id}/sarif",
                    get(security::export),
                )
                .route(
                    "/ide/projects/{id}/security/scans/{scan_id}/report",
                    get(security::report),
                )
                .route(
                    "/ide/projects/{id}/security/routes",
                    get(security::discover_routes),
                )
                .route(
                    "/ide/projects/{id}/security/dast",
                    get(security_dast::config)
                        .put(security_dast::confirm)
                        .delete(security_dast::revoke),
                )
                .route(
                    "/ide/projects/{id}/security/dast/run",
                    post(security_dast::start),
                )
                .route(
                    "/ide/projects/{id}/security/dast/schedule",
                    put(security_active::allow).delete(security_active::revoke),
                )
                // Security Review targets and accounts (person-only writes).
                .route(
                    "/workspaces/{wid}/security-targets",
                    get(security_targets::list).post(security_targets::create),
                )
                .route(
                    "/security-targets/{id}",
                    put(security_targets::update).delete(security_targets::remove),
                )
                .route(
                    "/security-targets/{id}/resolve",
                    post(security_targets::resolve),
                )
                .route(
                    "/security-targets/{id}/confirm",
                    post(security_targets::confirm),
                )
                .route(
                    "/security-targets/{id}/profiles",
                    post(security_targets::create_profile),
                )
                .route(
                    "/security-profiles/{id}",
                    put(security_targets::update_profile).delete(security_targets::delete_profile),
                )
                .route(
                    "/security-profiles/{id}/test",
                    post(security_targets::test_profile),
                )
                .route("/ide/projects/{id}/security/edge", get(security_edge::list))
                .route(
                    "/ide/projects/{id}/security/edge/{provider}",
                    put(security_edge::upsert).delete(security_edge::remove),
                )
                .route(
                    "/ide/projects/{id}/security/edge/{provider}/audit",
                    post(security_edge::audit),
                )
                .route("/ide/projects/scan-repos", post(scan_repos))
                .route("/ide/projects/modules/languages", post(module_languages))
                .route(
                    "/ide/projects/folders",
                    post(add_project_folder).delete(remove_project_folder),
                )
                .route("/ide/projects/folders/bulk", post(add_project_folders_bulk))
                .route("/ide/deps/inspect", post(deps_inspect))
                .route("/ide/deps/action", post(deps_action))
                // Go Optimization: escape analysis, struct layout, pprof profiles
                .route("/ide/go-opt/escape", post(go_opt::go_escape))
                .route("/ide/go-opt/structs", post(go_opt::go_structs))
                .route("/ide/go-opt/cancel", post(go_opt::go_cancel))
                .route("/ide/go-opt/profiles", post(go_opt::go_profiles_list))
                .route(
                    "/ide/go-opt/profiles/capture",
                    post(go_opt::go_profile_capture),
                )
                .route("/ide/go-opt/profiles/view", post(go_opt::go_profile_view))
                .route(
                    "/ide/go-opt/profiles/delete",
                    post(go_opt::go_profile_delete),
                )
                .route("/ide/build-tools/model", post(build_tools_model))
                .route("/ide/spring/actuator", post(spring_actuator))
                .route(
                    "/ide/spring/devtools-restart",
                    post(spring_devtools_restart),
                )
                .route(
                    "/ide/environments",
                    get(get_environments).put(put_environments),
                )
                .route("/ide/environments/python-venv", post(create_python_venv))
                .route("/ide/environments/bridge-test", post(test_network_bridge))
                .route("/ide/environments/ci-repro/plan", post(plan_ci_repro))
                .route("/ide/environments/ci-repro/save", post(save_ci_repro))
                .route(
                    "/ide/run-configs",
                    get(list_run_configs).post(upsert_run_config),
                )
                .route("/ide/run-configs/{id}", delete(delete_run_config))
                .route("/ide/runs", post(start_run).get(list_runs))
                .route("/ide/runs/events", get(stream_runs))
                .route("/ide/runs/{run_id}", get(get_run))
                .route("/ide/runs/{run_id}/events", get(stream_run_events))
                .route("/ide/runs/{run_id}/stop", post(stop_run))
                .route("/ide/runs/{run_id}/coverage", get(get_run_coverage))
                .route("/ide/runs/{run_id}/history", get(get_run_history))
                .route(
                    "/ide/runs/{run_id}/history/{session_id}",
                    get(get_run_history_detail),
                )
                // C2. Jupyter / Python Notebooks
                .route("/ide/notebooks/kernels", post(notebook_kernels))
                .route("/ide/notebooks/execute", post(notebook_execute))
                .route("/ide/notebooks/interrupt", post(notebook_interrupt))
                .route("/ide/notebooks/restart", post(notebook_restart))
                .route("/ide/notebooks/variables", post(notebook_variables))
                .route("/ide/notebooks/shutdown", post(notebook_shutdown))
                .route("/ide/notebooks/input", post(notebook_input))
                .route("/ide/notebooks/stream", get(notebook_stream))
                .route(
                    "/ide/notebooks/active-kernels",
                    post(notebook_active_kernels),
                )
                // D. Full DAP Debugger Engine
                .route(
                    "/ide/debug/sessions",
                    get(list_debug_sessions).post(start_debug_session),
                )
                .route("/ide/debug/sessions/{id}", get(get_debug_session))
                .route("/ide/debug/sessions/{id}/events", get(stream_debug_events))
                .route(
                    "/ide/debug/sessions/{id}/breakpoints",
                    put(set_debug_breakpoints),
                )
                .route("/ide/debug/sessions/{id}/command", post(debug_command))
                .route("/ide/debug/sessions/{id}/variables", post(debug_variables))
                .route("/ide/debug/sessions/{id}/evaluate", post(debug_evaluate))
                .route(
                    "/ide/debug/sessions/{id}/set-variable",
                    post(debug_set_variable),
                )
                .route("/ide/debug/sessions/{id}/port", get(debug_port))
                .route("/ide/debug/sessions/{id}/memory", post(debug_read_memory))
                .route(
                    "/ide/debug/sessions/{id}/disassemble",
                    post(debug_disassemble),
                )
                .route(
                    "/ide/debug/sessions/{id}/source-binding",
                    get(debug_source_binding),
                )
                .route(
                    "/ide/debug/sessions/{id}/source-binding/ack",
                    post(debug_ack_source_binding),
                )
                .route(
                    "/ide/debug/sessions/{id}/source-revision",
                    get(debug_source_revision),
                )
                .route("/ide/debug/processes", get(debug_processes))
                .route("/ide/debug/unity/instances", post(unity_instances))
                // E. "Share with Friends" Host Routes
                .route(
                    "/ide/collab/rooms",
                    get(list_collab_rooms).post(create_collab_room),
                )
                .route("/ide/collab/rooms/{room_id}/role", post(set_collab_role))
                .route("/ide/collab/rooms/{room_id}", delete(close_collab_room))
                // F. Runtime IDE Plugins
                .route("/ide/plugins", get(list_plugins))
                .route("/ide/plugins/install", post(install_plugin))
                .route("/ide/plugins/{slug}/toggle", post(toggle_plugin))
                .route("/ide/plugins/{slug}", delete(uninstall_plugin))
                // G. Live Database Watch & Component-Test Watcher
                .route("/ide/db-watch/detect", post(db_watch_detect))
                .route("/ide/db-watch/objects", post(db_watch_objects))
                .route(
                    "/ide/db-watch/watches",
                    post(db_watch_start).get(db_watch_list),
                )
                .route(
                    "/ide/db-watch/watches/{id}",
                    get(db_watch_read)
                        .patch(db_watch_update)
                        .delete(db_watch_delete),
                )
                .route(
                    "/ide/db-watch/watches/{id}/snapshot",
                    post(db_watch_snapshot_now),
                ),
        )
        .with_state(ctx)
}

/// Public capability-token `/ide/collab/guest/*` routes (nested under `/api/v1`).
pub fn public_router(ctx: Arc<dyn IdeCtx>) -> Router {
    Router::new()
        .route("/ide/collab/guest/{room_id}/join", post(collab_guest_join))
        .route("/ide/collab/guest/{room_id}/state", get(collab_guest_state))
        .route(
            "/ide/collab/guest/{room_id}/events",
            get(collab_guest_events),
        )
        .route(
            "/ide/collab/guest/{room_id}/cursor",
            post(collab_guest_cursor),
        )
        .route(
            "/ide/collab/guest/{room_id}/edit",
            post(collab_guest_edit).layer(buffer_body()),
        )
        .route(
            "/ide/collab/guest/{room_id}/debug-action",
            post(collab_guest_debug_action),
        )
        .with_state(ctx)
}

/// One `paths` folder of a tree read: its listing, or nothing when it failed (any error).
#[cfg(test)]
fn extra_listing(
    path: String,
    listing: Result<IdeFsTreeResp>,
) -> Option<crate::types::IdeFsTreeListing> {
    listing.ok().map(|l| crate::types::IdeFsTreeListing {
        path,
        entries: l.entries,
        truncated: l.entries_truncated,
    })
}

/// Most folders one tree read lists (`paths`); the UI sends at most this many per call.
const MAX_TREE_PATHS: usize = 200;

async fn fs_tree(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeFsTreeQuery>,
) -> ApiResult<Json<IdeFsTreeResp>> {
    otto_telemetry::context::measure_result("ide.fs.tree", async {
        let spec = q.target_spec()?;
        let resolved = ctx.ide().targets.resolve(&ctx, &user, &spec).await?;
        let targets = &ctx.ide().targets;
        let mut more: Vec<String> = match q.paths.as_deref() {
            Some(raw) => serde_json::from_str(raw)
                .map_err(|e| Error::Invalid(format!("paths: not a JSON array of strings: {e}")))?,
            None => Vec::new(),
        };
        let mut seen = std::collections::HashSet::new();
        more.retain(|p| seen.insert(p.clone()));
        if more.len() > MAX_TREE_PATHS {
            Err(Error::Invalid(format!(
                "paths: at most {MAX_TREE_PATHS} folders per call, got {}",
                more.len()
            )))?;
        }
        let mut resp = targets
            .list_tree_with_more_paged(
                &resolved,
                q.path.as_deref(),
                more,
                q.show_hidden,
                q.offset,
                q.limit,
            )
            .await?;
        let entries = resp
            .entries
            .iter_mut()
            .chain(resp.listings.iter_mut().flat_map(|l| l.entries.iter_mut()));
        for entry in entries {
            if entry.kind == IdeFsEntryKind::File && entry.language.is_none() {
                if let Some(plugin_lang) = ctx.ide().plugins.detect_language_for_path(&entry.path) {
                    entry.language = Some(plugin_lang.id);
                }
            }
        }
        Ok(Json(resp))
    })
    .await
}

async fn fs_read_file_range(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<crate::types::IdeFileRangeQuery>,
) -> ApiResult<Json<crate::types::IdeFileRangeResp>> {
    let spec = q.target_spec()?;
    let resolved = ctx.ide().targets.resolve(&ctx, &user, &spec).await?;
    let resp = ctx
        .ide()
        .targets
        .read_file_line_range(&resolved, &q.path, q.start_line, q.end_line)
        .await?;
    Ok(Json(resp))
}

async fn fs_read_file(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeFileQuery>,
) -> ApiResult<Json<IdeFileReadResp>> {
    let spec = q.target_spec()?;
    let resolved = ctx.ide().targets.resolve(&ctx, &user, &spec).await?;
    let mut resp = ctx.ide().targets.read_file(&resolved, &q.path).await?;
    if resp.language == "plaintext" {
        if let Some(plugin_lang) = ctx.ide().plugins.detect_language_for_path(&resp.path) {
            resp.language = plugin_lang.id;
        }
    }
    let (mut want_gutter, mut want_symbols, mut want_warm_lsp) = (false, false, false);
    if let Some(inc) = q.include.as_deref() {
        for part in inc.split(',').map(str::trim) {
            if part.eq_ignore_ascii_case("gutter") {
                want_gutter = true;
            } else if part.eq_ignore_ascii_case("symbols") {
                want_symbols = true;
            } else if part.eq_ignore_ascii_case("warm_lsp") {
                want_warm_lsp = true;
            }
        }
    }
    // Kick off non-blocking background LSP pool warm-up concurrently with returning
    // file bytes when requested by the IDE editor (respects all RBAC/trust gates).
    if want_warm_lsp
        && !resp.binary
        && !crate::lsp_host::servers::is_lightweight_non_lsp_lang(&resp.language)
    {
        let ctx_bg = Arc::clone(&ctx);
        let user_bg = user.clone();
        let warm_q = crate::lsp_host::ws_bridge::LspWsQuery {
            lang: Some(resp.language.clone()),
            root: Some(spec.root.clone()),
            file: Some(resp.path.clone()),
            connection_id: spec.connection_id.clone(),
        };
        tokio::spawn(async move {
            if let Ok(session) = crate::lsp_host::ws_bridge::prepare_lsp_ws_session(
                ctx_bg.as_ref(),
                &user_bg,
                warm_q,
            )
            .await
            {
                let pool = Arc::clone(&ctx_bg.ide().lsp_pool);
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = pool.warm_launch(
                        session.key,
                        &session.launch,
                        session.file_hint.as_deref(),
                    );
                })
                .await;
            }
        });
    }
    if (want_gutter || want_symbols) && !resp.binary {
        let path_for_compute = resp.path.clone();
        let lang_for_compute = resp.language.clone();
        // Zero-clone move of file content into the blocking compute task and back.
        let content_for_compute = std::mem::take(&mut resp.content);
        let plugins = ctx.ide().plugins.clone();
        let (returned_content, gutter_opt, symbols_opt) = tokio::task::spawn_blocking(move || {
            let gutter = want_gutter.then(|| {
                crate::gutter::detect_gutter_items_with_plugins(
                    &path_for_compute,
                    &content_for_compute,
                    &plugins,
                )
            });
            let symbols = want_symbols.then(|| {
                crate::lsp_service::parse_document_symbols(
                    &path_for_compute,
                    &lang_for_compute,
                    &content_for_compute,
                )
            });
            (content_for_compute, gutter, symbols)
        })
        .await
        .map_err(|e| Error::Internal(format!("fs_read_file include compute: {e}")))?;
        resp.content = returned_content;

        if let Some(mut items) = gutter_opt {
            if items
                .iter()
                .any(|i| i.run_spec.runner == crate::types::IdeRunnerKind::Kotest)
            {
                let mut version = None;
                for manifest in crate::gutter::kotest::kotest_manifests(&resp.path) {
                    if let Ok(f) = ctx.ide().targets.read_file(&resolved, &manifest).await {
                        version = crate::gutter::kotest::kotest_version(&manifest, &f.content);
                        if version.is_some() {
                            break;
                        }
                    }
                }
                let module = resp
                    .path
                    .rfind("/src/")
                    .map_or(resp.path.as_str(), |i| &resp.path[..i]);
                crate::gutter::kotest::gate_kotest_items(
                    &mut items,
                    version.as_deref(),
                    crate::environments::runner_cmd::runner_kotest::spec_only_module(module),
                    spec.kind == crate::types::IdeTargetKind::Ssh,
                );
            }
            resp.gutter = Some(items);
        }
        if let Some(symbols) = symbols_opt {
            resp.symbols = Some(symbols);
        }
    }
    Ok(Json(resp))
}

async fn fs_git_base(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Query(q): Query<IdeGitBaseQuery>,
) -> ApiResult<Json<IdeGitBaseResp>> {
    let spec = q.target_spec()?;
    let resolved = ctx.ide().targets.resolve(&ctx, &user, &spec).await?;
    let resp = ctx.ide().targets.read_git_base(&resolved, &q.path).await?;
    Ok(Json(resp))
}

async fn fs_write_file(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeFileWriteReq>,
) -> ApiResult<Json<IdeFileWriteResp>> {
    let resolved = ctx
        .ide()
        .targets
        .resolve_write(&ctx, &user, &req.target)
        .await?;
    let is_root = otto_core::auth::root_authority(&user);
    ctx.ide()
        .targets
        .refuse_remote_control_path(&resolved, &req.path, is_root)
        .await?;
    let resp = ctx
        .ide()
        .targets
        .write_file_with_options(
            &resolved,
            &req.path,
            &req.content,
            req.expected_sha256.as_deref(),
            req.create_dirs,
            req.allow_overwrite_large,
            crate::target::HistoryWriteOpts {
                enabled: req.local_history_enabled,
                retention_days: req.local_history_retention_days,
            },
        )
        .await?;
    Ok(Json(resp))
}

async fn fs_mutate(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeFsMutateReq>,
) -> ApiResult<Json<IdeFsMutateResp>> {
    let resolved = ctx
        .ide()
        .targets
        .resolve_write(&ctx, &user, &req.target)
        .await?;
    let is_root = otto_core::auth::root_authority(&user);
    for p in std::iter::once(req.path.as_str()).chain(req.dest_path.as_deref()) {
        ctx.ide()
            .targets
            .refuse_remote_control_path(&resolved, p, is_root)
            .await?;
    }
    let resp = ctx
        .ide()
        .targets
        .mutate_fs_with_expected_sha(
            &resolved,
            req.op,
            &req.path,
            req.dest_path.as_deref(),
            req.expected_sha256.as_deref(),
            crate::target::HistoryWriteOpts {
                enabled: req.local_history_enabled,
                retention_days: req.local_history_retention_days,
            },
        )
        .await?;
    Ok(Json(resp))
}

async fn search_workspace(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeSearchReq>,
) -> ApiResult<Json<IdeSearchResp>> {
    otto_telemetry::context::measure_result("ide.search", async {
        let resolved = ctx.ide().targets.resolve(&ctx, &user, &req.target).await?;
        let resp = ctx.ide().targets.search(&resolved, &req).await?;
        Ok(Json(resp))
    })
    .await
}

async fn replace_workspace(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeReplaceReq>,
) -> ApiResult<Json<IdeReplaceResp>> {
    let resolved = if req.dry_run {
        ctx.ide().targets.resolve(&ctx, &user, &req.target).await?
    } else {
        ctx.ide()
            .targets
            .resolve_write(&ctx, &user, &req.target)
            .await?
    };
    let resp = ctx.ide().targets.replace(&resolved, &req).await?;
    Ok(Json(resp))
}

async fn detect_gutter(
    State(ctx): State<Arc<dyn IdeCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Json(req): Json<IdeGutterReq>,
) -> ApiResult<Json<IdeGutterResp>> {
    req.target.validate()?;
    let content = match req.content {
        Some(c) => c,
        None => {
            let resolved = ctx.ide().targets.resolve(&ctx, &user, &req.target).await?;
            ctx.ide()
                .targets
                .read_file(&resolved, &req.path)
                .await?
                .content
        }
    };
    let mut items =
        crate::gutter::detect_gutter_items_with_plugins(&req.path, &content, &ctx.ide().plugins);
    if items
        .iter()
        .any(|i| i.run_spec.runner == crate::types::IdeRunnerKind::Kotest)
    {
        let resolved = ctx.ide().targets.resolve(&ctx, &user, &req.target).await?;
        let mut version = None;
        for manifest in crate::gutter::kotest::kotest_manifests(&req.path) {
            if let Ok(f) = ctx.ide().targets.read_file(&resolved, &manifest).await {
                version = crate::gutter::kotest::kotest_version(&manifest, &f.content);
                if version.is_some() {
                    break;
                }
            }
        }
        let module = req
            .path
            .rfind("/src/")
            .map_or(req.path.as_str(), |i| &req.path[..i]);
        crate::gutter::kotest::gate_kotest_items(
            &mut items,
            version.as_deref(),
            crate::environments::runner_cmd::runner_kotest::spec_only_module(module),
            req.target.kind == crate::types::IdeTargetKind::Ssh,
        );
    }
    Ok(Json(IdeGutterResp { items }))
}

#[cfg(test)]
mod tests {
    use super::collab_sse::extract_collab_token;
    use super::sse_framing::format_collab_event_frame;
    use super::*;
    use crate::types::{IdeCollabEvent, IdeSelectionRange};
    use axum::http::{header, HeaderMap, HeaderValue};
    use serde_json::Value;

    #[test]
    fn collab_token_extraction_reads_headers_only() {
        let mut headers = HeaderMap::new();
        assert!(matches!(
            extract_collab_token(&headers),
            Err(Error::Unauthorized)
        ));

        headers.insert("x-ide-collab-token", HeaderValue::from_static("tok_hdr"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok_daemon"),
        );
        assert_eq!(
            extract_collab_token(&headers).unwrap(),
            "tok_hdr",
            "x-ide-collab-token wins over a daemon Authorization header"
        );

        let mut bearer_headers = HeaderMap::new();
        bearer_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok_bearer"),
        );
        assert_eq!(extract_collab_token(&bearer_headers).unwrap(), "tok_bearer");
    }

    #[test]
    fn collab_sse_framing_includes_canonical_type_and_ui_kind_tags() {
        let cursor_ev = IdeCollabEvent::CursorMoved {
            peer_id: "peer_1".into(),
            display_name: "Alice".into(),
            color: "hsl(212, 88%, 56%)".into(),
            path: "src/main.rs".into(),
            selections: vec![IdeSelectionRange { anchor: 4, head: 9 }],
            active_line: 3,
        };
        let raw = String::from_utf8(format_collab_event_frame(&cursor_ev).to_vec()).unwrap();
        assert!(raw.starts_with("data: "));
        assert!(raw.ends_with("\n\n"));
        let parsed: Value = serde_json::from_str(raw.trim_start_matches("data: ").trim()).unwrap();
        assert_eq!(parsed["type"], "cursor_moved");
        assert_eq!(parsed["kind"], "cursor");
        assert_eq!(parsed["active_line"], 3);

        let edit_ev = IdeCollabEvent::BufferUpdated {
            peer_id: "peer_1".into(),
            path: "src/main.rs".into(),
            content: "fn main() {}\n".into(),
            version: 2,
            saved: false,
            sha256: None,
        };
        let edit_raw = String::from_utf8(format_collab_event_frame(&edit_ev).to_vec()).unwrap();
        let edit_val: Value =
            serde_json::from_str(edit_raw.trim_start_matches("data: ").trim()).unwrap();
        assert_eq!(edit_val["type"], "buffer_updated");
        assert_eq!(edit_val["kind"], "edit");
        assert_eq!(edit_val["version"], 2);
    }

    #[test]
    fn api_err_maps_domain_errors_to_expected_http_statuses() {
        assert_eq!(
            ApiErr(Error::NotFound("x".into())).into_response().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiErr(Error::Unauthorized).into_response().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            ApiErr(Error::Forbidden("no".into()))
                .into_response()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ApiErr(Error::Conflict("sha".into()))
                .into_response()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            ApiErr(Error::Invalid("bad".into()))
                .into_response()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn api_err_uses_public_message_without_sentinel_or_internal_leaks() {
        let public_resp = ApiErr(Error::internal_public("scanner unavailable")).into_response();
        assert_eq!(public_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = axum::body::to_bytes(public_resp.into_body(), 4096)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["message"], "scanner unavailable");

        let private_resp = ApiErr(Error::Internal("/secret/path".into())).into_response();
        let bytes = axum::body::to_bytes(private_resp.into_body(), 4096)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["message"], "internal server error");
    }

    /// A sub-folder that fails after the root listing succeeded is left out, whatever the
    /// error: over SSH a deleted or unreadable folder comes back as Upstream from SFTP.
    #[test]
    fn a_failing_extra_folder_is_left_out_even_as_upstream() {
        for err in [
            Error::Upstream("sftp: No such file".into()),
            Error::NotFound("gone".into()),
            Error::Forbidden("denied".into()),
        ] {
            assert!(super::extra_listing("a".into(), Err(err)).is_none());
        }
    }
}
