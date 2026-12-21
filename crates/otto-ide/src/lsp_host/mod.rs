//! Shared LSP stdio framing, language-server registry (with Otto toolchain and
//! runtime IDE plugin discovery), module-root scoping, and bounded Local /
//! Remote-SSH server pool with total RSS enforcement.

pub mod eslint;
pub mod framing;
pub mod pool;
mod pool_evict;
mod pool_mux;
#[cfg(test)]
mod pool_round5_tests;
pub(crate) mod pool_spawn;
#[cfg(test)]
mod pool_tests;
pub mod servers;
mod servers_root;
pub use servers_root::{
    inspect_file_project_root_mismatch, ProjectRootMismatchKind, ProjectRootMismatchReport,
};
pub mod ws_bridge;
