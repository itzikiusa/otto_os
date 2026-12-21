//! Only locally provisioned global packages. Never search the repository,
//! invoke package managers or inherit the daemon environment.
use super::{TIMEOUT, VERSION};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncReadExt;

const PROFILE: &str = include_str!("compare.sb");
const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;

struct Runtime {
    node: PathBuf,
    package: PathBuf,
    cli: PathBuf,
}

impl Runtime {
    fn locate(prefix: &Path) -> Option<Self> {
        let node = prefix.join("bin/node").canonicalize().ok()?;
        let package = prefix.join("lib/node_modules/ccusage");
        let cli = prefix.join("bin/ccusage").canonicalize().ok()?;
        if !node.starts_with(prefix)
            || !node.is_file()
            || package.canonicalize().ok()? != package
            || !cli.starts_with(&package)
            || !cli.is_file()
        {
            return None;
        }
        Some(Self { node, package, cli })
    }

    async fn invoke(&self, home: &Path, args: &[String]) -> Result<Vec<u8>, String> {
        let failed =
            || "The sandboxed ccusage command failed. Check the local installation.".to_owned();
        let mut child = tokio::process::Command::new("/usr/bin/sandbox-exec")
            .arg("-D")
            .arg(format!("NODE={}", self.node.display()))
            .arg("-D")
            .arg(format!("PACKAGE={}", self.package.display()))
            .arg("-D")
            .arg(format!("HOME={}", home.display()))
            .arg("-p")
            .arg(PROFILE)
            .arg(&self.node)
            .arg(&self.cli)
            .args(args)
            .current_dir(&self.package)
            .env_clear()
            .env("HOME", home)
            .env("OPENSSL_CONF", "/dev/null")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            // Never echo transcript fragments or paths from the tool.
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| failed())?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(failed)?
            .take(OUTPUT_LIMIT + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| failed())?;
        if output.len() as u64 > OUTPUT_LIMIT {
            return Err("ccusage output was too large. Choose a shorter range.".into());
        }
        if !child.wait().await.map_err(|_| failed())?.success() {
            return Err(failed());
        }
        Ok(output)
    }

    async fn compare(&self, home: &Path, args: &[String]) -> Result<Value, String> {
        // No transcript access during the version probe.
        let empty = tempfile::tempdir().map_err(|_| "Couldn’t prepare ccusage.")?;
        let version = self.invoke(empty.path(), &["--version".into()]).await?;
        if !version_matches(&version) {
            return Err(format!(
                "This comparison needs ccusage {VERSION}. Check your local version."
            ));
        }
        let bytes = self.invoke(home, args).await?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid ccusage JSON.")?;
        if !value.get("daily").is_some_and(Value::is_array) {
            return Err("ccusage returned no daily breakdown.".into());
        }
        Ok(value)
    }
}

fn version_matches(version: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(version) else {
        return false;
    };
    let text = text.trim();
    let text = text
        .strip_prefix("ccusage ")
        .or_else(|| text.strip_prefix("ccusage/"))
        .unwrap_or(text);
    text.strip_prefix('v').unwrap_or(text) == VERSION
}

pub async fn run(args: &[String]) -> Result<Value, String> {
    if !cfg!(target_os = "macos") || !Path::new("/usr/bin/sandbox-exec").is_file() {
        return Err("ccusage needs the macOS sandbox. Otto reports are still available.".into());
    }
    let runtime = ["/opt/homebrew", "/usr/local"].into_iter()
        .find_map(|prefix| Runtime::locate(Path::new(prefix)))
        .ok_or_else(|| format!("Install Node.js and ccusage {VERSION} together in /opt/homebrew or /usr/local to compare."))?;
    let home = dirs::home_dir()
        .and_then(|dir| dir.canonicalize().ok())
        .filter(|dir| dir.parent().is_some() && dir.to_str().is_some())
        .ok_or("Couldn’t locate the transcript directory.")?;
    tokio::time::timeout(TIMEOUT, runtime.compare(&home, args))
        .await
        .map_err(|_| format!("ccusage timed out after {}s", TIMEOUT.as_secs()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_entry_point_must_be_in_the_fixed_package() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(tmp.path().join("lib/node_modules/ccusage")).unwrap();
        std::fs::write(bin.join("node"), b"fixture").unwrap();
        std::fs::write(bin.join("ccusage"), b"unrelated").unwrap();
        assert!(Runtime::locate(tmp.path()).is_none());
    }

    #[test]
    fn version_pin_rejects_prefixes_and_missing_versions() {
        assert!(version_matches(b"20.0.26\n"));
        assert!(version_matches(b"ccusage v20.0.26\n"));
        assert!(!version_matches(b"20.0.260"));
        assert!(!version_matches(b"20.0.26-beta"));
        assert!(!version_matches(b""));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn offline_fixture_runs_both_phases_and_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let package = root.join("fixture");
        let home = root.join("home");
        let transcripts = home.join(".claude/projects/demo");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir_all(&transcripts).unwrap();
        std::fs::write(transcripts.join("session.jsonl"), b"ok\n").unwrap();
        std::fs::write(home.join("private"), b"denied\n").unwrap();
        let runtime = Runtime {
            node: PathBuf::from("/bin/bash"),
            cli: package.join("fixture.sh"),
            package,
        };
        // All paths are synthetic. A shell fixture stands in for Node.
        let script = r#"
            if [ "$1" = "--version" ]; then
                echo 20.0.26
                exit
            fi
            read line < "$HOME/.claude/projects/demo/session.jsonl" || exit 1
            [ "$line" = ok ] || exit 1
            if read line < "$HOME/private"; then exit 1; fi
            echo '{"daily":[{"date":"2026-12-01","inputTokens":4}]}'
        "#;
        std::fs::write(&runtime.cli, script).unwrap();
        let args = super::super::args("2026-12-01", "2026-12-01");
        let parsed = runtime.compare(&home, &args).await.unwrap();
        assert_eq!(super::super::parse_daily(&parsed)[0].totals.input_tokens, 4);
        std::fs::write(&runtime.cli, script.replace(VERSION, "19.0.0")).unwrap();
        assert!(runtime
            .compare(&home, &args)
            .await
            .unwrap_err()
            .contains(VERSION));
    }
}
