//! Opening a repository or folder the caller may read, and reading it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use otto_apispec::{ReadControl, ReadError};
use otto_core::domain::{Capability, Feature, User, WorkspaceRole};
use otto_core::{Error, Id, Result};
use otto_state::GrantsRepo;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::spec::{example_errors, hide_secrets};
use crate::types::{DocsUsed, Look, OpSource, Origin, Report};
use crate::ApiRepoCtx;

/// A folder the caller was allowed to open.
#[derive(Debug, Clone)]
pub struct Place {
    pub repo_id: Option<Id>,
    pub root: PathBuf,
    pub name: String,
}

/// What the reader found. The spec has no secret in it any more.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Found {
    pub spec: Value,
    pub sources: BTreeMap<String, OpSource>,
    pub report: Report,
}

/// One reading: what was found, and at which commit.
#[derive(Debug, Clone)]
pub struct Reading {
    pub spec: Value,
    pub sources: BTreeMap<String, OpSource>,
    pub report: Report,
    pub git: GitState,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitState {
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub dirty: bool,
}

async fn require(ctx: &dyn ApiRepoCtx, user: &User, f: Feature, min: Capability) -> Result<()> {
    let has = GrantsRepo::new(ctx.pool()).capability_of(user, f).await?;
    if has >= min {
        Ok(())
    } else {
        Err(Error::Forbidden(format!(
            "reading this folder needs {} access",
            f.as_str()
        )))
    }
}

/// The folder behind a repository id or a typed path. A repository needs a
/// role in its workspace, a bare folder the right to run agents in one (the
/// same person can already read it that way); an agent gets repositories only.
pub async fn place(
    ctx: &dyn ApiRepoCtx,
    user: &User,
    agent: bool,
    repo_id: Option<&Id>,
    path: Option<&str>,
) -> Result<Place> {
    let (repo, typed) = match (repo_id, path) {
        (Some(id), None) => (Some(ctx.git().get_repo(id).await?), None),
        (None, Some(p)) => {
            let p = p.trim();
            if p.is_empty() {
                return Err(Error::Invalid("Pick a repository or a folder".into()));
            }
            let p = otto_core::paths::expand_home_strict(p).map_err(Error::Invalid)?;
            if !p.is_absolute() {
                return Err(Error::Invalid("The folder must be a full path".into()));
            }
            let known = ctx.git().get_repo_by_path(&p.to_string_lossy()).await?;
            (known, Some(p))
        }
        _ => return Err(Error::Invalid("Name one repository or one folder".into())),
    };
    let mut allowed = false;
    if let Some(repo) = &repo {
        let role = ctx
            .roles()
            .check(user, &repo.workspace_id, WorkspaceRole::Viewer)
            .await;
        // A typed path may still be readable as a plain folder.
        match (role, &typed) {
            (Ok(()), _) => {
                require(ctx, user, Feature::Git, Capability::View).await?;
                allowed = true;
            }
            (Err(e), None) => return Err(e),
            (Err(_), Some(_)) => {}
        }
    }
    if !allowed {
        if agent {
            return Err(Error::Forbidden(
                "an agent can read only repositories added to Otto".into(),
            ));
        }
        require(ctx, user, Feature::Agents, Capability::Edit).await?;
    }
    let raw = match (&repo, typed) {
        (_, Some(p)) => p,
        (Some(r), None) => PathBuf::from(&r.path),
        (None, None) => return Err(Error::Invalid("Pick a repository or a folder".into())),
    };
    let root = open(raw).await?;
    let name = match &repo {
        Some(r) if allowed => r.name.clone(),
        _ => folder_name(&root),
    };
    Ok(Place {
        repo_id: repo.filter(|_| allowed).map(|r| r.id),
        root,
        name,
    })
}

fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "API".into())
}

/// The real folder, refused when it is (or holds) a place that keeps secrets:
/// a home folder is not a repository.
async fn open(raw: PathBuf) -> Result<PathBuf> {
    blocking(move || {
        let shown = raw.display().to_string();
        let root = raw
            .canonicalize()
            .map_err(|_| Error::Invalid(format!("{shown} was not found")))?;
        if !root.is_dir() {
            return Err(Error::Invalid(format!("{shown} is not a folder")));
        }
        if otto_core::secret_paths::in_protected_dir(&root)
            || otto_core::secret_paths::contains_protected_dir(&root).is_some()
        {
            return Err(Error::Forbidden(format!(
                "{shown} holds private files. Pick the folder of one repository"
            )));
        }
        Ok(root)
    })
    .await?
}

pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Internal(format!("reading a repository: {e}")))
}

async fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = otto_git_cmd::hardened_command()
        // Never take the repository's index lock from under the person.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Branch, commit and whether the folder has uncommitted changes. All empty
/// for a folder without git.
pub async fn git_state(root: &Path) -> GitState {
    let (commit, branch, status) = tokio::join!(
        git(root, &["rev-parse", "HEAD"]),
        git(root, &["rev-parse", "--abbrev-ref", "HEAD"]),
        git(
            root,
            &[
                "status",
                "--porcelain",
                "--untracked-files=no",
                "--ignore-submodules=dirty",
                "--",
                "."
            ]
        ),
    );
    GitState {
        commit: commit.filter(|c| !c.is_empty()),
        branch: branch.filter(|b| !b.is_empty() && b != "HEAD"),
        dirty: status.is_some_and(|s| !s.is_empty()),
    }
}

/// The spec a Vault documentation bundle keeps for this repository, as text:
/// it is parsed where the repository is read, not in the daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocsFile {
    pub used: DocsUsed,
    pub text: String,
}

#[derive(Default)]
struct DocsSpec {
    spec: Option<Value>,
    used: Option<DocsUsed>,
    error: Option<String>,
}

impl DocsFile {
    fn parse(self) -> DocsSpec {
        let used = self.used;
        match otto_apispec::parse_spec(&self.text) {
            Ok(mut spec) => {
                // Names the document for the routes only it has.
                spec["x-otto-file"] = Value::from(used.path.as_str());
                DocsSpec {
                    spec: Some(spec),
                    used: Some(used),
                    error: None,
                }
            }
            Err(e) => DocsSpec {
                error: Some(format!(
                    "{} in {} could not be read: {e}",
                    used.path, used.vault
                )),
                ..Default::default()
            },
        }
    }
}

/// `<repo>/api-openapi.yaml` of the first Vault that has one, when the caller
/// may read the Vault.
pub async fn docs_file(
    ctx: &dyn ApiRepoCtx,
    user: &User,
    ws: &Id,
    place: &Place,
) -> Option<DocsFile> {
    require(ctx, user, Feature::Product, Capability::View)
        .await
        .ok()?;
    let vaults = ctx.vault().list(ws).await.ok()?;
    let mut names = vec![place.name.clone(), folder_name(&place.root)];
    names.dedup();
    names.retain(|n| !n.contains(['/', '\\']) && !n.starts_with('.'));
    for v in vaults {
        for name in &names {
            let path = format!("{name}/api-openapi.yaml");
            let Ok((_, bytes)) = ctx.vault().read_asset(ws, v.id, &path).await else {
                continue;
            };
            return Some(DocsFile {
                used: DocsUsed {
                    vault: v.name.clone(),
                    path,
                },
                text: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
    }
    None
}

fn origin<T: Serialize>(o: &T) -> Origin {
    serde_json::to_value(o)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Read `root`. Runs in the reader's process, see [`crate::reader`].
pub fn read(
    root: &Path,
    docs: Option<DocsFile>,
    control: &ReadControl,
) -> std::result::Result<Found, ReadError> {
    let docs = docs.map(DocsFile::parse).unwrap_or_default();
    let opts = otto_apispec::ReadOptions {
        docs_spec: docs.spec,
    };
    let api = otto_apispec::read_repo_with(root, &opts, control)?;
    let mut spec = api.spec;
    let secrets_hidden = hide_secrets(&mut spec);
    let sources = api
        .operations
        .iter()
        .map(|o| {
            (
                o.key.clone(),
                OpSource {
                    file: o.file.clone(),
                    line: o.line,
                    request: origin(&o.request),
                    response: origin(&o.response),
                    auth: origin(&o.auth),
                },
            )
        })
        .collect();
    // The checks of a large document take a while too.
    let stopped = || control.cancel.load(Ordering::Relaxed);
    let spec_errors = otto_apispec::validate(&spec);
    if stopped() {
        return Err(ReadError::Cancelled);
    }
    let example_errors = example_errors(&spec);
    if stopped() {
        return Err(ReadError::Cancelled);
    }
    let report = Report {
        spec_file: match api.origin {
            otto_apispec::SpecOrigin::RepoSpec { file } => Some(file),
            otto_apispec::SpecOrigin::Code => None,
        },
        docs: docs.used,
        docs_error: docs.error,
        files_scanned: api.files_scanned,
        truncated: api.truncated,
        needs_look: api
            .needs_look
            .into_iter()
            .map(|n| Look {
                file: n.file,
                line: n.line,
                text: otto_core::redact::redact_text(&n.text).value,
                reason: n.reason,
            })
            .collect(),
        only_in_spec: api.only_in_spec,
        only_in_code: api.only_in_code,
        spec_errors,
        example_errors,
        secrets_hidden,
        notes: spec["x-otto-notes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|note| otto_core::redact::redact_text(note).value)
            .collect(),
    };
    Ok(Found {
        spec,
        sources,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_reading_has_no_result() {
        let dir = tempfile::tempdir().unwrap();
        let text = "openapi: 3.0.3\ninfo: {title: t, version: '1'}\npaths: {}\n";
        std::fs::write(dir.path().join("openapi.yaml"), text).unwrap();
        let control = ReadControl::default();
        assert!(read(dir.path(), None, &control).is_ok());
        control.cancel.store(true, Ordering::Relaxed);
        let stopped = read(dir.path(), None, &control);
        assert!(matches!(stopped, Err(ReadError::Cancelled)));
    }

    #[test]
    fn a_docs_file_that_cannot_be_parsed_is_said_and_the_code_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let docs = DocsFile {
            used: DocsUsed {
                vault: "Team".into(),
                path: "orders/api-openapi.yaml".into(),
            },
            text: "just: yaml".into(),
        };
        let report = read(dir.path(), Some(docs), &ReadControl::default())
            .unwrap()
            .report;
        assert_eq!(report.docs, None);
        let why = report.docs_error.unwrap();
        assert!(why.starts_with("orders/api-openapi.yaml in Team could not be read"));
    }
}
