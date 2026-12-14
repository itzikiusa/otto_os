//! A client with an empty profile has no tools left to call. Wake it after
//! a local daemon restart even if it never asks again. Only refresh catalog
//! GETs. Never replay a tool call or reuse a stale grant on failed reads.
use super::{Config, Ctx, Duration};
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

/// The daemon writes ottod.running once per boot, before serving requests.
/// Its metadata is a wake-up hint only. The catalog reads establish readiness.
/// Neither the PID nor any content from this file controls where we connect.
#[derive(Clone)]
pub(super) struct RestartMarker {
    path: PathBuf,
    seen: Option<(u64, std::time::SystemTime)>,
    interval: Duration,
}

impl RestartMarker {
    pub(super) async fn local(base: &str, cfg: &Config) -> Option<Self> {
        if base.trim_end_matches('/') != format!("http://127.0.0.1:{}", cfg.port) {
            return None;
        }
        let mut marker = Self {
            path: crate::housekeeping::running_marker(&cfg.data_dir),
            seen: None,
            // Stagger sessions. Even a completely idle bridge should notice
            // a reboot within the enabled catalog's five-second cache window.
            interval: Duration::from_millis(
                3000 + u64::from(std::process::id().wrapping_mul(137) % 1000),
            ),
        };
        marker.changed().await;
        Some(marker)
    }

    async fn changed(&mut self) -> bool {
        let Ok(meta) = tokio::fs::symlink_metadata(&self.path).await else {
            return false;
        };
        let Ok(modified) = meta.modified() else {
            return false;
        };
        if !meta.is_file() || meta.len() == 0 {
            return false;
        }
        let stamp = (meta.ino(), modified);
        self.seen.replace(stamp) != Some(stamp)
    }

    async fn wait(marker: &mut Option<Self>, ctx: &Ctx) {
        let Some(marker) = marker else {
            return std::future::pending().await;
        };
        loop {
            tokio::time::sleep(marker.interval).await;
            let listed = ctx
                .advertised_listing
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some();
            if listed && marker.changed().await {
                return;
            }
        }
    }
}

// During app replacement, a 30 s sleep can outlast the entire daemon restart.
// Spread local clients across the interval so they don't all poll together.
// A longer outage should still converge on the low-frequency steady state.
fn next_delay(previous: Duration, elapsed: Duration, pid: u32) -> Duration {
    let ceiling = if elapsed < Duration::from_secs(60) {
        Duration::from_millis(2500 + u64::from(pid.wrapping_mul(137) % 501))
    } else {
        Duration::from_secs(30)
    };
    (previous * 2).min(ceiling)
}

impl Ctx {
    pub(super) fn catalog_interrupted(&self, path: &str) {
        if path == "/mcp/otto-server"
            || path.starts_with("/mcp/otto-server/enabled")
            || path.starts_with("/mcp/gateway/tools?")
        {
            self.interruptions.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    /// One worker per stdio bridge. A burst of parallel requests arriving
    /// in the same outage shares one backoff and one refresh.
    pub(super) async fn restore_listing(self: Arc<Self>, mut changes: watch::Receiver<u64>) {
        let mut marker = self.restart_marker.clone();
        loop {
            let mut restarted = tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() { return; }
                    false
                }
                () = RestartMarker::wait(&mut marker, &self) => true,
            };
            let started = tokio::time::Instant::now();
            let mut pause = Duration::from_millis(300);
            loop {
                tokio::time::sleep(pause).await;
                // If a client saw the outage first, fold the restart into
                // that same refresh, without a second re-list notification.
                if let Some(marker) = &mut marker {
                    restarted |= marker.changed().await;
                }
                let epoch = *changes.borrow_and_update();
                let (gw, enabled) = tokio::join!(self.gateway_tools(true), self.enabled_info(true));
                if *changes.borrow() == epoch {
                    // An authorization failure is definitive. Only transport
                    // failures and a temporarily unavailable daemon re-arm us.
                    if restarted || enabled.is_some() {
                        self.notify_listing_change(enabled.as_ref(), &gw, restarted);
                    }
                    break;
                }
                pause = next_delay(pause, started.elapsed(), std::process::id());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn marker_wakes_only_on_a_new_regular_file_for_the_local_daemon() {
        use crate::housekeeping::{clear_running, mark_running, running_marker};
        use std::time::SystemTime;
        let dir = std::env::temp_dir().join(format!("otto-marker-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let cfg = Config {
            data_dir: dir.clone(),
            port: 1234,
        };
        for base in [
            "http://127.0.0.1:12345",
            "https://otto.invalid:1234",
            "http://127.0.0.1:1234/other",
        ] {
            assert!(RestartMarker::local(base, &cfg).await.is_none());
        }
        let mut marker = RestartMarker::local("http://127.0.0.1:1234", &cfg)
            .await
            .unwrap();
        let path = running_marker(&dir);
        assert!(!marker.changed().await);
        std::fs::write(&path, []).unwrap();
        assert!(!marker.changed().await, "ignore an incomplete write");
        mark_running(&dir, 1, SystemTime::now());
        assert!(marker.changed().await);
        assert!(!marker.changed().await);
        let prior = dir.join("old");
        std::fs::rename(&path, &prior).unwrap();
        assert!(!marker.changed().await, "a stop is not a restart");
        std::os::unix::fs::symlink(&prior, &path).unwrap();
        assert!(!marker.changed().await);
        clear_running(&dir);
        mark_running(&dir, 2, SystemTime::now());
        assert!(marker.changed().await);
        assert!(!marker.changed().await);
        clear_running(&dir);
        std::fs::remove_file(prior).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn update_retry_window_limits_latency_then_backs_off() {
        for pid in [0, 1, 127, 4096, u32::MAX] {
            let mut delay = Duration::from_millis(300);
            for expected in [600, 1200, 2400] {
                delay = next_delay(delay, Duration::ZERO, pid);
                assert_eq!(delay, Duration::from_millis(expected));
            }
            for _ in 0..20 {
                delay = next_delay(delay, Duration::from_secs(59), pid);
                assert!((2500..=3000).contains(&delay.as_millis()));
            }
            for _ in 0..6 {
                delay = next_delay(delay, Duration::from_secs(60), pid);
            }
            assert_eq!(delay, Duration::from_secs(30));
        }
        let d = Duration::from_secs(2);
        assert_ne!(next_delay(d, d, 1), next_delay(d, d, 2));
    }
}
