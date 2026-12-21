//! Post-upgrade health & state-restoration verification checklist (OT-38.02).
//!
//! Before committing upgrade success, verifies together:
//!   1. Desktop version === daemon `/api/v1/meta` version,
//!   2. UI API compatibility (`api_version == EXPECTED_API_VERSION`),
//!   3. Daemon `/api/v1/health` readiness,
//!   4. `otto.db` open/migration & file-header integrity, and
//!   5. Restored `windows.json` registry integrity.
//!
//! Any failed check marks `rollback_recommended = true` so the updater refuses
//! to declare success and surfaces a rollback notice with state intact.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The daemon HTTP/WS API contract version this desktop bundle expects.
pub const EXPECTED_API_VERSION: u32 = 1;

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeCheckItem {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeVerification {
    pub ok: bool,
    pub desktop_version: String,
    pub daemon_version: Option<String>,
    pub expected_api_version: u32,
    pub daemon_api_version: Option<u32>,
    pub checks: Vec<UpgradeCheckItem>,
    pub rollback_recommended: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Default)]
pub struct MetaProbe {
    pub reachable: bool,
    pub version: Option<String>,
    pub api_version: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct HealthProbe {
    pub ok: bool,
    pub detail: String,
}

/// Inspect `otto.db` header (if present) without taking SQLite locks.
fn verify_sqlite_header(db_path: &Path) -> Result<bool, String> {
    if !db_path.exists() {
        return Ok(false);
    }
    let mut file = std::fs::File::open(db_path)
        .map_err(|e| format!("could not open {}: {e}", db_path.display()))?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header)
        .map_err(|e| format!("truncated or unreadable {}: {e}", db_path.display()))?;
    if &header != SQLITE_HEADER {
        return Err(format!(
            "{} does not have a valid SQLite header",
            db_path.display()
        ));
    }
    Ok(true)
}

/// Evaluate all post-upgrade health & state-restoration checks together.
pub fn evaluate_post_upgrade(
    desktop_version: &str,
    expected_api_version: u32,
    meta: &MetaProbe,
    health: &HealthProbe,
    db_path: &Path,
    windows_path: &Path,
) -> UpgradeVerification {
    let mut checks = Vec::with_capacity(5);

    // 1. Desktop ↔ Daemon version handshake
    let version_ok = meta.reachable && meta.version.as_deref() == Some(desktop_version);
    let version_detail = if version_ok {
        format!("desktop and daemon both report {desktop_version}")
    } else if !meta.reachable {
        format!(
            "daemon /api/v1/meta unreachable ({})",
            meta.error.as_deref().unwrap_or("no response")
        )
    } else {
        format!(
            "version mismatch: desktop is {desktop_version}, daemon reported {}",
            meta.version.as_deref().unwrap_or("unknown")
        )
    };
    checks.push(UpgradeCheckItem {
        name: "desktop_daemon_version".into(),
        passed: version_ok,
        detail: version_detail,
    });

    // 2. UI API contract compatibility
    let api_ok = meta.reachable && meta.api_version == Some(expected_api_version);
    let api_detail = if api_ok {
        format!("daemon API v{expected_api_version} matches desktop UI")
    } else if !meta.reachable {
        "daemon API version could not be verified".into()
    } else {
        format!(
            "incompatible UI API: desktop expects v{expected_api_version}, daemon reported {}",
            meta.api_version
                .map(|v| format!("v{v}"))
                .unwrap_or_else(|| "none".into())
        )
    };
    checks.push(UpgradeCheckItem {
        name: "ui_api_compatibility".into(),
        passed: api_ok,
        detail: api_detail,
    });

    // 3. Daemon /api/v1/health
    checks.push(UpgradeCheckItem {
        name: "daemon_health".into(),
        passed: health.ok,
        detail: if health.detail.is_empty() {
            if health.ok {
                "daemon /api/v1/health answered ok".into()
            } else {
                "daemon /api/v1/health failed".into()
            }
        } else {
            health.detail.clone()
        },
    });

    // 4. DB open/migration & header integrity (/api/v1/meta queries SQLite `users`).
    let (db_ok, db_detail) = match verify_sqlite_header(db_path) {
        Ok(true) if meta.reachable => (
            true,
            "otto.db header valid and migrations opened cleanly".into(),
        ),
        Ok(false) if meta.reachable => (true, "fresh state directory opened cleanly".into()),
        Ok(_) => (
            false,
            "could not confirm SQLite migrations because /api/v1/meta did not succeed".into(),
        ),
        Err(e) => (false, e),
    };
    checks.push(UpgradeCheckItem {
        name: "db_state_health".into(),
        passed: db_ok,
        detail: db_detail,
    });

    // 5. Restored window state integrity (`windows.json`).
    let (win_ok, win_detail) = match crate::windows::verify_registry_file(windows_path) {
        Ok(0) => (true, "window state initialized cleanly".into()),
        Ok(n) => (true, format!("restored {n} saved window frame(s) cleanly")),
        Err(e) => (false, e),
    };
    checks.push(UpgradeCheckItem {
        name: "window_state_restoration".into(),
        passed: win_ok,
        detail: win_detail,
    });

    let ok = checks.iter().all(|c| c.passed);
    let summary = if ok {
        format!("Verified Otto {desktop_version} (daemon, API v{expected_api_version}, state, and windows healthy).")
    } else {
        let failed: Vec<String> = checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| format!("{}: {}", c.name, c.detail))
            .collect();
        format!(
            "Post-upgrade verification failed for Otto {desktop_version} ({}). Rollback recommended.",
            failed.join("; ")
        )
    };

    UpgradeVerification {
        ok,
        desktop_version: desktop_version.to_string(),
        daemon_version: meta.version.clone(),
        expected_api_version,
        daemon_api_version: meta.api_version,
        checks,
        rollback_recommended: !ok,
        summary,
    }
}

async fn probe_meta_once(client: &reqwest::Client, meta_url: &str) -> MetaProbe {
    let resp = match client.get(meta_url).send().await {
        Ok(r) => r,
        Err(e) => {
            return MetaProbe {
                reachable: false,
                error: Some(e.to_string()),
                ..Default::default()
            };
        }
    };
    if !resp.status().is_success() {
        return MetaProbe {
            reachable: false,
            error: Some(format!("HTTP {}", resp.status())),
            ..Default::default()
        };
    }
    match resp.json::<serde_json::Value>().await {
        Ok(v) => MetaProbe {
            reachable: true,
            version: v.get("version").and_then(|x| x.as_str()).map(String::from),
            api_version: v
                .get("api_version")
                .and_then(|x| x.as_u64())
                .and_then(|n| u32::try_from(n).ok()),
            error: None,
        },
        Err(e) => MetaProbe {
            reachable: false,
            error: Some(format!("invalid JSON: {e}")),
            ..Default::default()
        },
    }
}

async fn probe_health_once(client: &reqwest::Client, health_url: &str) -> HealthProbe {
    let resp = match client.get(health_url).send().await {
        Ok(r) => r,
        Err(e) => {
            return HealthProbe {
                ok: false,
                detail: format!("unreachable: {e}"),
            };
        }
    };
    if !resp.status().is_success() {
        return HealthProbe {
            ok: false,
            detail: format!("HTTP {}", resp.status()),
        };
    }
    let ok = resp
        .json::<serde_json::Value>()
        .await
        .ok()
        .is_some_and(|v| v.get("ok").and_then(|x| x.as_bool()).unwrap_or(true));
    HealthProbe {
        ok,
        detail: if ok {
            "daemon /api/v1/health answered ok".into()
        } else {
            "daemon /api/v1/health reported ok=false".into()
        },
    }
}

/// Live post-upgrade checklist: polls `/api/v1/health` and `/api/v1/meta` up to
/// `timeout` until the upgraded daemon settles, then validates desktop+daemon
/// versions, UI API compatibility, SQLite state, and restored window state.
pub async fn verify_live_upgrade(
    desktop_version: &str,
    expected_api_version: u32,
    meta_url: &str,
    health_url: &str,
    data_dir: &Path,
    timeout: Duration,
) -> UpgradeVerification {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_default();
    let deadline = Instant::now() + timeout;
    let db_path = data_dir.join("otto.db");
    let windows_path = data_dir.join("windows.json");
    let mut last_meta;
    let mut last_health;

    loop {
        last_health = probe_health_once(&client, health_url).await;
        last_meta = probe_meta_once(&client, meta_url).await;
        // Stop waiting once the daemon is reachable (even if its API or
        // version is incompatible, once it matches or settles we evaluate).
        if last_health.ok
            && last_meta.reachable
            && (last_meta.version.as_deref() == Some(desktop_version) || Instant::now() >= deadline)
        {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    evaluate_post_upgrade(
        desktop_version,
        expected_api_version,
        &last_meta,
        &last_health,
        &db_path,
        &windows_path,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::testkit::{temp_dir, Server};

    fn seed_valid_state(dir: &Path) {
        std::fs::write(dir.join("otto.db"), b"SQLite format 3\0extra-header-bytes").unwrap();
        let reg = crate::windows::Registry {
            next_id: 2,
            windows: vec![crate::windows::WinFrame {
                label: "main".into(),
                x: 100,
                y: 100,
                w: 1280,
                h: 800,
                fullscreen: false,
                scale: Some(2.0),
            }],
        };
        crate::windows::save(&dir.join("windows.json"), &reg).unwrap();
    }

    #[test]
    fn post_upgrade_verification_passes_when_versions_api_db_and_windows_match() {
        let dir = temp_dir("verify-ok");
        seed_valid_state(&dir);
        let meta = MetaProbe {
            reachable: true,
            version: Some("1.2.3".into()),
            api_version: Some(EXPECTED_API_VERSION),
            error: None,
        };
        let health = HealthProbe {
            ok: true,
            detail: "ok".into(),
        };
        let res = evaluate_post_upgrade(
            "1.2.3",
            EXPECTED_API_VERSION,
            &meta,
            &health,
            &dir.join("otto.db"),
            &dir.join("windows.json"),
        );
        assert!(res.ok, "{res:?}");
        assert!(!res.rollback_recommended);
        assert_eq!(res.checks.len(), 5);
        assert!(res.checks.iter().all(|c| c.passed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn post_upgrade_verification_detects_incompatible_ui_api_and_recommends_rollback() {
        let dir = temp_dir("verify-api");
        seed_valid_state(&dir);
        let meta = MetaProbe {
            reachable: true,
            version: Some("1.2.3".into()),
            api_version: Some(99),
            error: None,
        };
        let health = HealthProbe {
            ok: true,
            detail: "ok".into(),
        };
        let res = evaluate_post_upgrade(
            "1.2.3",
            EXPECTED_API_VERSION,
            &meta,
            &health,
            &dir.join("otto.db"),
            &dir.join("windows.json"),
        );
        assert!(!res.ok);
        assert!(res.rollback_recommended);
        assert!(
            res.summary.contains("incompatible UI API"),
            "{}",
            res.summary
        );
        assert_eq!(res.daemon_api_version, Some(99));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn post_upgrade_verification_detects_version_mismatch_corrupt_db_and_corrupt_windows() {
        let dir = temp_dir("verify-bad");
        std::fs::write(dir.join("otto.db"), b"NOT_SQLITE_AT_ALL").unwrap();
        std::fs::write(dir.join("windows.json"), b"{corrupt").unwrap();
        let meta = MetaProbe {
            reachable: true,
            version: Some("1.2.2".into()),
            api_version: Some(EXPECTED_API_VERSION),
            error: None,
        };
        let health = HealthProbe {
            ok: true,
            detail: "ok".into(),
        };
        let res = evaluate_post_upgrade(
            "1.2.3",
            EXPECTED_API_VERSION,
            &meta,
            &health,
            &dir.join("otto.db"),
            &dir.join("windows.json"),
        );
        assert!(!res.ok);
        assert!(res.rollback_recommended);
        let failed: Vec<&str> = res
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(
            failed,
            vec![
                "desktop_daemon_version",
                "db_state_health",
                "window_state_restoration"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn verify_live_upgrade_against_loopback_fixture_detects_api_mismatch() {
        let dir = temp_dir("verify-live");
        seed_valid_state(&dir);
        let srv = Server::start(vec![
            ("/api/v1/health", 200, br#"{"ok":true}"#.to_vec(), None),
            (
                "/api/v1/meta",
                200,
                br#"{"version":"2.0.0","api_version":2}"#.to_vec(),
                None,
            ),
        ]);
        let res = verify_live_upgrade(
            "2.0.0",
            EXPECTED_API_VERSION,
            srv.url("/api/v1/meta").as_str(),
            srv.url("/api/v1/health").as_str(),
            &dir,
            Duration::from_millis(500),
        )
        .await;
        assert!(!res.ok);
        assert!(res.rollback_recommended);
        assert!(
            res.summary.contains("incompatible UI API"),
            "{}",
            res.summary
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
