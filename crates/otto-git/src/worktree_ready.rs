//! A new worktree that is ready to work in (T3 Code / Conductor's
//! `.worktreeinclude`): the untracked or ignored files the main checkout's
//! `.worktreeinclude` names (gitignore patterns, matched by git itself) are
//! COPIED into the new worktree (`.env`, local config; at most
//! [`COPY_CAP`] bytes in all), and the ones listed after a `[clone]` line
//! (dependency folders: `node_modules/`, `target/`) are CLONED copy-on-write
//! (`cp -c`, APFS clonefile: instant, no extra disk until changed) — or
//! symlinked when the volume cannot clone, which the result says. Nothing
//! outside the repo is read or written. Then the repo's optional setup
//! command (setting [`SETUP_KEY`], set from Threads) runs there on request.

use std::path::{Component, Path};
use std::time::Duration;

use otto_core::{Error, Result};
use serde::Serialize;

use crate::LocalGit;

/// The file in the main checkout's root that names what a worktree gets.
pub const INCLUDE_FILE: &str = ".worktreeinclude";
/// The most a worktree's copied (not cloned) files may add up to.
pub const COPY_CAP: u64 = 100 * 1024 * 1024;
/// Settings key: `{ "<main checkout path>": { "name": "...", "command": "..." } }`
/// (every worktree of a repository shares its main checkout's setup).
pub const SETUP_KEY: &str = "worktree_setup";
/// How long a setup command may run.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(600);
/// How often a running setup's latest output line is sent at most.
pub const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// How much of a setup command's output is kept (its end).
const OUTPUT_TAIL: usize = 4000;

/// What a new worktree got (`POST /repos/{id}/worktrees` `prepared`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Prepared {
    /// Files copied.
    pub copied: u32,
    /// Paths cloned copy-on-write.
    pub cloned: Vec<String>,
    /// Paths symlinked to the main checkout (cloning was impossible).
    pub linked: Vec<String>,
    /// Paths left out, with why (`"big.bin: over the 100 MB copy limit"`).
    pub skipped: Vec<String>,
    /// The repo's setup command's name, when one is set (run it next).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
}

/// The copy and clone pattern lists of a `.worktreeinclude`: blank lines and
/// `#` comments skipped, `[clone]` / `[copy]` switch the list.
pub fn parse_include(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut copy, mut clone) = (Vec::new(), Vec::new());
    let mut cloning = false;
    for line in text.lines().map(str::trim) {
        match line {
            "" => {}
            "[clone]" => cloning = true,
            "[copy]" => cloning = false,
            l if l.starts_with('#') => {}
            l => (if cloning { &mut clone } else { &mut copy }).push(l.to_string()),
        }
    }
    (copy, clone)
}

/// A path git listed, kept only when it stays inside the checkout.
fn inside(rel: &str) -> bool {
    let p = Path::new(rel.trim_end_matches('/'));
    !rel.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

impl LocalGit {
    /// The untracked / ignored paths of this checkout that `patterns` match
    /// (a whole matching folder as one `dir/`).
    async fn included(&self, patterns: &[String]) -> Vec<String> {
        if patterns.is_empty() {
            return Vec::new();
        }
        let mut args = vec![
            "ls-files",
            "--others",
            "--ignored",
            "--directory",
            "--no-empty-directory",
        ];
        let ex: Vec<String> = patterns.iter().map(|p| format!("--exclude={p}")).collect();
        args.extend(ex.iter().map(String::as_str));
        match self.run(&args).await {
            Ok(out) => out
                .lines()
                .filter(|l| inside(l))
                .map(str::to_string)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Copy / clone what `.worktreeinclude` names into the worktree at `dest`.
    /// Best-effort: a path that fails is listed in `skipped`, never an error.
    pub async fn prepare_worktree(&self, dest: &Path) -> Prepared {
        let Ok(text) = tokio::fs::read_to_string(self.path().join(INCLUDE_FILE)).await else {
            return Prepared::default();
        };
        let (copy, clone) = parse_include(&text);
        let (copy, clone) = tokio::join!(self.included(&copy), self.included(&clone));
        let (src, dest) = (self.path().to_path_buf(), dest.to_path_buf());
        tokio::task::spawn_blocking(move || place(&src, &dest, &copy, &clone))
            .await
            .unwrap_or_default()
    }
}

fn place(src: &Path, dest: &Path, copy: &[String], clone: &[String]) -> Prepared {
    let mut out = Prepared::default();
    let mut budget = COPY_CAP;
    for rel in copy {
        let key = rel.trim_end_matches('/');
        if let Err(why) = copy_tree(
            &src.join(key),
            &dest.join(key),
            &mut budget,
            &mut out.copied,
        ) {
            out.skipped.push(format!("{key}: {why}"));
        }
    }
    for rel in clone {
        let key = rel.trim_end_matches('/');
        let (from, to) = (src.join(key), dest.join(key));
        if to.symlink_metadata().is_ok() || from.symlink_metadata().map_or(true, |m| m.is_symlink())
        {
            continue; // already there (tracked), or a link we do not follow
        }
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let cloned = std::process::Command::new("cp")
            .args(["-c", "-R"])
            .arg(&from)
            .arg(&to)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if cloned {
            out.cloned.push(key.to_string());
        } else {
            if std::fs::remove_dir_all(&to).is_err() {
                let _ = std::fs::remove_file(&to);
            }
            match std::os::unix::fs::symlink(&from, &to) {
                Ok(()) => out.linked.push(key.to_string()),
                Err(e) => out.skipped.push(format!("{key}: {e}")),
            }
        }
    }
    out
}

/// Copy `from` (a file or a folder) to `to`, within `budget` bytes; links,
/// FIFOs and sockets are skipped. Err: why nothing more was copied.
fn copy_tree(
    from: &Path,
    to: &Path,
    budget: &mut u64,
    n: &mut u32,
) -> std::result::Result<(), String> {
    let meta = from.symlink_metadata().map_err(|e| e.to_string())?;
    if !(meta.is_dir() || meta.is_file()) || to.symlink_metadata().is_ok() {
        return Ok(());
    }
    if meta.is_dir() {
        std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(from)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            copy_tree(&entry.path(), &to.join(entry.file_name()), budget, n)?;
        }
        return Ok(());
    }
    if meta.len() > *budget {
        return Err(format!(
            "over the {} MB copy limit",
            COPY_CAP / (1024 * 1024)
        ));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::copy(from, to).map_err(|e| e.to_string())?;
    *budget = budget.saturating_sub(meta.len());
    *n += 1;
    Ok(())
}

/// How a setup command ended (`POST /repos/{id}/worktrees/setup`).
#[derive(Debug, Clone, Serialize)]
pub struct SetupResult {
    pub name: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    /// The end of what it printed (stdout and stderr).
    pub output: String,
}

/// Run `command` in `cwd` through the person's login shell, bounded by
/// [`SETUP_TIMEOUT`]; a timeout is a failure, never an error. `progress`
/// hears its latest output line as it runs: at once, then at most every
/// [`PROGRESS_EVERY`] (the newest line of a burst is sent when it settles).
pub async fn run_setup(
    name: &str,
    command: &str,
    cwd: &Path,
    progress: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> Result<SetupResult> {
    run_setup_within(name, command, cwd, progress, SETUP_TIMEOUT).await
}

async fn run_setup_within(
    name: &str,
    command: &str,
    cwd: &Path,
    progress: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    timeout: Duration,
) -> Result<SetupResult> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut child = tokio::process::Command::new(shell)
        .arg("-lc")
        .arg(command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        // Its own process group: a timeout stops what the shell started too
        // (`npm ci && npm run build`), not just the shell.
        .process_group(0)
        .spawn()
        .map_err(|e| Error::Internal(format!("couldn't start the setup: {e}")))?;
    // Ensure dropping/aborting this future (e.g. HTTP client disconnect) kills
    // the whole process group, not just the shell pid (`kill_on_drop` alone
    // leaves shell grandchildren like `npm ci` running).
    struct ProcessGroupGuard(Option<u32>);
    impl ProcessGroupGuard {
        fn kill_now(&mut self) {
            if let Some(pid) = self.0.take() {
                if let Ok(pgid) = i32::try_from(pid) {
                    if pgid > 1 {
                        // SAFETY: plain syscall on the dedicated process group created by `.process_group(0)`.
                        unsafe { libc::killpg(pgid, libc::SIGKILL) };
                    }
                }
            }
        }
        fn disarm(&mut self) {
            self.0 = None;
        }
    }
    impl Drop for ProcessGroupGuard {
        fn drop(&mut self) {
            self.kill_now();
        }
    }
    let mut pg_guard = ProcessGroupGuard(child.id());
    // Both pipes, line by line, into one bounded channel (backpressure on chatty scripts; closed when both end).
    let (tx, mut lines) = tokio::sync::mpsc::channel::<String>(256);
    fn pump(
        r: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        tx: tokio::sync::mpsc::Sender<String>,
    ) {
        const MAX_LINE_BYTES: usize = 64 * 1024;
        tokio::spawn(async move {
            let mut reader = BufReader::new(r);
            let mut buf = Vec::with_capacity(256);
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if buf.len() > MAX_LINE_BYTES {
                            buf.truncate(MAX_LINE_BYTES);
                        }
                        while matches!(buf.last(), Some(b'\n' | b'\r')) {
                            buf.pop();
                        }
                        let text = String::from_utf8_lossy(&buf).into_owned();
                        if tx.send(text).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    if let Some(out) = child.stdout.take() {
        pump(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, tx.clone());
    }
    drop(tx);
    let mut tail = String::new();
    let (mut pending, mut sent_at) = (None::<String>, None::<std::time::Instant>);
    let mut tick = tokio::time::interval(PROGRESS_EVERY);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut timed_out = false;
    loop {
        tokio::select! {
            l = lines.recv() => {
                let Some(l) = l else { break };
                tail.push_str(&l);
                tail.push('\n');
                if tail.len() > 2 * OUTPUT_TAIL {
                    let cut = tail.ceil_char_boundary(tail.len() - OUTPUT_TAIL);
                    tail.drain(..cut);
                }
                if !l.trim().is_empty() {
                    pending = Some(l.trim().to_string());
                }
                if sent_at.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                    if let (Some(p), Some(tx)) = (pending.take(), &progress) {
                        let _ = tx.send(p);
                        sent_at = Some(std::time::Instant::now());
                    }
                }
            }
            _ = tick.tick() => {
                if let (Some(p), Some(tx)) = (pending.take(), &progress) {
                    let _ = tx.send(p);
                    sent_at = Some(std::time::Instant::now());
                }
            }
            _ = &mut deadline => {
                timed_out = true;
                pg_guard.kill_now();
                let _ = child.kill().await;
                break;
            }
        }
    }
    let status = if timed_out {
        None
    } else {
        let s = child.wait().await.ok();
        pg_guard.disarm();
        s
    };
    if timed_out {
        use std::fmt::Write as _;
        let _ = write!(tail, "timed out after {} min", timeout.as_secs() / 60);
    }
    let start = tail.ceil_char_boundary(tail.len().saturating_sub(OUTPUT_TAIL));
    Ok(SetupResult {
        name: name.to_string(),
        ok: status.is_some_and(|s| s.success()),
        exit_code: status.and_then(|s| s.code()),
        output: tail[start..].trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_copy_and_clone_sections() {
        let (copy, clone) = parse_include(
            "# local config\n.env\n.env.*\n\n[clone]\nnode_modules/\n[copy]\nconfig/local.json\n",
        );
        assert_eq!(copy, [".env", ".env.*", "config/local.json"]);
        assert_eq!(clone, ["node_modules/"]);
    }

    #[test]
    fn never_leaves_the_checkout() {
        assert!(inside(".env"));
        assert!(inside("node_modules/"));
        assert!(!inside("../secret"));
        assert!(!inside("/etc/passwd"));
        assert!(!inside("a/../../b"));
        assert!(!inside(""));
    }

    #[test]
    fn copies_within_the_cap_and_skips_links() {
        let (src, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(src.path().join(".env"), "A=1").unwrap();
        std::fs::create_dir_all(src.path().join("conf")).unwrap();
        std::fs::write(src.path().join("conf/x.json"), "{}").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", src.path().join("conf/link")).unwrap();
        std::fs::create_dir_all(src.path().join("node_modules/pkg")).unwrap();
        std::fs::write(src.path().join("node_modules/pkg/index.js"), "x").unwrap();
        let got = place(
            src.path(),
            dest.path(),
            &[".env".into(), "conf/".into()],
            &["node_modules/".into()],
        );
        assert_eq!(got.copied, 2);
        assert_eq!(
            std::fs::read_to_string(dest.path().join(".env")).unwrap(),
            "A=1"
        );
        assert!(
            dest.path().join("conf/link").symlink_metadata().is_err(),
            "a link is not followed"
        );
        assert_eq!(got.cloned.len() + got.linked.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dest.path().join("node_modules/pkg/index.js")).unwrap(),
            "x"
        );
        let mut budget = 1;
        let mut n = 0;
        let err = copy_tree(
            &src.path().join(".env"),
            &dest.path().join("again.env"),
            &mut budget,
            &mut n,
        )
        .unwrap_err();
        assert!(err.contains("copy limit"), "{err}");
    }

    /// A FIFO (or socket) in a copied folder is skipped: opening one to copy
    /// blocked the worktree's creation until something wrote to it.
    #[test]
    fn a_fifo_in_a_copied_folder_is_skipped_not_read() {
        let (src, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(src.path().join("conf")).unwrap();
        let fifo = src.path().join("conf/pipe");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let (s, d) = (src.path().to_path_buf(), dest.path().to_path_buf());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(place(&s, &d, &["conf/".into()], &[])));
        let got = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("copying a FIFO hung");
        assert_eq!((got.copied, got.skipped.len()), (0, 0), "{got:?}");
        assert!(dest.path().join("conf/pipe").symlink_metadata().is_err());
    }

    /// R1-038: a timed-out setup stops what its shell started, not only the
    /// shell (`sleep` here would otherwise run on and write its marker).
    #[tokio::test]
    async fn a_timed_out_setup_stops_its_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_setup_within(
            "slow",
            "sh -c 'sleep 0.5; touch left-running'; true",
            dir.path(),
            None,
            Duration::from_millis(200),
        )
        .await
        .unwrap();
        assert!(!r.ok);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!dir.path().join("left-running").exists());
    }

    #[tokio::test]
    async fn setup_reports_failure_and_output() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ok = run_setup("hi", "echo ready", dir.path(), Some(tx))
            .await
            .unwrap();
        assert_eq!(
            rx.recv().await.as_deref(),
            Some("ready"),
            "the latest line streams"
        );
        assert!(ok.ok);
        assert!(ok.output.contains("ready"));
        let bad = run_setup("bad", "echo nope >&2; exit 3", dir.path(), None)
            .await
            .unwrap();
        assert!(!bad.ok);
        assert_eq!(bad.exit_code, Some(3));
        assert!(bad.output.contains("nope"));
    }

    #[tokio::test]
    async fn aborted_setup_kills_entire_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let handle = tokio::spawn(async move {
            let _ = run_setup_within(
                "cancel",
                "sh -c 'sleep 0.4; touch orphaned-marker'; true",
                &path,
                None,
                Duration::from_secs(10),
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(120)).await;
        handle.abort();
        let _ = handle.await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !dir.path().join("orphaned-marker").exists(),
            "dropping/aborting setup must kill the whole process group"
        );
    }

    #[tokio::test]
    async fn setup_survives_non_utf8_output_lines() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_setup(
            "bin",
            "printf '\\xff\\xfe bad\\nafter-binary\\n'",
            dir.path(),
            None,
        )
        .await
        .unwrap();
        assert!(r.ok);
        assert!(r.output.contains("after-binary"), "output={:?}", r.output);
    }
}
