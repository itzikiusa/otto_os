//! Versions per environment (design §9): pipelines deploy by committing a
//! version into a deploy repository, one branch per environment and
//! service, so the head of each branch is what that environment should run.
//!
//! A controller has one saved **preset set** (`jenkins_env_presets`,
//! migration 0267): the deploy repository, where the version is read (file +
//! dotted key) and named environments, each a branch template and an
//! optional Argo CD application template with the fillers `{name}` and
//! `{project}`. A job's **link** (`jenkins_job_links`) gives its deploy
//! name (`{name}`), project (`{project}`), an optional source repository
//! and releases filter, and may override every field of the set, its
//! environment list included. One deployment per job in this version; the
//! JSON body leaves room for more.
//!
//! The reads (`git`) run only when the page asks (a linked job's page or
//! the tab opened, Refresh), never on a timer, and count network gits (each
//! costs an SSH handshake): a table read is one or two whatever the number
//! of environments, a compare reads the rows from the cache, the source
//! card one or two. A request that says `kept=1` ([`Reading::Kept`]) never
//! waits for them once an answer is saved ([`answer`]): it gets that answer
//! at once while the read runs behind. Any other request waits for the read.
//! Writes need CI Edit and refuse an agent's credential.

pub mod git;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use otto_core::auth::AuthUser;
use otto_core::{Error, Id, Result};
use otto_state::convert::{dberr, fmt};
use otto_state::DbPool;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::client::Reading;
use crate::http::ApiResult;
use crate::{controllers, JenkinsCtx};
use futures_util::future::{join_all, BoxFuture, FutureExt, Shared};
use git::{CommitInfo, Reader, RefKind, RemoteRef};

pub const DEFAULT_VERSION_FILE: &str = "values.yml";
/// Rows the source-repository card lists at most.
pub const MAX_SOURCE_REFS: usize = 500;

/// One named environment: a branch template, a path template (the folder
/// or file inside the repository; empty = its root) and, optionally, the
/// Argo CD application template (`{name}` / `{project}` fillers). The
/// branch may be a constant when environments are folders on one branch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvPreset {
    pub name: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argocd_app: Option<String>,
}

/// A controller's saved environments with their deploy repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSet {
    /// A label, e.g. "Platform".
    #[serde(default)]
    pub name: String,
    pub deploy_repo: String,
    #[serde(default = "default_version_file")]
    pub version_file: String,
    /// Dotted key in the version file; empty = the commit subject.
    #[serde(default)]
    pub version_key: String,
    #[serde(default)]
    pub presets: Vec<EnvPreset>,
}

fn default_version_file() -> String {
    DEFAULT_VERSION_FILE.into()
}

/// A job's link. Every `Option` overrides the preset set when given;
/// `environments` replaces the preset list as a whole (skip one, type a
/// branch by hand, change an application).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobLink {
    pub deploy_name: String,
    #[serde(default)]
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_repo: Option<String>,
    /// The service's folder in a monorepo source repository (fillers too):
    /// the commits between two versions are those touching it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    /// "Name contains" words for the source repository's releases.
    #[serde(default)]
    pub releases_filter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environments: Option<Vec<EnvPreset>>,
}

/// An environment with its templates filled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedEnv {
    pub name: String,
    pub branch: String,
    /// Folder or file in the repository, `""` = its root.
    pub path: String,
    /// Where the version is read: [`file_in`] of `path`.
    pub version_path: String,
    /// The branch and path on the git host, for a known host shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argocd_app: Option<String>,
}

/// A job's link merged with its controller's preset set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedLink {
    pub deploy_repo: String,
    pub version_file: String,
    pub version_key: String,
    pub environments: Vec<ResolvedEnv>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub releases_filter: String,
}

fn invalid(m: impl Into<String>) -> Error {
    Error::Invalid(m.into())
}

/// The `{...}` fillers a template may use.
fn check_fillers(t: &str) -> Result<()> {
    let mut rest = t;
    while let Some(i) = rest.find('{') {
        let tail = &rest[i + 1..];
        let Some(j) = tail.find('}') else { break };
        let key = &tail[..j];
        if key != "name" && key != "project" {
            return Err(invalid(format!(
                "\"{t}\" uses {{{key}}}: a template can use only {{name}} and {{project}}."
            )));
        }
        rest = &tail[j + 1..];
    }
    Ok(())
}

/// Fill `{name}` and `{project}` in `template`.
pub fn fill(template: &str, name: &str, project: &str) -> Result<String> {
    check_fillers(template)?;
    if template.contains("{project}") && project.is_empty() {
        return Err(invalid(format!(
            "\"{template}\" uses {{project}}: fill in the project."
        )));
    }
    Ok(template
        .replace("{name}", name)
        .replace("{project}", project))
}

/// A branch name git accepts and that cannot be read as an option.
fn check_branch(b: &str) -> Result<()> {
    let bad = b.is_empty()
        || b.starts_with(['-', '/', '.'])
        || b.ends_with(['/', '.'])
        || b.ends_with(".lock")
        || b.contains("..")
        || b.contains("@{")
        || b.contains("//")
        || b.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        });
    if bad {
        return Err(invalid(format!("\"{b}\" is not a valid branch name.")));
    }
    Ok(())
}

/// A path inside a repository: relative, no `..`; trailing `/` dropped.
fn check_path(p: &str) -> Result<String> {
    let p = p.trim().trim_end_matches('/');
    if p.starts_with(['/', '-'])
        || p.split('/').any(|s| s == "..")
        || p.contains('\\')
        || p.chars().any(char::is_control)
    {
        return Err(invalid(format!(
            "\"{p}\" is not a path inside the repository."
        )));
    }
    Ok(p.into())
}

/// Where the version file of an environment at `path` is: `path` itself
/// when its last part has a dot (it names a file), else
/// `<path>/<version_file>`, or `version_file` at the root.
pub fn file_in(path: &str, version_file: &str) -> String {
    if path.is_empty() {
        version_file.into()
    } else if path.rsplit('/').next().is_some_and(|s| s.contains('.')) {
        path.into()
    } else {
        format!("{path}/{version_file}")
    }
}

/// A browser link to `path` on `branch` of `repo` when the address has a
/// known host shape — GitHub, GitLab, Bitbucket Cloud or Bitbucket Server
/// (scp-like `git@host:a/b`, `ssh://` and `http(s)://` addresses) —
/// else `None` (the page shows plain text).
pub fn web_url(repo: &str, branch: &str, path: &str) -> Option<String> {
    let (host, rp) = match ["https://", "http://", "ssh://"]
        .iter()
        .find_map(|s| repo.strip_prefix(s))
    {
        Some(rest) => {
            let (auth, p) = rest.split_once('/')?;
            (auth.rsplit('@').next()?.split(':').next()?, p)
        }
        None if !repo.contains("://") => {
            let (left, p) = repo.split_once(':')?;
            (left.rsplit('@').next()?, p)
        }
        None => return None,
    };
    let rp = rp.trim_matches('/').trim_end_matches(".git");
    let h = host.to_lowercase();
    let file = path.rsplit('/').next().is_some_and(|s| s.contains('.'));
    let join = |s: String| s.trim_end_matches('/').to_string();
    if h.is_empty() || rp.is_empty() {
        None
    } else if h.contains("github") {
        let kind = if file { "blob" } else { "tree" };
        Some(join(format!("https://{host}/{rp}/{kind}/{branch}/{path}")))
    } else if h.contains("gitlab") {
        let kind = if file { "blob" } else { "tree" };
        Some(join(format!(
            "https://{host}/{rp}/-/{kind}/{branch}/{path}"
        )))
    } else if h == "bitbucket.org" {
        Some(join(format!("https://{host}/{rp}/src/{branch}/{path}")))
    } else if h.contains("bitbucket") {
        // Server / Data Center: `scm/<project>/<repo>` over http, `<project>/<repo>` over ssh.
        let (proj, name) = rp.strip_prefix("scm/").unwrap_or(rp).split_once('/')?;
        Some(format!(
            "https://{host}/projects/{}/repos/{name}/browse/{path}?at=refs%2Fheads%2F{}",
            proj.to_uppercase(),
            branch.replace('/', "%2F")
        ))
    } else {
        None
    }
}

/// A repository address git may be pointed at: no option, no remote-helper
/// (`x::`) syntax, and no password in it (git uses the SSH key or the
/// credential helper; the address is stored in plain text).
pub fn check_repo_url(url: &str) -> Result<()> {
    if url.is_empty()
        || url.starts_with('-')
        || url.contains("::")
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid(format!("\"{url}\" is not a repository address.")));
    }
    if let Some((_, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        if authority
            .split_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
        {
            return Err(invalid(
                "Leave the password out of the address: git uses your SSH key or credential helper.",
            ));
        }
    }
    Ok(())
}

fn trimmed(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

fn check_envs(envs: &[EnvPreset]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for e in envs {
        let name = e.name.trim();
        if name.is_empty() {
            return Err(invalid("Every environment needs a name."));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(invalid(format!("Two environments are named \"{name}\".")));
        }
        check_fillers(&e.branch)?;
        check_fillers(&e.path)?;
        check_fillers(e.argocd_app.as_deref().unwrap_or_default())?;
        check_branch(&fill(e.branch.trim(), "x", "x")?)?;
        check_path(&fill(&e.path, "x", "x")?)?;
    }
    Ok(())
}

/// What a saved preset set must meet.
pub fn check_presets(set: &PresetSet) -> Result<()> {
    check_repo_url(set.deploy_repo.trim())?;
    if set.version_file.trim().is_empty() {
        return Err(invalid("The version file is required."));
    }
    check_envs(&set.presets)
}

/// Merge `link` over `set` and fill the templates.
pub fn resolve(set: Option<&PresetSet>, link: &JobLink) -> Result<ResolvedLink> {
    let name = link.deploy_name.trim();
    if name.is_empty() {
        return Err(invalid("The deploy name is required."));
    }
    let project = link.project.trim();
    let pick = |own: &Option<String>, preset: Option<&String>| {
        trimmed(own.as_deref())
            .or(trimmed(preset.map(String::as_str)))
            .map(String::from)
    };
    let deploy_repo = pick(&link.deploy_repo, set.map(|s| &s.deploy_repo)).ok_or_else(|| {
        invalid("No deploy repository: save the presets or type one for this job.")
    })?;
    check_repo_url(&deploy_repo)?;
    let envs = link
        .environments
        .as_deref()
        .or(set.map(|s| s.presets.as_slice()))
        .unwrap_or_default();
    check_envs(envs)?;
    let version_file =
        pick(&link.version_file, set.map(|s| &s.version_file)).unwrap_or_else(default_version_file);
    let environments = envs
        .iter()
        .map(|e| {
            let branch = fill(e.branch.trim(), name, project)?;
            check_branch(&branch)?;
            let path = check_path(&fill(&e.path, name, project)?)?;
            let argocd_app = trimmed(e.argocd_app.as_deref())
                .map(|t| fill(t, name, project))
                .transpose()?;
            Ok(ResolvedEnv {
                name: e.name.trim().into(),
                web_url: web_url(&deploy_repo, &branch, &path),
                version_path: file_in(&path, &version_file),
                branch,
                path,
                argocd_app,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let source_repo = trimmed(link.source_repo.as_deref()).map(String::from);
    if let Some(s) = &source_repo {
        check_repo_url(s)?;
    }
    let source_path = trimmed(link.source_path.as_deref())
        .map(|p| check_path(&fill(p, name, project)?))
        .transpose()?
        .filter(|p| !p.is_empty());
    Ok(ResolvedLink {
        deploy_repo,
        version_file,
        version_key: pick(&link.version_key, set.map(|s| &s.version_key)).unwrap_or_default(),
        environments,
        source_repo,
        source_path,
        releases_filter: link.releases_filter.trim().into(),
    })
}

/// The scalar at dotted `key` in a YAML document.
pub fn yaml_value(text: &str, key: &str) -> Option<String> {
    let root: serde_yaml::Value = serde_yaml::from_str(text).ok()?;
    let mut v = &root;
    for part in key.split('.') {
        v = v.get(part)?;
    }
    match v {
        serde_yaml::Value::String(s) => Some(s.clone()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The word after `ver:` / `version:` in a deploy commit's subject
/// (`svc ver: 1.2.3-45-abc1234 commit: abc1234`).
pub fn version_from_subject(subject: &str) -> Option<String> {
    ["version:", "ver:"].iter().find_map(|tag| {
        let at = crate::reads::find_ascii_ci(subject, tag)? + tag.len();
        subject
            .get(at..)?
            .split_whitespace()
            .next()
            .map(String::from)
    })
}

/// The version an environment runs: the file's key, else the subject's.
pub fn version_of(file: Option<&str>, key: &str, subject: &str) -> Option<String> {
    file.filter(|_| !key.is_empty())
        .and_then(|t| yaml_value(t, key))
        .or_else(|| version_from_subject(subject))
}

/// The build number inside a version shaped `<release>-<build>-<commit>`:
/// the last all-digit dash part after the first, and before the source
/// commit when there is one (`6.00.06-368-35067432`: the commit may be all
/// digits too). A two-part version's last part may be its build.
pub fn build_of(version: &str) -> Option<u64> {
    let parts: Vec<&str> = version.split('-').collect();
    let end = match parts.len() >= 3 && source_commit_of(version).is_some() {
        true => parts.len() - 1,
        false => parts.len(),
    };
    parts[..end]
        .iter()
        .skip(1)
        .rfind(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))?
        .parse()
        .ok()
}

/// The source commit at the end of such a version (7–40 hex characters).
pub fn source_commit_of(version: &str) -> Option<String> {
    let (_, tail) = version.rsplit_once('-')?;
    ((7..=40).contains(&tail.len()) && tail.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| tail.to_lowercase())
}

// ---------------------------------------------------------------- storage

async fn load_presets(pool: &DbPool, id: &Id) -> Result<Option<PresetSet>> {
    let row = sqlx::query("SELECT body FROM jenkins_env_presets WHERE controller_id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(dberr("load environment presets"))?;
    row.map(|r| body(&r)).transpose()
}

fn body<T: serde::de::DeserializeOwned>(r: &sqlx::sqlite::SqliteRow) -> Result<T> {
    serde_json::from_str(&r.get::<String, _>("body"))
        .map_err(|e| Error::Internal(format!("stored link: {e}")))
}

fn to_json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| Error::Internal(e.to_string()))
}

async fn load_links(pool: &DbPool, id: &Id) -> Result<BTreeMap<String, JobLink>> {
    let rows = sqlx::query("SELECT job, body FROM jenkins_job_links WHERE controller_id = ?")
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(dberr("load job links"))?;
    rows.iter()
        .map(|r| Ok((r.get::<String, _>("job"), body(r)?)))
        .collect()
}

async fn load_link(pool: &DbPool, id: &Id, job: &str) -> Result<JobLink> {
    let row = sqlx::query("SELECT body FROM jenkins_job_links WHERE controller_id = ? AND job = ?")
        .bind(id)
        .bind(job)
        .fetch_optional(pool)
        .await
        .map_err(dberr("load job link"))?
        .ok_or_else(|| Error::NotFound(format!("a deploy repository link for {job}")))?;
    body(&row)
}

/// The job's link resolved against its controller's presets.
pub async fn linked(pool: &DbPool, id: &Id, job: &str) -> Result<ResolvedLink> {
    controllers::get(pool, id).await?;
    let set = load_presets(pool, id).await?;
    resolve(set.as_ref(), &load_link(pool, id, job).await?)
}

fn person_only() -> Result<()> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(
            "an agent session's credential cannot change linked repositories".into(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- reads

/// One row of the Environments tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvRow {
    #[serde(flatten)]
    pub env: ResolvedEnv,
    /// The branch head; absent when the branch is missing or unreadable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<CommitInfo>,
    /// With a `path`: the newest commit on the branch that touched it (a
    /// folder per environment on one branch changes when its folder does);
    /// absent for the root, or when that is past the history read ([`PATH_DEPTH`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<CommitInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub introduced: Option<CommitInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_commit: Option<String>,
    /// That source commit (its author: whose change this is), from the
    /// source repository's cache; absent while the cache lacks it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<CommitInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `GET …/environments?job=`.
#[derive(Debug, Serialize)]
pub struct Environments {
    pub job: String,
    pub link: ResolvedLink,
    pub rows: Vec<EnvRow>,
    pub read_at: DateTime<Utc>,
    /// A read runs behind this answer: ask again with `fresh` for its result.
    pub refreshing: bool,
}

/// The table from the saved answer at once with a read behind it, or with
/// `fresh` (or nothing saved) the read's own ([`answer`]): the request
/// waits on the network only for a link never read before, or to join a read.
pub async fn environments(
    reader: &Reader,
    job: String,
    link: ResolvedLink,
    fresh: bool,
) -> Result<Environments> {
    let at = answer_path(reader, &("environments", &link));
    let (r, l) = (reader.clone(), link.clone());
    let read = async move {
        let rows = read_environments(&r, &l).await?;
        Ok(with_sources(&r, &l, rows).await)
    };
    let (saved, refreshing) = answer(at, fresh, read).await?;
    Ok(Environments {
        job,
        link,
        rows: saved.body,
        read_at: saved.read_at,
        refreshing,
    })
}

/// History fetched for a link whose environments have a path: enough to
/// find when each folder last changed (the heads alone otherwise).
pub const PATH_DEPTH: u32 = 100;

/// Read every environment: one fetch of the linked branches (depth 1, or
/// [`PATH_DEPTH`] when a path needs its last change), which also learns
/// their heads, then [`rows_at`]. Only when the remote lacks a branch
/// (that fetch then fails as a whole) are the heads read with `ls-remote`
/// and the others fetched, and a branch gone from the remote is dropped
/// from the cache. Network gits, whatever the number of rows: one (the
/// version files ride in it, [`git::DEPLOY_FILTER`]); two when a moved
/// head's version file did not (over the size limit), the second fetching
/// those files.
pub async fn read_environments(reader: &Reader, link: &ResolvedLink) -> Result<Vec<EnvRow>> {
    let url = &link.deploy_repo;
    let branches: std::collections::BTreeSet<&str> = link
        .environments
        .iter()
        .map(|e| e.branch.as_str())
        .collect();
    let branches: Vec<&str> = branches.into_iter().collect();
    let paths =
        !link.version_key.is_empty() || link.environments.iter().any(|e| !e.path.is_empty());
    let depth = if paths { PATH_DEPTH } else { 1 };
    let dir = match reader.fetch_branches(url, &branches, depth).await {
        Ok(dir) => dir,
        Err(e) if git::is_missing_ref(&e) => {
            let owned: Vec<String> = branches.iter().map(|b| b.to_string()).collect();
            let heads = reader.heads(url, &owned).await?;
            let gone: Vec<&str> = branches
                .iter()
                .copied()
                .filter(|b| !heads.contains_key(*b))
                .collect();
            reader.forget_branches(url, &gone).await;
            let refs = heads
                .iter()
                .map(|(b, sha)| (format!("refs/heads/{b}"), sha.clone()))
                .collect();
            let filter = Some(git::DEPLOY_FILTER);
            reader.fetch(url, &refs, Some(depth), filter).await?
        }
        Err(e) => return Err(e),
    };
    Ok(rows_at(reader, &dir, link, &git::local_heads(&dir).await).await)
}

/// The rows from the cache's heads, with no network unless it lacks a
/// branch ([`read_environments`] then) or a version file.
pub async fn cached_environments(reader: &Reader, link: &ResolvedLink) -> Result<Vec<EnvRow>> {
    let dir = reader.repo_dir(&link.deploy_repo);
    let heads = git::local_heads(&dir).await;
    if link
        .environments
        .iter()
        .all(|e| heads.contains_key(&e.branch))
    {
        Ok(rows_at(reader, &dir, link, &heads).await)
    } else {
        read_environments(reader, link).await
    }
}

/// The rows at `heads` (branch → commit) of the cache at `dir`: each
/// environment's head, last change and version file read locally, all
/// environments at once; the version files the cache lacks come in one
/// fetch (each on its own, lazily, if the server refuses that).
async fn rows_at(
    reader: &Reader,
    dir: &FsPath,
    link: &ResolvedLink,
    heads: &BTreeMap<String, String>,
) -> Vec<EnvRow> {
    let local = link.environments.iter().map(|e| async move {
        let sha = heads.get(&e.branch)?;
        let commit = git::commit(dir, sha).await;
        let changed = match e.path.as_str() {
            "" => None,
            p => git::last_change(dir, sha, p).await,
        };
        let file = git::file_at(dir, sha, &e.version_path, false).await;
        let blob = match file {
            Some(_) => None,
            None => git::blob_id(dir, sha, &e.version_path).await,
        };
        Some((sha, commit, changed, file, blob))
    });
    let mut read = join_all(local).await;
    let lacking: Vec<&str> = read
        .iter()
        .flatten()
        .filter_map(|r| r.4.as_deref())
        .collect();
    if !lacking.is_empty() {
        let _ = reader.fetch_blobs(&link.deploy_repo, &lacking).await;
        let files = read
            .iter()
            .zip(&link.environments)
            .map(|(r, e)| async move {
                match r {
                    Some((sha, .., Some(_))) => git::file_at(dir, sha, &e.version_path, true).await,
                    _ => None,
                }
            });
        let files = join_all(files).await;
        for (r, f) in read.iter_mut().zip(files) {
            if let Some(r) = r.as_mut().filter(|r| r.4.is_some()) {
                r.3 = f;
            }
        }
    }
    join_all(link.environments.iter().zip(read).map(|(e, r)| async move {
        let mut row = EnvRow {
            env: e.clone(),
            commit: None,
            changed: None,
            introduced: None,
            version_note: None,
            version: None,
            build: None,
            source_commit: None,
            source: None,
            error: None,
        };
        match r {
            None => row.error = Some("No such branch in the deploy repository.".into()),
            Some((_, Err(err), ..)) => row.error = Some(err.to_string()),
            Some((_, Ok(c), changed, file, _)) => {
                row.changed = changed;
                let subject = &row.changed.as_ref().unwrap_or(&c).subject;
                row.version = version_of(file.as_deref(), &link.version_key, subject);
                if !link.version_key.is_empty() {
                    row.version_note = version_diagnostic(file.as_deref(), &link.version_key);
                }
                if row.version.is_none() {
                    row.error = Some(missing_version(file.is_some(), link, &e.version_path));
                } else if row.version_note.is_none() && !link.version_key.is_empty() {
                    if let Some(value) = &row.version {
                        row.introduced =
                            git::introduced(dir, &c.sha, &e.version_path, &link.version_key, value)
                                .await;
                    }
                } else {
                    row.introduced = Some(row.changed.as_ref().unwrap_or(&c).clone());
                }
                row.build = row.version.as_deref().and_then(build_of);
                row.source_commit = row.version.as_deref().and_then(source_commit_of);
                row.commit = Some(c);
            }
        }
        row
    }))
    .await
}

fn version_diagnostic(text: Option<&str>, key: &str) -> Option<String> {
    let Some(text) = text else {
        return Some("Version file missing or unreadable".into());
    };
    let root: serde_yaml::Value = match serde_yaml::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            return Some(e.location().map_or_else(
                || "Invalid YAML".into(),
                |loc| {
                    format!(
                        "Invalid YAML at line {}, column {}",
                        loc.line(),
                        loc.column()
                    )
                },
            ))
        }
    };
    let mut v = &root;
    for part in key.split('.') {
        let Some(next) = v.get(part) else {
            return Some(format!("Cannot resolve “{part}” in {key}"));
        };
        v = next;
    }
    match v {
        serde_yaml::Value::String(_) | serde_yaml::Value::Number(_) => None,
        _ => Some(format!("{key} must be a string or number")),
    }
}

/// Each row's source commit as the source repository's cache holds it
/// (the source card's fetch brings that history): local reads only, never a
/// fetch, so the table costs no network git more.
async fn with_sources(reader: &Reader, link: &ResolvedLink, mut rows: Vec<EnvRow>) -> Vec<EnvRow> {
    let Some(repo) = &link.source_repo else {
        return rows;
    };
    let dir = reader.repo_dir(repo);
    let found = join_all(
        rows.iter()
            .map(|r| async { cached_commit(&dir, r.source_commit.as_deref()?).await }),
    )
    .await;
    for (r, s) in rows.iter_mut().zip(found) {
        r.source = s;
    }
    rows
}

/// The commit an abbreviated `sha` names in the cache at `dir`, if it has it.
async fn cached_commit(dir: &FsPath, sha: &str) -> Option<CommitInfo> {
    git::commit(dir, &git::full_sha(dir, sha).await?).await.ok()
}

/// Why a branch head gave no version, for the row's inline error.
fn missing_version(has_file: bool, link: &ResolvedLink, path: &str) -> String {
    let subject = "the head commit's subject names none";
    match (link.version_key.as_str(), has_file) {
        ("", _) => format!("No version: {subject}."),
        (key, true) => format!("No version: {path} has no {key}, and {subject}."),
        (_, false) => format!("No version: {path} is not on this branch, and {subject}."),
    }
}

/// `GET …/environments/compare?job=&from=&to=`: what moving `from`'s
/// version into `to` would change.
#[derive(Debug, Serialize)]
pub struct EnvCompare {
    pub from: EnvRow,
    pub to: EnvRow,
    /// Unified diff of the version file, `to`'s branch and path → `from`'s.
    pub diff: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceCompare>,
}

#[derive(Debug, Serialize)]
pub struct SourceCompare {
    pub repo: String,
    /// In `from`'s version and not in `to`'s, newest first.
    pub ahead: Vec<CommitInfo>,
    /// In `to`'s version and not in `from`'s.
    pub behind: Vec<CommitInfo>,
    /// Why the commits could not be listed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// With an empty releases filter: which branches were searched, when
    /// not all of them ([`MAX_COMPARE_BRANCHES`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limited: Option<String>,
}

/// Branches a compare fetches the history of when the releases filter is
/// empty: the last ones by name (release names sort by version).
pub const MAX_COMPARE_BRANCHES: usize = 30;

/// The refs whose history a compare fetches: those the releases filter
/// matches, or with an empty filter the last [`MAX_COMPARE_BRANCHES`]
/// branches by name, and then a line saying so.
pub fn compare_refs<'a>(
    refs: &'a [RemoteRef],
    filter: &str,
) -> (Vec<&'a RemoteRef>, Option<String>) {
    if !filter.is_empty() {
        return (
            refs.iter()
                .filter(|r| git::name_matches(&r.name, filter))
                .collect(),
            None,
        );
    }
    let mut branches: Vec<&RemoteRef> = refs.iter().filter(|r| r.kind == RefKind::Branch).collect();
    branches.sort_by(|a, b| b.name.cmp(&a.name));
    let all = branches.len();
    branches.truncate(MAX_COMPARE_BRANCHES);
    let limited = (all > MAX_COMPARE_BRANCHES).then(|| {
        format!("The releases filter is empty: searched the last {MAX_COMPARE_BRANCHES} of {all} branches by name. Set a filter to choose which.")
    });
    (branches, limited)
}

pub async fn compare(
    reader: &Reader,
    link: &ResolvedLink,
    from: &str,
    to: &str,
) -> Result<EnvCompare> {
    // The two rows as the tab's read left them in the cache.
    let pick = |n: &str| {
        link.environments
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(n))
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("environment {n}")))
    };
    let pair = ResolvedLink {
        environments: vec![pick(from)?, pick(to)?],
        ..link.clone()
    };
    let [from, to]: [EnvRow; 2] = cached_environments(reader, &pair)
        .await?
        .try_into()
        .map_err(|_| Error::Internal("compare read two rows".into()))?;
    let (Some(fc), Some(tc)) = (&from.commit, &to.commit) else {
        return Err(invalid("Both environments need a branch head to compare."));
    };
    let dir = reader.repo_dir(&link.deploy_repo);
    let diff = git::diff_blobs(
        &dir,
        &format!("{}:{}", tc.sha, to.env.version_path),
        &format!("{}:{}", fc.sha, from.env.version_path),
    )
    .await?;
    let source = match &link.source_repo {
        None => None,
        Some(repo) => Some(source_compare(reader, repo, link, &from, &to).await),
    };
    Ok(EnvCompare {
        from,
        to,
        diff,
        source,
    })
}

async fn source_compare(
    reader: &Reader,
    repo: &str,
    link: &ResolvedLink,
    from: &EnvRow,
    to: &EnvRow,
) -> SourceCompare {
    let filter = link.releases_filter.as_str();
    let path = link.source_path.as_deref();
    let mut out = SourceCompare {
        repo: repo.into(),
        ahead: Vec::new(),
        behind: Vec::new(),
        note: None,
        limited: None,
    };
    let (Some(f), Some(t)) = (&from.source_commit, &to.source_commit) else {
        out.note = Some("The versions do not end in a source commit.".into());
        return out;
    };
    let limited_out = &mut out.limited;
    let listed = async {
        // Both commits already in the cache (the source card or an earlier
        // compare fetched their whole history): no network.
        let dir = reader.repo_dir(repo);
        let local = [git::full_sha(&dir, f).await, git::full_sha(&dir, t).await];
        let (fs, ts) = if let [Some(fs), Some(ts)] = local {
            (fs, ts)
        } else {
            // The release branches and tags hold the deployed commits: fetch
            // their history only — commits, plus trees when a path narrows
            // it; never file contents. The refs holding a commit the cache
            // lacks ride in the same fetch.
            let refs = reader.refs(repo).await?;
            let (picked, limited) = compare_refs(&refs, filter);
            *limited_out = limited;
            let lacking: Vec<_> = [(f, from), (t, to)]
                .into_iter()
                .zip(local)
                .filter(|(_, held)| held.is_none())
                .map(|((c, row), _)| (c.clone(), row.version.as_deref().and_then(release_of)))
                .collect();
            let wanted = picked
                .into_iter()
                .chain(refs_holding(&refs, &lacking))
                .map(|r| (full_ref(r), r.commit.clone()))
                .collect();
            let dir = reader
                .fetch(repo, &wanted, None, Some(history_filter(path)))
                .await?;
            let (Some(fs), Some(ts)) = (git::full_sha(&dir, f).await, git::full_sha(&dir, t).await)
            else {
                return Ok::<_, Error>(None);
            };
            (fs, ts)
        };
        Ok(Some((
            git::commits_between(&dir, &ts, &fs, path).await?,
            git::commits_between(&dir, &fs, &ts, path).await?,
        )))
    };
    match listed.await {
        Ok(Some((ahead, behind))) => {
            out.ahead = ahead;
            out.behind = behind;
        }
        Ok(None) => {
            out.note = Some(format!(
                "{f} or {t} is not in the source repository's history Otto read (the branches and tags the releases filter matches, the one at that commit, and the branches named for its release). It may be on a branch that no longer exists."
            ))
        }
        Err(e) => out.note = Some(e.to_string()),
    }
    out
}

/// What a source repository's history fetch brings: commits, plus trees
/// when a folder narrows the commits; never file contents.
fn history_filter(path: Option<&str>) -> &'static str {
    if path.is_some() {
        "blob:none"
    } else {
        "tree:0"
    }
}

/// Branches a source commit is searched on by its release, at most.
pub const MAX_RELEASE_REFS: usize = 10;

/// The release of a version shaped `<release>-<build>-<commit>`: its first
/// dash part.
fn release_of(version: &str) -> Option<&str> {
    version
        .split_once('-')
        .map(|(r, _)| r)
        .filter(|r| !r.is_empty())
}

/// The refs whose history brings each `(commit, release)` the cache lacks,
/// whatever the releases filter: the branches and tags whose tip is that
/// commit, else (the tip moved on) the first [`MAX_RELEASE_REFS`] branches
/// whose name contains its release.
fn refs_holding<'a>(
    refs: &'a [RemoteRef],
    lacking: &[(String, Option<&str>)],
) -> Vec<&'a RemoteRef> {
    let mut out = Vec::new();
    for (commit, release) in lacking {
        let tips = refs
            .iter()
            .filter(|r| r.commit.starts_with(commit.as_str()));
        let before = out.len();
        out.extend(tips);
        if let Some(rel) = release.filter(|_| out.len() == before) {
            let named = refs
                .iter()
                .filter(|r| r.kind == RefKind::Branch && r.name.contains(rel));
            out.extend(named.take(MAX_RELEASE_REFS));
        }
    }
    out
}

fn full_ref(r: &RemoteRef) -> String {
    match r.kind {
        RefKind::Branch => format!("refs/heads/{}", r.name),
        RefKind::Tag => format!("refs/tags/{}", r.name),
    }
}

/// `GET …/environments/sources?job=&filter=`.
#[derive(Debug, Serialize)]
pub struct EnvSources {
    pub repo: String,
    pub filter: String,
    pub refs: Vec<RemoteRef>,
    /// More matched than [`MAX_SOURCE_REFS`].
    pub truncated: bool,
    /// The asked `commits` the cache holds (whose change a row deploys,
    /// when the table's read came before the history fetch), by commit.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub commits: BTreeMap<String, CommitInfo>,
    pub read_at: DateTime<Utc>,
    /// A read runs behind this answer: ask again with `fresh` for its result.
    pub refreshing: bool,
}

/// A source card's list as saved ([`Saved`]).
#[derive(Serialize, Deserialize)]
struct SourceList {
    refs: Vec<RemoteRef>,
    truncated: bool,
}

/// The refs of `all` matching `filter` (the first [`MAX_SOURCE_REFS`] by
/// name descending; `true`: more matched), dated from `dates`
/// ([`git::ref_dates`]), newest first; undated last, by name.
fn listed(
    all: &[RemoteRef],
    filter: &str,
    dates: &BTreeMap<String, DateTime<Utc>>,
) -> (Vec<RemoteRef>, bool) {
    let mut refs: Vec<RemoteRef> = all
        .iter()
        .filter(|r| git::name_matches(&r.name, filter))
        .cloned()
        .collect();
    refs.sort_by(|a, b| b.name.cmp(&a.name));
    let truncated = refs.len() > MAX_SOURCE_REFS;
    refs.truncate(MAX_SOURCE_REFS);
    for r in &mut refs {
        r.date = dates.get(&full_ref(r)).copied();
    }
    refs.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| b.name.cmp(&a.name)));
    (refs, truncated)
}

/// The source card's read: the refs (`git ls-remote`, unless `known`),
/// then one fetch of the listed refs' history the cache lacks (`path`: the
/// link's source folder — the history a compare fetches, so the next
/// compare needs none) and their dates from the cache. `versions` (the
/// rows' versions, or bare source commits): the history of the refs holding
/// the source commits the cache lacks ([`refs_holding`]) rides in that
/// fetch. When it fails the list keeps the dates the cache had.
async fn read_sources(
    reader: Reader,
    repo: String,
    filter: String,
    path: Option<String>,
    versions: Vec<String>,
    known: Option<Vec<RemoteRef>>,
) -> Result<SourceList> {
    let all = match known {
        Some(all) => all,
        None => reader.refs(&repo).await?,
    };
    let dir = reader.repo_dir(&repo);
    let mut lacking = Vec::new();
    for v in &versions {
        let Some(c) = source_commit_of(&format!("-{v}")) else {
            continue;
        };
        if git::full_sha(&dir, &c).await.is_none() {
            lacking.push((c, release_of(v)));
        }
    }
    let wanted = listed(&all, &filter, &BTreeMap::new())
        .0
        .iter()
        .chain(refs_holding(&all, &lacking))
        .map(|r| (full_ref(r), r.commit.clone()))
        .collect();
    let filter_kind = history_filter(path.as_deref());
    let _ = reader.fetch(&repo, &wanted, None, Some(filter_kind)).await;
    let (refs, truncated) = listed(&all, &filter, &git::ref_dates(&dir).await);
    Ok(SourceList { refs, truncated })
}

/// The source repository's branches and tags whose name matches `filter`,
/// newest first, from the saved answer at once with a read behind it
/// ([`answer`]). The first read ever answers as soon as `ls-remote` lists
/// them (one network git), dated where the cache holds a ref, while the
/// history fetch that dates the rest runs behind. `commits` = the asked
/// `versions`' source commits the cache holds (local reads).
pub async fn sources(
    reader: &Reader,
    repo: &str,
    filter: &str,
    path: Option<&str>,
    versions: &[&str],
    fresh: bool,
) -> Result<EnvSources> {
    let at = answer_path(reader, &("sources", repo, filter, path));
    let versions: Vec<String> = versions.iter().map(|v| v.to_string()).collect();
    let dir = reader.repo_dir(repo);
    let read = |known| {
        let (repo, filter) = (repo.to_string(), filter.to_string());
        let path = path.map(String::from);
        read_sources(reader.clone(), repo, filter, path, versions.clone(), known)
    };
    let (list, read_at, refreshing) =
        if !fresh && !tokio::fs::try_exists(&at).await.unwrap_or(false) {
            let all = reader.refs(repo).await?;
            let (refs, truncated) = listed(&all, filter, &git::ref_dates(&dir).await);
            drop(refresh(at, read(Some(all))));
            (SourceList { refs, truncated }, Utc::now(), true)
        } else {
            let (saved, refreshing) = answer(at, fresh, read(None)).await?;
            (saved.body, saved.read_at, refreshing)
        };
    let held = versions
        .iter()
        .filter_map(|v| source_commit_of(&format!("-{v}")));
    let held = join_all(held.map(|c| async {
        let info = cached_commit(&dir, &c).await?;
        Some((c, info))
    }))
    .await;
    Ok(EnvSources {
        repo: repo.into(),
        filter: filter.into(),
        refs: list.refs,
        truncated: list.truncated,
        commits: held.into_iter().flatten().collect(),
        read_at,
        refreshing,
    })
}

// ---------------------------------------------------------------- saved answers

/// An answer as the daemon last read it, kept on disk beside the git cache
/// (`answers/<hash>.json`): the next request answers from it at once, after
/// a restart too, while a read runs behind it.
#[derive(Serialize, Deserialize)]
struct Saved<T> {
    read_at: DateTime<Utc>,
    body: T,
}

/// A read in flight; it lands as its saved answer's JSON.
type Flight = Shared<BoxFuture<'static, Result<Arc<String>>>>;

/// The reads in flight, by answer file: one at a time per answer.
static FLIGHTS: LazyLock<Mutex<BTreeMap<PathBuf, Flight>>> = LazyLock::new(Default::default);

/// Where the answer for `key` (what it answers: the link, the filter…) is saved.
fn answer_path(reader: &Reader, key: &impl Serialize) -> PathBuf {
    let key = serde_json::to_vec(key).unwrap_or_default();
    let hash = hex::encode(Sha256::digest(&key));
    reader
        .root
        .join("answers")
        .join(format!("{}.json", &hash[..16]))
}

async fn load<T: DeserializeOwned>(at: &FsPath) -> Option<Saved<T>> {
    serde_json::from_slice(&tokio::fs::read(at).await.ok()?).ok()
}

/// The read that refreshes the answer at `at`: the one in flight, else
/// `read` started now on a task of its own, so it lands and is saved
/// whoever waits for it (a cache that cannot be written still answers).
fn refresh<T, F>(at: PathBuf, read: F) -> Flight
where
    T: Serialize + Send + 'static,
    F: Future<Output = Result<T>> + Send + 'static,
{
    let mut flights = FLIGHTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = flights.get(&at) {
        return f.clone();
    }
    let key = at.clone();
    let task = tokio::spawn(async move {
        let saved = async {
            let body = read.await?;
            let text = to_json(&Saved {
                read_at: Utc::now(),
                body,
            })?;
            let tmp = key.with_extension("tmp");
            let write = async {
                tokio::fs::create_dir_all(key.parent().unwrap_or(&key)).await?;
                tokio::fs::write(&tmp, &text).await?;
                tokio::fs::rename(&tmp, &key).await
            };
            if let Err(e) = write.await {
                tracing::warn!("save {}: {e}", key.display());
            }
            Ok(Arc::new(text))
        }
        .await;
        FLIGHTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        saved
    });
    let flight = async move { task.await.map_err(|e| Error::Internal(e.to_string()))? }
        .boxed()
        .shared();
    flights.insert(at, flight.clone());
    flight
}

/// The answer saved at `at` at once, with `read` refreshing it behind
/// (`true`: refreshing); with `fresh`, or nothing saved yet, the read's
/// own answer, joining the one in flight.
async fn answer<T, F>(at: PathBuf, fresh: bool, read: F) -> Result<(Saved<T>, bool)>
where
    T: Serialize + DeserializeOwned + Send + 'static,
    F: Future<Output = Result<T>> + Send + 'static,
{
    if !fresh {
        if let Some(saved) = load(&at).await {
            drop(refresh(at, read));
            return Ok((saved, true));
        }
    }
    let text = refresh(at, read).await?;
    let saved = serde_json::from_str(&text).map_err(|e| Error::Internal(e.to_string()))?;
    Ok((saved, false))
}

// ---------------------------------------------------------------- routes

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new()
        .route("/jenkins/controllers/{id}/env-config", get(get_config))
        .route(
            "/jenkins/controllers/{id}/env-presets",
            axum::routing::put(put_presets).delete(delete_presets),
        )
        .route(
            "/jenkins/controllers/{id}/env-link",
            axum::routing::put(put_link).delete(delete_link),
        )
        .route(
            "/jenkins/controllers/{id}/environments",
            get(get_environments),
        )
        .route(
            "/jenkins/controllers/{id}/environments/compare",
            get(get_compare),
        )
        .route(
            "/jenkins/controllers/{id}/environments/sources",
            get(get_sources),
        )
}

/// `GET …/env-config`.
#[derive(Debug, Serialize)]
pub struct EnvConfig {
    pub presets: Option<PresetSet>,
    /// Linked jobs by full name. A job absent here has no Environments tab.
    pub links: BTreeMap<String, JobLink>,
}

#[derive(Deserialize)]
struct JobQ {
    job: String,
}

#[derive(Deserialize)]
struct CompareQ {
    job: String,
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct SourcesQ {
    job: String,
    filter: Option<String>,
    /// Comma-separated versions (or bare source commits) whose source commits
    /// the read fetches and names from the cache ([`sources`]).
    commits: Option<String>,
}

/// GET …/env-config — ci:View
async fn get_config(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
) -> ApiResult<Json<EnvConfig>> {
    let pool = ctx.pool();
    controllers::get(&pool, &id).await?;
    Ok(Json(EnvConfig {
        presets: load_presets(&pool, &id).await?,
        links: load_links(&pool, &id).await?,
    }))
}

/// PUT …/env-presets — ci:Edit, a person only.
async fn put_presets(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Json(mut set): Json<PresetSet>,
) -> ApiResult<Json<PresetSet>> {
    person_only()?;
    controllers::get(&ctx.pool(), &id).await?;
    set.deploy_repo = set.deploy_repo.trim().into();
    set.version_file = set.version_file.trim().into();
    set.version_key = set.version_key.trim().into();
    check_presets(&set)?;
    sqlx::query(
        "INSERT INTO jenkins_env_presets (controller_id, body, updated_by, updated_at) VALUES (?,?,?,?) \
         ON CONFLICT(controller_id) DO UPDATE SET body = excluded.body, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
    )
    .bind(&id)
    .bind(to_json(&set)?)
    .bind(&user.id)
    .bind(fmt(Utc::now()))
    .execute(&ctx.pool())
    .await
    .map_err(dberr("save environment presets"))?;
    crate::http::audit(
        ctx.as_ref(),
        &user,
        "env_presets_update",
        &id,
        json!({ "deploy_repo": set.deploy_repo, "presets": set.presets.len() }),
    )
    .await;
    Ok(Json(set))
}

/// DELETE …/env-presets — ci:Edit, a person only → 204.
async fn delete_presets(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
) -> ApiResult<StatusCode> {
    person_only()?;
    sqlx::query("DELETE FROM jenkins_env_presets WHERE controller_id = ?")
        .bind(&id)
        .execute(&ctx.pool())
        .await
        .map_err(dberr("delete environment presets"))?;
    crate::http::audit(ctx.as_ref(), &user, "env_presets_delete", &id, json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

/// PUT …/env-link?job= — ci:Edit, a person only. The link must resolve
/// against the saved presets.
async fn put_link(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<JobQ>,
    Json(link): Json<JobLink>,
) -> ApiResult<Json<ResolvedLink>> {
    person_only()?;
    let job = q.job.trim();
    if job.is_empty() {
        return Err(invalid("job is required").into());
    }
    let pool = ctx.pool();
    controllers::get(&pool, &id).await?;
    let resolved = resolve(load_presets(&pool, &id).await?.as_ref(), &link)?;
    sqlx::query(
        "INSERT INTO jenkins_job_links (controller_id, job, body, updated_by, updated_at) VALUES (?,?,?,?,?) \
         ON CONFLICT(controller_id, job) DO UPDATE SET body = excluded.body, updated_by = excluded.updated_by, updated_at = excluded.updated_at",
    )
    .bind(&id)
    .bind(job)
    .bind(to_json(&link)?)
    .bind(&user.id)
    .bind(fmt(Utc::now()))
    .execute(&pool)
    .await
    .map_err(dberr("save job link"))?;
    crate::http::audit(
        ctx.as_ref(),
        &user,
        "env_link_update",
        &id,
        json!({ "job": job, "deploy_repo": resolved.deploy_repo }),
    )
    .await;
    Ok(Json(resolved))
}

/// DELETE …/env-link?job= — ci:Edit, a person only → 204.
async fn delete_link(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Extension(AuthUser(user)): Extension<AuthUser>,
    Path(id): Path<Id>,
    Query(q): Query<JobQ>,
) -> ApiResult<StatusCode> {
    person_only()?;
    sqlx::query("DELETE FROM jenkins_job_links WHERE controller_id = ? AND job = ?")
        .bind(&id)
        .bind(q.job.trim())
        .execute(&ctx.pool())
        .await
        .map_err(dberr("delete job link"))?;
    crate::http::audit(
        ctx.as_ref(),
        &user,
        "env_link_delete",
        &id,
        json!({ "job": q.job }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// GET …/environments?job= — ci:View (behind `otto.ci_environments`).
async fn get_environments(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<JobQ>,
) -> ApiResult<Json<Environments>> {
    let link = linked(&ctx.pool(), &id, &q.job).await?;
    let reader = Reader::new(ctx.data_dir());
    let wait = Reading::now() != Reading::Kept;
    Ok(Json(environments(&reader, q.job, link, wait).await?))
}

/// GET …/environments/compare?job=&from=&to= — ci:View
async fn get_compare(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<CompareQ>,
) -> ApiResult<Json<EnvCompare>> {
    let link = linked(&ctx.pool(), &id, &q.job).await?;
    let reader = Reader::new(ctx.data_dir());
    Ok(Json(compare(&reader, &link, &q.from, &q.to).await?))
}

/// GET …/environments/sources?job=&filter= — ci:View. `filter` absent =
/// the link's releases filter.
async fn get_sources(
    State(ctx): State<Arc<dyn JenkinsCtx>>,
    Path(id): Path<Id>,
    Query(q): Query<SourcesQ>,
) -> ApiResult<Json<EnvSources>> {
    let link = linked(&ctx.pool(), &id, &q.job).await?;
    let repo = link
        .source_repo
        .ok_or_else(|| invalid("No source repository is linked to this job."))?;
    let filter = q.filter.unwrap_or(link.releases_filter);
    let reader = Reader::new(ctx.data_dir());
    let path = link.source_path.as_deref();
    let versions: Vec<&str> = q
        .commits
        .iter()
        .flat_map(|c| c.split(','))
        .take(MAX_SOURCE_REFS)
        .collect();
    let wait = Reading::now() != Reading::Kept;
    Ok(Json(
        sources(&reader, &repo, filter.trim(), path, &versions, wait).await?,
    ))
}

#[cfg(test)]
mod version_from_subject_tests {
    use super::version_from_subject;

    #[test]
    fn unicode_case_fold_prefix_never_panics_or_misaligns() {
        assert_eq!(
            version_from_subject("İSTANBUL svc ver: 1.2.3").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(version_from_subject("İ ver:"), None);
        assert_eq!(version_from_subject("İ ver: 🚀").as_deref(), Some("🚀"));
    }
}
