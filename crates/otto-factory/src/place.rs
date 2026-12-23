//! Where an item works: a repository registered in its workspace, or a
//! folder a signed-in person picked on this Mac. Also the repository picker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use otto_core::api::BranchInfo;
use otto_core::domain::{Capability, Feature, Repo, SCRATCH_WORKSPACE_ID, User, WorkspaceRole};
use otto_core::{Error, Id, Result, paths, secret_paths};
use otto_flows::factory_hooks::{self as hooks, Reach};
use otto_state::{GrantsRepo, WorkspacesRepo};

use crate::scan::Search;
use crate::service::Factory;
use crate::types::*;

/// The most branches the picker lists of one repository, and its wait.
const MAX_BRANCHES: usize = 2_000;
const BRANCHES_WAIT: Duration = Duration::from_secs(10);
/// How long the known repositories' folders are looked at.
const CHECK_WAIT: Duration = Duration::from_secs(3);
/// The repositories a run's plan may choose from, and how long its start
/// waits for the search that finds them.
const MAX_CANDIDATES: usize = 2_000;
const SCAN_WAIT: Duration = Duration::from_secs(20);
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
            let refused = hooks::refused_folder(&canonical);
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
        let mut listed = still_there(listed).await;
        let mut searched = None;
        if browse {
            let search = self.search_of(who, wid, &listed).await?;
            let answer = self.scanner.find(search).await;
            let known: HashSet<String> = listed.iter().map(|r| r.path.clone()).collect();
            for path in &answer.found.repos {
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
            searched = Some(answer);
        }
        let used: HashMap<_, _> = self.store.last_used().await?.into_iter().collect();
        for r in &mut listed {
            r.last_used_at = used.get(&r.path).copied();
        }
        let words = Words::of(q);
        let mut ranked: Vec<(u8, FactoryRepo)> = (listed.into_iter())
            .filter_map(|r| words.rank(&r.name, &r.path).map(|rank| (rank, r)))
            .collect();
        ranked.sort_by_cached_key(|(rank, r)| {
            (
                *rank,
                std::cmp::Reverse(r.last_used_at),
                r.source,
                r.name.to_lowercase(),
                r.path.clone(),
            )
        });
        let cut = ranked.len() > limit;
        ranked.truncate(limit);
        let shown = |paths: &[PathBuf]| -> Vec<String> {
            (paths.iter())
                .map(|r| r.to_string_lossy().into_owned())
                .collect()
        };
        let found = searched.as_ref().map(|a| a.found.as_ref());
        Ok(FactoryRepos {
            repos: ranked.into_iter().map(|(_, r)| r).collect(),
            scanning: searched.as_ref().is_some_and(|a| a.scanning),
            truncated: cut || found.is_some_and(|f| f.truncated),
            roots: found.map(|f| shown(&f.roots)).unwrap_or_default(),
            not_searched: found.map(|f| shown(&f.guarded)).unwrap_or_default(),
        })
    }

    /// The repositories the plan of an item that starts for `who` may add:
    /// the ones they could pick for it themselves. `None` for an agent's item,
    /// whose run keeps to what an agent may start in.
    pub(crate) async fn candidates(
        &self,
        who: Asker<'_>,
        wid: &Id,
    ) -> Result<Option<Vec<hooks::RepoCandidate>>> {
        if !who.human {
            return Ok(None);
        }
        let started = tokio::time::Instant::now();
        let found = loop {
            let found = self.repos(who, wid, "", MAX_CANDIDATES).await?;
            // The first search of the disk may still run; what it found by
            // then is enough.
            if !found.scanning || started.elapsed() > SCAN_WAIT {
                break found.repos;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        // One registered elsewhere is picked by its folder, one registered
        // nowhere is registered by the pick.
        let browse = self.may_browse(who).await?;
        let register = browse && self.may(who.user, Feature::Git).await?;
        let own = |r: &FactoryRepo| match r.source {
            RepoSource::Workspace => true,
            RepoSource::OtherWorkspace => browse,
            RepoSource::Disk => register,
        };
        let found = found.into_iter().filter(own);
        Ok(Some(
            found
                .map(|r| hooks::RepoCandidate {
                    name: r.name,
                    path: r.path,
                })
                .collect(),
        ))
    }

    /// Where to search the disk: the workspace's folder, the ones holding a
    /// known repository and the extra ones from the settings. For a person at
    /// this Mac also the folders of the other workspaces they can open, and
    /// the home folder.
    async fn search_of(&self, who: Asker<'_>, wid: &Id, listed: &[FactoryRepo]) -> Result<Search> {
        let workspaces = WorkspacesRepo::new(self.ctx.pool());
        let home = match FAKE_HOME.get() {
            Some(home) => Some(home.clone()),
            None => secret_paths::home_dir(),
        };
        let mut roots = vec![PathBuf::from(workspaces.get(wid).await?.root_path)];
        roots.extend(
            (listed.iter()).filter_map(|r| Path::new(&r.path).parent().map(Path::to_path_buf)),
        );
        if who.person {
            let seen = workspaces
                .ids_for_role(who.user, WorkspaceRole::Viewer)
                .await?;
            let seen: HashSet<Id> = seen.into_iter().collect();
            let all = workspaces.list_active(false).await?;
            roots.extend(
                (all.into_iter())
                    .filter(|w| w.id != SCRATCH_WORKSPACE_ID && seen.contains(&w.id))
                    .map(|w| PathBuf::from(w.root_path)),
            );
            roots.extend(home.clone());
        }
        roots.sort();
        roots.dedup();
        let named = self.store.settings(wid).await?.scan_roots;
        Ok(Search {
            roots,
            named: named.into_iter().map(PathBuf::from).collect(),
            home,
            skip: vec![hooks::worktrees_dir(self.flows()).to_path_buf()],
        })
    }

    /// The branches of the repository that holds `path`, for a person who has
    /// not registered it. The folder rules are a create's; nothing is written.
    pub async fn branches(&self, who: Asker<'_>, wid: &Id, path: &str) -> Result<Vec<BranchInfo>> {
        let place = self.place(who, wid, None, Some(path)).await?;
        let place = place.ok_or_else(|| Error::Invalid("`path` names no folder".into()))?;
        if let Some(folder) = place.folder {
            return Err(Error::Invalid(format!(
                "{folder} is not in Git, so it has no branches"
            )));
        }
        let git = otto_git::local::LocalGit::new(&place.cwd);
        let mut branches = tokio::time::timeout(BRANCHES_WAIT, git.branches())
            .await
            .map_err(|_| Error::Upstream(format!("Git did not answer in {}", place.cwd)))??;
        if branches.len() > MAX_BRANCHES {
            branches.sort_by_key(|b| !b.is_current);
            branches.truncate(MAX_BRANCHES);
        }
        Ok(branches)
    }
}

/// Another home folder for the tests' searches, which must not walk the real
/// one of whoever runs them.
static FAKE_HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[doc(hidden)]
pub fn search_home_for_tests(home: PathBuf) {
    let _ = FAKE_HOME.set(home);
}

/// One entry per folder, the first one's; a folder that is gone is left out.
/// One on another volume is taken as it is stored: asking a dead mount hangs.
async fn still_there(listed: Vec<FactoryRepo>) -> Vec<FactoryRepo> {
    let stored = listed.clone();
    let check = tokio::task::spawn_blocking(move || {
        let mut listed = listed;
        let mut seen = HashSet::new();
        listed.retain_mut(|r| {
            let path = PathBuf::from(&r.path);
            if crate::scan::on_other_volume(&path) {
                return seen.insert(path);
            }
            let Ok(path) = path.canonicalize() else {
                return false;
            };
            r.path = path.to_string_lossy().into_owned();
            path.is_dir() && seen.insert(path)
        });
        listed
    });
    match tokio::time::timeout(CHECK_WAIT, check).await {
        Ok(Ok(listed)) => listed,
        _ => stored,
    }
}

/// The words of a search, in lower case.
struct Words(Vec<String>);

impl Words {
    fn of(q: &str) -> Self {
        Self(q.split_whitespace().map(str::to_lowercase).collect())
    }

    /// How well a repository matches, best first: its name starts with one of
    /// the words and has them all, has them all, has some, or only its path
    /// does. `None` when a word is in neither.
    fn rank(&self, name: &str, path: &str) -> Option<u8> {
        let name = name.to_lowercase();
        let path = path.to_lowercase();
        // `/Users/me` is in every path: only a word that is a path sees it.
        let home = secret_paths::home_dir().map(|h| h.to_string_lossy().to_lowercase());
        let below = (home.as_deref()).and_then(|h| path.strip_prefix(h));
        let below = below.unwrap_or(&path);
        let has = |w: &String| {
            name.contains(w) || below.contains(w) || (w.contains('/') && path.contains(w))
        };
        if !self.0.iter().all(has) {
            return None;
        }
        let in_name = self.0.iter().filter(|w| name.contains(*w)).count();
        let starts = self.0.iter().any(|w| name.starts_with(w));
        Some(match in_name {
            n if n == self.0.len() && (starts || n == 0) => 0,
            n if n == self.0.len() => 1,
            0 => 3,
            _ => 2,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_match_in_any_order_and_the_name_counts_more() {
        let repos = [
            ("payments", "/w/checkout/gate/payments"),
            ("my-gate-checkout", "/w/my-gate-checkout"),
            ("gate", "/w/checkout/gate"),
            ("checkout-gate", "/w/checkout-gate"),
            ("checkout", "/w/checkout"),
        ];
        let find = |q: &str| {
            let words = Words::of(q);
            let mut hits: Vec<(u8, &str)> = (repos.iter())
                .filter_map(|(name, path)| Some((words.rank(name, path)?, *name)))
                .collect();
            hits.sort();
            hits.into_iter().map(|(_, name)| name).collect::<Vec<_>>()
        };
        let both = ["checkout-gate", "my-gate-checkout", "gate", "payments"];
        assert_eq!(find("checkout gate"), both);
        assert_eq!(find("  GATE   Checkout "), both);
        assert_eq!(find("/w/checkout-gate"), ["checkout-gate"]);
        assert_eq!(find("checkout zebra"), Vec::<&str>::new());
        assert_eq!(find("").len(), repos.len());
    }
}
