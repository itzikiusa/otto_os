//! Cancel a running network git — fetch, pull, push (G-032). Every remote
//! spawn registers its process group under its work tree while it runs;
//! [`cancel`] ends those groups (SIGTERM, then SIGKILL after 2 s), and the
//! spawn then fails as "cancelled" instead of with git's signal exit.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

type Running = Mutex<HashMap<PathBuf, Vec<(libc::pid_t, Arc<AtomicBool>)>>>;

fn running() -> &'static Running {
    static R: OnceLock<Running> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Registration of one running remote git; dropping it unregisters.
pub(crate) struct Tracked {
    repo: PathBuf,
    pid: libc::pid_t,
    cancelled: Arc<AtomicBool>,
}

impl Tracked {
    pub(crate) fn new(repo: &Path, pid: libc::pid_t) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        running()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(repo.to_path_buf())
            .or_default()
            .push((pid, cancelled.clone()));
        Self {
            repo: repo.to_path_buf(),
            pid,
            cancelled,
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        let mut map = running().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(v) = map.get_mut(&self.repo) {
            v.retain(|(pid, _)| *pid != self.pid);
            if v.is_empty() {
                map.remove(&self.repo);
            }
        }
    }
}

/// End every network git running in `repo`; returns how many were signalled.
pub fn cancel(repo: &Path) -> usize {
    let pids: Vec<libc::pid_t> = running()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(repo)
        .map(|v| {
            v.iter()
                .map(|(pid, flag)| {
                    flag.store(true, Ordering::SeqCst);
                    *pid
                })
                .collect()
        })
        .unwrap_or_default();
    for &pid in &pids {
        tokio::spawn(super::kill_group(pid));
    }
    pids.len()
}

#[cfg(test)]
mod tests {
    use crate::git_relay::{alive, Relay};
    use crate::local::LocalGit;
    use std::path::Path;
    use std::time::Duration;

    fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// G-032: a fetch held mid-flight is stopped by `cancel`, fails as
    /// "cancelled" within 3 s and leaves no git behind; the next one runs.
    #[tokio::test]
    async fn a_running_fetch_is_cancelled_and_leaves_no_git() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (remote, repo) = (root.join("remote.git"), root.join("repo"));
        sh(&root, &["init", "-q", "--bare", remote.to_str().unwrap()]);
        sh(&root, &["init", "-q", "-b", "main", repo.to_str().unwrap()]);
        sh(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        let relay = Relay::new(&root, "fetch");
        let git = LocalGit::new(&repo).with_git_bin(&relay.bin);
        let g = git.clone();
        let task = tokio::spawn(async move { g.fetch(None).await });
        let pid = relay.entered().await;
        assert_eq!(super::cancel(&repo), 1);
        let got = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("cancel ends the fetch within 3 s")
            .unwrap();
        assert!(
            matches!(&got, Err(otto_core::Error::Conflict(m)) if m.starts_with("cancelled")),
            "{got:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!alive(pid), "the relayed git still runs");
        assert_eq!(super::cancel(&repo), 0, "nothing left registered");
        relay.open();
        git.fetch(None).await.expect("the next fetch runs");
    }
}
