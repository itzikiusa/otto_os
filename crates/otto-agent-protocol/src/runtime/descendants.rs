//! Jobs a Claude CLI moved out of its process group are stopped with it.
//!
//! The runtime stops an agent by signalling its process group, but Claude
//! Code starts some jobs (background commands) in a group of their own, and
//! once the CLI exits they are re-parented and nothing finds them again. So
//! while a Claude session works (a turn or background work runs) its process
//! tree is recorded every [`POLL`] from `ps -A -o pid=,ppid=,pgid=,lstart=`
//! (also the first tick after any activity, so a short turn's job is seen);
//! when that process is gone (closed, exited, replaced) every recorded job
//! still running — the same pid AND start time, so a reused pid is never hit
//! — is SIGKILLed, a job leading its own group with that group. Ported from
//! T3 Code #34505 (`ClaudeAdapterV2.ts` `trackDescendants`), which polls
//! always; Otto polls only while the session is busy, so an idle thread
//! costs nothing.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::Live;
use crate::process::signal_group;

/// How often a busy session's process tree is recorded.
const POLL: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pid: u32,
    ppid: u32,
    pgid: u32,
    /// `lstart`: with the pid, tells a process from a reused pid.
    started: String,
}

impl Row {
    fn identity(&self) -> (u32, String) {
        (self.pid, self.started.clone())
    }
}

/// `ps -A -o pid=,ppid=,pgid=,lstart=` → rows (unparseable lines skipped).
#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn parse(table: &str) -> Vec<Row> {
    table
        .lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let pid = f.next()?.parse().ok()?;
            let ppid = f.next()?.parse().ok()?;
            let pgid = f.next()?.parse().ok()?;
            let mut started = String::new();
            for (idx, part) in f.enumerate() {
                if idx > 0 {
                    started.push(' ');
                }
                started.push_str(part);
            }
            (!started.is_empty()).then_some(Row {
                pid,
                ppid,
                pgid,
                started,
            })
        })
        .collect()
}

/// Every process below `roots` (children, their children, …).
pub(super) fn descendants(rows: &[Row], roots: &[u32]) -> Vec<Row> {
    let mut children: HashMap<u32, Vec<&Row>> = HashMap::new();
    for r in rows {
        children.entry(r.ppid).or_default().push(r);
    }
    let mut seen: HashSet<u32> = roots.iter().copied().collect();
    let mut pending: Vec<u32> = roots.to_vec();
    let mut found = Vec::new();
    while let Some(parent) = pending.pop() {
        for child in children.get(&parent).into_iter().flatten() {
            if seen.insert(child.pid) {
                found.push((*child).clone());
                pending.push(child.pid);
            }
        }
    }
    found
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn read_table_macos() -> Vec<Row> {
    use std::ffi::{c_char, c_int, c_void};

    const PROC_PIDTBSDINFO: c_int = 3;
    const MAXCOMLEN: usize = 16;

    #[repr(C)]
    struct ProcBsdInfo {
        pbi_flags: u32,
        pbi_status: u32,
        pbi_xstatus: u32,
        pbi_pid: u32,
        pbi_ppid: u32,
        pbi_uid: u32,
        pbi_gid: u32,
        pbi_ruid: u32,
        pbi_rgid: u32,
        pbi_svuid: u32,
        pbi_svgid: u32,
        rfu_1: u32,
        pbi_comm: [c_char; MAXCOMLEN],
        pbi_name: [c_char; 2 * MAXCOMLEN],
        pbi_nfiles: u32,
        pbi_pgid: u32,
        pbi_pjobc: u32,
        e_tdev: u32,
        e_tpgid: u32,
        pbi_nice: i32,
        pbi_start_tvsec: u64,
        pbi_start_tvusec: u64,
    }
    const _: () = assert!(std::mem::size_of::<ProcBsdInfo>() == 136);

    extern "C" {
        fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: c_int,
        ) -> c_int;
    }

    // SAFETY: Passing null + 0 queries the current PID count without writing memory.
    let est = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if est <= 0 {
        return Vec::new();
    }
    let cap = (est as usize).saturating_add(64);
    let mut pids: Vec<c_int> = vec![0; cap];
    let buf_bytes = match c_int::try_from(pids.len().saturating_mul(std::mem::size_of::<c_int>())) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    // SAFETY: `pids` is a valid writable buffer of `buf_bytes` bytes.
    let count = unsafe { proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), buf_bytes) };
    if count <= 0 {
        return Vec::new();
    }
    let count = (count as usize).min(pids.len());

    let info_size = std::mem::size_of::<ProcBsdInfo>() as c_int;
    let mut rows = Vec::with_capacity(count);
    let mut info = std::mem::MaybeUninit::<ProcBsdInfo>::zeroed();
    for &pid in &pids[..count] {
        if pid <= 0 {
            continue;
        }
        // SAFETY: `info` is validly aligned and sized for `PROC_PIDTBSDINFO`.
        let n = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast::<c_void>(),
                info_size,
            )
        };
        if n == info_size {
            // SAFETY: `proc_pidinfo` initialized the full `ProcBsdInfo` struct.
            let bsd = unsafe { info.assume_init_ref() };
            rows.push(Row {
                pid: bsd.pbi_pid,
                ppid: bsd.pbi_ppid,
                pgid: bsd.pbi_pgid,
                started: format!("{}.{:06}", bsd.pbi_start_tvsec, bsd.pbi_start_tvusec),
            });
        }
    }
    rows
}

#[cfg(any(not(target_os = "macos"), test))]
async fn read_table_ps() -> Vec<Row> {
    let mut ps = tokio::process::Command::new("ps");
    ps.args(["-A", "-o", "pid=,ppid=,pgid=,lstart="])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(5), ps.output()).await {
        Ok(Ok(o)) if o.status.success() => parse(&String::from_utf8_lossy(&o.stdout)),
        _ => Vec::new(),
    }
}

async fn read_table() -> Vec<Row> {
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(read_table_macos)
            .await
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        read_table_ps().await
    }
}

/// [`read_table`] for a poll, shared by every busy session behind a
/// singleflight async mutex: concurrent busy threads that miss together wait
/// on one refresh instead of racing N parallel reads. A table younger than
/// [`POLL`] (and captured no earlier than `min_started_at`, if supplied) is
/// reused; the read before a kill is always fresh.
async fn polled_table_since(min_started_at: Option<Instant>) -> Arc<Vec<Row>> {
    type Last = tokio::sync::Mutex<Option<(Instant, Arc<Vec<Row>>)>>;
    static LAST: OnceLock<Last> = OnceLock::new();
    let mut guard = LAST
        .get_or_init(|| tokio::sync::Mutex::new(None))
        .lock()
        .await;
    if let Some((_, rows)) = guard
        .as_ref()
        .filter(|(at, _)| at.elapsed() < POLL && min_started_at.is_none_or(|min| *at >= min))
    {
        return Arc::clone(rows);
    }
    let started_at = Instant::now();
    let rows = Arc::new(read_table().await);
    *guard = Some((started_at, Arc::clone(&rows)));
    rows
}

#[cfg(test)]
async fn polled_table() -> Arc<Vec<Row>> {
    polled_table_since(None).await
}

/// The CLI's recorded tree.
#[derive(Default)]
pub(super) struct Tracker {
    /// The CLI's own identity, once seen (its pid alone may be reused).
    cli: Option<(u32, String)>,
    tracked: HashMap<(u32, String), Row>,
}

impl Tracker {
    /// Record what runs below the CLI (while it is still the same process)
    /// and below the jobs already recorded. Returns who is running now.
    pub(super) fn refresh(&mut self, rows: &[Row], cli_pid: u32) -> HashSet<(u32, String)> {
        let running: HashSet<(u32, String)> = rows.iter().map(Row::identity).collect();
        if self.cli.is_none() {
            self.cli = rows.iter().find(|r| r.pid == cli_pid).map(Row::identity);
        }
        let mut roots: Vec<u32> = self
            .tracked
            .values()
            .filter(|r| running.contains(&r.identity()))
            .map(|r| r.pid)
            .collect();
        if self.cli.as_ref().is_some_and(|c| running.contains(c)) {
            roots.push(cli_pid);
        }
        for r in descendants(rows, &roots) {
            self.tracked.insert(r.identity(), r);
        }
        running
    }

    /// The recorded jobs still running: the ones to stop.
    pub(super) fn survivors(&self, running: &HashSet<(u32, String)>) -> Vec<Row> {
        let mut v: Vec<Row> = self
            .tracked
            .values()
            .filter(|r| running.contains(&r.identity()))
            .cloned()
            .collect();
        v.sort_by_key(|r| r.pid);
        v
    }
}

fn kill(row: &Row) {
    if row.pgid == row.pid {
        signal_group(row.pid, libc::SIGKILL);
    } else if let Ok(pid) = libc::pid_t::try_from(row.pid) {
        if pid > 1 {
            // SAFETY: plain syscall; the pid's start time was just checked.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
}

/// Track the Claude CLI `pid` of process life `epoch` until that life ends,
/// then stop the jobs it left behind.
pub(super) fn watch(
    inner: Arc<super::Inner>,
    live: Arc<Live>,
    sid: otto_core::Id,
    epoch: u64,
    pid: u32,
) {
    tokio::spawn(async move {
        let detaching = {
            let mut tracker = Tracker::default();
            let mut last_seq = None;
            loop {
                let ended = live.proc_ended.notified();
                tokio::pin!(ended);
                ended.as_mut().enable();
                if live.lock().proc.as_ref().map(|p| p.epoch) != Some(epoch) {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep(POLL) => {}
                    _ = &mut ended => {}
                }
                let (alive, busy, seq, activity_at) = {
                    let st = live.lock();
                    let alive = st.proc.as_ref().is_some_and(|p| p.epoch == epoch);
                    let busy = st.turn.is_some() || !st.session.background_tasks.is_empty();
                    (alive, busy, st.next_seq, st.last_runtime_activity)
                };
                if !alive {
                    break;
                }
                // Busy, or anything happened since the last tick (a turn that
                // started and ended between two ticks may have left a job).
                // Require a snapshot taken at or after the latest activity so
                // another session's earlier cached `ps` cannot hide a newly
                // spawned background job.
                if busy || last_seq != Some(seq) {
                    tracker.refresh(&polled_table_since(Some(activity_at)).await, pid);
                }
                last_seq = Some(seq);
            }
            let detaching = live
                .detaching_for_restart
                .load(std::sync::atomic::Ordering::Acquire);
            drop(live);
            if !detaching && !tracker.tracked.is_empty() {
                let rows = read_table().await;
                let running = tracker.refresh(&rows, pid);
                for row in tracker.survivors(&running) {
                    kill(&row);
                }
            }
            detaching
        };
        if !detaching {
            super::evict_if_dead_after_flush(&inner, &sid).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Busy sessions polling within one POLL share one `ps`.
    #[tokio::test]
    async fn polls_within_a_tick_share_one_ps() {
        let a = polled_table().await;
        let b = polled_table().await;
        assert!(
            Arc::ptr_eq(&a, &b),
            "a second poll within POLL ran its own ps"
        );
        assert!(
            a.iter().any(|r| r.pid == std::process::id()),
            "the table lists this test"
        );
    }

    const TABLE: &str = "\
      1     0     1 Thu Nov 12 09:00:00 2026
    100     1   100 Thu Nov 12 10:00:00 2026
    101   100   100 Thu Nov 12 10:00:01 2026
    102   101   102 Thu Nov 12 10:00:02 2026
    103   102   102 Thu Nov 12 10:00:03 2026
    200     1   200 Thu Nov 12 10:00:04 2026
garbage line
";

    #[test]
    fn the_cli_tree_is_found_through_jobs_in_their_own_group() {
        let rows = parse(TABLE);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[1].started, "Thu Nov 12 10:00:00 2026");
        let mut pids: Vec<u32> = descendants(&rows, &[100]).iter().map(|r| r.pid).collect();
        pids.sort_unstable();
        assert_eq!(pids, [101, 102, 103]);
    }

    #[test]
    fn a_job_reparented_after_the_cli_exits_is_still_stopped_but_a_reused_pid_is_not() {
        let mut t = Tracker::default();
        t.refresh(&parse(TABLE), 100);
        // The CLI exited: its job (own group) was re-parented to launchd,
        // and the CLI's pid now belongs to someone else.
        let after = parse(
            "\
    100     1   100 Thu Nov 12 11:00:00 2026
    102     1   102 Thu Nov 12 10:00:02 2026
    103   102   102 Thu Nov 12 10:00:03 2026
    104   102   102 Thu Nov 12 10:30:00 2026
    101     1   101 Thu Nov 12 11:00:01 2026
",
        );
        let running = t.refresh(&after, 100);
        let pids: Vec<u32> = t.survivors(&running).iter().map(|r| r.pid).collect();
        // 101 is a new process on a reused pid; the new 100 is not the CLI.
        assert_eq!(pids, [102, 103, 104]);
    }

    #[tokio::test]
    async fn concurrent_polled_table_calls_share_singleflight_result() {
        let futs: Vec<_> = (0..8).map(|_| polled_table()).collect();
        let results = futures_util::future::join_all(futs).await;
        for other in &results[1..] {
            assert!(
                Arc::ptr_eq(&results[0], other),
                "concurrent polled_table callers must coalesce onto one Arc<Vec<Row>>"
            );
        }
        let me = std::process::id();
        let mine = results[0]
            .iter()
            .find(|r| r.pid == me)
            .expect("current test process must appear in process table");
        assert!(mine.ppid > 0);
        assert!(!mine.started.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_libproc_matches_ps_identity_for_self_and_child() {
        let mut child = tokio::process::Command::new("/bin/sleep")
            .arg("5")
            .kill_on_drop(true)
            .spawn()
            .expect("spawn sleep child");
        let child_pid = child.id().expect("child pid");
        let lp_rows = read_table().await;
        let ps_rows = read_table_ps().await;

        let me = std::process::id();
        let lp_me = lp_rows.iter().find(|r| r.pid == me).expect("libproc self");
        let ps_me = ps_rows.iter().find(|r| r.pid == me).expect("ps self");
        assert_eq!(lp_me.ppid, ps_me.ppid);
        assert_eq!(lp_me.pgid, ps_me.pgid);

        let desc = descendants(&lp_rows, &[me]);
        assert!(
            desc.iter().any(|r| r.pid == child_pid),
            "libproc table must include spawned child {child_pid}"
        );
        let _ = child.kill().await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "empirical before/after benchmark for IA-3"]
    async fn bench_ia3_libproc_vs_ps() {
        // Warm up once.
        let _ = read_table_ps().await;
        let _ = read_table().await;

        let iters = 10;
        let mut ps_times = Vec::with_capacity(iters);
        let mut ps_count = 0usize;
        for _ in 0..iters {
            let t0 = Instant::now();
            let rows = read_table_ps().await;
            ps_times.push(t0.elapsed().as_secs_f64() * 1000.0);
            ps_count = rows.len();
        }
        let mut lp_times = Vec::with_capacity(iters);
        let mut lp_count = 0usize;
        for _ in 0..iters {
            let t0 = Instant::now();
            let rows = read_table().await;
            lp_times.push(t0.elapsed().as_secs_f64() * 1000.0);
            lp_count = rows.len();
        }
        ps_times.sort_by(|a, b| a.total_cmp(b));
        lp_times.sort_by(|a, b| a.total_cmp(b));
        let ps_med = ps_times[iters / 2];
        let lp_med = lp_times[iters / 2];
        eprintln!(
            "IA-3 BENCH (macOS process table, {iters} runs):\n\
             BEFORE ps -A ({ps_count} rows):   median {ps_med:.3} ms\n\
             AFTER libproc ({lp_count} rows):  median {lp_med:.3} ms ({:.1}x, 0 spawns)",
            ps_med / lp_med.max(0.001)
        );
    }
}
