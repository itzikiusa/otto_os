//! A gate-able git relay for "cancelled in the middle" tests (G-567): a
//! `git` stand-in that runs the real git, except that the gated verb first
//! records its pid in `entered` and then waits until the test opens the gate.
//! A test can so act at a known point inside a running git instead of racing
//! a sleep.

use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) struct Relay {
    pub(crate) bin: PathBuf,
    dir: PathBuf,
}

impl Relay {
    /// A relay in `dir` that holds every git whose argv holds `verb` (after
    /// any `-c` options Otto prepends) at the gate.
    pub(crate) fn new(dir: &Path, verb: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("git-relay.sh");
        let d = dir.display();
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\ncase \" $* \" in *' {verb} '*)\n  echo $$ > '{d}/entered'\n  \
                 while [ ! -e '{d}/open' ]; do sleep 0.05; done;;\nesac\nexec git \"$@\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            bin,
            dir: dir.to_path_buf(),
        }
    }

    /// Wait until a gated git reached the gate; its pid.
    pub(crate) async fn entered(&self) -> libc::pid_t {
        let at = self.dir.join("entered");
        for _ in 0..400 {
            if let Some(pid) = std::fs::read_to_string(&at)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no gated git reached the relay");
    }

    /// Let held (and later) gated gits run on.
    pub(crate) fn open(&self) {
        std::fs::write(self.dir.join("open"), "").unwrap();
    }
}

/// True while `pid` exists (signal 0).
pub(crate) fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}
