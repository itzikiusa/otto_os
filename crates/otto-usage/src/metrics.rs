//! Host + process telemetry sampling via `sysinfo` (CPU, RAM, load, the ottod
//! process's own RSS/CPU). One sample maps to a `system_metrics` row.

use std::time::Instant;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// A single point-in-time sample. Fields mirror the `system_metrics` columns.
#[derive(Debug, Clone, Default)]
pub struct Metric {
    pub cpu_pct: f64,
    pub mem_used_mb: f64,
    pub mem_total_mb: f64,
    pub mem_pct: f64,
    pub load_avg_1: f64,
    pub process_rss_mb: f64,
    pub process_cpu_pct: f64,
    pub active_sessions: u32,
}

/// Holds a `sysinfo::System` and the current process id. On the very first
/// sample (or if called sooner than `MINIMUM_CPU_UPDATE_INTERVAL` after the
/// previous sample), `sample` sleeps `MINIMUM_CPU_UPDATE_INTERVAL` so CPU % is
/// valid; steady-state periodic ticks skip the sleep and compute the true
/// inter-tick CPU average without blocking a worker thread for 200 ms.
pub struct MetricsSampler {
    sys: Option<System>,
    pid: Option<Pid>,
    last_cpu_refresh: Option<Instant>,
}

impl Default for MetricsSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricsSampler {
    pub fn new() -> Self {
        Self {
            sys: System::new().ok(),
            pid: sysinfo::get_current_pid().ok(),
            last_cpu_refresh: None,
        }
    }

    /// Hostname (for the `host` column / multi-host dashboards).
    pub fn host() -> String {
        static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        HOST.get_or_init(|| System::host_name().unwrap_or_else(|_| "localhost".to_string()))
            .clone()
    }

    /// Take one sample. Only sleeps `MINIMUM_CPU_UPDATE_INTERVAL` when unprimed
    /// or called more rapidly than `MINIMUM_CPU_UPDATE_INTERVAL`.
    pub fn sample(&mut self, active_sessions: u32) -> Metric {
        let Some(sys) = self.sys.as_mut() else {
            return Metric {
                active_sessions,
                ..Metric::default()
            };
        };
        let proc_kind = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .without_tasks();
        let needs_prime = self
            .last_cpu_refresh
            .is_none_or(|t| t.elapsed() < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        if needs_prime {
            if self.last_cpu_refresh.is_none() {
                sys.refresh_cpu_usage();
                if let Some(pid) = self.pid {
                    sys.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&[pid]),
                        true,
                        proc_kind,
                    );
                }
            }
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        }
        sys.refresh_cpu_usage();
        self.last_cpu_refresh = Some(Instant::now());
        sys.refresh_memory();
        if let Some(pid) = self.pid {
            sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, proc_kind);
        }

        let mb = 1024.0 * 1024.0;
        let total = sys.total_memory() as f64;
        let used = sys.used_memory() as f64;
        let (rss, pcpu) = self
            .pid
            .and_then(|pid| sys.process(pid))
            .map(|p| (p.memory() as f64 / mb, p.cpu_usage() as f64))
            .unwrap_or((0.0, 0.0));

        let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
        let mem_pct = if total > 0.0 {
            finite(used / total * 100.0)
        } else {
            0.0
        };

        Metric {
            cpu_pct: finite(sys.global_cpu_usage() as f64),
            mem_used_mb: finite(used / mb),
            mem_total_mb: finite(total / mb),
            mem_pct,
            load_avg_1: finite(System::load_average().map_or(0.0, |l| l.one)),
            process_rss_mb: finite(rss),
            process_cpu_pct: finite(pcpu),
            active_sessions,
        }
    }
}
