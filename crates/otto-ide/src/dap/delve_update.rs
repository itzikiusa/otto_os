//! Keeps Delve current with the project's Go: a Delve that would refuse the launch
//! ("Version of Delve is too old for Go version …") is replaced by the newest one
//! first, in Otto's own toolchains folder. The copy the person installed is never touched.
//!
//! Delve 1.N debugs Go up to 1.N, so the two minor versions tell. When the update
//! fails (offline, a proxy) the old Delve is started anyway: its refusal is still
//! mapped to `tool_outdated:go:dap`, which offers the update by hand.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use tokio::process::Command;

use crate::proc_group::wait_bounded;
use crate::toolchains_catalog::DLV_PKG;

/// `go env` / `dlv version`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Downloading and building Delve on a slow line.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// After an update that did not help, starts go straight to the old Delve this long.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const OUTPUT_CAP: usize = 64 * 1024;

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Folder → when the last update that did not help ended.
static GAVE_UP: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);
type Seen = HashMap<PathBuf, (SystemTime, String)>;
static VERSIONS: Mutex<Option<Seen>> = Mutex::new(None);

/// The Delve to start, and a line for the session's console when something was done.
pub(super) struct CurrentDelve {
    pub bin: String,
    pub note: Option<String>,
}

pub(super) async fn ensure_current(
    data_dir: &Path,
    dlv: String,
    go: &str,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> CurrentDelve {
    let keep = |bin: String| CurrentDelve { bin, note: None };
    let Some(go_version) = go_version(go, cwd, env).await else {
        return keep(dlv);
    };
    let Some(old) = delve_version(&dlv, env).await else {
        return keep(dlv);
    };
    if !too_old(&old, &go_version) {
        return keep(dlv);
    }

    let root = data_dir.join("toolchains/go");
    let managed = root.join("bin/dlv");
    let _one_at_a_time = INSTALL.lock().await;
    // Another start may have updated it while this one waited.
    if let Some(v) = delve_version(&managed.to_string_lossy(), env).await {
        if !too_old(&v, &go_version) {
            return keep(managed.to_string_lossy().into_owned());
        }
    }
    let gave_up = GAVE_UP
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|m| m.get(&root).copied());
    if gave_up.is_some_and(|at| at.elapsed() < RETRY_AFTER) {
        return keep(dlv);
    }

    let go_minor = minor_text(&go_version);
    let failure = match install(&root, go, &go_version, env).await {
        Ok(()) => match delve_version(&managed.to_string_lossy(), env).await {
            Some(new) if !too_old(&new, &go_version) => {
                tracing::info!(%old, %new, go = %go_version, "updated Delve for the project's Go");
                return CurrentDelve {
                    bin: managed.to_string_lossy().into_owned(),
                    note: Some(format!(
                        "Delve {old} is too old for Go {go_minor}. Otto updated its own copy to {new}.\n"
                    )),
                };
            }
            Some(new) => format!("the newest Delve is {new}"),
            None => "the new Delve did not start".to_string(),
        },
        Err(e) => e,
    };
    tracing::warn!(%old, go = %go_version, error = %failure, "could not update Delve");
    GAVE_UP
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(root, Instant::now());
    CurrentDelve {
        bin: dlv,
        note: Some(format!(
            "Delve {old} is too old for Go {go_minor}, and Otto couldn’t update it: {failure}\n"
        )),
    }
}

/// Builds the newest Delve with the project's own Go next to `root`/bin and moves it in:
/// replacing a running binary in place would get it killed by macOS.
async fn install(
    root: &Path,
    go: &str,
    go_version: &str,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    let stage = root.join(".delve-stage");
    let _ = tokio::fs::remove_dir_all(&stage).await;
    for dir in [&stage, &root.join("bin")] {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut cmd = Command::new(go);
    cmd.args(["install", DLV_PKG]).current_dir(&stage);
    cmd.env_clear().envs(env);
    // What the project sets for its own build must not shape Delve's.
    for k in ["GOOS", "GOARCH", "CGO_ENABLED", "GOEXPERIMENT"] {
        cmd.env_remove(k);
    }
    cmd.env("GOBIN", &stage)
        .env("GOPATH", root.join("gopath"))
        .env("GOFLAGS", "")
        .env("GOWORK", "off")
        .env("GO111MODULE", "on")
        .env("GOTOOLCHAIN", format!("{go_version}+auto"));
    let done = match run(cmd, INSTALL_TIMEOUT).await {
        Ok(out) if out.status.success() => {
            tokio::fs::rename(stage.join("dlv"), root.join("bin/dlv"))
                .await
                .map_err(|e| format!("moving the new Delve into place: {e}"))
        }
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stderr);
            let last = text.lines().rev().find(|l| !l.trim().is_empty());
            Err(last.unwrap_or("go install failed").trim().to_string())
        }
        Err(e) => Err(format!("go install: {e}")),
    };
    let _ = tokio::fs::remove_dir_all(&stage).await;
    done
}

async fn run(mut cmd: Command, limit: Duration) -> std::io::Result<std::process::Output> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    wait_bounded(cmd.spawn()?, limit, OUTPUT_CAP).await
}

/// The Go the project builds with (its `go.mod` may pick another toolchain than `go` itself).
async fn go_version(go: &str, cwd: &str, env: &BTreeMap<String, String>) -> Option<String> {
    let mut cmd = Command::new(go);
    cmd.args(["env", "GOVERSION"]).current_dir(cwd);
    cmd.env_clear().envs(env);
    let out = run(cmd, PROBE_TIMEOUT).await.ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.split_whitespace().next()?;
    // A development build ("devel go1.28-…") has no release to match.
    (v.starts_with("go") && minor(v).is_some()).then(|| v.to_string())
}

/// `dlv version` prints "Version: 1.25.2". Asked once per file.
async fn delve_version(dlv: &str, env: &BTreeMap<String, String>) -> Option<String> {
    let path = PathBuf::from(dlv);
    let modified = tokio::fs::metadata(&path).await.ok()?.modified().ok()?;
    let seen = VERSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|m| m.get(&path).cloned());
    if let Some((at, v)) = seen {
        if at == modified {
            return Some(v);
        }
    }
    let mut cmd = Command::new(dlv);
    cmd.arg("version").env_clear().envs(env);
    let out = run(cmd, PROBE_TIMEOUT).await.ok()?;
    let v = parse_delve_version(&String::from_utf8_lossy(&out.stdout))?;
    VERSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(path, (modified, v.clone()));
    Some(v)
}

fn parse_delve_version(text: &str) -> Option<String> {
    let v = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("Version:"))?;
    let v = v.trim();
    minor(v).map(|_| v.to_string())
}

/// `major.minor` of "go1.27.3", "1.27rc1", "1.25.2".
fn minor(v: &str) -> Option<(u32, u32)> {
    let mut parts = v.trim_start_matches("go").split('.');
    let major = parts.next()?.parse().ok()?;
    let rest = parts.next()?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    Some((major, rest[..digits].parse().ok()?))
}

fn minor_text(v: &str) -> String {
    minor(v).map_or_else(|| v.to_string(), |(a, b)| format!("{a}.{b}"))
}

fn too_old(delve: &str, go: &str) -> bool {
    matches!((minor(delve), minor(go)), (Some(d), Some(g)) if d < g)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    struct Fixture {
        tmp: tempfile::TempDir,
        env: BTreeMap<String, String>,
    }

    impl Fixture {
        /// A person's Delve `have`, and a Go 1.27 whose `go install` runs `install`.
        fn new(have: &str, install: &str) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let p = tmp.path();
            script(&p.join("mine/dlv"), &format!("echo 'Version: {have}'"));
            let log = p.join("installs");
            script(
                &p.join("go"),
                &format!(
                    "[ \"$1\" = env ] && {{ echo go1.27.3; exit 0; }}\necho \"$2 $GOTOOLCHAIN [$GOFLAGS] [$GOOS]\" >> '{}'\n{install}",
                    log.display()
                ),
            );
            let env = BTreeMap::from([
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("GOFLAGS".to_string(), "-mod=vendor".to_string()),
                ("GOOS".to_string(), "linux".to_string()),
            ]);
            Self { tmp, env }
        }
        async fn ensure(&self) -> CurrentDelve {
            let p = self.tmp.path();
            ensure_current(
                &p.join("data"),
                self.mine(),
                &p.join("go").to_string_lossy(),
                &p.to_string_lossy(),
                &self.env,
            )
            .await
        }
        fn mine(&self) -> String {
            self.tmp
                .path()
                .join("mine/dlv")
                .to_string_lossy()
                .into_owned()
        }
        fn managed(&self) -> PathBuf {
            self.tmp.path().join("data/toolchains/go/bin/dlv")
        }
        fn installs(&self) -> Vec<String> {
            std::fs::read_to_string(self.tmp.path().join("installs"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }
    }

    const NEW: &str =
        "printf '#!/bin/sh\\necho Version: 1.28.0\\n' > \"$GOBIN/dlv\"; chmod 755 \"$GOBIN/dlv\"";

    #[tokio::test]
    async fn an_old_delve_is_replaced_by_ottos_own_and_the_persons_copy_stays() {
        let f = Fixture::new("1.25.2", NEW);
        let before = std::fs::read(f.mine()).unwrap();
        let got = f.ensure().await;
        assert_eq!(got.bin, f.managed().to_string_lossy());
        let note = got.note.unwrap();
        assert!(
            note.contains("1.25.2") && note.contains("Go 1.27") && note.contains("1.28.0"),
            "{note}"
        );
        assert_eq!(std::fs::read(f.mine()).unwrap(), before);
        // The project's own flags and target system stay out of Delve's build.
        assert_eq!(f.installs(), [format!("{DLV_PKG} go1.27.3+auto [] []")]);
        assert!(!f
            .tmp
            .path()
            .join("data/toolchains/go/.delve-stage")
            .exists());

        let again = f.ensure().await;
        assert_eq!(
            (again.bin, again.note),
            (f.managed().to_string_lossy().into_owned(), None)
        );
        assert_eq!(f.installs().len(), 1);
    }

    #[tokio::test]
    async fn starts_at_the_same_time_update_it_once() {
        let f = Fixture::new("1.25.2", &format!("sleep 0.3; {NEW}"));
        let (a, b) = tokio::join!(f.ensure(), f.ensure());
        assert_eq!((a.bin, f.installs().len()), (b.bin, 1));
    }

    #[tokio::test]
    async fn a_delve_that_fits_is_left_alone() {
        let f = Fixture::new("1.27.0", NEW);
        let got = f.ensure().await;
        assert_eq!((got.bin, got.note), (f.mine(), None));
        assert!(f.installs().is_empty());
    }

    #[tokio::test]
    async fn a_failed_update_starts_the_old_one_says_why_and_is_not_repeated_at_once() {
        let f = Fixture::new("1.25.2", "echo 'dial tcp: no such host' >&2; exit 1");
        let got = f.ensure().await;
        assert_eq!(got.bin, f.mine());
        assert!(got.note.unwrap().contains("dial tcp: no such host"));
        let again = f.ensure().await;
        assert_eq!((again.bin, again.note), (f.mine(), None));
        assert_eq!(f.installs().len(), 1);
    }

    #[test]
    fn versions_compare_by_minor() {
        assert!(too_old("1.25.2", "go1.27.3"));
        assert!(too_old("1.9.1", "go1.27"));
        assert!(!too_old("1.27.0", "go1.27.3"));
        assert!(!too_old("1.28.0", "go1.27rc1"));
        assert!(!too_old("unknown", "go1.27"));
        assert_eq!(
            parse_delve_version("Delve Debugger\nVersion: 1.25.2\nBuild: $Id: af3d $\n").as_deref(),
            Some("1.25.2")
        );
    }
}
