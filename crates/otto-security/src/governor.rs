use std::path::Path;

use otto_core::{Error, Result};
use tokio_util::sync::CancellationToken;

use crate::{ScanMetrics, ScanSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetworkScope {
    Offline,
    /// Offline scan permitted to write up to 256 MiB JSON reports (Trivy dependency/monorepo
    /// scans with `--include-dev-deps`). Opengrep stays on `Offline` (32 MiB) so a runaway SAST
    /// report cannot OOM the daemon's JSON parser.
    OfflineLargeReport,
    LoopbackPort(u16),
    TemplateUpdate,
}

#[cfg(target_os = "macos")]
#[path = "governor/macos.rs"]
mod platform;

#[cfg(all(test, target_os = "macos"))]
use platform::run;
#[cfg(target_os = "macos")]
pub(crate) use platform::{run_with_network, run_with_network_lines};

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_with_network(
    _program: &Path,
    _args: &[String],
    _project: &Path,
    _cache: &Path,
    _output: &Path,
    _settings: &ScanSettings,
    _network: NetworkScope,
    _cancel: &CancellationToken,
) -> Result<ScanMetrics> {
    Err(Error::Invalid(
        "Security scans require macOS Seatbelt.".into(),
    ))
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_with_network_lines<F>(
    _program: &Path,
    _args: &[String],
    _project: &Path,
    _cache: &Path,
    _output: &Path,
    _settings: &ScanSettings,
    _network: NetworkScope,
    _cancel: &CancellationToken,
    _on_line: F,
) -> Result<ScanMetrics>
where
    F: FnMut(&str) -> Result<()> + Send + 'static,
{
    Err(Error::Invalid(
        "Security scans require macOS Seatbelt.".into(),
    ))
}

pub(crate) fn cancelled() -> Error {
    Error::Conflict("The scan was cancelled.".into())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    static GOVERNOR_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn confines_engine_writes_and_kills_the_whole_group_on_cancel() {
        let _guard = GOVERNOR_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        let cache = root.join("cache");
        let output = root.join("output");
        for path in [&project, &cache, &output] {
            std::fs::create_dir(path).unwrap();
        }
        let outside = root.join("outside.txt");
        std::fs::write(&outside, "outside project data").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let marker = output.join("pid");
        let forbidden = project.join("forbidden");
        let args = vec![
            "-c".into(),
            format!(
                "if touch '{}' || cat '{}' || nc -z 127.0.0.1 {port}; then exit 10; fi; \
                 sleep 60 & echo $! > '{}'; wait",
                forbidden.display(),
                outside.display(),
                marker.display(),
            ),
        ];
        let token = CancellationToken::new();
        let settings = ScanSettings::default();
        let scan = run(
            Path::new("/bin/sh"),
            &args,
            &project,
            &cache,
            &output,
            &settings,
            &token,
        );
        let stop = async {
            let pid = tokio::time::timeout(std::time::Duration::from_secs(20), async {
                loop {
                    if let Ok(text) = tokio::fs::read_to_string(&marker).await {
                        if let Ok(pid) = text.trim().parse::<libc::pid_t>() {
                            break pid;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("sandboxed child never reached the marker");
            token.cancel();
            pid
        };
        let (result, pid) = tokio::join!(scan, stop);
        assert_eq!(result.unwrap_err().to_string(), cancelled().to_string());
        assert!(!forbidden.exists());
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } == -1 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("engine descendant survived cancellation");
    }

    #[tokio::test]
    async fn dast_sandbox_allows_only_proxy_port_blocks_writes_and_kills_group_on_timeout() {
        let _guard = GOVERNOR_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        let templates = root.join("templates");
        let output = root.join("output");
        for path in [&project, &templates, &output] {
            std::fs::create_dir(path).unwrap();
        }
        let allowed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let allowed_port = allowed_listener.local_addr().unwrap().port();
        let blocked_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let blocked_port = blocked_listener.local_addr().unwrap().port();
        let accept_allowed = tokio::spawn(async move { allowed_listener.accept().await.is_ok() });

        let marker = output.join("pid");
        let args = vec![
            "-c".into(),
            format!(
                "if touch '{}/bad' || touch '{}/bad' || nc -z 127.0.0.1 {blocked_port}; then exit 10; fi; \
                 nc -z 127.0.0.1 {allowed_port} || exit 11; \
                 sleep 60 & echo $! > '{}'; wait",
                project.display(),
                templates.display(),
                marker.display(),
            ),
        ];
        let token = CancellationToken::new();
        let settings = ScanSettings {
            timeout_secs: 6,
            ..Default::default()
        };
        let result = run_with_network(
            Path::new("/bin/sh"),
            &args,
            &project,
            &templates,
            &output,
            &settings,
            NetworkScope::LoopbackPort(allowed_port),
            &token,
        )
        .await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("reached the scan time limit"),
            "expected timeout kill"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(5), accept_allowed)
                .await
                .expect("sandboxed child never connected to allowed proxy port")
                .unwrap()
        );
        assert!(!project.join("bad").exists());
        assert!(!templates.join("bad").exists());
        let pid: libc::pid_t = tokio::fs::read_to_string(&marker)
            .await
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } == -1 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("DAST engine descendant survived timeout");
    }

    #[tokio::test]
    async fn piped_stdout_streams_lines_and_kills_group_when_output_exceeds_limit() {
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        let templates = root.join("templates");
        let output = root.join("output");
        for path in [&project, &templates, &output] {
            std::fs::create_dir(path).unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = CancellationToken::new();
        let settings = ScanSettings {
            timeout_secs: 10,
            ..Default::default()
        };

        // Streams lines over the anonymous stdout pipe without creating any report files.
        let collected = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = collected.clone();
        let args = vec!["-c".into(), "printf 'line-one\\nline-two\\n'".into()];
        run_with_network_lines(
            Path::new("/bin/sh"),
            &args,
            &project,
            &templates,
            &output,
            &settings,
            NetworkScope::LoopbackPort(port),
            &token,
            move |line| {
                sink.lock().unwrap().push(line.to_string());
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(*collected.lock().unwrap(), vec!["line-one", "line-two"]);
        assert!(tokio::fs::read_dir(&output)
            .await
            .unwrap()
            .next_entry()
            .await
            .unwrap()
            .is_none());

        // A single line exceeding MAX_STDOUT_LINE_BYTES fails closed and kills the group.
        let marker = output.join("pid");
        let marker_tmp = output.join("pid.tmp");
        let oversize_args = vec![
            "-c".into(),
            format!(
                "sleep 60 & echo $! > '{}' && mv '{}' '{}' || exit 12; \
                 s='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'; \
                 s=\"$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s\"; \
                 s=\"$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s\"; \
                 i=0; while [ $i -lt 70 ]; do printf '%s' \"$s\"; i=$((i+1)); done; \
                 wait",
                marker_tmp.display(),
                marker_tmp.display(),
                marker.display()
            ),
        ];
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_with_network_lines(
                Path::new("/bin/sh"),
                &oversize_args,
                &project,
                &templates,
                &output,
                &settings,
                NetworkScope::LoopbackPort(port),
                &token,
                |_| Ok(()),
            ),
        )
        .await
        .expect("oversized stdout must abort promptly before descendant sleep completes")
        .unwrap_err();
        assert!(
            err.to_string().contains("maximum allowed size")
                || err.to_string().contains("report limit"),
            "unexpected error: {err}"
        );
        let text = tokio::fs::read_to_string(&marker)
            .await
            .expect("descendant PID marker must exist before oversized output begins");
        let pid: libc::pid_t = text
            .trim()
            .parse()
            .expect("descendant PID marker must contain a valid PID");
        assert!(pid > 0, "descendant PID must be positive, got {pid}");
        for _ in 0..100 {
            if unsafe { libc::kill(pid, 0) } == -1 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("child descendant survived stdout limit breach");
    }

    #[tokio::test]
    async fn offline_scan_allows_reports_larger_than_32_mib() {
        let _guard = GOVERNOR_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        let cache = root.join("cache");
        let output = root.join("output");
        for path in [&project, &cache, &output] {
            std::fs::create_dir(path).unwrap();
        }
        let report = output.join("big-report.json");
        // Write 36 MiB (> old 32 MiB RLIMIT_FSIZE that broke large --include-dev-deps npm scans)
        // using pure POSIX shell I/O inside Seatbelt (no /dev/zero read needed).
        let args = vec![
            "-c".into(),
            format!(
                "s='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'; \
                 s=\"$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s\"; \
                 s=\"$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s\"; \
                 s=\"$s$s$s$s\"; \
                 i=0; while [ $i -lt 576 ]; do printf '%s' \"$s\"; i=$((i+1)); done > '{}'",
                report.display()
            ),
        ];
        let token = CancellationToken::new();
        let settings = ScanSettings::default();
        run_with_network(
            Path::new("/bin/sh"),
            &args,
            &project,
            &cache,
            &output,
            &settings,
            NetworkScope::OfflineLargeReport,
            &token,
        )
        .await
        .expect("36 MiB Trivy offline report must succeed under OFFLINE_REPORT_FSIZE_LIMIT");
        assert!(std::fs::metadata(&report).unwrap().len() > 32 * 1024 * 1024);

        // Meanwhile standard `NetworkScope::Offline` (used by Opengrep) MUST keep the 32 MiB cap.
        let opengrep_report = output.join("opengrep-big.json");
        let args_og = vec![
            "-c".into(),
            format!(
                "s='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'; \
                 s=\"$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s\"; \
                 s=\"$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s$s\"; \
                 s=\"$s$s$s$s\"; \
                 i=0; while [ $i -lt 576 ]; do printf '%s' \"$s\"; i=$((i+1)); done > '{}'",
                opengrep_report.display()
            ),
        ];
        let og_err = run_with_network(
            Path::new("/bin/sh"),
            &args_og,
            &project,
            &cache,
            &output,
            &settings,
            NetworkScope::Offline,
            &token,
        )
        .await
        .expect_err(
            "36 MiB report under NetworkScope::Offline must hit the 32 MiB RLIMIT_FSIZE cap",
        );
        let og_msg = format!("{og_err:?}");
        assert!(
            og_msg.contains("file-size limit"),
            "36 MiB report under NetworkScope::Offline must surface the file-size limit error, got: {og_msg}"
        );
        assert!(
            std::fs::metadata(&opengrep_report)
                .map(|m| m.len())
                .unwrap_or(0)
                <= 32 * 1024 * 1024,
            "NetworkScope::Offline must enforce the 32 MiB RLIMIT_FSIZE ceiling"
        );
    }
}
