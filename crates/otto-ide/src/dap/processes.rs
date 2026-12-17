//! "Attach to process…": the caller's own local processes (`ps x`: every
//! process of this user, with or without a terminal), newest first.

use std::process::Stdio;
use std::time::Duration;

use otto_core::{Error, Result};

use crate::types::IdeProcessInfo;

const PS_LIST_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn list_own_processes() -> Result<Vec<IdeProcessInfo>> {
    list_own_processes_with_timeout(PS_LIST_TIMEOUT).await
}

async fn list_own_processes_with_timeout(timeout: Duration) -> Result<Vec<IdeProcessInfo>> {
    let mut cmd = tokio::process::Command::new("ps");
    cmd.args(["x", "-ww", "-o", "pid=", "-o", "command="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let child = cmd
        .spawn()
        .map_err(|e| Error::Upstream(format!("ps: {e}")))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| Error::Upstream("ps timed out".into()))?
        .map_err(|e| Error::Upstream(format!("ps: {e}")))?;
    Ok(parse_ps(
        &String::from_utf8_lossy(&out.stdout),
        std::process::id(),
    ))
}

/// `  123 /path/to/exe --flag` lines → processes, without the daemon itself,
/// zombies and the `ps` that listed them.
fn parse_ps(text: &str, self_pid: u32) -> Vec<IdeProcessInfo> {
    let mut out: Vec<IdeProcessInfo> = text
        .lines()
        .filter_map(|l| {
            let (pid, command) = l.trim_start().split_once(' ')?;
            let pid: u32 = pid.parse().ok()?;
            let command = command.trim().to_string();
            let exe = command.split_whitespace().next()?;
            let name = exe.rsplit('/').next().unwrap_or(exe).to_string();
            (pid != self_pid && !command.starts_with('<') && !command.starts_with("ps x "))
                .then_some(IdeProcessInfo { pid, name, command })
        })
        .collect();
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pid_and_command_newest_first_without_self_zombies_or_ps() {
        let text = "  466 /opt/homebrew/bin/python3 app.py --port 5678
  534 <defunct>
  900 /usr/bin/java -agentlib:jdwp=transport=dt_socket,server=y,address=*:5005 -jar a.jar
 1000 ps x -ww -o pid= -o command=
 1200 /Users/me/otto/ottod --port 7700
";
        let got = parse_ps(text, 1200);
        assert_eq!(
            got.iter()
                .map(|p| (p.pid, p.name.as_str()))
                .collect::<Vec<_>>(),
            vec![(900, "java"), (466, "python3")]
        );
        assert_eq!(
            got[1].command,
            "/opt/homebrew/bin/python3 app.py --port 5678"
        );
    }

    #[tokio::test]
    async fn lists_a_process_this_user_started() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let list = list_own_processes().await.unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let me = list
            .iter()
            .find(|p| p.pid == pid)
            .expect("the child is listed");
        assert_eq!(
            (me.name.as_str(), me.command.as_str()),
            ("sleep", "sleep 30")
        );
    }

    #[tokio::test]
    async fn list_own_processes_enforces_timeout() {
        let err = list_own_processes_with_timeout(Duration::ZERO)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
    }
}
