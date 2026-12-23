//! Signs of life of a running command, from the system's process table: the CPU
//! time and the processes below it. Cheap, and no model.
use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// The processes of one command.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Tree {
    pub(super) processes: Vec<Process>,
    /// An agent's CLI whose command was not found in it. What it starts for
    /// itself (a background fetch, tool servers) is there too.
    mixed: bool,
}

/// Where to look for something that runs.
#[derive(Debug, Clone, Copy)]
pub(super) enum Place<'a> {
    /// The process itself and all below it.
    At(u32),
    /// Below an agent's CLI: the command it runs there, when known.
    Below(u32, Option<&'a str>),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Process {
    pub(super) pid: u32,
    name: String,
    command: String,
    cpu: Duration,
}

impl Tree {
    pub(super) fn cpu(&self) -> Duration {
        self.processes.iter().map(|p| p.cpu).sum()
    }

    /// Whether it worked since `before`, `passed` ago: a process came or
    /// went, or more CPU than a timer takes.
    pub(super) fn moved(&self, before: &Tree, passed: Duration) -> bool {
        let pids = |t: &Tree| t.processes.iter().map(|p| p.pid).collect::<Vec<_>>();
        let spent = |p: &Process| {
            let then = before.processes.iter().find(|b| b.pid == p.pid);
            p.cpu.saturating_sub(then.map_or(Duration::ZERO, |b| b.cpu))
        };
        let changed = !self.mixed && !before.mixed && pids(self) != pids(before);
        changed || self.processes.iter().map(spent).sum::<Duration>() >= passed / 100
    }
}

/// The part of a command that reads the same however a shell quotes it.
fn plain_part(command: &str) -> Option<&str> {
    let odd = |c: char| matches!(c, '\'' | '"' | '\\' | '`' | '$' | '!' | '•') || c.is_control();
    let longest = command.split(odd).map(str::trim).max_by_key(|p| p.len())?;
    (longest.len() >= 4).then_some(longest)
}

pub(super) async fn tree(place: Place<'_>) -> Tree {
    let (root, below, command) = match place {
        Place::At(root) => (root, false, None),
        Place::Below(root, command) => (root, true, command.and_then(plain_part)),
    };
    let command = command.map(str::to_owned);
    tokio::task::spawn_blocking(move || read(root, below, command.as_deref()))
        .await
        .unwrap_or_default()
}

fn read(root: u32, below: bool, command: Option<&str>) -> Tree {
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
    let words = |pid: &Pid| {
        let words = system.process(*pid).map_or(&[][..], |p| p.cmd());
        let words: Vec<_> = words.iter().map(|w| w.to_string_lossy()).collect();
        words.join(" ")
    };
    let mut root = Pid::from_u32(root);
    let mut below = below;
    // The shell nearest to the CLI, the last one started if there are more.
    let mut level = vec![root];
    while let Some(command) = command.filter(|_| below && !level.is_empty()) {
        level = (level.iter().filter_map(|pid| children.get(pid)))
            .flatten()
            .copied()
            .collect();
        let its = level.iter().filter(|pid| words(pid).contains(command));
        if let Some(pid) = its.max_by_key(|pid| system.process(**pid).map(|p| p.start_time())) {
            root = *pid;
            below = false;
        }
    }
    let mut open = vec![root];
    let mut tree = Tree {
        mixed: below,
        ..Tree::default()
    };
    while let Some(pid) = open.pop() {
        open.extend(children.remove(&pid).unwrap_or_default());
        let Some(process) = system.process(pid).filter(|_| pid != root || !below) else {
            continue;
        };
        tree.processes.push(Process {
            pid: pid.as_u32(),
            name: process.name().to_string_lossy().into_owned(),
            command: words(&pid),
            cpu: Duration::from_millis(process.accumulated_cpu_time()),
        });
    }
    tree.processes.sort_by_key(|p| p.pid);
    tree
}

/// A closer look: every process, and what the last ones of the tree are doing.
pub(super) async fn closer(place: Place<'_>) -> String {
    const MOST: usize = 15;
    let tree = tree(place).await;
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
            let before = tree(Place::At(pid)).await;
            tokio::time::sleep(passed).await;
            let after = tree(Place::At(pid)).await;
            assert!(!after.processes.is_empty(), "{script}");
            assert_eq!(after.moved(&before, passed), moves, "{script}: {after:?}");
            if !moves {
                assert_eq!(after.processes.len(), 2);
                assert_eq!(tree(Place::Below(pid, None)).await.processes.len(), 1);
                assert!(closer(Place::At(pid)).await.contains("sleep 20"));
            }
        }
    }

    /// Seen with a real agent: its command waited for input for ever, while
    /// the CLI's own fetch in the background came and went.
    #[tokio::test]
    async fn what_the_cli_does_for_itself_is_no_sign_of_life() {
        // A CLI that runs a command which stands still, and helpers of its own.
        let script =
            r#"/bin/sh -c 'sleep 31 && echo "it'"'"'s done"' & while :; do sleep 0.3; done"#;
        let mut cli = tokio::process::Command::new("/bin/sh");
        cli.args(["-c", script]).process_group(0).kill_on_drop(true);
        let mut cli = cli.spawn().unwrap();
        let pid = cli.id().unwrap();
        let passed = Duration::from_millis(1500);
        for command in [Some("sleep 31 && echo \"it's done\""), Some("ls"), None] {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let before = tree(Place::Below(pid, command)).await;
            tokio::time::sleep(passed).await;
            let after = tree(Place::Below(pid, command)).await;
            assert!(!after.moved(&before, passed), "{command:?}: {after:?}");
            let found = command.is_some_and(|c| c.len() > 4);
            assert_eq!(after.mixed, !found, "{command:?}: {after:?}");
            assert_eq!(after.processes.len(), if found { 2 } else { 3 });
        }
        let _ = tokio::process::Command::new("/bin/kill")
            .args(["-9", &format!("-{pid}")])
            .status()
            .await;
        let _ = cli.wait().await;
    }
}
