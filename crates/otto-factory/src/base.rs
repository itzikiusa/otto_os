//! The branch an item's run is built from and its pull request goes to.

use otto_core::{Error, Result};
use otto_flows::factory_hooks as hooks;

use crate::service::Factory;
use crate::store::{BaseFrom, ItemRow};
use crate::types::FactorySettings;

/// An item's base branch.
#[derive(Debug, Clone, Default)]
pub(crate) struct Base {
    /// The branch a pull request goes to.
    pub branch: Option<String>,
    /// Who named it; `None` = it is what was checked out, and the run starts
    /// from there as it is.
    pub from: Option<BaseFrom>,
    /// What the run's branch starts from, when somebody named a branch.
    pub start: Option<String>,
    /// What a person should know: the workspace's branch is not there.
    pub note: Option<String>,
}

fn named(branch: Option<&str>) -> Option<&str> {
    branch.map(str::trim).filter(|b| !b.is_empty())
}

/// The base in the repository at `cwd` (`repo` is its name): the item's own,
/// which must be there; else the workspace's, else the repository's default
/// when that one is not there; else the branch checked out now.
pub(crate) async fn resolve(
    cwd: &str,
    repo: &str,
    item: Option<&str>,
    workspace: Option<&str>,
) -> Result<Base> {
    if let Some(branch) = named(item) {
        let start = hooks::base_of(cwd, branch).await.ok_or_else(|| {
            Error::Invalid(format!(
                "there is no branch '{}' in {repo}; pick another base branch",
                crate::honest::clip(branch, 200)
            ))
        })?;
        return Ok(Base {
            branch: Some(branch.into()),
            from: Some(BaseFrom::Item),
            start: Some(start),
            note: None,
        });
    }
    let git = otto_git::LocalGit::new(cwd);
    let mut note = None;
    if let Some(branch) = named(workspace) {
        let base = |branch: String, start, note| Base {
            branch: Some(branch),
            from: Some(BaseFrom::Workspace),
            start: Some(start),
            note,
        };
        if let Some(start) = hooks::base_of(cwd, branch).await {
            return Ok(base(branch.into(), start, None));
        }
        let missing = format!(
            "The workspace's base branch '{}' is not in {repo}",
            crate::honest::clip(branch, 200)
        );
        if let Some(default) = git.default_branch().await
            && let Some(start) = hooks::base_of(cwd, &default).await
        {
            let note = format!("{missing}; its default branch {default} is used");
            return Ok(base(default, start, Some(note)));
        }
        note = Some(format!("{missing}; the branch checked out now is used"));
    }
    Ok(Base {
        branch: git.current_branch().await.ok(),
        note,
        ..Base::default()
    })
}

impl Factory {
    /// What the waiting item's run starts from, looked up again now: branches
    /// come and go while it waits.
    pub(crate) async fn start_base(&self, item: &ItemRow, cwd: &str) -> Result<Option<String>> {
        let (Some(from), Some(branch), None) = (item.extras.base, &item.base_branch, &item.folder)
        else {
            return Ok(None);
        };
        let repo = item.repo_name.as_deref().unwrap_or("this repository");
        let base = match from {
            BaseFrom::Item => resolve(cwd, repo, Some(branch), None).await?,
            BaseFrom::Workspace => resolve(cwd, repo, None, Some(branch)).await?,
        };
        if let Some(note) = &base.note {
            self.store.set_base(&item.id, base.branch.clone()).await?;
            (self.store).log(&item.id, "otto", None, note, None).await?;
        }
        Ok(base.start)
    }
}

/// The base of a create at a Git `cwd`.
pub(crate) async fn of_create(
    cwd: &str,
    repo: &str,
    asked: Option<&str>,
    settings: &FactorySettings,
) -> Result<Base> {
    resolve(cwd, repo, asked, settings.base_branch.as_deref()).await
}
