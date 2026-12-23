//! Signs of life of a running command, from the system's process table: the CPU
//! time and the processes below it. Cheap, and no model.
use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// The processes of one command.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Tree {
    pub(super) cpu: Duration,
    pub(super) processes: Vec<Process>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Process {
    pub(super) pid: u32,
    name: String,
    command: String,
    cpu: Duration,
}

impl Tree {
    /// Whether it worked since `before`, `passed` ago: a process came or
    /// went, or more CPU than a timer takes.
    pub(super) fn moved(&self, before: &Tree, passed: Duration) -> bool {
        let pids = |t: &Tree| t.processes.iter().map(|p| p.pid).collect::<Vec<_>>();
        pids(self) != pids(before) || self.cpu.saturating_sub(before.cpu) >= passed / 100
    }
}

/// `root` and all below it; `below`: without `root` itself (an agent's CLI).
pub(super) async fn tree(root: u32, below: bool) -> Tree {
    tokio::task::spawn_blocking(move || read(root, below))
        .await
        .unwrap_or_default()
}

fn read(root: u32, below: bool) -> Tree {
    let Ok(mut system) = System::new() else {
        return Tree::default();
    };
    let what = ProcessRefreshKind::nothing()
        .with_cpu()
        .with_cmd(UpdateKind::OnlyIfNotSet);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent().filter(|_| process.thread_kind().is_none()) {
            children.entry(parent).or_default().push(*pid);
        }
    }
    let root = Pid::from_u32(root);
    let mut open = vec![root];
    let mut tree = Tree::default();
    while let Some(pid) = open.pop() {
        open.extend(children.remove(&pid).unwrap_or_default());
        let Some(process) = system.process(pid).filter(|_| pid != root || !below) else {
            continue;
        };
        let words: Vec<_> = (process.cmd().iter())
            .map(|w| w.to_string_lossy())
            .collect();
        let cpu = Duration::from_millis(process.accumulated_cpu_time());
        tree.cpu += cpu;
        tree.processes.push(Process {
            pid: pid.as_u32(),
            name: process.name().to_string_lossy().into_owned(),
            command: words.join(" "),
            cpu,
        });
    }
    tree.processes.sort_by_key(|p| p.pid);
    tree
}

/// A closer look: every process, and what the last ones of the tree are doing.
pub(super) async fn closer(root: u32, below: bool) -> String {
    const MOST: usize = 15;
    let tree = tree(root, below).await;
    let mut text = String::from("Processes (pid, CPU time, command):\n");
    for p in tree.processes.iter().rev().take(MOST) {
        let command = crate::token_opt::clip(&p.command, 300);
        let _ = writeln!(text, "{} {:.1}s {command}", p.pid, p.cpu.as_secs_f64());
    }
    #[cfg(target_os = "macos")]
    for p in tree.processes.iter().rev().take(2) {
        if let Some(stack) = stack(p.pid).await {
            let _ = writeln!(text, "Stack of {} ({}):\n{stack}", p.pid, p.name);
        }
    }
    otto_core::redact::redact_text(&text).value
}

/// Where the threads of `pid` are, by the system's own sampler (one second).
#[cfg(target_os = "macos")]
async fn stack(pid: u32) -> Option<String> {
    let folder = tempfile::tempdir().ok()?;
    let file = folder.path().join("stack");
    let mut sampler = tokio::process::Command::new("/usr/bin/sample");
    sampler
        .args([pid.to_string().as_str(), "1", "-file"])
        .arg(&file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // Its own process, not the work: it may be given up.
    let done = tokio::time::timeout(Duration::from_secs(20), sampler.status()).await;
    done.ok()?.ok().filter(std::process::ExitStatus::success)?;
    let text = tokio::fs::read_to_string(&file).await.ok()?;
    let graph = text.split("Call graph:").nth(1)?;
    let graph = graph.split("Total number in stack").next()?;
    let lines: Vec<&str> = graph.lines().filter(|l| !l.trim().is_empty()).collect();
    Some(lines[..lines.len().min(40)].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_sleeping_tree_stands_still_and_a_busy_one_moves() {
        let start = |script: &str| {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", script]).kill_on_drop(true);
            command.spawn().unwrap()
        };
        let passed = Duration::from_millis(1500);
        for (script, moves) in [("sleep 20; true", false), ("while :; do :; done", true)] {
            let child = start(script);
            let pid = child.id().unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            let before = tree(pid, false).await;
            tokio::time::sleep(passed).await;
            let after = tree(pid, false).await;
            assert!(!after.processes.is_empty(), "{script}");
            assert_eq!(after.moved(&before, passed), moves, "{script}: {after:?}");
            if !moves {
                assert_eq!(after.processes.len(), 2);
                assert_eq!(tree(pid, true).await.processes.len(), 1);
                assert!(closer(pid, false).await.contains("sleep 20"));
            }
        }
    }
}
