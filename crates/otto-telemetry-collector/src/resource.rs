use crate::{now_seconds, ResourcePoint};
use std::collections::BTreeMap;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// An exact process incarnation, captured from the child we just spawned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessIdentity {
    pub pid: u32,
    pub start_time: u64,
}
pub(crate) type CollectorProcess = std::sync::Arc<std::sync::Mutex<Option<ProcessIdentity>>>;

/// Lives inside the owned collector, including readiness and drain. Dropping a
/// canceled startup/export clears the sampling identity as well as the child.
pub(crate) struct CollectorRegistration {
    registry: CollectorProcess,
    identity: Option<ProcessIdentity>,
}
impl CollectorRegistration {
    pub fn new(registry: CollectorProcess, pid: Option<u32>) -> Self {
        let identity = pid.and_then(|pid| {
            let mut system = System::new().ok()?;
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
                true,
                ProcessRefreshKind::nothing().without_tasks(),
            );
            system
                .process(Pid::from_u32(pid))
                .map(|process| ProcessIdentity {
                    pid,
                    start_time: process.start_time(),
                })
        });
        *registry.lock().unwrap_or_else(|e| e.into_inner()) = identity;
        Self { registry, identity }
    }
}
impl Drop for CollectorRegistration {
    fn drop(&mut self) {
        let mut current = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if *current == self.identity {
            *current = None;
        }
    }
}

struct DesktopProcess {
    name: String,
    pid: u32,
    start_time: u64,
}

/// Steady-state interval between whole-machine desktop/WebKit process scans.
const DESKTOP_DISCOVERY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);
/// Shorter retry when no desktop process is currently tracked (e.g. app not yet open).
const DESKTOP_EMPTY_DISCOVERY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) struct Sampler {
    /// Lazily opened on the first `sample()` call so disabled analytics never
    /// allocates process-table state during daemon boot (OT-38.26).
    /// `None` when not yet initialized or when `System::new()` fails.
    system: Option<System>,
    system_init_tried: bool,
    sampled_pids: std::collections::BTreeSet<(u32, u64)>,
    desktop_processes: Vec<DesktopProcess>,
    last_discovery: Option<std::time::Instant>,
    desktop_stale: bool,
}
impl Sampler {
    pub fn new() -> Self {
        Self {
            system: None,
            system_init_tried: false,
            sampled_pids: Default::default(),
            desktop_processes: Vec::new(),
            last_discovery: None,
            desktop_stale: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_system_initialized(&self) -> bool {
        self.system_init_tried
    }

    #[allow(dead_code)]
    pub fn sample(
        &mut self,
        processes: &[(String, u32)],
        collector: Option<ProcessIdentity>,
    ) -> Vec<ResourcePoint> {
        self.sample_with_children(processes, &[], collector)
    }

    /// Sample daemon/core processes, explicitly registered child-agent PIDs,
    /// auto-discovered descendant child-agent processes owned by this daemon,
    /// the optional managed collector, and desktop/WebKit processes (OT-38.22).
    pub fn sample_with_children(
        &mut self,
        processes: &[(String, u32)],
        child_agents: &[(String, u32)],
        collector: Option<ProcessIdentity>,
    ) -> Vec<ResourcePoint> {
        if !self.system_init_tried {
            self.system_init_tried = true;
            self.system = System::new().ok();
        }
        let interval = if self.desktop_processes.is_empty() {
            DESKTOP_EMPTY_DISCOVERY_INTERVAL
        } else {
            DESKTOP_DISCOVERY_INTERVAL
        };
        if self.desktop_stale
            || self
                .last_discovery
                .is_none_or(|last| last.elapsed() >= interval)
        {
            self.desktop_processes = desktop_processes();
            self.last_discovery = Some(std::time::Instant::now());
            self.desktop_stale = false;
        }
        let daemon_pid = processes
            .iter()
            .find(|(name, _)| name == "daemon" || name == "ottod")
            .map(|(_, pid)| *pid)
            .unwrap_or_else(std::process::id);
        let discovered_agents = discover_child_agent_processes(daemon_pid);
        let mut seen_agent_pids = std::collections::BTreeSet::new();
        let mut agent_entries: Vec<(String, u32)> = Vec::new();
        for (label, pid) in child_agents.iter().chain(discovered_agents.iter()) {
            if seen_agent_pids.insert(*pid) {
                let bucket = classify_child_agent_process(label, None)
                    .map(String::from)
                    .unwrap_or_else(|| format!("child-agent:{label}"));
                agent_entries.push((bucket, *pid));
            }
        }
        let processes: Vec<_> = processes
            .iter()
            .cloned()
            .chain(agent_entries)
            .chain(collector.map(|owned| ("collector".into(), owned.pid)))
            .chain(
                self.desktop_processes
                    .iter()
                    .map(|p| (p.name.clone(), p.pid)),
            )
            .collect();
        let pids: Vec<Pid> = processes.iter().map(|(_, id)| Pid::from_u32(*id)).collect();
        let Some(system) = self.system.as_mut() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .without_tasks(),
        );
        let time = now_seconds();
        let mut points = Vec::new();
        for (name, pid) in &processes {
            if let Some(process) = system.process(Pid::from_u32(*pid)) {
                if name == "collector"
                    && collector.is_none_or(|owned| owned.start_time != process.start_time())
                {
                    continue;
                }
                if self
                    .desktop_processes
                    .iter()
                    .any(|cached| cached.pid == *pid && cached.start_time != process.start_time())
                {
                    continue;
                }
                points.push(ResourcePoint {
                    timestamp: time,
                    process: name.clone(),
                    cpu_percent: self
                        .sampled_pids
                        .contains(&(*pid, process.start_time()))
                        .then_some(process.cpu_usage() as f64),
                    rss_mb: Some(process.memory() as f64 / 1048576.0),
                    host_load: None,
                });
            }
        }
        let mut grouped: BTreeMap<String, ResourcePoint> = BTreeMap::new();
        for point in points {
            let existing = grouped
                .entry(point.process.clone())
                .or_insert(ResourcePoint {
                    timestamp: time,
                    process: point.process,
                    cpu_percent: None,
                    rss_mb: None,
                    host_load: None,
                });
            if let Some(cpu) = point.cpu_percent {
                existing.cpu_percent = Some(existing.cpu_percent.unwrap_or_default() + cpu);
            }
            if let Some(rss) = point.rss_mb {
                existing.rss_mb = Some(existing.rss_mb.unwrap_or_default() + rss);
            }
        }
        let mut points: Vec<_> = grouped.into_values().collect();
        points.push(ResourcePoint {
            timestamp: time,
            process: "host".into(),
            cpu_percent: None,
            rss_mb: None,
            host_load: System::load_average().ok().map(|l| l.one),
        });
        if self.desktop_processes.iter().any(|cached| {
            system
                .process(Pid::from_u32(cached.pid))
                .is_none_or(|p| p.start_time() != cached.start_time)
        }) {
            self.desktop_stale = true;
        }
        self.sampled_pids = processes
            .iter()
            .filter_map(|(_, pid)| {
                system
                    .process(Pid::from_u32(*pid))
                    .map(|p| (*pid, p.start_time()))
            })
            .collect();
        points
    }
}
#[derive(Default)]
pub(crate) struct SpikeDetector {
    previous: BTreeMap<String, ResourcePoint>,
    high: BTreeMap<String, u32>,
    last: BTreeMap<String, i64>,
}
impl SpikeDetector {
    pub fn observe(&mut self, p: &ResourcePoint, c: &crate::TelemetryConfig) -> bool {
        let high = p.cpu_percent.is_some_and(|v| v >= c.cpu_spike_percent);
        let sustained = self.high.entry(p.process.clone()).or_default();
        *sustained = if high { sustained.saturating_add(1) } else { 0 };
        let jump = self
            .previous
            .get(&p.process)
            .and_then(|old| Some(p.rss_mb? - old.rss_mb?))
            .is_some_and(|delta| delta >= c.rss_spike_mb);
        let spike = (*sustained >= 2 || jump)
            && self
                .last
                .get(&p.process)
                .is_none_or(|last| p.timestamp - *last >= 60);
        self.previous.insert(p.process.clone(), p.clone());
        if spike {
            self.last.insert(p.process.clone(), p.timestamp);
        }
        spike
    }
}
/// Keep only function symbols from sample's call tree. Headers, image lists,
/// absolute paths, addresses, source locations and raw text are never returned.
pub(crate) fn sanitize_profile(text: &str) -> Vec<String> {
    let mut frames = Vec::new();
    for line in text.lines() {
        if line.starts_with("Binary Images:") {
            break;
        }
        let prefix = line
            .chars()
            .take_while(|c| c.is_whitespace() || "+|!:".contains(*c))
            .take(64)
            .collect::<String>();
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || "+|!:".contains(c));
        let Some((count, rest)) = line.split_once(' ') else {
            continue;
        };
        if count.parse::<u64>().is_err() {
            continue;
        }
        let symbol = rest.trim().split(" (in ").next().unwrap_or("").trim();
        if symbol.is_empty()
            || symbol.len() > 200
            || symbol.contains('/')
            || symbol.contains("0x")
            || symbol.contains('[')
            || symbol.contains('"')
        {
            continue;
        }
        if !symbol
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:<>~*&.,() -+".contains(c))
        {
            continue;
        }
        // Preserve weights and tree position: repeated symbols on different
        // branches are meaningful evidence, not duplicates to discard.
        frames.push(format!("{prefix}{count} {symbol}"));
        if frames.len() == 2000 {
            break;
        }
    }
    frames
}

#[cfg(not(target_os = "macos"))]
fn desktop_processes() -> Vec<DesktopProcess> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn desktop_processes() -> Vec<DesktopProcess> {
    use sysinfo::UpdateKind;
    // Development/isolated daemons cannot establish ownership of the installed
    // app. They expose absent UI samples rather than claiming its measurements.
    let deployed = std::env::current_exe().ok().is_some_and(|path| {
        path.ends_with("Otto/bin/ottod") || path.ends_with("Otto.app/Contents/MacOS/ottod")
    });
    if !deployed {
        return Vec::new();
    }
    let Ok(mut discover) = System::new() else {
        return Vec::new();
    };
    discover.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_user(UpdateKind::Always)
            .without_tasks(),
    );
    let me = Pid::from_u32(std::process::id());
    let Some(uid) = discover.process(me).and_then(|p| p.user_id()) else {
        return Vec::new();
    };
    let mut desktops = Vec::new();
    for (pid, process) in discover.processes() {
        if process.user_id() == Some(uid)
            && process
                .exe()
                .is_some_and(|path| path.ends_with("Otto.app/Contents/MacOS/otto-desktop"))
        {
            if let Some(coalition) = resource_coalition(pid.as_u32()) {
                desktops.push((*pid, coalition));
            }
        }
    }
    let mut owned = Vec::new();
    for (pid, process) in discover.processes() {
        if owned.len() >= 16 {
            break;
        }
        if process.user_id() != Some(uid) {
            continue;
        }
        if desktops.iter().any(|(desktop, _)| desktop == pid) {
            owned.push(DesktopProcess {
                name: "desktop".into(),
                pid: pid.as_u32(),
                start_time: process.start_time(),
            });
            continue;
        }
        let Some(path) = process.exe() else { continue };
        if !path.starts_with("/System/Library/Frameworks/WebKit.framework/") {
            continue;
        }
        let label = match path.file_name().and_then(|s| s.to_str()) {
            Some(
                "com.apple.WebKit.WebContent" | "com.apple.WebKit.WebContent.EnhancedSecurity",
            ) => "ui-webcontent",
            Some("com.apple.WebKit.GPU") => "ui-gpu",
            Some("com.apple.WebKit.Networking") => "ui-network",
            _ => continue,
        };
        if resource_coalition(pid.as_u32())
            .is_some_and(|id| desktops.iter().any(|(_, owned)| *owned == id))
        {
            owned.push(DesktopProcess {
                name: label.into(),
                pid: pid.as_u32(),
                start_time: process.start_time(),
            });
        }
    }
    owned
}

#[cfg(target_os = "macos")]
fn resource_coalition(pid: u32) -> Option<u64> {
    // Apple xnu bsd/sys/proc_info_private.h: two coalition IDs plus three
    // reserved u64s. Resource coalition is index 0; failed/changed ABI = absent.
    #[link(name = "proc")]
    unsafe extern "C" {
        fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buffer: *mut std::ffi::c_void,
            size: i32,
        ) -> i32;
    }
    let mut info = [0u64; 5];
    // SAFETY: the live writable buffer is exactly the advertised 40 bytes.
    let size = unsafe {
        proc_pidinfo(
            pid as i32,
            20,
            0,
            info.as_mut_ptr().cast(),
            std::mem::size_of_val(&info) as i32,
        )
    };
    (size == std::mem::size_of_val(&info) as i32 && info[0] != 0).then_some(info[0])
}

/// Discover child/descendant coding-agent processes spawned under `daemon_pid`
/// so their CPU is attributed separately from `ottod` daemon overhead (OT-38.22).
fn discover_child_agent_processes(daemon_pid: u32) -> Vec<(String, u32)> {
    use sysinfo::UpdateKind;
    let Ok(mut sys) = System::new() else {
        return Vec::new();
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .without_tasks(),
    );
    let root = Pid::from_u32(daemon_pid);
    // Collect direct + nested descendants of `daemon_pid`.
    let mut descendants = std::collections::BTreeSet::new();
    let mut frontier = vec![root];
    for _ in 0..4 {
        let mut next = Vec::new();
        for (pid, proc_info) in sys.processes() {
            if let Some(parent) = proc_info.parent() {
                if frontier.contains(&parent) && descendants.insert(*pid) {
                    next.push(*pid);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    let mut found = Vec::new();
    for pid in descendants {
        let Some(proc_info) = sys.process(pid) else {
            continue;
        };
        let name = proc_info.name().to_string_lossy();
        let cmdline = proc_info
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(bucket) = classify_child_agent_process(&name, Some(&cmdline)) {
            found.push((bucket.to_string(), pid.as_u32()));
            if found.len() >= 32 {
                break;
            }
        }
    }
    found
}

/// Classify whether a process label or command represents a child coding-agent
/// workload rather than the `ottod` daemon itself (OT-38.22).
pub fn classify_child_agent_process(
    process_name: &str,
    cmdline: Option<&str>,
) -> Option<&'static str> {
    let lower_name = process_name.to_ascii_lowercase();
    let lower_cmd = cmdline.unwrap_or("").to_ascii_lowercase();
    for (needle, bucket) in [
        ("claude", "child-agent:claude"),
        ("codex", "child-agent:codex"),
        ("gemini", "child-agent:gemini"),
        ("opencode", "child-agent:opencode"),
        ("aider", "child-agent:aider"),
        ("agent-pty", "child-agent:pty"),
    ] {
        if lower_name.contains(needle) || lower_cmd.contains(needle) {
            return Some(bucket);
        }
    }
    if lower_name.starts_with("child-agent") || lower_name.starts_with("agent-") {
        return Some("child-agent:other");
    }
    None
}

/// CPU attribution separating `ottod` daemon overhead from spawned child-agent
/// workloads and desktop/UI WebKit processes (OT-38.22).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CpuWorkloadSplit {
    pub daemon_cpu_percent: f64,
    pub child_agent_cpu_percent: f64,
    pub desktop_ui_cpu_percent: f64,
    pub other_cpu_percent: f64,
    pub total_cpu_percent: f64,
    pub child_agent_share_percent: f64,
    pub per_agent_cpu_percent: BTreeMap<String, f64>,
}

/// Aggregate resource samples into separate daemon vs child-agent vs desktop
/// CPU buckets (OT-38.22).
pub fn compute_cpu_workload_split(points: &[ResourcePoint]) -> CpuWorkloadSplit {
    let mut daemon = 0.0f64;
    let mut child_agent = 0.0f64;
    let mut desktop_ui = 0.0f64;
    let mut other = 0.0f64;
    let mut per_agent: BTreeMap<String, f64> = BTreeMap::new();

    for p in points {
        let Some(cpu) = p.cpu_percent else { continue };
        if !cpu.is_finite() || cpu < 0.0 {
            continue;
        }
        let name = p.process.as_str();
        if name == "ottod" || name == "daemon" {
            daemon += cpu;
        } else if let Some(bucket) = classify_child_agent_process(name, None) {
            child_agent += cpu;
            *per_agent.entry(bucket.to_string()).or_insert(0.0) += cpu;
        } else if matches!(name, "desktop" | "ui-webcontent" | "ui-gpu" | "ui-network") {
            desktop_ui += cpu;
        } else if name != "host" {
            other += cpu;
        }
    }

    let total = daemon + child_agent + desktop_ui + other;
    let share = if total > 0.0 {
        (child_agent / total) * 100.0
    } else {
        0.0
    };
    CpuWorkloadSplit {
        daemon_cpu_percent: daemon,
        child_agent_cpu_percent: child_agent,
        desktop_ui_cpu_percent: desktop_ui,
        other_cpu_percent: other,
        total_cpu_percent: total,
        child_agent_share_percent: share,
        per_agent_cpu_percent: per_agent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_daemon_cpu_from_child_agent_workload() {
        let points = vec![
            ResourcePoint {
                timestamp: 100,
                process: "ottod".into(),
                cpu_percent: Some(6.5),
                rss_mb: Some(90.0),
                host_load: None,
            },
            ResourcePoint {
                timestamp: 100,
                process: "claude-code".into(),
                cpu_percent: Some(42.0),
                rss_mb: Some(320.0),
                host_load: None,
            },
            ResourcePoint {
                timestamp: 100,
                process: "codex-cli".into(),
                cpu_percent: Some(31.5),
                rss_mb: Some(210.0),
                host_load: None,
            },
            ResourcePoint {
                timestamp: 100,
                process: "ui-webcontent".into(),
                cpu_percent: Some(12.0),
                rss_mb: Some(240.0),
                host_load: None,
            },
            ResourcePoint {
                timestamp: 100,
                process: "host".into(),
                cpu_percent: None,
                rss_mb: None,
                host_load: Some(2.4),
            },
        ];
        let split = compute_cpu_workload_split(&points);
        assert!((split.daemon_cpu_percent - 6.5).abs() < 1e-6);
        assert!((split.child_agent_cpu_percent - 73.5).abs() < 1e-6);
        assert!((split.desktop_ui_cpu_percent - 12.0).abs() < 1e-6);
        assert!((split.total_cpu_percent - 92.0).abs() < 1e-6);
        assert!(split.child_agent_share_percent > 79.0);
        assert_eq!(
            split.per_agent_cpu_percent.get("child-agent:claude"),
            Some(&42.0)
        );
        assert_eq!(
            split.per_agent_cpu_percent.get("child-agent:codex"),
            Some(&31.5)
        );
    }

    #[test]
    fn sampler_with_children_attributes_owned_child_agent_process_separately() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .expect("spawn child process");
        let child_pid = child.id();
        let mut sampler = Sampler::new();
        let core = vec![("daemon".into(), std::process::id())];
        let agents = vec![("claude-code".into(), child_pid)];
        let _first = sampler.sample_with_children(&core, &agents, None);
        let second = sampler.sample_with_children(&core, &agents, None);
        let _ = child.kill();
        let _ = child.wait();

        assert!(
            second.iter().any(|p| p.process == "daemon"),
            "daemon point must be sampled: {second:?}"
        );
        assert!(
            second.iter().any(|p| p.process == "child-agent:claude"),
            "registered child-agent PID must be sampled under child-agent:claude: {second:?}"
        );
        let split = compute_cpu_workload_split(&second);
        assert!(split
            .per_agent_cpu_percent
            .contains_key("child-agent:claude"));
    }

    #[test]
    fn collector_registration_drop_survives_poisoned_registry() {
        let reg: CollectorProcess = std::sync::Arc::new(std::sync::Mutex::new(None));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = reg.lock().unwrap();
            panic!("poison registry");
        }));
        let guard = CollectorRegistration::new(std::sync::Arc::clone(&reg), None);
        drop(guard);
        assert!(reg.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    }
}
