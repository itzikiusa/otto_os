//! Isolated process-lifecycle fixtures. No ClickHouse, downloads, user state,
//! process-name matching, or broad kill commands are involved.
// Test fixtures: compiling the fake collector with `cc` blocks by design.
#![allow(clippy::disallowed_methods)]
use super::*;
use std::{fs, process::Child as StdChild};

/// A tiny executable accepts precisely the production argv while doing no
/// collection. Its optional parent forks+execs it, reproducing the actual gap:
/// parent SIGKILL cannot run a destructor or write a post-spawn PID record.
struct Fixture {
    root: tempfile::TempDir,
    executable: PathBuf,
    config: PathBuf,
    children: Vec<StdChild>,
    orphans: Vec<Candidate>,
}
impl Fixture {
    fn new() -> Self {
        Self::with_root(tempfile::tempdir().unwrap())
    }
    fn with_root(root: tempfile::TempDir) -> Self {
        let dir = root.path().join("telemetry");
        let bin_dir = dir.join(format!("collector-{VERSION}"));
        fs::create_dir_all(&bin_dir).unwrap();
        let source = root.path().join("fixture.c");
        fs::write(
            &source,
            r#"
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(int argc, char **argv) {
    const char *pidfile = getenv("OTTO_RECOVERY_FIXTURE_PARENT");
    if (pidfile) {
        unsetenv("OTTO_RECOVERY_FIXTURE_PARENT");
        pid_t pid = fork();
        if (pid < 0) return 2;
        if (pid == 0) { execv(argv[0], argv); _exit(3); }
        FILE *file = fopen(pidfile, "w");
        if (!file) return 4;
        fprintf(file, "%d", pid); fclose(file);
    }
    for (;;) pause();
}
"#,
        )
        .unwrap();
        let executable = bin_dir.join("otelcol-contrib");
        let status = std::process::Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&executable)
            .status()
            .unwrap();
        assert!(status.success(), "compile isolated process fixture");
        let config = dir.join("collector.json");
        fs::write(&config, "{}").unwrap();
        Self {
            root,
            executable,
            config,
            children: Vec::new(),
            orphans: Vec::new(),
        }
    }
    fn dir(&self) -> PathBuf {
        self.root.path().join("telemetry")
    }
    fn spawn(&mut self, config: &Path) -> u32 {
        let child = std::process::Command::new(&self.executable)
            .arg("--config")
            .arg(config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        self.children.push(child);
        pid
    }
    fn crash_parent(&mut self) -> Candidate {
        let pidfile = self.root.path().join("child.pid");
        let mut parent = std::process::Command::new(&self.executable)
            .arg("--config")
            .arg(&self.config)
            .env("OTTO_RECOVERY_FIXTURE_PARENT", &pidfile)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let pid = loop {
            if let Ok(text) = fs::read_to_string(&pidfile) {
                if let Ok(pid) = text.parse::<u32>() {
                    break Pid::from_u32(pid);
                }
            }
            assert!(Instant::now() < deadline, "fixture child not launched");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut system = System::new().unwrap();
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh_kind());
        let candidate = Candidate {
            pid,
            start_time: system.process(pid).unwrap().start_time(),
        };
        self.orphans.push(candidate);
        parent.kill().unwrap();
        parent.wait().unwrap();
        let identity = managed_identity(&self.dir()).unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if snapshot(&identity).is_ok_and(|candidates| candidates.iter().any(|c| c.pid == pid)) {
                break;
            }
            assert!(Instant::now() < deadline, "fixture child was not orphaned");
            std::thread::sleep(Duration::from_millis(20));
        }
        candidate
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(Some(identity)) = managed_identity(&self.dir()) {
            for candidate in &self.orphans {
                let _ = revalidate_and_signal(&identity, *candidate, Some(Signal::Kill));
            }
        }
    }
}

#[tokio::test]
#[ignore = "isolated lifecycle fixture compiles a tiny C executable; run serially"]
async fn disabled_start_reaps_crashed_parent_collector_but_preserves_decoy_config() {
    let mut fixture = Fixture::new();
    let decoy_config = fixture.dir().join("another-collector.json");
    fs::write(&decoy_config, "{}").unwrap();
    let decoy = fixture.spawn(&decoy_config);
    let orphan = fixture.crash_parent();
    let usage = otto_usage::UsageEngine::start(
        otto_usage::UsageConfig {
            enabled: false,
            ..Default::default()
        },
        fixture.root.path().join("usage"),
    )
    .await;
    let service = crate::TelemetryService::start(
        usage.clone(),
        fixture.root.path().to_owned(),
        TelemetryConfig::default(),
    )
    .await;
    assert!(!service.enabled());
    assert!(!service.status().collector_ready);
    assert!(
        service.status().last_error.is_none(),
        "{:?}",
        service.status()
    );
    let identity = managed_identity(&fixture.dir()).unwrap().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !revalidate_and_signal(&identity, orphan, None).unwrap() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "orphan survived disabled startup"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        service.status().last_error.is_none(),
        "{:?}",
        service.status()
    );
    assert!(
        fixture
            .children
            .iter_mut()
            .find(|c| c.id() == decoy)
            .unwrap()
            .try_wait()
            .unwrap()
            .is_none(),
        "different-config process was terminated"
    );
    assert_eq!(
        fs::read_to_string(&fixture.config).unwrap(),
        "{}",
        "disabled startup rewrote config"
    );
    service.shutdown().await;
    usage.shutdown().await;
}

#[tokio::test]
#[ignore = "isolated lifecycle fixture compiles a tiny C executable; run serially"]
async fn live_owner_blocks_duplicate_start_without_overwriting_config() {
    let mut fixture = Fixture::new();
    let config = fixture.config.clone();
    let pid = fixture.spawn(&config);
    let error = Collector::start(
        &fixture.dir(),
        "http://127.0.0.1:1",
        &TelemetryConfig::default(),
        true,
        true,
        Default::default(),
    )
    .await
    .err()
    .expect("live owner must block startup before download/config rewrite");
    assert!(error.to_string().contains("live owner"), "{error}");
    assert_eq!(fs::read_to_string(config).unwrap(), "{}");
    assert!(fixture
        .children
        .iter_mut()
        .find(|c| c.id() == pid)
        .unwrap()
        .try_wait()
        .unwrap()
        .is_none());
}

#[tokio::test]
#[ignore = "isolated lifecycle fixture compiles a tiny C executable; run serially"]
async fn changed_start_time_is_never_signaled() {
    let mut fixture = Fixture::new();
    let orphan = fixture.crash_parent();
    let identity = managed_identity(&fixture.dir()).unwrap().unwrap();
    let stale = Candidate {
        pid: orphan.pid,
        start_time: orphan.start_time.wrapping_add(1),
    };
    assert!(!revalidate_and_signal(&identity, stale, Some(Signal::Kill)).unwrap());
    assert!(
        revalidate_and_signal(&identity, orphan, None).unwrap(),
        "stale identity killed current process"
    );
    recover_orphans(&fixture.dir()).await.unwrap();
}

#[test]
fn relative_config_arguments_cannot_claim_managed_ownership() {
    assert!(canonical_argument(Path::new("collector.json")).is_none());
    assert!(canonical_argument(Path::new("../telemetry/collector.json")).is_none());
}

#[tokio::test]
async fn ownership_lock_excludes_concurrent_starts_and_releases_on_drop() {
    let temp = tempfile::tempdir().unwrap();
    let first = acquire_owner_lock(temp.path()).await.unwrap();
    assert!(acquire_owner_lock(temp.path()).await.is_err());
    drop(first);
    assert!(acquire_owner_lock(temp.path()).await.is_ok());
}

#[tokio::test]
async fn ownership_lock_releases_immediately_under_concurrent_child_spawns() {
    let temp = tempfile::tempdir().unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = std::sync::Arc::clone(&stop);
    let spawner = std::thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = std::process::Command::new("/usr/bin/true")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    });
    for _ in 0..25 {
        let guard = acquire_owner_lock(temp.path()).await.unwrap();
        drop(guard);
        let reacquired = acquire_owner_lock(temp.path()).await;
        assert!(
            reacquired.is_ok(),
            "OwnerLock drop must unlock BSD flock immediately even during concurrent spawns"
        );
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    spawner.join().unwrap();
}

#[tokio::test]
#[ignore = "isolated lifecycle fixture compiles a tiny C executable; run serially"]
async fn relative_data_directory_launches_with_recoverable_absolute_config() {
    // Keep cwd unchanged: a relative fixture path exercises the actual setting
    // without introducing process-global cwd races with other tests.
    let fixture = Fixture::with_root(tempfile::tempdir_in(".").unwrap());
    let absolute = fixture.dir().canonicalize().unwrap();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let relative = absolute.strip_prefix(cwd).unwrap().to_owned();
    assert!(!relative.is_absolute());
    fs::write(
        fixture.executable.with_file_name("binary.sha256"),
        hash_file(&fixture.executable).unwrap(),
    )
    .unwrap();
    let identity = managed_identity(&absolute).unwrap().unwrap();
    let configuration = TelemetryConfig::default();
    let sampled_process: crate::resource::CollectorProcess = Default::default();
    {
        let starting = Collector::start(
            &relative,
            "http://127.0.0.1:1",
            &configuration,
            true,
            true,
            sampled_process.clone(),
        );
        tokio::pin!(starting);
        let observed = async {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let mut system = System::new().unwrap();
                system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind());
                if system
                    .processes()
                    .values()
                    .any(|process| ownership(process, &identity) == Ownership::Managed)
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "relative setting did not launch a collector with absolute recoverable argv"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        tokio::select! {
            result=&mut starting=>panic!("fixture exited before argv observation: {:?}",result.err()),
            _=observed=>{},
        }
        assert!(
            sampled_process.lock().unwrap().is_some(),
            "startup must be sampled before readiness"
        );
        // Dropping startup here exercises its cancellation cleanup too. The
        // fixture deliberately exposes no health server, so it cannot be ready.
    }
    assert!(
        sampled_process.lock().unwrap().is_none(),
        "canceled startup left a sampled identity"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while snapshot(&identity).is_err() {
        assert!(
            Instant::now() < deadline,
            "canceled startup left its child running"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(snapshot(&identity).unwrap().is_empty());
}

#[tokio::test]
async fn collector_resource_identity_covers_stop_exit_cancel_and_pid_reuse() {
    use crate::resource::{CollectorProcess, CollectorRegistration, Sampler};
    for ending in ["stop", "exit", "cancel"] {
        let registry: CollectorProcess = Default::default();
        let child = Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let sampled = CollectorRegistration::new(registry.clone(), child.id());
        let mut collector = Collector {
            child,
            sampled: Some(sampled),
            _owner_lock: None,
            _log_rotator: None,
            endpoint: String::new(),
            health: String::new(),
            metrics: String::new(),
        };
        let identity = registry.lock().unwrap().expect("owned child identity");
        let mut sampler = Sampler::new();
        let points = sampler.sample(&[], Some(identity));
        let point = points
            .iter()
            .find(|p| p.process == "collector")
            .expect("owned collector sample");
        assert!(point.rss_mb.is_some());
        assert_eq!(
            point.cpu_percent, None,
            "first observation has no CPU delta"
        );
        let mut reused = identity;
        reused.start_time = reused.start_time.wrapping_add(1);
        assert!(
            !sampler
                .sample(&[], Some(reused))
                .iter()
                .any(|p| p.process == "collector"),
            "reused pid was attributed to the collector"
        );
        match ending {
            "stop" => collector.stop().await,
            "exit" => {
                collector.child.kill().await.unwrap();
                assert!(!collector.alive());
            }
            _ => drop(collector),
        }
        assert!(
            registry.lock().unwrap().is_none(),
            "{ending} kept its identity"
        );
        assert!(!sampler
            .sample(&[], *registry.lock().unwrap())
            .iter()
            .any(|p| p.process == "collector"));
    }
}

/// BP-5-07: a long-lived collector's log is cut back in place once it passes
/// the cap — an appender holding the file keeps writing to the SAME file (no
/// rename orphaning its fd), and the old contents survive one generation.
#[test]
fn copy_truncate_keeps_the_appender_writing_to_the_live_file() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("collector.log");
    let mut appender = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .unwrap();
    appender.write_all(b"small\n").unwrap();
    assert!(
        !super::copy_truncate_if_over(&log, 64).unwrap(),
        "under the cap: untouched"
    );
    assert!(!dir.path().join("collector.log.1").exists());
    appender.write_all(&[b'x'; 100]).unwrap();
    assert!(super::copy_truncate_if_over(&log, 64).unwrap());
    let kept = std::fs::read(dir.path().join("collector.log.1")).unwrap();
    assert!(kept.starts_with(b"small\n") && kept.len() == 106);
    assert_eq!(std::fs::metadata(&log).unwrap().len(), 0);
    appender.write_all(b"after\n").unwrap();
    assert_eq!(
        std::fs::read(&log).unwrap(),
        b"after\n",
        "O_APPEND lands at the new end"
    );
    assert!(!super::copy_truncate_if_over(&dir.path().join("missing.log"), 64).unwrap());
}
