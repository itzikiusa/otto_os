//! Repositories a run's plan adds to the one a person picked
//! (`planner_picks_repos`): the turn that chooses them before any worktree is
//! cut, and what every later addition is held to as well.
//!
//! An agent names repositories; the server decides. A pick must be one of the
//! candidates stored with the run at its start (what who asked may already
//! work in), be the very folder it was then, its own Git root and have a
//! commit. Anything else is left out with a note, never an error.

use std::path::{Path, PathBuf};

use chrono::Utc;
use otto_core::{Result, cancel_signal::CancelSignal, new_id};
use serde::{Deserialize, Serialize};

use super::agents::Call;
use super::{RECORD_STEP, Receipt, Repo, RepoCheckpoint, Stage, enter, null_as_default};
use crate::service::{FlowsService, RepoCandidate};
use crate::token_opt::{clip, git, git_root};
use crate::types::*;

/// The checkpoint of the repositories a run's plan may add.
pub(crate) const CANDIDATES: &str = "repo-candidates";
/// The job of the turn that chooses the first ones.
pub(crate) const JOB: &str = "repositories";
/// The folder, beside the run's worktrees, that turn reads.
pub(crate) const READING: &str = "reading";
/// Repositories a run may have besides the picked one.
pub(crate) const MAX_ADDED: usize = 12;
/// Candidates a prompt lists.
const LISTED: usize = 500;

/// Whether the plan of a run with `config` may name more repositories. A
/// run that reads, measures one repository or first records how it behaves
/// stays with the one it has.
pub(crate) fn picks(config: &FlowPresetConfig) -> bool {
    config.planner_picks_repos
        && !config.read_only
        && !config.keep_only_measured_wins
        && !config.explore_on_miss
        && config.security.is_none()
        && !(config.steps.iter()).any(|s| s.enabled && s.key == RECORD_STEP)
}

/// A repository an agent asks for.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct RepoDraft {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) path: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) reason: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) work: String,
}

/// `command`, written for a repository, run from the folder that holds it
/// as `name`.
pub(crate) fn in_repo(name: &str, command: &str) -> String {
    let command = command.trim();
    if let Some((cd, rest)) = command.split_once("&&")
        && let Some(dir) = cd.trim().strip_prefix("cd ")
    {
        let dir = dir.trim().trim_matches(['"', '\'']);
        return match dir.trim_start_matches("./").trim_end_matches('/') {
            _ if dir.starts_with('/') => command.to_string(),
            "" | "." => format!("cd {name} && {}", rest.trim()),
            dir => format!("cd {name}/{dir} && {}", rest.trim()),
        };
    }
    format!("cd {name} && {command}")
}

/// Whether `command` already says it works in folder `name`.
fn names(name: &str, command: &str) -> bool {
    let mut into = false;
    command.split_whitespace().any(|word| {
        let path = word.rsplit('=').next().unwrap_or(word);
        let path = path.trim_matches(['"', '\'']).trim_start_matches("./");
        let rest = path.strip_prefix(name);
        let here = rest.is_some_and(|r| r.starts_with('/') || (r.is_empty() && into));
        into = matches!(word, "cd" | "-C" | "--prefix" | "--cwd" | "--dir");
        here
    })
}

/// The folder a repository at `path` gets in a run that already has `taken`:
/// its own folder's name, fit for a command line and unlike any other's (a
/// Mac's disk does not tell upper from lower case).
pub(crate) fn folder_name<'a>(path: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let own = (Path::new(path).file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clean: String = (own.chars())
        .map(|c| match c {
            c if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') => c,
            _ => '-',
        })
        .collect();
    let clean = match clean.trim_start_matches(['.', '-']) {
        "" => "repo",
        name => name,
    };
    let free = |name: &str| (taken.clone()).all(|t| t.to_lowercase() != name.to_lowercase());
    if free(clean) {
        return clean.to_string();
    }
    (2..)
        .map(|n| format!("{clean}-{n}"))
        .find(|name| free(name))
        .unwrap_or_default()
}

impl RepoCheckpoint {
    /// The only repository's folder: `""` when the flow folder is inside it.
    pub(crate) fn only(&self) -> Option<&str> {
        let mut rels = self.repos.keys();
        rels.next()
            .filter(|_| rels.next().is_none())
            .map(String::as_str)
    }

    /// The folder of a run's only repository when more may join it: what an
    /// agent or a person wrote without that folder means it.
    pub(crate) fn home(&self) -> Option<&str> {
        self.picked.as_ref().and(self.only())
    }

    /// The branch the picked repository starts from, which the ones that join
    /// it start from as well.
    pub(crate) fn base(&self) -> Option<&str> {
        (self.repos.get(self.picked.as_ref()?)?.base_branch).as_deref()
    }

    /// A check's command as it runs from the flow folder.
    pub(crate) fn homed(&self, command: String) -> String {
        match self.home() {
            Some(name) if !command.trim().is_empty() && !names(name, &command) => {
                in_repo(name, &command)
            }
            _ => command,
        }
    }
}

/// The candidates stored with run `id`.
pub(crate) async fn candidates(service: &FlowsService, id: &str) -> Result<Vec<RepoCandidate>> {
    Ok(match service.store.checkpoint(id, CANDIDATES).await? {
        Some(kept) => serde_json::from_value(kept)?,
        None => Vec::new(),
    })
}

/// The repository at `asked`, held to every rule for adding one. The error is
/// a note for the person. `offered`: `None` when a person named it, whose own
/// reach was checked already.
pub(crate) async fn vet(
    offered: Option<&[RepoCandidate]>,
    asked: &str,
) -> std::result::Result<String, String> {
    let asked = asked.trim();
    let path = match asked.trim_end_matches('/') {
        "" => return Err("a repository without a path was asked for".into()),
        path => path,
    };
    if offered.is_some_and(|all| !all.iter().any(|c| c.path == path)) {
        return Err(format!(
            "{} is not one of the repositories this run may work in",
            clip(path, 300)
        ));
    }
    let named = PathBuf::from(path);
    let looked = tokio::task::spawn_blocking(move || {
        let canonical = named.canonicalize().ok().filter(|p| p.is_dir())?;
        let refused = crate::api::refused_folder(&canonical);
        Some((canonical == named, refused))
    });
    match looked.await {
        Ok(Some((true, None))) => {}
        Ok(Some((_, Some(why)))) => return Err(why),
        Ok(Some((false, None))) => {
            return Err(format!(
                "{path} is not the folder it was when the run started"
            ));
        }
        _ => return Err(format!("{path} is not there any more")),
    }
    let root = git_root(Path::new(path)).await.ok().flatten();
    if root.as_deref() != Some(path) {
        return Err(format!("{path} is not the top folder of a Git repository"));
    }
    let head = ["rev-parse", "--verify", "-q", "HEAD^{commit}"];
    if git(Path::new(path), &head).await.is_err() {
        return Err(format!("{path} has no commit to start from"));
    }
    Ok(path.to_string())
}

/// Whether `path` is a checkout of a repository in `have` (itself, or
/// another worktree of it).
pub(crate) async fn same_repository<'a>(
    path: &str,
    have: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let common = |at: String| async move {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        git(Path::new(&at), &args).await.ok()
    };
    let own = common(path.to_string()).await;
    for other in have {
        if other == path || (own.is_some() && common(other.to_string()).await == own) {
            return Some(other);
        }
    }
    None
}

/// The repositories of `asked` a run with `have` (folder, checkout) can add,
/// each with its folder, and a note for every one it cannot. One the run has
/// already is neither.
pub(crate) async fn admit(
    offered: Option<&[RepoCandidate]>,
    asked: &[RepoDraft],
    have: &[(String, String)],
) -> (Vec<FlowPlanRepo>, Vec<String>) {
    let mut have = have.to_vec();
    let (mut added, mut notes) = (Vec::<FlowPlanRepo>::new(), Vec::new());
    for draft in asked {
        let path = draft.path.trim().trim_end_matches('/');
        if have.iter().any(|(_, checkout)| checkout == path) {
            continue;
        }
        let path = match vet(offered, path).await {
            Ok(path) => path,
            Err(note) => {
                notes.push(format!("Left out: {note}."));
                continue;
            }
        };
        let checkouts = have.iter().map(|(_, c)| c.as_str());
        if let Some(other) = same_repository(&path, checkouts).await {
            notes.push(format!(
                "Left out: {path} is another checkout of {other}, where the run works already."
            ));
            continue;
        }
        if have.len() > MAX_ADDED {
            notes.push(format!(
                "Left out: {path}. A run works in at most {MAX_ADDED} repositories besides the one you picked."
            ));
            continue;
        }
        let name = folder_name(&path, have.iter().map(|(name, _)| name.as_str()));
        have.push((name.clone(), path.clone()));
        added.push(FlowPlanRepo {
            path,
            name,
            reason: clip(draft.reason.trim(), 1_000).to_string(),
            work: clip(draft.work.trim(), 4_000).to_string(),
        });
    }
    (added, notes)
}

/// What the branch of a repository that joins a run starts from, when the
/// picked one starts from branch `base`: the same branch, else the
/// repository's default one with a note, never what somebody has checked out
/// there. No commit: neither is there, and the checked-out one is used.
pub(crate) async fn start_of(
    name: &str,
    path: &str,
    base: Option<&str>,
) -> (Option<(String, Option<String>)>, Option<String>) {
    let at = |branch: String| async move {
        let spec = crate::factory_hooks::base_of(path, &branch).await?;
        let (sha, _) = (crate::branch::resolve_base(Path::new(path), Some(&spec)).await).ok()?;
        Some((sha, Some(branch)))
    };
    let missing = match base {
        Some(base) => match at(base.to_string()).await {
            Some(start) => return (Some(start), None),
            None => format!("{name} has no branch {}", clip(base, 200)),
        },
        None => format!("The run of {name} starts from no branch"),
    };
    if let Some(default) = otto_git::LocalGit::new(path).default_branch().await
        && let Some(start) = at(default.clone()).await
    {
        let note = format!("{missing}: the run starts from its default branch {default} there.");
        return (Some(start), Some(note));
    }
    let note =
        format!("{missing} and no default one: the run starts from what is checked out there.");
    (None, Some(note))
}

/// How an agent reads a repository the run does not have yet: as the run will
/// find it, not as somebody left it.
pub(crate) fn reading(base: Option<&str>) -> String {
    let at = match base {
        Some(base) => format!(
            "branch {} when the repository has it (or origin's), else its default branch",
            clip(base, 200)
        ),
        None => "its default branch".into(),
    };
    format!(
        "The run starts in each of them from {at}. Its folder may have something else checked out: read it at that branch (git -C <path> grep <words> <branch>, git -C <path> show <branch>:<file>) and never switch it."
    )
}

/// The candidates as a prompt lists them, without the ones the run has.
pub(crate) fn listed(candidates: &[RepoCandidate], have: &[&str]) -> String {
    let open: Vec<_> = (candidates.iter())
        .filter(|c| !have.contains(&c.path.as_str()))
        .collect();
    if open.is_empty() {
        return "none".into();
    }
    let mut lines: Vec<String> = (open.iter().take(LISTED))
        .map(|c| format!("- {}: {}", clip(&c.name, 100), clip(&c.path, 500)))
        .collect();
    if open.len() > LISTED {
        lines.push(format!("({} more are not listed)", open.len() - LISTED));
    }
    lines.join("\n")
}

/// A plan change nobody has decided yet.
pub(crate) fn asked(reason: String, by: Vec<String>) -> FlowPlanChange {
    FlowPlanChange {
        id: new_id(),
        status: PlanChangeStatus::Requested,
        asked_by: by,
        user: None,
        asked_at: Utc::now(),
        reason,
        evidence: String::new(),
        waiting: Vec::new(),
        repos: Vec::new(),
        wants: Vec::new(),
        decided_at: None,
        decision: String::new(),
        agreed_by: None,
        added: Vec::new(),
        edited: Vec::new(),
        dropped: Vec::new(),
        checks_added: Vec::new(),
        checks_dropped: Vec::new(),
        notes: Vec::new(),
        ahead: None,
    }
}

/// "web (It shows the button), shop": the repositories the plan added.
pub(crate) fn named(run: &ThreadFlowRun) -> String {
    (run.branches.iter())
        .filter_map(|b| match b.reason.as_deref()?.trim() {
            "" => Some(b.repo.clone()),
            why => Some(format!("{} ({why})", b.repo)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the run's branch of the picked repository (`root`) will start from:
/// its commit and branch. `None` in a repository without commits.
async fn base_read(run: &ThreadFlowRun, root: &str) -> Result<Option<(String, Option<String>)>> {
    if let Some(sha) = &run.base_sha {
        return Ok(Some((sha.clone(), run.base_branch.clone())));
    }
    let root = Path::new(root);
    let head = ["rev-parse", "--verify", "-q", "HEAD^{commit}"];
    if git(root, &head).await.is_err() {
        return Ok(None);
    }
    crate::branch::resolve_base(root, None).await.map(Some)
}

/// Check the base out at `copy` for the turn that reads it: the person's
/// folder rarely holds just that. The folder to work in, and the picked
/// repository in words. Without a copy the turn is told what to read.
async fn copied(
    service: &FlowsService,
    root: &str,
    copy: &Path,
    sha: &str,
    branch: Option<&str>,
) -> (String, String) {
    let short = clip(sha, 12);
    let at = match branch {
        Some(branch) => format!("branch {branch} (commit {short})"),
        None => format!("commit {short}"),
    };
    match crate::branch::read_at(Path::new(root), copy, sha, &service.worktrees).await {
        Ok(()) => (
            copy.to_string_lossy().into_owned(),
            format!(
                "{root}. Your working folder holds it at {at}, where the run starts: read it there, because {root} may have something else checked out"
            ),
        ),
        Err(error) => {
            tracing::warn!(%root, %error, "checking out a base to read");
            let place = format!(
                "{root}, your working folder. The run starts from {at}, and the folder may have something else checked out: read the code with git grep and git show at {sha}"
            );
            (root.to_string(), place)
        }
    }
}

/// Ask the planner which other repositories have to change, before anything
/// is checked out: one read-only turn on the picked repository (`root`) as the
/// run starts from it, kept like every other, so a restart does not ask again.
/// A turn that fails never fails the run. `None` when the run stopped
/// meanwhile.
pub(super) async fn choose(
    service: &std::sync::Arc<FlowsService>,
    initial: &FlowRunSnapshot,
    root: &str,
    cancel: &CancelSignal,
) -> Result<Option<FlowPlanChange>> {
    let id = &initial.run.id;
    let home = folder_name(root, std::iter::empty());
    let mut change = asked(String::new(), vec!["Plan".into()]);
    let mut settle = |notes: Vec<String>, added: Vec<FlowPlanRepo>, reason: String| {
        change.status = PlanChangeStatus::Applied;
        change.decided_at = Some(Utc::now());
        change.reason = reason;
        change.repos = added;
        change.notes = notes;
        Ok(Some(change.clone()))
    };
    let offered = candidates(service, id).await?;
    let step = (initial.steps.iter())
        .position(|s| !matches!(s.status, StepStatus::Completed | StepStatus::Skipped));
    let (Some(index), true) = (step, offered.iter().any(|c| c.path != root)) else {
        let why = format!("There is no other repository to choose from; the run works in {home}.");
        return settle(vec![why], Vec::new(), String::new());
    };
    if !enter(service, id, index, cancel).await? {
        return Ok(None);
    }
    let snap = service.store.snapshot(id).await?;
    let copy = service.worktrees.join(id).join(READING);
    let base = base_read(&snap.run, root).await?;
    let named = base.as_ref().and_then(|(_, branch)| branch.as_deref());
    let kept = format!("{}:{JOB}", snap.steps[index].id);
    let answered = service.store.checkpoint(id, &kept).await?.is_some();
    let (folder, place) = match &base {
        Some((sha, _)) if !answered => copied(service, root, &copy, sha, named).await,
        _ => (root.to_string(), format!("{root}, your working folder")),
    };
    let here = Repo {
        root: folder.clone(),
        baseline: String::new(),
        clean_head: None,
        head_ref: None,
        checkout: None,
        branch: None,
        base_branch: None,
        base_sha: None,
        reason: None,
    };
    let repo = RepoCheckpoint {
        repos: [(String::new(), here)].into(),
        picked: None,
    };
    let stage = Stage {
        service,
        run: &snap.run,
        step: &snap.steps[index],
        spec: &snap.run.config.steps[index],
        repo: &repo,
        cancel,
        deciding: otto_core::keyed_lock::KeyedLocks::new(),
    };
    let prompt = format!(
        "CHOOSE THE REPOSITORIES — READ ONLY: do not edit, create or delete any file. The person picked one repository and leaves it to you to find the others this request needs. It is {place}.\n\
         Trace the feature end to end through the code: who produces the data, who stores it, who serves it, and every user interface that shows or configures it. Open the other repositories listed below and read the code that confirms each step: a name alone proves nothing.\n\
         Name every repository that must CHANGE for the request to work, and none that you only read. Name everything you can find now; more can be added later, while the run is open. Leave out the picked one: the run works there already.\n\
         Do not plan the work itself: that comes next. Return one JSON object: {{summary: how the feature runs through the repositories, in at most 6 short lines, repos: [{{path: exactly as listed, reason: what has to change there and why, in one sentence}}]}}. Return repos as [] when only the picked one changes.\n\
         {}\nRepositories you may name:\n{}",
        reading(named),
        listed(&offered, &[root])
    );
    let mut answer = stage
        .call(Call::new(AgentRole::Planner, JOB, &prompt).isolated(Some(Path::new(&folder))))
        .await;
    crate::branch::drop_read(Path::new(root), &copy, &service.worktrees).await;
    // A turn the governor ended left its stand-in behind.
    if answer.is_err()
        && let Some(kept) = stage.prior(JOB).await?
    {
        answer = Ok(serde_json::from_value::<Receipt>(kept).ok());
    }
    let report = match answer {
        Ok(Some(receipt)) => receipt.report,
        Ok(None) => {
            let now = service.store.snapshot(id).await?;
            if now.run.status != RunStatus::Running
                || cancel.is_cancelled()
                || now.steps[index].status != StepStatus::Skipped
            {
                return Ok(None);
            }
            let why = format!(
                "You skipped the step that looks for other repositories; the run goes on with {home}."
            );
            return settle(vec![why], Vec::new(), String::new());
        }
        Err(error) => {
            tracing::warn!(run_id = %id, %error, "choosing a Thread Flow's repositories");
            let why = format!(
                "Looking for other repositories failed ({}); the run goes on with {home}. More can be added while it is open.",
                clip(&error.public_message(), 300)
            );
            return settle(vec![why], Vec::new(), String::new());
        }
    };
    let have = [(home, root.to_string())];
    let (added, notes) = admit(Some(&offered), &report.repos, &have).await;
    let reason = clip(report.summary.trim(), 4_000).to_string();
    settle(notes, added, reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_written_for_a_repository_runs_in_its_folder() {
        for (command, there) in [
            ("cargo test", "cd api && cargo test"),
            ("cd ui && npm test", "cd api/ui && npm test"),
            ("cd ./ui/ && npm test", "cd api/ui && npm test"),
            ("cd . && make", "cd api && make"),
            ("cd /opt/x && make", "cd /opt/x && make"),
        ] {
            assert_eq!(in_repo("api", command), there);
        }
        for command in [
            "cd api && make",
            "cd api/ui && make",
            "make -C api test",
            "sh ./api/run.sh",
            "go test --dir=api/x",
        ] {
            assert!(names("api", command), "{command}");
        }
        for command in ["cargo test -p api", "cd ui && make", "cat apis/x"] {
            assert!(!names("api", command), "{command}");
        }
    }

    #[test]
    fn a_folder_name_fits_a_command_line() {
        let none = std::iter::empty();
        assert_eq!(folder_name("/x/.dotfiles", none.clone()), "dotfiles");
        assert_eq!(folder_name("/x/a b=c", none.clone()), "a-b-c");
        assert_eq!(folder_name("/", none), "repo");
        assert_eq!(folder_name("/x/api", ["API", "api-2"].into_iter()), "api-3");
    }
}
