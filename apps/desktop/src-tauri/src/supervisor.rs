//! Daemon supervisor: installs ottod under launchd, health-checks it, and
//! exposes status/restart commands to the SPA.

use std::path::PathBuf;
use std::time::Duration;
use std::{fs::File, io::Read};

use serde::Serialize;

const HEALTH_URL: &str = "http://127.0.0.1:7700/api/v1/health";
const META_URL: &str = "http://127.0.0.1:7700/api/v1/meta";
const LAUNCHD_LABEL: &str = "com.otto.daemon";
/// Minimum binary size for trusting the `.stamp` fast-path (avoids coarse-mtime
/// ambiguity on tiny test fixtures while skipping 300+ MB byte-compares on real
/// `ottod` binaries).
const STAMP_MIN_BYTES: u64 = 65_536;

#[derive(Debug, Clone, Serialize)]
pub struct DaemonReport {
    pub healthy: bool,
    pub installed: bool,
    pub daemon_version: Option<String>,
    pub app_version: String,
    pub detail: String,
}

fn data_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/Application Support/Otto")
}

/// The `OTTO_SECRETS` plist entries matching the secret store ON DISK, so a
/// regenerated plist never changes which store the daemon reads:
/// - a legacy plaintext `secrets.json` (not yet secured) → `file` plus the
///   explicit `OTTO_SECRETS_ALLOW_PLAINTEXT=1` release builds require — the
///   user moves off it with Settings ▸ Security ▸ "Secure secrets…";
/// - otherwise (already secured, or a fresh install) → `encrypted`: secrets in
///   `secrets.enc`, sealed with ONE master key in the Keychain, so a re-signed
///   rebuild costs at most one Keychain prompt instead of one per secret.
fn secrets_env_xml(dir: &std::path::Path) -> String {
    let lines: &[&str] = if dir.join("secrets.json").exists() {
        &[
            "        <!-- Legacy PLAINTEXT secret store (0600 secrets.json). Secure it",
            "             from Settings > Security; the next plist rewrite then",
            "             switches to the encrypted store. -->",
            "        <key>OTTO_SECRETS</key><string>file</string>",
            "        <key>OTTO_SECRETS_ALLOW_PLAINTEXT</key><string>1</string>",
        ]
    } else {
        &[
            "        <!-- Encrypted secret store: secrets.enc sealed with one master",
            "             key in the macOS Keychain. -->",
            "        <key>OTTO_SECRETS</key><string>encrypted</string>",
        ]
    };
    lines.join("\n")
}

#[cfg(test)]
mod secrets_env_tests {
    use super::secrets_env_xml;

    #[test]
    fn plist_secrets_mode_matches_the_store_on_disk() {
        let dir = std::env::temp_dir().join(format!("otto-sup-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("secrets.json"));
        let fresh = secrets_env_xml(&dir);
        assert!(fresh.contains("<string>encrypted</string>"));
        assert!(!fresh.contains("<string>file</string>"));
        std::fs::write(dir.join("secrets.json"), "{}").unwrap();
        let legacy = secrets_env_xml(&dir);
        assert!(legacy.contains("<string>file</string>"));
        assert!(legacy.contains("OTTO_SECRETS_ALLOW_PLAINTEXT"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn installed_bin() -> PathBuf {
    data_dir().join("bin/ottod")
}

/// Once per app run, after the daemon answered healthy, remove week-old
/// `ottod.bak.<ts>` / swap-temp leftovers from `bin/` (see [`crate::bin_prune`]).
/// The live `ottod` and the one `ottod.prev` rollback copy are never touched.
fn sweep_bin_leftovers_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            let bin = data_dir().join("bin");
            crate::bin_prune::prune(
                &bin,
                crate::bin_prune::MIN_AGE,
                std::time::SystemTime::now(),
            );
        });
    });
}

fn plist_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/LaunchAgents/com.otto.daemon.plist")
}

/// Shared loopback HTTP client for health/meta probes — reused across polls so
/// `wait_healthy` never churns client pools or panics on builder failure.
fn http_client() -> Option<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .ok()
        })
        .as_ref()
}

/// Fast loopback readiness probe against `/api/v1/health` (sub-ms; never
/// waits on `/meta`'s cold tool/model inventory probes).
/// Extracts `version` if the daemon includes it in `/health`.
async fn probe_health() -> (bool, Option<String>) {
    let Some(client) = http_client() else {
        return (false, None);
    };
    let Ok(resp) = client.get(HEALTH_URL).send().await else {
        return (false, None);
    };
    if !resp.status().is_success() {
        return (false, None);
    }
    let version = resp
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|v| v.get("version")?.as_str().map(String::from));
    (true, version)
}

/// Best-effort asynchronous daemon version fetch from `/api/v1/meta`, run off
/// the launch readiness critical path.
async fn fetch_daemon_version() -> Option<String> {
    let client = http_client()?;
    let resp = client.get(META_URL).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|v| v.get("version")?.as_str().map(String::from))
}

/// Locate the ottod binary bundled beside the Rune desktop executable.
fn bundled_ottod() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join("ottod");
    candidate.exists().then_some(candidate)
}

fn daemon_needs_install() -> Result<bool, String> {
    let src = bundled_ottod().ok_or("bundled ottod not found next to app binary")?;
    let dst = installed_bin();
    if !dst.exists() {
        return Ok(true);
    }
    files_differ(&src, &dst).map_err(|e| format!("compare bundled/installed ottod: {e}"))
}

/// Hard-link (fallback: copy) the current `dst` to `ottod.prev`, replacing
/// any older one. A hard link shares the old inode, which the following
/// rename() leaves untouched — no copy cost and no in-place rewrite. Best-effort:
/// a missing backup must never block installing the new daemon.
fn keep_previous_daemon(dst: &std::path::Path) {
    if !dst.exists() {
        return;
    }
    let prev = dst.with_file_name("ottod.prev");
    let _ = std::fs::remove_file(&prev);
    if std::fs::hard_link(dst, &prev).is_err() {
        if let Err(e) = std::fs::copy(dst, &prev) {
            eprintln!(
                "otto: could not keep previous daemon as {}: {e}",
                prev.display()
            );
        }
    }
}

/// Copy `src` to a fresh sibling path `dst`, preferring an O(1) APFS
/// Copy-on-Write `clonefile(2)` on macOS (fresh inode + intact code signature
/// seal in <2 ms for a ~180 MB `ottod`) and falling back to `std::fs::copy` on
/// cross-volume / non-APFS errors (`EXDEV`, `ENOTSUP`, etc.).
fn clonefile_or_copy(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, c_int, CString};
        use std::os::unix::ffi::OsStrExt;
        unsafe extern "C" {
            fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
        }
        if let (Ok(src_c), Ok(dst_c)) = (
            CString::new(src.as_os_str().as_bytes()),
            CString::new(dst.as_os_str().as_bytes()),
        ) {
            // SAFETY: Both pointers are valid NUL-terminated C strings for the
            // duration of the syscall and `flags` is 0.
            let rc = unsafe { clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
            if rc == 0 {
                return Ok(());
            }
            let _ = std::fs::remove_file(dst);
        }
    }
    std::fs::copy(src, dst).map(|_| ())
}

/// Put the bundled `src` daemon at `dst` (temp sibling + rename) — but only
/// when the bytes differ. Returns whether `dst` changed. An identical binary
/// is left alone, and so is `ottod.prev`: a reinstall triggered by a slow or
/// failed health probe must never overwrite the real rollback copy with the
/// binary that is already running.
fn install_binary(src: &PathBuf, dst: &PathBuf) -> Result<bool, String> {
    if dst.exists() && !files_differ(src, dst).map_err(|e| format!("compare ottod: {e}"))? {
        return Ok(false);
    }
    // Clone/copy to a temp sibling and rename() into place. NEVER overwrite dst
    // in place: the kernel caches the code signature per inode, so rewriting
    // a previously-executed (or currently-running) binary's inode leaves a
    // stale signature seal → every subsequent exec dies with SIGKILL
    // (Code Signature Invalid) and launchd KeepAlive turns that into a
    // respawn/throttle loop. clonefile(2) + rename() gives new execs a fresh
    // inode with an intact seal in <2 ms on APFS, and is atomic on one volume.
    let tmp = unique_temp_path(dst);
    clonefile_or_copy(src, &tmp).map_err(|e| format!("copy ottod: {e}"))?;
    // Pre-warm macOS's per-inode AMFI / syspolicyd code-signature cache on the
    // freshly cloned binary BEFORE renaming and BEFORE `launchctl bootout` stops
    // the running daemon. On macOS, the first execve() of a fresh ~220 MiB inode
    // blocks synchronously for ~2.0–2.3 s; warming it here keeps the old daemon
    // alive while AMFI hashes the binary, and rename() preserves the inode cache
    // so launchd's exec takes ~15 ms instead of ~2.2 s.
    if let Err(e) = prewarm_binary(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // Keep the binary being replaced as `bin/ottod.prev` so a bad update can
    // be rolled back by hand (or by deploy.sh) without a rebuild.
    keep_previous_daemon(dst);
    std::fs::rename(&tmp, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("swap ottod into place: {e}")
    })?;
    write_install_stamp(src, dst);
    Ok(true)
}

/// Bounded wait for [`prewarm_binary`].
const PREWARM_TIMEOUT: Duration = Duration::from_secs(15);

/// Warm macOS's per-inode AMFI/syspolicyd code-signature cache for `path` by
/// executing `<path> prewarm-exec` (zero-work exit in `ottod`). Skipped on
/// non-macOS or tiny test fixtures (`< STAMP_MIN_BYTES`). Fails only if the
/// OS kills the binary with a signal (e.g. `SIGKILL` = invalid code signature),
/// preventing a broken binary from replacing a working daemon.
fn prewarm_binary(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if len < STAMP_MIN_BYTES {
            return Ok(());
        }
        prewarm_binary_exec(path, PREWARM_TIMEOUT)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(any(target_os = "macos", test))]
fn prewarm_binary_exec(path: &std::path::Path, timeout: Duration) -> Result<(), String> {
    use std::process::Stdio;
    let mut child = std::process::Command::new(path)
        .arg("prewarm-exec")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("prewarm ottod spawn: {e}"))?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    if let Some(sig) = status.signal() {
                        return Err(format!(
                            "prewarm ottod terminated by signal {sig} (invalid code signature?)"
                        ));
                    }
                }
                let _ = status;
                return Ok(());
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(());
            }
        }
    }
}

/// Unique sibling temp path per swap (PID + monotonic sequence) so two swaps
/// inside the same process can never collide on the same staging file.
fn unique_temp_path(dst: &std::path::Path) -> PathBuf {
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dst.with_extension(format!("tmp.{}.{seq}", std::process::id()))
}

/// What [`ensure_daemon`] does about the daemon it found.
#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    /// Healthy and current — nothing to do.
    Healthy,
    /// Same binary, launchd job loaded, but not answering yet: it is most
    /// likely still booting (offline compaction, a pre-migration snapshot —
    /// 5–7 s observed on a 373 MB DB, past the 2 s probe). Wait for it;
    /// booting it out would kill it mid-boot and restart the boot from zero.
    WaitForBoot,
    /// Bundled binary differs/missing, or the job isn't registered.
    Install,
}

fn recovery_plan(needs_install: &Result<bool, String>, healthy: bool, loaded: bool) -> Recovery {
    match (needs_install, healthy) {
        // A failed comparison can't justify replacing a daemon that answers.
        (Ok(false) | Err(_), true) => Recovery::Healthy,
        (Ok(false) | Err(_), false) if loaded => Recovery::WaitForBoot,
        _ => Recovery::Install,
    }
}

/// How long a loaded-but-silent daemon gets to finish booting before the
/// supervisor kickstarts it.
const BOOT_WAIT: Duration = Duration::from_secs(30);
/// How long `ensure_daemon` waits for health after installing/bootstrapping
/// `ottod` (large DBs take 5–7 s to finish startup/compaction).
const POST_INSTALL_WAIT: Duration = Duration::from_secs(20);

/// The detail of a HEALTHY report after an install: a running daemon whose
/// version differs from this app's leads with `version mismatch:` (the UI's
/// `daemonState.healthyWarning` shows it), and a failed install keeps its
/// reason rather than being hidden behind "healthy".
fn healthy_detail(detail: String, daemon_version: Option<&str>, app_version: &str) -> String {
    match daemon_version {
        Some(v) if v != app_version => {
            format!("version mismatch: running daemon {v}, app {app_version}; {detail}")
        }
        _ => detail,
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn a_healthy_older_daemon_after_a_failed_install_is_flagged() {
        let d = healthy_detail(
            "install failed: launchctl bootout".into(),
            Some("0.8.6-rc.8"),
            "0.8.6-rc.9",
        );
        assert!(d.starts_with("version mismatch:"), "{d}");
        assert!(d.contains("0.8.6-rc.8") && d.contains("0.8.6-rc.9"), "{d}");
        assert!(d.contains("install failed"), "{d}");
        let same = healthy_detail("daemon updated".into(), Some("0.8.6-rc.9"), "0.8.6-rc.9");
        assert_eq!(same, "daemon updated");
        assert_eq!(healthy_detail("x".into(), None, "0.8.6-rc.9"), "x");
    }

    #[test]
    fn a_wedged_daemon_points_the_user_at_restart() {
        // S10-310: the start path never kills a live process (no `-k`).
        let d = not_answering_detail(Duration::from_secs(40));
        assert!(d.contains("40 s"), "{d}");
        assert!(d.contains("Restart daemon"), "{d}");
    }

    #[test]
    fn identical_binary_and_unhealthy_daemon_waits_instead_of_reinstalling() {
        assert_eq!(
            recovery_plan(&Ok(false), false, true),
            Recovery::WaitForBoot
        );
        assert_eq!(recovery_plan(&Ok(false), true, true), Recovery::Healthy);
        // Not registered with launchd at all: only a (re)bootstrap fixes it.
        assert_eq!(recovery_plan(&Ok(false), false, false), Recovery::Install);
        assert_eq!(recovery_plan(&Ok(true), true, true), Recovery::Install);
        assert_eq!(
            recovery_plan(&Err("x".into()), true, true),
            Recovery::Healthy
        );
        assert_eq!(
            recovery_plan(&Err("x".into()), false, true),
            Recovery::WaitForBoot
        );
    }

    #[test]
    fn identical_reinstall_never_touches_the_rollback_copy() {
        let dir = std::env::temp_dir().join(format!("otto-sup-inst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("bundled");
        let dst = dir.join("ottod");
        let prev = dir.join("ottod.prev");
        std::fs::write(&src, "v2").unwrap();
        std::fs::write(&dst, "v2").unwrap();
        std::fs::write(&prev, "v1").unwrap();
        assert!(!install_binary(&src, &dst).unwrap());
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "v1");
        // A real update keeps the replaced binary.
        std::fs::write(&src, "v3").unwrap();
        assert!(install_binary(&src, &dst).unwrap());
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "v3");
        assert_eq!(std::fs::read_to_string(&prev).unwrap(), "v2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_temp_paths_never_collide_within_a_process() {
        let dst = PathBuf::from("/tmp/otto-bin/ottod");
        let a = unique_temp_path(&dst);
        let b = unique_temp_path(&dst);
        assert_ne!(a, b);
        assert_eq!(a.parent(), dst.parent());
        assert_eq!(b.parent(), dst.parent());
    }

    #[test]
    fn shared_http_client_is_reused_without_panicking() {
        let first = http_client().expect("http client builds");
        let second = http_client().expect("http client stays cached");
        assert!(std::ptr::eq(first, second));
    }

    #[tokio::test]
    async fn supervisor_op_mutex_releases_on_drop_and_blocks_reentry() {
        let guard = SUPERVISOR_OP.try_lock().expect("unlocked initially");
        assert!(SUPERVISOR_OP.try_lock().is_err(), "held while guard alive");
        drop(guard);
        assert!(
            SUPERVISOR_OP.try_lock().is_ok(),
            "released immediately on drop"
        );
    }

    #[test]
    fn post_install_wait_covers_large_db_boot_and_getuid_matches_posix() {
        assert!(POST_INSTALL_WAIT >= Duration::from_secs(15));
        #[cfg(unix)]
        {
            let expected: u32 = String::from_utf8_lossy(
                &std::process::Command::new("id")
                    .arg("-u")
                    .output()
                    .unwrap()
                    .stdout,
            )
            .trim()
            .parse()
            .unwrap();
            assert_eq!(libc_getuid(), expected);
        }
    }

    #[test]
    fn adaptive_backoff_schedules_ramp_and_cap() {
        let healthy: Vec<u64> = (0..9)
            .map(|i| backoff_delay(WAIT_HEALTHY_STEPS_MS, i).as_millis() as u64)
            .collect();
        assert_eq!(healthy, vec![10, 15, 25, 35, 50, 75, 100, 100, 100]);

        let gone: Vec<u64> = (0..7)
            .map(|i| backoff_delay(WAIT_GONE_STEPS_MS, i).as_millis() as u64)
            .collect();
        assert_eq!(gone, vec![10, 15, 25, 35, 50, 50, 50]);

        let boot: Vec<u64> = (0..5)
            .map(|i| backoff_delay(BOOTSTRAP_RETRY_STEPS_MS, i).as_millis() as u64)
            .collect();
        assert_eq!(boot, vec![25, 50, 100, 100, 100]);
    }

    #[test]
    fn early_healthy_requires_verified_matching_binary() {
        assert!(can_fast_return_healthy(true, Some(false)));
        assert!(!can_fast_return_healthy(true, Some(true)));
        assert!(!can_fast_return_healthy(true, None));
        assert!(!can_fast_return_healthy(false, Some(false)));
        assert!(!can_fast_return_healthy(false, Some(true)));
        assert!(!can_fast_return_healthy(false, None));
    }

    #[test]
    fn status_cannot_attach_to_the_outgoing_daemon() {
        let mut state = Reports::default();
        assert!(!state.pending(false).unwrap().healthy);
        let mut report = state.pending(false).unwrap();
        report.healthy = true;
        let first = state.record(&report);
        assert!(state.pending(false).is_none());
        assert!(state.after_probe(first, false, (true, None)).healthy);
        assert!(!state.after_probe(first, true, (true, None)).healthy);

        report.healthy = false;
        report.detail = "restarting daemon…".into();
        state.record(&report);
        let stale = state.after_probe(first, false, (true, None));
        assert!(!stale.healthy);
        assert_eq!(stale.detail, report.detail);

        report.healthy = true;
        report.detail.clear();
        let current = state.record(&report);
        state.cache_version(current, "current".into());
        state.cache_version(first, "old".into());
        let ready = state.after_probe(first, false, (false, None));
        assert!(ready.healthy);
        assert_eq!(ready.daemon_version.as_deref(), Some("current"));
        assert!(!state.after_probe(current, false, (false, None)).healthy);
    }

    #[test]
    fn upgrade_guard_marks_swap_in_progress_and_clears_on_drop() {
        assert!(!is_swap_in_progress());
        {
            let _guard = SwapInProgressGuard::enter();
            assert!(is_swap_in_progress());
        }
        assert!(!is_swap_in_progress());
    }

    #[test]
    fn parse_launchctl_pid_extracts_running_pid_only() {
        let running = "\tstate = running\n\tpid = 46195\n\t\tstate = active\n";
        assert_eq!(parse_launchctl_pid(running), Some(46195));
        let stopped = "\tstate = not running\n\tlast exit code = 0\n";
        assert_eq!(parse_launchctl_pid(stopped), None);
        assert_eq!(parse_launchctl_pid("pid = not-a-number\n"), None);
    }

    #[cfg(unix)]
    #[test]
    fn prewarm_binary_exec_handles_clean_exit_and_signal_kill() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("otto-sup-prewarm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ok_bin = dir.join("ok.sh");
        std::fs::write(
            &ok_bin,
            "#!/bin/sh\n[ \"$1\" = prewarm-exec ] && exit 0 || exit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&ok_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(prewarm_binary_exec(&ok_bin, Duration::from_secs(2)).is_ok());

        let sig_bin = dir.join("sig.sh");
        std::fs::write(&sig_bin, "#!/bin/sh\nkill -9 $$\n").unwrap();
        std::fs::set_permissions(&sig_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = prewarm_binary_exec(&sig_bin, Duration::from_secs(2))
            .expect_err("signal-killed binary must fail prewarm");
        assert!(err.contains("signal 9"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restart_preempt_cancels_passive_boot_wait_immediately() {
        let start_gen = RESTART_PREEMPT_GEN.load(std::sync::atomic::Ordering::Acquire);
        let waiter = tokio::spawn(async move {
            wait_healthy_or_preempt(Duration::from_secs(30), start_gen).await
        });
        tokio::task::yield_now().await;
        signal_restart_preempt();
        let res = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("preempted well inside 1 s")
            .unwrap();
        assert_eq!(res, None, "preempted boot wait returns None");
    }

    #[test]
    fn clonefile_or_copy_creates_independent_inode_with_identical_bytes() {
        let dir = std::env::temp_dir().join(format!("otto-sup-clone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("ottod.src");
        let dst = dir.join("ottod.dst");
        let payload = vec![0xAB_u8; 131_072];
        std::fs::write(&src, &payload).unwrap();
        clonefile_or_copy(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let src_ino = std::fs::metadata(&src).unwrap().ino();
            let dst_ino = std::fs::metadata(&dst).unwrap().ino();
            assert_ne!(src_ino, dst_ino, "install must use a fresh inode");
        }
        // Overwriting an existing file falls back cleanly to copy without failing.
        std::fs::write(&src, b"updated-binary").unwrap();
        clonefile_or_copy(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"updated-binary");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod keep_previous_tests {
    use super::keep_previous_daemon;

    #[test]
    fn previous_daemon_survives_the_swap() {
        let dir = std::env::temp_dir().join(format!("otto-sup-prev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("ottod");
        // Nothing installed yet → nothing kept, no error.
        let _ = std::fs::remove_file(&dst);
        keep_previous_daemon(&dst);
        assert!(!dir.join("ottod.prev").exists());
        std::fs::write(&dst, "old").unwrap();
        keep_previous_daemon(&dst);
        let tmp = dir.join("ottod.tmp");
        std::fs::write(&tmp, "new").unwrap();
        std::fs::rename(&tmp, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "new");
        assert_eq!(
            std::fs::read_to_string(dir.join("ottod.prev")).unwrap(),
            "old"
        );
        // A second update replaces the older backup.
        keep_previous_daemon(&dst);
        assert_eq!(
            std::fs::read_to_string(dir.join("ottod.prev")).unwrap(),
            "new"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn stamp_path(dst: &std::path::Path) -> Option<PathBuf> {
    let mut name = dst.file_name()?.to_os_string();
    name.push(".stamp");
    Some(dst.with_file_name(name))
}

fn mtime_nanos(meta: &std::fs::Metadata) -> Option<u128> {
    meta.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

/// Process-local cache of the last verified `(identity_key, differs)` pair so
/// `install_binary` never repeats a full byte-by-byte compare immediately
/// after `daemon_needs_install` already ran it.
static VERIFIED_IDENTITY: std::sync::Mutex<Option<(String, bool)>> = std::sync::Mutex::new(None);

fn file_identity_tag(meta: &std::fs::Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!(
            "{}:{}:{}",
            meta.ino(),
            meta.len(),
            mtime_nanos(meta)?
        ))
    }
    #[cfg(not(unix))]
    {
        Some(format!("{}:{}", meta.len(), mtime_nanos(meta)?))
    }
}

fn pair_stamp(a: &std::fs::Metadata, b: &std::fs::Metadata) -> Option<String> {
    Some(format!(
        "{}|{}",
        file_identity_tag(a)?,
        file_identity_tag(b)?
    ))
}

fn identity_cache_key(a: &std::path::Path, b: &std::path::Path, stamp: &str) -> String {
    format!("{}|{}|{stamp}", a.display(), b.display())
}

fn write_atomic_sync(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    crate::fs_atomic::write_atomic(path, data)
}

fn write_install_stamp(src: &std::path::Path, dst: &std::path::Path) {
    let (Ok(a), Ok(b)) = (std::fs::metadata(src), std::fs::metadata(dst)) else {
        return;
    };
    if a.len() < STAMP_MIN_BYTES {
        return;
    }
    if let (Some(path), Some(stamp)) = (stamp_path(dst), pair_stamp(&a, &b)) {
        if let Err(e) = write_atomic_sync(&path, stamp.as_bytes()) {
            eprintln!("supervisor: failed to persist daemon stamp: {e}");
        }
        if let Ok(mut cache) = VERIFIED_IDENTITY.lock() {
            *cache = Some((identity_cache_key(src, dst, &stamp), false));
        }
    }
}

/// Fast metadata/stamp-only check for whether the installed daemon matches the
/// bundled one. Never reads binary bytes: returns `Some(false)` when verified
/// identical, `Some(true)` when definitely missing/different, or `None` when a
/// byte comparison is needed off the critical path.
fn daemon_needs_install_fast() -> Option<bool> {
    let src = bundled_ottod()?;
    let dst = installed_bin();
    let a_meta = std::fs::metadata(&src).ok()?;
    let Ok(b_meta) = std::fs::metadata(&dst) else {
        return Some(true);
    };
    if a_meta.len() != b_meta.len() {
        return Some(true);
    }
    if a_meta.len() < STAMP_MIN_BYTES {
        return None;
    }
    let expected = pair_stamp(&a_meta, &b_meta)?;
    let key = identity_cache_key(&src, &dst, &expected);
    if let Ok(cache) = VERIFIED_IDENTITY.lock() {
        if let Some((cached_key, differs)) = cache.as_ref() {
            if cached_key == &key {
                return Some(*differs);
            }
        }
    }
    if let Some(path) = stamp_path(&dst) {
        if std::fs::read_to_string(&path).is_ok_and(|s| s.trim() == expected) {
            if let Ok(mut cache) = VERIFIED_IDENTITY.lock() {
                *cache = Some((key, false));
            }
            return Some(false);
        }
    }
    None
}

fn files_differ(a: &PathBuf, b: &PathBuf) -> std::io::Result<bool> {
    let a_meta = std::fs::metadata(a)?;
    let b_meta = std::fs::metadata(b)?;
    if a_meta.len() != b_meta.len() {
        return Ok(true);
    }

    let expected_stamp = if a_meta.len() >= STAMP_MIN_BYTES {
        pair_stamp(&a_meta, &b_meta)
    } else {
        None
    };
    if let Some(expected) = expected_stamp.as_deref() {
        let key = identity_cache_key(a, b, expected);
        if let Ok(cache) = VERIFIED_IDENTITY.lock() {
            if let Some((cached_key, differs)) = cache.as_ref() {
                if cached_key == &key {
                    return Ok(*differs);
                }
            }
        }
        if let Some(path) = stamp_path(b) {
            if std::fs::read_to_string(&path).is_ok_and(|s| s.trim() == expected) {
                if let Ok(mut cache) = VERIFIED_IDENTITY.lock() {
                    *cache = Some((key, false));
                }
                return Ok(false);
            }
        }
    }

    let mut a_file = File::open(a)?;
    let mut b_file = File::open(b)?;
    let mut a_buf = vec![0_u8; 65_536];
    let mut b_buf = vec![0_u8; 65_536];
    loop {
        let a_read = a_file.read(&mut a_buf)?;
        let b_read = b_file.read(&mut b_buf)?;
        if a_read != b_read {
            if let Some(expected) = expected_stamp.as_deref() {
                if let Ok(mut cache) = VERIFIED_IDENTITY.lock() {
                    *cache = Some((identity_cache_key(a, b, expected), true));
                }
            }
            return Ok(true);
        }
        if a_read == 0 {
            if let Some(expected) = expected_stamp {
                if let Some(path) = stamp_path(b) {
                    if let Err(e) = write_atomic_sync(&path, expected.as_bytes()) {
                        eprintln!("supervisor: failed to persist verified stamp: {e}");
                    }
                }
                if let Ok(mut cache) = VERIFIED_IDENTITY.lock() {
                    *cache = Some((identity_cache_key(a, b, &expected), false));
                }
            }
            return Ok(false);
        }
        if a_buf[..a_read] != b_buf[..b_read] {
            if let Some(expected) = expected_stamp.as_deref() {
                if let Ok(mut cache) = VERIFIED_IDENTITY.lock() {
                    *cache = Some((identity_cache_key(a, b, expected), true));
                }
            }
            return Ok(true);
        }
    }
}

/// Copy the bundled daemon into place and (re)write + load the launchd agent.
fn install_daemon() -> Result<String, String> {
    let src = bundled_ottod().ok_or("bundled ottod not found next to app binary")?;
    let dst = installed_bin();
    let dst_parent = dst.parent().ok_or("invalid daemon binary path")?;
    std::fs::create_dir_all(dst_parent).map_err(|e| e.to_string())?;
    install_binary(&src, &dst)?;

    let logs = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library/Logs/Otto");
    let _ = std::fs::create_dir_all(&logs);
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{LAUNCHD_LABEL}</string>
    <key>ProgramArguments</key>
    <array><string>{}</string></array>
    <key>EnvironmentVariables</key>
    <dict>
{}
    </dict>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
    <!-- Without a ProcessType launchd applies "light resource limits"
         (CPU/I-O throttling), inherited by every PTY child — the reader
         thread, the WS loop and the CLI echoing keystrokes all run throttled
         under contention. Interactive = app-level QoS, like a foreground
         app. The re-bootstrap below applies it on the next app update. -->
    <key>ProcessType</key><string>Interactive</string>
    <!-- launchd SIGKILLs a job this long after SIGTERM (default 20 s). The
         daemon's worst-case stop is ~24 s: a 3 s HTTP drain, an 18 s
         teardown deadline shared by every step (ClickHouse's flush slot
         reserved), and a 2 s runtime shutdown. -->
    <key>ExitTimeOut</key><integer>30</integer>
    <!-- A panic or abort writes to stderr before the tracing file sees it. -->
    <key>StandardOutPath</key><string>{}/ottod.stdout.log</string>
    <key>StandardErrorPath</key><string>{}/ottod.stderr.log</string>
</dict>
</plist>
"#,
        dst.display(),
        secrets_env_xml(&data_dir()),
        logs.display(),
        logs.display(),
    );
    let pp = plist_path();
    let pp_parent = pp.parent().ok_or("invalid launchd plist path")?;
    std::fs::create_dir_all(pp_parent).map_err(|e| e.to_string())?;
    write_atomic_sync(&pp, plist.as_bytes()).map_err(|e| e.to_string())?;

    let uid = libc_getuid();
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{LAUNCHD_LABEL}");

    // Re-bootstrap: boot out any existing instance, then bootstrap the new one.
    //
    // THE GOTCHA (debugged the hard way): `launchctl bootout` is ASYNCHRONOUS and
    // ottod's own shutdown is NOT instant — it terminates live sessions, flushes
    // ClickHouse and closes Slack sockets first. Measured on this machine: 0.2–0.4s
    // when idle but 4.9–6.0s under load. Bootstrapping the same label before launchd
    // has reaped the old job fails with "Input/output error", so a retry budget
    // shorter than the shutdown burns every attempt against a still-dying instance
    // and gives up. The failure is SILENT and total: the plist is on disk but the
    // service is unregistered ("Could not find service … in domain for user gui"),
    // so KeepAlive/RunAtLoad can never fire and NOTHING retries — the app comes up
    // with no daemon behind it. The old budget was 12 × 300ms = 3.6s, i.e. inside
    // the observed shutdown range, which is exactly why this struck intermittently.
    //
    // THE FIX: don't race the teardown — WAIT for the label to actually disappear,
    // then bootstrap with a budget far past the worst observed shutdown, and verify
    // the service is really loaded rather than trusting a single exit code.
    let bootout = std::process::Command::new("launchctl")
        .args(["bootout", &target])
        .output();
    // Best-effort: if it somehow never unloads we still try to bootstrap below —
    // "already bootstrapped" is treated as success there.
    if bootout.as_ref().is_ok_and(|o| o.status.success()) || service_loaded(&target) {
        wait_service_gone(&target, Duration::from_secs(20));
    }

    let mut last_err = String::new();
    let mut bootstrapped = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut attempt = 0_usize;
    loop {
        let out = std::process::Command::new("launchctl")
            .arg("bootstrap")
            .arg(&domain)
            .arg(&pp)
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            bootstrapped = true;
            break;
        }
        last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // The other side of the race: it's already loaded — that's fine.
        if last_err.contains("already bootstrapped") {
            bootstrapped = true;
            break;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        let delay = backoff_delay(BOOTSTRAP_RETRY_STEPS_MS, attempt)
            .min(deadline.saturating_duration_since(now));
        attempt = attempt.saturating_add(1);
        std::thread::sleep(delay);
    }
    if !bootstrapped {
        return Err(format!(
            "launchctl bootstrap failed after 20s: {last_err} \
             (recover with: launchctl bootstrap {domain} {})",
            pp.display()
        ));
    }
    // RunAtLoad starts it, but kickstart guarantees it's running right now.
    // A successful kickstart also proves the label is registered, avoiding an
    // extra `launchctl print` subprocess on the happy path.
    let kicked = std::process::Command::new("launchctl")
        .args(["kickstart", &target])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    // Never report success on an unregistered service: that is the exact state
    // that used to go unnoticed until the user found a UI with no backend.
    if !kicked && !service_loaded(&target) {
        return Err(format!(
            "launchctl reported success but {LAUNCHD_LABEL} is not loaded \
             (recover with: launchctl bootstrap {domain} {})",
            pp.display()
        ));
    }
    Ok("installed and started".into())
}

/// Extract `pid = <N>` from `launchctl print <target>` stdout.
fn parse_launchctl_pid(stdout: &str) -> Option<u32> {
    stdout.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("pid = ")?;
        rest.trim().parse::<u32>().ok()
    })
}

/// Query `(loaded, running_pid)` in a single `launchctl print` invocation.
fn service_state(target: &str) -> (bool, Option<u32>) {
    let Ok(out) = std::process::Command::new("launchctl")
        .args(["print", target])
        .output()
    else {
        return (false, None);
    };
    if !out.status.success() {
        return (false, None);
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    (true, parse_launchctl_pid(&stdout))
}

/// Is the launchd job registered in the domain? `launchctl print` exits non-zero
/// ("Could not find service …") when it is not.
fn service_loaded(target: &str) -> bool {
    service_state(target).0
}

/// Adaptive polling schedules (ms) — fast detection on the first few polls
/// without burning CPU during long waits.
const WAIT_HEALTHY_STEPS_MS: &[u64] = &[10, 15, 25, 35, 50, 75, 100];
const WAIT_GONE_STEPS_MS: &[u64] = &[10, 15, 25, 35, 50];
const BOOTSTRAP_RETRY_STEPS_MS: &[u64] = &[25, 50, 100];

fn backoff_delay(steps_ms: &[u64], attempt: usize) -> Duration {
    let ms = steps_ms
        .get(attempt)
        .or_else(|| steps_ms.last())
        .copied()
        .unwrap_or(50);
    Duration::from_millis(ms)
}

/// Poll until the job is gone from the domain, up to `budget`. `bootout` returns
/// immediately while launchd is still tearing the job down, and bootstrapping in
/// that window fails — so callers must wait it out rather than retry blindly.
/// Returns false if it was still loaded when the budget ran out.
fn wait_service_gone(target: &str, budget: Duration) -> bool {
    let deadline = std::time::Instant::now() + budget;
    let mut attempt = 0_usize;
    loop {
        if !service_loaded(target) {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let delay =
            backoff_delay(WAIT_GONE_STEPS_MS, attempt).min(deadline.saturating_duration_since(now));
        attempt = attempt.saturating_add(1);
        std::thread::sleep(delay);
    }
}

#[cfg(unix)]
fn libc_getuid() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: `getuid(2)` is an infallible POSIX syscall with no preconditions.
    unsafe { getuid() }
}

#[cfg(not(unix))]
fn libc_getuid() -> u32 {
    501
}

/// Poll [`probe_health`] with fast adaptive backoff for up to `budget`.
async fn wait_healthy(budget: Duration) -> (bool, Option<String>) {
    let deadline = tokio::time::Instant::now() + budget;
    let mut attempt = 0_usize;
    loop {
        let (ok, version) = probe_health().await;
        if ok {
            return (true, version);
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return (false, None);
        }
        let delay = backoff_delay(WAIT_HEALTHY_STEPS_MS, attempt)
            .min(deadline.saturating_duration_since(now));
        attempt = attempt.saturating_add(1);
        tokio::time::sleep(delay).await;
    }
}

/// Wait until `target`'s running PID is no longer `old_pid` (up to `budget`),
/// so a subsequent `/health` probe never accidentally hits the old daemon right
/// before `launchctl kickstart -k` finishes stopping it.
fn wait_pid_changed(target: &str, old_pid: u32, budget: Duration) -> bool {
    let deadline = std::time::Instant::now() + budget;
    let mut attempt = 0_usize;
    loop {
        if service_state(target).1 != Some(old_pid) {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let delay =
            backoff_delay(WAIT_GONE_STEPS_MS, attempt).min(deadline.saturating_duration_since(now));
        attempt = attempt.saturating_add(1);
        std::thread::sleep(delay);
    }
}

/// `launchctl print` off the async runtime (it is a blocking process spawn).
async fn service_state_async(target: &str) -> (bool, Option<u32>) {
    let t = target.to_string();
    tokio::task::spawn_blocking(move || service_state(&t))
        .await
        .unwrap_or((false, None))
}

async fn service_loaded_async(target: &str) -> bool {
    service_state_async(target).await.0
}

/// The final detail when a loaded daemon never answered: this path only
/// kickstarts WITHOUT `-k` (never kills a live instance), so a live but
/// wedged process needs the user's explicit Restart — the "Restart daemon"
/// button on Otto's offline screen and in the menu-bar popover, or the
/// menu-bar item's right-click menu (error-handling-5-01).
fn not_answering_detail(waited: Duration) -> String {
    format!(
        "daemon loaded but not answering after {} s — click Restart daemon (Otto's offline screen or the menu-bar item) to replace a wedged process; see ~/Library/Logs/Otto/ottod.stderr.log (crashes, lock refusals) and ottod.log.YYYY-MM-DD",
        waited.as_secs()
    )
}

/// The last report the supervisor published, so a window that opens after the
/// boot-time `otto://daemon-state` event still gets the diagnosis
/// (`daemon_status` carries its detail while the daemon is down).
static LAST_REPORT: std::sync::Mutex<Reports> = std::sync::Mutex::new(Reports {
    revision: 0,
    latest: None,
});

#[derive(Default)]
struct Reports {
    revision: u64,
    latest: Option<DaemonReport>,
}

impl Reports {
    fn record(&mut self, report: &DaemonReport) -> u64 {
        self.revision += 1;
        self.latest = Some(report.clone());
        self.revision
    }

    fn cache_version(&mut self, revision: u64, version: String) {
        if revision == self.revision {
            if let Some(report) = &mut self.latest {
                report.daemon_version = Some(version);
            }
        }
    }

    /// Before the supervisor compares the bundled and installed binaries,
    /// even a successful health probe may belong to the outgoing daemon.
    fn pending(&self, swapping: bool) -> Option<DaemonReport> {
        let detail = match &self.latest {
            None => "checking daemon…",
            Some(last) if swapping && !last.healthy => &last.detail,
            Some(_) if swapping => "updating daemon…",
            Some(_) => return None,
        };
        Some(DaemonReport {
            healthy: false,
            installed: installed_bin().exists(),
            daemon_version: None,
            app_version: env!("CARGO_PKG_VERSION").into(),
            detail: detail.into(),
        })
    }

    fn after_probe(
        &self,
        revision: u64,
        swapping: bool,
        health: (bool, Option<String>),
    ) -> DaemonReport {
        if let Some(pending) = self.pending(swapping) {
            return pending;
        }
        let Some(last) = self.latest.as_ref() else {
            let (healthy, version) = health;
            return DaemonReport {
                healthy,
                installed: installed_bin().exists(),
                daemon_version: if healthy { version } else { None },
                app_version: env!("CARGO_PKG_VERSION").into(),
                detail: String::new(),
            };
        };
        // The whole restart can fit inside a slow request to the old daemon.
        if revision != self.revision {
            return last.clone();
        }
        let (healthy, version) = health;
        DaemonReport {
            healthy,
            installed: installed_bin().exists(),
            daemon_version: if healthy {
                version.or_else(|| last.daemon_version.clone())
            } else {
                None
            },
            app_version: env!("CARGO_PKG_VERSION").into(),
            detail: if !healthy && !last.healthy {
                last.detail.clone()
            } else {
                String::new()
            },
        }
    }
}

fn reports() -> std::sync::MutexGuard<'static, Reports> {
    LAST_REPORT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Serializes every install/bootstrap/restart lifecycle mutation across the
/// boot path, `daemon_start`, `daemon_restart` and `daemon_install`. Using a
/// mutex guard guarantees release even if an operation panics or is cancelled.
static SUPERVISOR_OP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Monotonic counter + wakeup used by `daemon_restart` to preempt a passive
/// `Recovery::WaitForBoot` poll inside `ensure_daemon` immediately instead of
/// queuing behind up to 40 s of boot waiting.
static RESTART_PREEMPT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RESTART_PREEMPT: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// Set while an upgrade or explicit restart is swapping the daemon binary /
/// bouncing launchd. Prevents `daemon_status()` from reporting a false
/// `healthy: true` against the about-to-be-killed old `ottod` during
/// `prewarm_binary()` + `bootout`.
static SWAP_IN_PROGRESS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct SwapInProgressGuard;

impl SwapInProgressGuard {
    fn enter() -> Self {
        SWAP_IN_PROGRESS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self
    }
}

impl Drop for SwapInProgressGuard {
    fn drop(&mut self) {
        SWAP_IN_PROGRESS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

fn is_swap_in_progress() -> bool {
    SWAP_IN_PROGRESS.load(std::sync::atomic::Ordering::Acquire) > 0
}

/// Only report immediate `healthy: true` when the running daemon is verified
/// identical to the bundled binary (`fast_check == Some(false)`). Never publish
/// a false `healthy: true` when an upgrade swap is pending or undetermined.
fn can_fast_return_healthy(healthy: bool, fast_check: Option<bool>) -> bool {
    healthy && fast_check == Some(false)
}

fn signal_restart_preempt() {
    RESTART_PREEMPT_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
    RESTART_PREEMPT.notify_waiters();
}

/// Poll [`wait_healthy`] unless a user-initiated `daemon_restart` preempts the
/// passive wait (returns `None` on preemption).
async fn wait_healthy_or_preempt(
    budget: Duration,
    start_gen: u64,
) -> Option<(bool, Option<String>)> {
    if RESTART_PREEMPT_GEN.load(std::sync::atomic::Ordering::Acquire) != start_gen {
        return None;
    }
    let notified = RESTART_PREEMPT.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    if RESTART_PREEMPT_GEN.load(std::sync::atomic::Ordering::Acquire) != start_gen {
        return None;
    }
    tokio::select! {
        res = wait_healthy(budget) => Some(res),
        _ = notified => None,
    }
}

/// Emit `report` as `otto://daemon-state` to every window and remember it.
pub fn publish(app: &crate::native::AppHandle, report: &DaemonReport) {
    let revision = reports().record(report);
    let _ = app.emit("otto://daemon-state", report);
    // Version metadata can arrive after another restart. Enrich only that
    // snapshot, without emitting a second (potentially stale) ready event.
    if report.healthy && report.daemon_version.is_none() {
        tokio::spawn(async move {
            if let Some(version) = fetch_daemon_version().await {
                reports().cache_version(revision, version);
            }
        });
    }
}

/// [`ensure_daemon`] with every interim and final report published. While
/// another supervisor operation is already in flight, answers the current
/// status instead of starting a second install.
pub async fn ensure_and_publish(app: &crate::native::AppHandle) -> DaemonReport {
    let start_gen = RESTART_PREEMPT_GEN.load(std::sync::atomic::Ordering::Acquire);
    let Ok(_guard) = SUPERVISOR_OP.try_lock() else {
        return daemon_status().await;
    };
    let report = ensure_daemon(start_gen, |interim| publish(app, interim)).await;
    publish(app, &report);
    report
}

/// Health-check; install + start when the daemon is down. Called at app start
/// and by the "Start daemon" command. `progress` receives an interim report
/// before a long wait (up to [`BOOT_WAIT`] + 10 s for a booting daemon) or
/// before an upgrade swap. Never emits a false `healthy: true` when
/// `daemon_needs_install_fast() != Some(false)`, preventing the UI from opening
/// agent connections against an old daemon that is about to be `bootout`'d.
async fn ensure_daemon(start_gen: u64, progress: impl Fn(&DaemonReport)) -> DaemonReport {
    let app_version = env!("CARGO_PKG_VERSION").to_string();
    let fast_check = daemon_needs_install_fast();
    // A missing or definitely different binary always needs installation.
    // A wedged outgoing process must not cost a two-second probe timeout
    // before the new binary can even begin prewarming.
    let (healthy, daemon_version) = if fast_check == Some(true) {
        (false, None)
    } else {
        probe_health().await
    };
    if can_fast_return_healthy(healthy, fast_check) {
        sweep_bin_leftovers_once();
        return DaemonReport {
            healthy: true,
            installed: installed_bin().exists(),
            daemon_version,
            app_version,
            detail: "daemon healthy".into(),
        };
    }
    let target = format!("gui/{}/{LAUNCHD_LABEL}", libc_getuid());
    let (needs_install, loaded) = tokio::join!(
        async {
            if let Some(needs) = fast_check {
                Ok(needs)
            } else {
                tokio::task::spawn_blocking(daemon_needs_install)
                    .await
                    .unwrap_or_else(|e| Err(format!("update check panicked: {e}")))
            }
        },
        async { fast_check != Some(true) && !healthy && service_loaded_async(&target).await },
    );

    match recovery_plan(&needs_install, healthy, loaded) {
        Recovery::Healthy => {
            sweep_bin_leftovers_once();
            return DaemonReport {
                healthy: true,
                installed: installed_bin().exists(),
                daemon_version,
                app_version,
                detail: match needs_install {
                    Err(e) => format!("daemon healthy; update check failed: {e}"),
                    Ok(_) => "daemon healthy".into(),
                },
            };
        }
        Recovery::WaitForBoot => {
            progress(&DaemonReport {
                healthy: false,
                installed: installed_bin().exists(),
                daemon_version: None,
                app_version: app_version.clone(),
                detail: format!(
                    "daemon loaded — waiting for it to finish booting (up to {} s)",
                    BOOT_WAIT.as_secs() + 10
                ),
            });
            let Some(first) = wait_healthy_or_preempt(BOOT_WAIT, start_gen).await else {
                return DaemonReport {
                    healthy: false,
                    installed: installed_bin().exists(),
                    daemon_version: None,
                    app_version,
                    detail: "boot wait preempted by restart".into(),
                };
            };
            let (healthy, daemon_version) = match first {
                (true, v) => (true, v),
                (false, _) => {
                    // Still silent: start it if launchd isn't running it (no -k —
                    // never kill a live instance), then give it one more window.
                    let t = target.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        std::process::Command::new("launchctl")
                            .args(["kickstart", &t])
                            .output()
                    })
                    .await;
                    match wait_healthy_or_preempt(Duration::from_secs(10), start_gen).await {
                        Some(res) => res,
                        None => {
                            return DaemonReport {
                                healthy: false,
                                installed: installed_bin().exists(),
                                daemon_version: None,
                                app_version,
                                detail: "boot wait preempted by restart".into(),
                            };
                        }
                    }
                }
            };
            return DaemonReport {
                healthy,
                installed: installed_bin().exists(),
                daemon_version,
                app_version,
                detail: if healthy {
                    "daemon healthy (waited for boot)".into()
                } else {
                    not_answering_detail(BOOT_WAIT + Duration::from_secs(10))
                },
            };
        }
        Recovery::Install => {}
    }

    let _swap_guard = SwapInProgressGuard::enter();
    progress(&DaemonReport {
        healthy: false,
        installed: installed_bin().exists(),
        daemon_version: None,
        app_version: app_version.clone(),
        detail: if healthy || (needs_install == Ok(true) && installed_bin().exists()) {
            "updating daemon…".into()
        } else {
            "starting daemon…".into()
        },
    });

    // spawn_blocking: install_daemon() prewarms the cloned binary BEFORE
    // bootout (keeping the old daemon alive during AMFI verification), then
    // waits out shutdown and retries bootstrap — never on a runtime worker.
    let detail = match tokio::task::spawn_blocking(install_daemon).await {
        Ok(Ok(d)) => d,
        Ok(Err(e)) => format!("install failed: {e}"),
        Err(e) => format!("install panicked: {e}"),
    };

    // Give launchd + ottod enough room to finish DB startup/compaction.
    let Some((healthy, daemon_version)) =
        wait_healthy_or_preempt(POST_INSTALL_WAIT, start_gen).await
    else {
        return DaemonReport {
            healthy: false,
            installed: installed_bin().exists(),
            daemon_version: None,
            app_version,
            detail: "boot wait preempted by restart".into(),
        };
    };
    if healthy {
        // VS-01: the OLD daemon may be the one answering (the swap failed
        // before bootout). Say so instead of a quiet "healthy".
        let detail = healthy_detail(detail, daemon_version.as_deref(), &app_version);
        return DaemonReport {
            healthy: true,
            installed: true,
            daemon_version,
            app_version,
            detail,
        };
    }

    DaemonReport {
        healthy: false,
        installed: installed_bin().exists(),
        daemon_version: None,
        app_version,
        detail,
    }
}

/// Health now; while the daemon is down, `detail` is the last published
/// diagnosis (a window opened after the boot event still shows it).
pub async fn daemon_status() -> DaemonReport {
    let revision = {
        let state = reports();
        if let Some(pending) = state.pending(is_swap_in_progress()) {
            return pending;
        }
        state.revision
    };
    let health = probe_health().await;
    reports().after_probe(revision, is_swap_in_progress(), health)
}

pub async fn daemon_start(app: crate::native::AppHandle) -> Result<DaemonReport, String> {
    Ok(ensure_and_publish(&app).await)
}

pub async fn daemon_restart(app: crate::native::AppHandle) -> Result<String, String> {
    // Wake any passive `Recovery::WaitForBoot` poll inside `ensure_daemon` so
    // an explicit user restart never blocks behind up to 40 s of boot waiting.
    signal_restart_preempt();
    let _guard = SUPERVISOR_OP.lock().await;
    let swap_guard = SwapInProgressGuard::enter();
    publish(
        &app,
        &DaemonReport {
            healthy: false,
            installed: installed_bin().exists(),
            daemon_version: None,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            detail: "restarting daemon…".into(),
        },
    );
    let uid = libc_getuid();
    let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
    let (loaded, old_pid) = service_state_async(&target).await;
    // `kickstart` only restarts an ALREADY-REGISTERED job — against an unloaded
    // label it just fails with "Could not find service". That is precisely the
    // state a user hits "Restart daemon" in, so fall back to a full (re)install,
    // which writes the plist and bootstraps.
    let detail = if !loaded {
        tokio::task::spawn_blocking(install_daemon)
            .await
            .map_err(|e| format!("install panicked: {e}"))??
    } else {
        let kick_target = target.clone();
        let out = tokio::task::spawn_blocking(move || {
            let out = std::process::Command::new("launchctl")
                .args(["kickstart", "-k", &kick_target])
                .output();
            if let (Ok(ref o), Some(pid)) = (&out, old_pid) {
                if o.status.success()
                    && !wait_pid_changed(&kick_target, pid, Duration::from_secs(4))
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "previous daemon process did not stop",
                    ));
                }
            }
            out
        })
        .await
        .map_err(|e| format!("kickstart panicked: {e}"))?
        .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        "restarted".into()
    };

    // Wait for the restarted daemon to answer `/health` and publish immediately
    // so every open window wakes on `otto://daemon-state` instead of racing the
    // restarting daemon and waiting on UI backoff timers.
    let (healthy, daemon_version) = wait_healthy(POST_INSTALL_WAIT).await;
    let report = DaemonReport {
        healthy,
        installed: installed_bin().exists(),
        daemon_version,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        detail: if healthy {
            detail.clone()
        } else {
            not_answering_detail(POST_INSTALL_WAIT)
        },
    };
    drop(swap_guard);
    publish(&app, &report);
    if !report.healthy {
        return Err(report.detail);
    }
    Ok(detail)
}

/// Force reinstall (used after an app update ships a newer ottod).
pub async fn daemon_install() -> Result<String, String> {
    let _guard = SUPERVISOR_OP.lock().await;
    let _swap_guard = SwapInProgressGuard::enter();
    tokio::task::spawn_blocking(install_daemon)
        .await
        .map_err(|e| format!("install panicked: {e}"))?
}
