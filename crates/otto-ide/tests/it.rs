//! Consolidated integration test binary for `otto-ide`.

mod common;

mod all_debuggers_live;
mod attach_memory_live;
mod debug_matrix_live;
mod dotnet_debug_steps_live;
mod history_complete_projects;
mod java_lsp_deps_build;
mod kotest_gutter_live;
mod rbac_and_debug_isolation;
mod rbac_collab_and_sse;
mod rbac_netbridge;
mod rbac_toolchains_and_runs;
mod round5_env;
mod round5_hardening;
mod unity_attach_live;
mod zig_debug_steps_live;
