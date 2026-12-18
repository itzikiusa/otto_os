//! OS process-table snapshots and per-sweep descendant-CPU tracking for the
//! idle-suspend and cap-eviction sweeps. Split out of `manager.rs`.

use std::collections::{HashMap, HashSet};

use dashmap::DashMap;
use otto_core::Id;

/// One row of the live process table: (pid, ppid, cumulative CPU ms).
pub(super) type ProcRow = (u32, u32, u64);

/// `ps` flags for [`process_table`]. On macOS `-S` sums each process's
/// EXITED (reaped) children into it, so a tree's total stays monotonic: without
/// it a tree that churns short processes (test runners, `make`, a shell loop)
/// lost each reaped child's CPU and read as non-increasing — busy background
/// work looked idle to the working-but-quiet guard (review S1-16).
#[cfg(target_os = "macos")]
const PS_ARGS: [&str; 3] = ["-axS", "-o", "pid=,ppid=,time="];
#[cfg(not(target_os = "macos"))]
const PS_ARGS: [&str; 3] = ["-ax", "-o", "pid=,ppid=,time="];

/// Snapshot the OS process table via one `ps` pass ([`PS_ARGS`]).
/// Used by the idle-suspend sweep; a failed/absent `ps` yields an empty table
/// (the sweep then behaves exactly as before the guard existed).
#[allow(clippy::disallowed_methods)] // sync helper: blocking by contract — async callers offload it
pub(super) fn process_table() -> Vec<ProcRow> {
    let out = match std::process::Command::new("ps")
        .args(PS_ARGS)
        .stdin(std::process::Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => return Vec::new(),
    };
    String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let cpu = parse_ps_time_ms(it.next()?)?;
            Some((pid, ppid, cpu))
        })
        .collect()
}

/// [`process_table`] OFF the runtime. The `ps` spawn + parse blocks for tens of
/// milliseconds (far more under load or an EDR agent scanning every exec), and
/// every caller sits on a tokio worker shared with the terminal sockets — so a
/// sweep would stall whatever keystroke that worker was about to deliver.
/// A join failure yields an empty table, exactly like a failed `ps`.
pub(super) async fn process_table_async() -> Vec<ProcRow> {
    tokio::task::spawn_blocking(process_table)
        .await
        .unwrap_or_default()
}

/// Shared 250 ms cached + single-flight `process_table_async()` for concurrent
/// `tree_active` checks so N stale sessions share 1 `ps` scan per sample edge.
pub(super) async fn process_table_cached_async() -> Vec<ProcRow> {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    const TTL: Duration = Duration::from_millis(250);
    type ProcTableCache = Mutex<Option<(Instant, Vec<ProcRow>)>>;
    static CACHE: OnceLock<ProcTableCache> = OnceLock::new();
    static INFLIGHT: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, rows)) = cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < TTL {
            return rows.clone();
        }
    }
    let _guard = INFLIGHT
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    if let Some((at, rows)) = cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < TTL {
            return rows.clone();
        }
    }
    let rows = process_table_async().await;
    *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), rows.clone()));
    rows
}

/// The process table, taken on FIRST NEED within one sweep (r3-01-09 /
/// r3-08-08): the idle sweep used to `ps` the whole box every minute even with
/// no live session, or none past its grace window.
#[derive(Default)]
pub(super) struct LazyProcTable(pub(super) Option<Vec<ProcRow>>);

impl LazyProcTable {
    pub(super) async fn get(&mut self) -> &[ProcRow] {
        if self.0.is_none() {
            self.0 = Some(process_table_async().await);
        }
        self.0.as_deref().unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn taken(&self) -> bool {
        self.0.is_some()
    }
}

/// Parse `ps` cumulative CPU time (`MM:SS.ss`, `HH:MM:SS`, or `D-HH:MM:SS`)
/// into milliseconds.
pub(super) fn parse_ps_time_ms(s: &str) -> Option<u64> {
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (
            h.parse::<u64>().ok()?,
            m.parse::<u64>().ok()?,
            s.parse::<f64>().ok()?,
        ),
        [m, s] => (0, m.parse::<u64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    if !sec.is_finite() || sec < 0.0 {
        return None;
    }
    let sec_ms_f = sec * 1000.0;
    if !sec_ms_f.is_finite() || sec_ms_f >= u64::MAX as f64 {
        return None;
    }
    days.checked_mul(86_400_000)?
        .checked_add(h.checked_mul(3_600_000)?)?
        .checked_add(m.checked_mul(60_000)?)?
        .checked_add(sec_ms_f as u64)
}

/// The descendant-CPU guard's verdict for one session in one sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CpuVerdict {
    /// The tree accrued more than [`CPU_GROWTH_MS`] since the last sample:
    /// in-flight work (a quiet build/test run).
    Growing { prev: u64, now: u64 },
    /// No previous sample but descendants exist: decide on the next sweep.
    Baselining,
    /// Nothing accrued (or no descendants): the guard does not hold.
    Idle,
}

/// CPU growth between two sweeps that counts as in-flight work.
const CPU_GROWTH_MS: u64 = 200;

/// Pure descendant-CPU decision for one sample against the previous one.
pub(super) fn cpu_verdict(prev: Option<u64>, now: u64) -> CpuVerdict {
    match prev {
        Some(prev) if now > prev.saturating_add(CPU_GROWTH_MS) => CpuVerdict::Growing { prev, now },
        Some(_) => CpuVerdict::Idle,
        None if now > 0 => CpuVerdict::Baselining,
        None => CpuVerdict::Idle,
    }
}

/// Indexed process-table adjacency + CPU map built once per sweep so
/// evaluating N sessions does not rebuild two HashMaps over `ps` N times.
#[derive(Default)]
pub(super) struct ProcIndex {
    children: HashMap<u32, Vec<u32>>,
    cpu: HashMap<u32, u64>,
}

impl ProcIndex {
    pub(super) fn from_table(table: &[ProcRow]) -> Self {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::with_capacity(table.len());
        let mut cpu: HashMap<u32, u64> = HashMap::with_capacity(table.len());
        for &(pid, ppid, ms) in table {
            children.entry(ppid).or_default().push(pid);
            cpu.insert(pid, ms);
        }
        Self { children, cpu }
    }

    pub(super) fn descendant_cpu_ms(&self, root: u32) -> u64 {
        let mut total = 0u64;
        let mut seen: HashSet<u32> = HashSet::new();
        let mut stack: Vec<u32> = self.children.get(&root).cloned().unwrap_or_default();
        while let Some(pid) = stack.pop() {
            if !seen.insert(pid) {
                continue; // defensive: a malformed table must not loop forever
            }
            total += self.cpu.get(&pid).copied().unwrap_or(0);
            if let Some(kids) = self.children.get(&pid) {
                stack.extend(kids.iter().copied());
            }
        }
        total
    }
}

/// The CPU verdicts of ONE sweep, shared by the idle pass and the cap pass
/// (review S1-07). Sampling a session updates its `suspend_cpu` baseline, so
/// a second sample in the same sweep — the same lazily-cached process table
/// — always read `prev == now` and voided the guard: the cap pass suspended
/// exactly the sessions the idle pass had just held for "descendant CPU".
#[derive(Default)]
pub(super) struct SweepCpu {
    pub(super) table: LazyProcTable,
    pub(super) index: Option<ProcIndex>,
    pub(super) verdicts: HashMap<Id, CpuVerdict>,
}

impl SweepCpu {
    /// This sweep's verdict for `id` — sampled (and the baseline advanced)
    /// at most once per sweep.
    pub(super) async fn verdict(
        &mut self,
        baselines: &DashMap<Id, u64>,
        id: &Id,
        pid: u32,
    ) -> CpuVerdict {
        if let Some(v) = self.verdicts.get(id) {
            return *v;
        }
        let index = match self.index.as_ref() {
            Some(idx) => idx,
            None => {
                let table = self.table.get().await;
                self.index.insert(ProcIndex::from_table(table))
            }
        };
        let now = index.descendant_cpu_ms(pid);
        let v = cpu_verdict(baselines.insert(id.clone(), now), now);
        self.verdicts.insert(id.clone(), v);
        v
    }
}

/// Total cumulative CPU (ms) of every DESCENDANT of `root` — children,
/// grandchildren, … — excluding `root` itself (an idle agent TUI accrues CPU
/// redrawing; its tool subprocesses are what indicate in-flight work).
pub(super) fn descendant_cpu_ms(root: u32, table: &[ProcRow]) -> u64 {
    ProcIndex::from_table(table).descendant_cpu_ms(root)
}

#[cfg(test)]
mod parse_time_tests {
    use super::parse_ps_time_ms;

    #[test]
    fn parse_ps_time_ms_rejects_overflow_negative_and_non_finite() {
        assert_eq!(parse_ps_time_ms("1-02:03:04.5"), Some(93_784_500));
        assert_eq!(parse_ps_time_ms("0:01.25"), Some(1_250));
        assert_eq!(parse_ps_time_ms("0:NaN"), None);
        assert_eq!(parse_ps_time_ms("0:inf"), None);
        assert_eq!(parse_ps_time_ms("0:-5.0"), None);
        assert_eq!(parse_ps_time_ms("99999999999999-00:00:00"), None);
    }
}
