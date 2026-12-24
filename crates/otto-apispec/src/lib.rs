//! Reads a repository on disk into a complete OpenAPI 3.0.3 document.
//!
//! Every operation carries `x-otto-source`: the file and line it is registered
//! at and where its request, response and login were learned from. Whatever could
//! not be told from the code is marked as unknown or listed in
//! [`RepoApi::needs_look`]; nothing is guessed and nothing is left out silently.
//!
//! The crate reads files and nothing else: no network, no database and no
//! command is ever run.

mod assemble;
mod ast;
mod doc;
mod go;
mod langs;
mod model;
pub mod text;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use assemble::operation_key;
pub use doc::{deref, example_for, parse_spec, validate};

/// Quick route finders that only give a method, a path and a login hint.
pub mod routes {
    pub use crate::go::{find_go_routes, may_hold_routes, GoFinding, GoRoutes, GoSource};
    pub use crate::langs::lines::*;
}

/// Options for [`read_repo`].
#[derive(Debug, Clone, Default)]
pub struct ReadOptions {
    /// An existing spec for this repository from outside it. It fills gaps only.
    /// `x-otto-file` at its top names the file for what only the docs have.
    pub docs_spec: Option<Value>,
}

/// What the document started from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecOrigin {
    /// The repository keeps a spec of its own.
    RepoSpec {
        file: String,
    },
    Code,
}

/// Where a part of an operation was learned from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldOrigin {
    RepoSpec,
    Code,
    Docs,
    Agent,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationReport {
    /// As [`operation_key`] names it in the document.
    pub key: String,
    pub method: String,
    pub path: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub request: FieldOrigin,
    pub response: FieldOrigin,
    pub auth: FieldOrigin,
}

/// A route that was seen but not resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedsLook {
    pub file: String,
    pub line: u32,
    pub text: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoApi {
    pub spec: Value,
    pub origin: SpecOrigin,
    pub operations: Vec<OperationReport>,
    pub needs_look: Vec<NeedsLook>,
    /// `METHOD path` of operations only the repository's own spec has.
    pub only_in_spec: Vec<String>,
    /// `METHOD path` of operations only the code has.
    pub only_in_code: Vec<String>,
    pub files_scanned: u32,
    /// A limit was reached, so something may be missing.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("{0} is not a folder that can be read")]
    Folder(String),
    #[error("This is not an OpenAPI document: {0}")]
    Spec(String),
    #[error("Reading was cancelled")]
    Cancelled,
}

/// What a reading is busy with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadStep {
    Listing,
    Reading,
    Assembling,
    Checking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadProgress {
    pub files_done: u32,
    pub files_total: u32,
    pub step: ReadStep,
}

/// Receives reports, a few times a second at most.
pub type ProgressFn = dyn Fn(ReadProgress) + Send + Sync;

/// Stops a reading and follows its progress.
#[derive(Clone, Default)]
pub struct ReadControl {
    /// Set from any thread to stop; checked at every file and between steps.
    pub cancel: Arc<AtomicBool>,
    pub progress: Option<Arc<ProgressFn>>,
}

impl ReadControl {
    fn go_on(&self) -> Result<(), ReadError> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(ReadError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// The languages that can be read, as their readers name them.
pub fn languages() -> Vec<&'static str> {
    langs::readers().iter().map(|r| r.name()).collect()
}

/// Read the API of the repository in `root`.
pub fn read_repo(root: &Path, opts: &ReadOptions) -> Result<RepoApi, ReadError> {
    read_repo_with(root, opts, &ReadControl::default())
}

/// [`read_repo`] that can be stopped and reports how far it is.
pub fn read_repo_with(
    root: &Path,
    opts: &ReadOptions,
    control: &ReadControl,
) -> Result<RepoApi, ReadError> {
    if !root.is_dir() {
        return Err(ReadError::Folder(root.display().to_string()));
    }
    with_stack(|| read_on_this_thread(root, opts, control))
}

/// Stack for reading: source that nests deeply is followed by recursion, and a
/// thread of the caller may only have the usual two megabytes.
const STACK: usize = 256 * 1024 * 1024;

fn with_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("otto-apispec".to_owned())
            .stack_size(STACK)
            .spawn_scoped(scope, work);
        match thread.map(std::thread::ScopedJoinHandle::join) {
            Ok(Ok(out)) => out,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(error) => panic!("no thread to read the repository on: {error}"),
        }
    })
}

fn read_on_this_thread(
    root: &Path,
    opts: &ReadOptions,
    control: &ReadControl,
) -> Result<RepoApi, ReadError> {
    control.go_on()?;
    let repo = langs::RepoFiles::open(root, control);
    control.go_on()?;
    repo.report(ReadStep::Reading);
    let found = langs::read_all(&repo);
    control.go_on()?;
    repo.report(ReadStep::Assembling);
    let mut api = assemble::build(&repo, found, opts.docs_spec.as_ref());
    control.go_on()?;
    repo.report(ReadStep::Checking);
    doc::tidy(&mut api.spec);
    control.go_on()?;
    Ok(api)
}
