//! Where an item works: a repository registered in its workspace, or a
//! folder a signed-in person picked on this Mac. Also the repository picker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use otto_core::domain::{Capability, Feature, Repo, SCRATCH_WORKSPACE_ID, User, WorkspaceRole};
use otto_core::{Error, Id, Result, paths, secret_paths};
use otto_flows::factory_hooks::{self as hooks, Reach};
use otto_state::{GrantsRepo, WorkspacesRepo};

use crate::service::Factory;
use crate::types::*;

/// A folder with more repositories than this is not one piece of work.
const MAX_NESTED: usize = 20;

/// Who asks, as far as places and starts care.
#[derive(Clone, Copy)]
pub struct Asker<'a> {
    pub user: &'a User,
    /// A person at this Mac.
    pub person: bool,
    /// A signed-in person's own credential (a paired phone's included).
    pub human: bool,
}

/// Where an item works.
#[derive(Debug, Clone)]
pub struct Place {
    /// Canonical; what the run gets as its folder.
    pub cwd: String,
    pub name: String,
    /// Its registration, here or (for `picked`) in another workspace the
    /// person can open.
    pub repo: Option<Repo>,
    /// A Git work tree the person picked that is registered nowhere yet.
    pub register: Option<String>,
    /// The canonical folder this item may work in because the person picked
    /// it: outside Git, or a repository whose home is another workspace.
    pub picked: Option<String>,
    /// Outside Git: the folder itself.
    pub folder: Option<String>,
    /// Outside Git: the repositories in it.
    pub nested: Vec<String>,
}

fn name_of(path: &str) -> String {
    (Path::new(path).file_name()).map_or_else(|| path.into(), |n| n.to_string_lossy().into_owned())
}

/// Why agents may not be sent to work in `canonical`, for anyone: a system
/// folder, the home folder, or one that is, holds or lies in a place with
/// secrets.
fn refusal(canonical: &Path) -> Option<String> {
    let shown = canonical.display();
    if paths::is_broad_non_project_root(canonical) {
        return Some(format!(
            "{shown} is not one project; pick a folder inside it"
        ));
    }
    if secret_paths::in_protected_dir(canonical)
        || secret_paths::is_denied_file(canonical)
        || secret_paths::contains_protected_dir(canonical).is_some()
    {
        return Some(format!("{shown} holds credentials or Otto's own state"));
    }
    None
}

impl Factory {
    /// The `/fs/browse` rule: root, or Agents/Edit (and never an agent).
    async fn may_browse(&self, who: Asker<'_>) -> Result<bool> {
        Ok(who.human && self.may(who.user, Feature::Agents).await?)
    }

    async fn may(&self, user: &User, feature: Feature) -> Result<bool> {
        let grants = GrantsRepo::new(self.ctx.pool());
        Ok(user.is_root || grants.capability_of(user, feature).await? >= Capability::Edit)
    }

    /// A folder a person named, canonical: it exists, they may browse it and
    /// agents may work in it.
    async fn picked_folder(&self, who: Asker<'_>, path: &str) -> Result<PathBuf> {
        if !who.human {
            return Err(Error::Forbidden(
                "only a signed-in person can pick a folder on this Mac".into(),
            ));
        }
        if !self.may_browse(who).await? {
            return Err(Error::Forbidden("you cannot browse folders here".into()));
        }
        let path = paths::expand_home_strict(path.trim()).map_err(Error::Invalid)?;
        if !path.is_absolute() {
            return Err(Error::Invalid(
                "`path` must be absolute or start with ~".into(),
            ));
        }
        let shown = path.display().to_string();
        let checked = tokio::task::spawn_blocking(move || {
            let canonical = path.canonicalize().ok().filter(|p| p.is_dir())?;
            let refused = refusal(&canonical);
            Some((canonical, refused))
        });
        let checked = checked
            .await
            .map_err(|e| Error::Internal(format!("checking a folder: {e}")))?;
        match checked {
            None => Err(Error::Invalid(format!("no folder at {shown}"))),
            Some((_, Some(reason))) => Err(Error::Forbidden(reason)),
            Some((canonical, None)) => Ok(canonical),
        }
    }

    /// Where a create or a preview with `repo_id` or `path` would work. Only
    /// looks: a picked repository is registered by [`Self::settle_place`].
    pub(crate) async fn place(
        &self,
        who: Asker<'_>,
        wid: &Id,
        repo_id: Option<&str>,
        path: Option<&str>,
    ) -> Result<Option<Place>> {
        let some = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let git = (self.ctx.flows_ctx().git())
            .ok_or_else(|| Error::Conflict("repositories are not available here".into()))?;
        match (some(repo_id), some(path)) {
            (Some(_), Some(_)) => Err(Error::Invalid("give `repo_id` or `path`, not both".into())),
            (None, None) => Ok(None),
            (Some(id), None) => {
                let repo = git.store().get_repo(&id).await?;
                if &repo.workspace_id != wid {
                    return Err(Error::NotFound("repository".into()));
                }
                let reach = Reach {
                    registered: who.human,
                    picked: None,
                };
                let cwd = hooks::checkout_scope(self.flows(), wid, &repo.path, &reach).await?;
                Ok(Some(Place {
                    cwd,
                    name: repo.name.clone(),
                    repo: Some(repo),
                    register: None,
                    picked: None,
                    folder: None,
                    nested: Vec::new(),
                }))
            }
            (None, Some(path)) => {
                let folder = self.picked_folder(who, &path).await?;
                let folder = (folder.into_os_string().into_string())
                    .map_err(|_| Error::Invalid("the folder's path must be UTF-8".into()))?;
                // The start's rule (never a `.git`), with this very pick.
                let reach = Reach {
                    registered: true,
                    picked: Some(&folder),
                };
                let cwd = hooks::checkout_scope(self.flows(), wid, &folder, &reach).await?;
                let facts = hooks::folder_facts(self.flows(), &cwd).await?;
                let Some(root) = facts.root else {
                    if facts.nested.len() > MAX_NESTED {
                        return Err(Error::Invalid(format!(
                            "{} repositories lie in this folder; pick one of them",
                            facts.nested.len()
                        )));
                    }
                    return Ok(Some(Place {
                        name: name_of(&cwd),
                        folder: Some(cwd.clone()),
                        picked: Some(cwd.clone()),
                        cwd,
                        repo: None,
                        register: None,
                        nested: facts.nested,
                    }));
                };
                // The folder may lie deep in the work tree: the same rules
                // hold for its root, which is what gets registered.
                let top = self.picked_folder(who, &root).await?;
                let root = top.to_string_lossy().into_owned();
                let known = git.store().get_repo_by_path(&root).await?;
                if known.is_none() && !self.may(who.user, Feature::Git).await? {
                    return Err(Error::Forbidden(
                        "this repository is not in Otto yet, and you cannot add repositories"
                            .into(),
                    ));
                }
                let mut place = Place {
                    name: name_of(&root),
                    register: known.is_none().then(|| root.clone()),
                    cwd: root,
                    repo: None,
                    picked: None,
                    folder: None,
                    nested: Vec::new(),
                };
                if let Some(repo) = known {
                    self.at_home(who, wid, &mut place, repo).await;
                }
                Ok(Some(place))
            }
        }
    }

    /// Register a picked repository Otto does not know yet in the workspace
    /// (what adding it there by hand does).
    pub(crate) async fn settle_place(
        &self,
        who: Asker<'_>,
        wid: &Id,
        mut place: Place,
    ) -> Result<Place> {
        let Some(root) = place.register.take() else {
            return Ok(place);
        };
        let git = (self.ctx.flows_ctx().git())
            .ok_or_else(|| Error::Conflict("repositories are not available here".into()))?;
        let repo = otto_git::http::register_local_repo(git, who.user, wid, &root).await?;
        if &repo.workspace_id == wid {
            let _ = (self.ctx.events()).send(otto_core::event::Event::ResourceChanged {
                kind: "repo".into(),
                op: otto_core::event::ResourceOp::Created,
                workspace_id: Some(wid.clone()),
                id: Some(repo.id.clone()),
                user_id: None,
                origin: None,
            });
        }
        self.at_home(who, wid, &mut place, repo).await;
        Ok(place)
    }

    /// Put the picked repository's registration on `place`. A checkout is
    /// registered in one workspace only: with another home it stays there,
    /// and this item works in it on the strength of the person's pick.
    async fn at_home(&self, who: Asker<'_>, wid: &Id, place: &mut Place, repo: Repo) {
        let here = &repo.workspace_id == wid;
        if !here {
            place.picked = Some(place.cwd.clone());
            let roles = self.ctx.flows_ctx().roles();
            let viewer = roles.check(who.user, &repo.workspace_id, WorkspaceRole::Viewer);
            if viewer.await.is_err() {
                return;
            }
        }
        place.name = repo.name.clone();
        place.repo = Some(repo);
    }

    /// The extra folders to search, as saved: canonical, and each one the
    /// person may browse.
    pub(crate) async fn scan_roots(&self, who: Asker<'_>, roots: &[String]) -> Result<Vec<String>> {
        if roots.len() > 20 {
            return Err(Error::Invalid("at most 20 extra folders".into()));
        }
        let mut out: Vec<String> = Vec::new();
        for root in roots.iter().filter(|r| !r.trim().is_empty()) {
            let path = paths::expand_home_strict(root.trim()).map_err(Error::Invalid)?;
            let home = secret_paths::home_dir().is_some_and(|h| h == path);
            let path = if home {
                // Searched (secrets and hidden folders left out), though no
                // agent may work in it as a whole.
                path
            } else {
                self.picked_folder(who, root).await?
            };
            let path = path.to_string_lossy().into_owned();
            if !out.contains(&path) {
                out.push(path);
            }
        }
        Ok(out)
    }

    /// The repositories a person can pick for an item of workspace `wid`.
    pub async fn repos(
        &self,
        who: Asker<'_>,
        wid: &Id,
        q: &str,
        limit: usize,
    ) -> Result<FactoryRepos> {
        let git = (self.ctx.flows_ctx().git())
            .ok_or_else(|| Error::Conflict("repositories are not available here".into()))?;
        let workspaces = WorkspacesRepo::new(self.ctx.pool());
        let mut listed: Vec<FactoryRepo> = Vec::new();
        let entry = |repo: Repo, source, workspace: Option<&String>| FactoryRepo {
            id: (source == RepoSource::Workspace).then_some(repo.id),
            name: repo.name,
            path: repo.path,
            source,
            workspace_name: workspace.cloned(),
            last_used_at: None,
        };
        let names: HashMap<Id, String> = (workspaces.list_active(false).await?.into_iter())
            .map(|w| (w.id, w.name))
            .collect();
        for repo in git.store().list_repos(wid).await? {
            listed.push(entry(repo, RepoSource::Workspace, names.get(wid)));
        }
        let browse = self.may_browse(who).await?;
        // An agent's credential sees its own workspace only.
        if who.human {
            let seen = workspaces
                .ids_for_role(who.user, WorkspaceRole::Viewer)
                .await?;
            let seen: HashSet<Id> = seen.into_iter().collect();
            for repo in git.store().list_all_repos().await? {
                let other = &repo.workspace_id != wid
                    && repo.workspace_id != SCRATCH_WORKSPACE_ID
                    && seen.contains(&repo.workspace_id);
                if let (true, Some(name)) = (other, names.get(&repo.workspace_id)) {
                    let name = name.clone();
                    listed.push(entry(repo, RepoSource::OtherWorkspace, Some(&name)));
                }
            }
        }
        // One entry per folder, the workspace's own first; a folder that is
        // gone is left out.
        let mut listed = tokio::task::spawn_blocking(move || {
            let mut seen = HashSet::new();
            listed.retain_mut(|r| {
                let Ok(path) = Path::new(&r.path).canonicalize() else {
                    return false;
                };
                r.path = path.to_string_lossy().into_owned();
                path.is_dir() && seen.insert(path)
            });
            listed
        })
        .await
        .map_err(|e| Error::Internal(format!("listing repositories: {e}")))?;
        let (mut roots, mut truncated) = (Vec::new(), false);
        if browse {
            roots = self.search_roots(wid, &listed).await?;
            let found = self.scanner.find(roots.clone()).await;
            truncated = found.truncated;
            let known: HashSet<String> = listed.iter().map(|r| r.path.clone()).collect();
            for path in &found.repos {
                let path = path.to_string_lossy().into_owned();
                if !known.contains(&path) {
                    listed.push(FactoryRepo {
                        id: None,
                        name: name_of(&path),
                        path,
                        source: RepoSource::Disk,
                        workspace_name: None,
                        last_used_at: None,
                    });
                }
            }
        }
        let used: HashMap<_, _> = self.store.last_used().await?.into_iter().collect();
        for r in &mut listed {
            r.last_used_at = used.get(&r.path).copied();
        }
        let q = q.trim().to_lowercase();
        if !q.is_empty() {
            let has = |text: &str| text.to_lowercase().contains(&q);
            listed.retain(|r| has(&r.name) || has(&r.path));
        }
        listed.sort_by_cached_key(|r| {
            (
                std::cmp::Reverse(r.last_used_at),
                r.source,
                r.name.to_lowercase(),
                r.path.clone(),
            )
        });
        truncated |= listed.len() > limit;
        listed.truncate(limit);
        Ok(FactoryRepos {
            repos: listed,
            scanning: false,
            truncated,
            roots: (roots.iter())
                .map(|r| r.to_string_lossy().into_owned())
                .collect(),
        })
    }

    /// The folders searched on disk: the workspace's own, the ones holding a
    /// known repository, and the extra ones from the settings.
    async fn search_roots(&self, wid: &Id, listed: &[FactoryRepo]) -> Result<Vec<PathBuf>> {
        let root = WorkspacesRepo::new(self.ctx.pool())
            .get(wid)
            .await?
            .root_path;
        let extra = self.store.settings(wid).await?.scan_roots;
        let parents: Vec<PathBuf> = (listed.iter())
            .filter_map(|r| Path::new(&r.path).parent().map(Path::to_path_buf))
            .collect();
        let resolve = move || {
            let home = secret_paths::home_dir().and_then(|h| h.canonicalize().ok());
            let mut roots: Vec<PathBuf> = std::iter::once(PathBuf::from(root))
                .chain(parents)
                .chain(extra.into_iter().map(PathBuf::from))
                .filter_map(|p| p.canonicalize().ok())
                // `/tmp`, `/Users`, … are not somewhere people keep projects;
                // the home folder is.
                .filter(|p| home.as_ref() == Some(p) || !paths::is_broad_non_project_root(p))
                .filter(|p| p.is_dir() && !secret_paths::in_protected_dir(p))
                .collect();
            roots.sort();
            roots.dedup();
            roots
        };
        tokio::task::spawn_blocking(resolve)
            .await
            .map_err(|e| Error::Internal(format!("resolving the searched folders: {e}")))
    }
}
