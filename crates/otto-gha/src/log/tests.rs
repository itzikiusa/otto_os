//! The GitHub front end on invented logs: steps found by headers and times,
//! groups, errors, exit codes, missing timestamps, CRLF and a BOM, and the
//! engine's invariants on random logs (every line in exactly one leaf block,
//! in order, inside its step's stage).

use super::*;

fn step(name: &str, start: &str, end: &str, conclusion: &str) -> StepInfo {
    let t = |s: &str| ms(Some(&format!("2026-01-02T03:04:{s}Z")));
    StepInfo {
        name: name.into(),
        conclusion: Some(conclusion.into()),
        start: t(start),
        end: t(end),
    }
}

const LOG: &str = "2026-01-02T03:04:05.1000000Z Current runner version: '2.320.0'
2026-01-02T03:04:05.1100000Z ##[group]Operating System
2026-01-02T03:04:05.1200000Z Ubuntu
2026-01-02T03:04:05.1300000Z ##[endgroup]
2026-01-02T03:04:05.1400000Z ##[group]Runner Image
2026-01-02T03:04:05.1500000Z Image: ubuntu-24.04
2026-01-02T03:04:05.1600000Z ##[endgroup]
2026-01-02T03:04:06.0000000Z ##[group]Run actions/checkout@v4
2026-01-02T03:04:06.0100000Z with:
2026-01-02T03:04:06.0200000Z   repository: acme/shop
2026-01-02T03:04:06.0300000Z ##[endgroup]
2026-01-02T03:04:06.5000000Z Syncing repository: acme/shop
2026-01-02T03:04:07.0000000Z [command]/usr/bin/git version
2026-01-02T03:04:07.1000000Z git version 2.47.0
2026-01-02T03:04:08.0000000Z ##[group]Run cargo test
2026-01-02T03:04:08.0100000Z cargo test
2026-01-02T03:04:08.0200000Z shell: /usr/bin/bash -e {0}
2026-01-02T03:04:08.0300000Z ##[endgroup]
2026-01-02T03:04:09.0000000Z running 2 tests
2026-01-02T03:04:09.2000000Z ##[warning]a deprecated flag
2026-01-02T03:04:10.0000000Z ##[error]Process completed with exit code 101.
2026-01-02T03:04:11.0000000Z Post job cleanup.
2026-01-02T03:04:11.1000000Z [command]/usr/bin/git config --local --unset-all http.extraheader
2026-01-02T03:04:12.0000000Z Cleaning up orphan processes
";

fn steps() -> Vec<StepInfo> {
    vec![
        step("Set up job", "05", "05", "success"),
        step("Run actions/checkout@v4", "06", "07", "success"),
        step("Run cargo test", "08", "10", "failure"),
        step("Post Run actions/checkout@v4", "11", "11", "success"),
        step("Complete job", "12", "12", "success"),
    ]
}

fn stage_lines(o: &Outline) -> Vec<(String, [u32; 2])> {
    o.stages[1..]
        .iter()
        .map(|s| (s.name.clone(), s.lines))
        .collect()
}

#[test]
fn steps_groups_errors_and_exit_codes() {
    let o = parse_all(LOG.as_bytes(), steps(), Some("failure"));
    assert_eq!(o.lines, 24);
    assert_eq!(o.bytes, LOG.len() as u64);
    assert_eq!(
        stage_lines(&o),
        vec![
            ("Set up job".into(), [0, 7]),
            ("Run actions/checkout@v4".into(), [7, 14]),
            ("Run cargo test".into(), [14, 21]),
            ("Post Run actions/checkout@v4".into(), [21, 23]),
            ("Complete job".into(), [23, 24]),
        ]
    );
    let blocks: Vec<(Kind, &str, [u32; 2])> = o
        .blocks
        .iter()
        .map(|b| (b.kind, b.title.as_str(), b.lines))
        .collect();
    assert_eq!(
        blocks,
        vec![
            (Kind::Plain, "Current runner version: '2.320.0'", [0, 1]),
            (Kind::Group, "Operating System", [1, 4]),
            (Kind::Group, "Runner Image", [4, 7]),
            (Kind::Shell, "actions/checkout@v4", [7, 14]),
            (Kind::Shell, "cargo test", [14, 21]),
            (Kind::Plain, "Post job cleanup.", [21, 23]),
            (Kind::Plain, "Cleaning up orphan processes", [23, 24]),
        ]
    );
    let test = &o.blocks[4];
    assert_eq!(test.status, BlockStatus::Failed);
    assert_eq!(test.summary.as_deref(), Some("exit 101"));
    assert_eq!(test.fields["exit_code"], 101);
    assert_eq!(test.fields["command"], "cargo test");
    assert_eq!((test.errors, test.warnings), (1, 1));
    assert_eq!(o.stages[3].status, StageStatus::Failed);
    assert_eq!(o.stages[1].status, StageStatus::Success);
    assert_eq!(
        o.first_error,
        Some(Pos {
            line: 20,
            stage: 3,
            block: 4
        })
    );
    assert_eq!(o.stages[0].first_error, Some(20));
    assert_eq!(o.result.as_deref(), Some("FAILURE"));
    assert_eq!(o.stages[0].status, StageStatus::Failed);
    assert_eq!(o.stages[1].blocks, 3);
    // Timings: a block's start and span from its lines; a stage's from the API.
    assert_eq!(o.blocks[1].duration_ms, Some(20));
    assert_eq!(o.stages[2].start_ms, ms(Some("2026-01-02T03:04:06Z")));
    assert!(o.finished);
}

/// Three post steps in one second each print "Post job cleanup."; container
/// steps open with the runner's own first line (as on real hosted runners).
#[test]
fn post_steps_in_one_second_and_container_steps_each_get_their_lines() {
    let log = "2026-01-02T03:04:05.1000000Z Current runner version: '2.320.0'
2026-01-02T03:04:05.9000000Z ##[group]Checking docker version
2026-01-02T03:04:05.9100000Z '1.54'
2026-01-02T03:04:06.0000000Z ##[endgroup]
2026-01-02T03:04:07.0000000Z ##[group]Run make
2026-01-02T03:04:07.0100000Z ##[endgroup]
2026-01-02T03:04:08.0000000Z ok
2026-01-02T03:04:09.1000000Z Post job cleanup.
2026-01-02T03:04:09.2000000Z Cache hit occurred on the primary key k, not saving cache.
2026-01-02T03:04:09.3000000Z Post job cleanup.
2026-01-02T03:04:09.4000000Z Post job cleanup.
2026-01-02T03:04:09.5000000Z [command]/usr/bin/git version
2026-01-02T03:04:09.6000000Z Stop and remove container: svc
2026-01-02T03:04:10.0000000Z svc
2026-01-02T03:04:10.1000000Z Cleaning up orphan processes
";
    let steps = vec![
        step("Set up job", "05", "05", "success"),
        step("Initialize containers", "05", "06", "success"),
        step("Run make", "07", "08", "success"),
        step("Post Cache deps", "09", "09", "success"),
        step("Post Install Node", "09", "09", "success"),
        step("Post Run actions/checkout@v4", "09", "09", "success"),
        step("Stop containers", "09", "10", "success"),
        step("Complete job", "10", "10", "success"),
    ];
    let o = parse_all(log.as_bytes(), steps, Some("success"));
    assert_eq!(
        stage_lines(&o),
        vec![
            ("Set up job".into(), [0, 1]),
            ("Initialize containers".into(), [1, 4]),
            ("Run make".into(), [4, 7]),
            ("Post Cache deps".into(), [7, 9]),
            ("Post Install Node".into(), [9, 10]),
            ("Post Run actions/checkout@v4".into(), [10, 12]),
            ("Stop containers".into(), [12, 14]),
            ("Complete job".into(), [14, 15]),
        ]
    );
}

#[test]
fn a_step_that_starts_in_the_second_the_last_one_ended_is_found_by_its_header() {
    let log = LOG.replace("03:04:08.0", "03:04:07.5");
    let mut st = steps();
    st[2].start = ms(Some("2026-01-02T03:04:07Z"));
    let o = parse_all(log.as_bytes(), st, Some("failure"));
    assert_eq!(o.stages[2].lines, [7, 14]);
    assert_eq!(o.stages[3].lines, [14, 21]);
}

#[test]
fn without_timestamps_the_headers_still_split_the_steps() {
    let log: String = LOG.lines().map(|l| format!("{}\n", &l[29..])).collect();
    let o = parse_all(log.as_bytes(), steps(), Some("failure"));
    assert_eq!(
        stage_lines(&o).iter().map(|s| s.1).collect::<Vec<_>>(),
        vec![[0, 7], [7, 14], [14, 21], [21, 23], [23, 24]]
    );
    assert!(o.blocks.iter().all(|b| b.start_ms.is_none()));
}

#[test]
fn without_steps_everything_is_in_the_job() {
    let o = parse_all(LOG.as_bytes(), Vec::new(), Some("success"));
    assert_eq!(o.stages.len(), 1);
    assert_eq!(o.stages[0].blocks as usize, o.blocks.len());
    assert_eq!(o.result.as_deref(), Some("SUCCESS"));
}

#[test]
fn a_cancelled_job_with_a_step_that_never_wrote() {
    let mut st = steps();
    st[2].conclusion = Some("cancelled".into());
    st.insert(3, step("Run deploy", "10", "10", "cancelled"));
    let o = parse_all(LOG.as_bytes(), st, Some("cancelled"));
    assert_eq!(o.result.as_deref(), Some("ABORTED"));
    // The step with no line has no stage; the post step's lines stay its own.
    assert!(o.stages.iter().all(|s| s.name != "Run deploy"));
    assert_eq!(o.stages.last().unwrap().name, "Complete job");
}

#[test]
fn github_timestamps_are_read_and_dropped_from_the_text() {
    let (ts, rest) = split_ts("2026-01-02T03:04:05.1234567Z hello world");
    assert_eq!(ts, ms(Some("2026-01-02T03:04:05.123Z")));
    assert_eq!(rest, "hello world");
    assert_eq!(
        split_ts("2026-01-02T03:04:05.5Z x").0,
        ms(Some("2026-01-02T03:04:05.500Z"))
    );
    for not in [
        "2026-01-02 03:04:05 x",
        "2026-01-02T03:04:05Z x",
        "2026x",
        "12 apples",
        "",
    ] {
        assert_eq!(split_ts(not), (None, not), "{not}");
    }
}

#[test]
fn the_bom_and_crlf_go_and_any_chunking_gives_the_same_lines() {
    let raw = format!("\u{feff}{}", LOG.replace('\n', "\r\n"));
    let raw = raw.as_bytes();
    let whole = {
        let (mut buf, mut first, mut out) = (raw.to_vec(), true, Vec::new());
        take_lines(&mut buf, &mut first, |l, _| out.push(l.to_vec()));
        assert!(buf.is_empty());
        out
    };
    assert_eq!(whole.len(), 24);
    assert!(whole[0].starts_with(b"2026-01-02T03:04:05.1000000Z Current"));
    assert!(whole.iter().all(|l| l.last() != Some(&b'\r')));
    for cut in 1..raw.len() {
        let (mut buf, mut first, mut out) = (Vec::new(), true, Vec::new());
        for part in [&raw[..cut], &raw[cut..]] {
            buf.extend_from_slice(part);
            take_lines(&mut buf, &mut first, |l, _| out.push(l.to_vec()));
        }
        assert_eq!(out, whole, "cut at {cut}");
    }
}

#[test]
fn short_leading_line_does_not_leave_bom_strip_armed_for_later_lines() {
    let (mut buf, mut first, mut out) = (Vec::new(), true, Vec::new());
    // First chunk is a 1-byte blank line; second chunk begins with a literal BOM
    // on line 2, which must be preserved verbatim (only byte 0 of the stream is a BOM).
    buf.extend_from_slice(b"\n");
    take_lines(&mut buf, &mut first, |l, _| out.push(l.to_vec()));
    assert!(!first, "first must clear once non-BOM bytes are seen");
    buf.extend_from_slice(b"\xEF\xBB\xBFsecond\n");
    take_lines(&mut buf, &mut first, |l, _| out.push(l.to_vec()));
    assert_eq!(out, vec![b"".to_vec(), b"\xEF\xBB\xBFsecond".to_vec()]);
}

/// xorshift: deterministic random logs without a new crate.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A random log over random steps, and the steps.
fn random_log(r: &mut Rng) -> (String, Vec<StepInfo>) {
    let n_steps = 1 + r.pick(6) as usize;
    let mut steps = Vec::new();
    let mut out = String::new();
    let mut sec = 0u64;
    for i in 0..n_steps {
        let name = match (i, r.pick(4)) {
            (0, _) => "Set up job".to_string(),
            (_, 0) => format!("Post Run step {i}"),
            _ => format!("Run step {i}"),
        };
        let start = sec;
        let lines = r.pick(12);
        let stamp = r.pick(5) != 0;
        let put = |out: &mut String, sec: u64, text: &str| {
            if stamp {
                out.push_str(&format!(
                    "2026-01-02T03:{:02}:{:02}.{:07}Z ",
                    sec / 60 % 60,
                    sec % 60,
                    sec * 7919 % 9_999_999
                ));
            }
            out.push_str(text);
            out.push('\n');
        };
        if name.starts_with("Run ") && lines > 0 {
            put(&mut out, sec, &format!("##[group]Run {name}"));
        }
        for k in 0..lines {
            sec += r.pick(2);
            let text = match k % 7 {
                0 => "##[group]Inner".to_string(),
                1 => "##[endgroup]".to_string(),
                2 => "##[error]Process completed with exit code 2.".to_string(),
                3 => "\u{1b}[31mred\u{1b}[0m text".to_string(),
                4 => "{\"a\": 1}".to_string(),
                _ => format!("line {k} of {name}"),
            };
            put(&mut out, sec, &text);
        }
        steps.push(StepInfo {
            name,
            conclusion: Some(if r.pick(3) == 0 { "failure" } else { "success" }.into()),
            start: Some(start as i64 * 1000 + ms(Some("2026-01-02T03:00:00Z")).unwrap()),
            end: Some(sec as i64 * 1000 + ms(Some("2026-01-02T03:00:00Z")).unwrap()),
        });
        sec += 1 + r.pick(2);
    }
    if r.pick(2) == 0 {
        out.pop(); // no newline at the end
    }
    (out, steps)
}

fn check_invariants(text: &str, o: &Outline) {
    let n = text.split_terminator('\n').count() as u32;
    assert_eq!(o.lines, n);
    assert_eq!(o.bytes, text.len() as u64);
    let mut next_line = 0;
    let mut next_byte = 0;
    for b in &o.blocks {
        assert_eq!(b.lines[0], next_line, "blocks in order, no gap: {b:?}");
        assert_eq!(b.bytes[0], next_byte);
        assert!(b.lines[1] > b.lines[0]);
        let s = &o.stages[b.stage as usize];
        assert!(
            s.lines[0] <= b.lines[0] && b.lines[1] <= s.lines[1],
            "{b:?} in {s:?}"
        );
        next_line = b.lines[1];
        next_byte = b.bytes[1];
    }
    assert_eq!(next_line, n);
    assert_eq!(next_byte, text.len() as u64);
    for w in o.stages[1..].windows(2) {
        assert!(w[0].lines[1] <= w[1].lines[0], "steps in order");
    }
    for (i, s) in o.stages.iter().enumerate() {
        assert_eq!(s.id as usize, i);
        assert_eq!(
            s.blocks as usize,
            o.blocks.iter().filter(|b| b.stage == s.id).count()
        );
    }
    // Every line is found again by the engine's index.
    for line in 0..n {
        assert!(o.leaf_at(line).is_some(), "line {line}");
    }
}

#[test]
fn random_logs_keep_the_engines_invariants() {
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..400 {
        let (text, steps) = random_log(&mut r);
        let o = parse_all(text.as_bytes(), steps, Some("failure"));
        check_invariants(&text, &o);
    }
    check_invariants(LOG, &parse_all(LOG.as_bytes(), steps(), Some("failure")));
}

#[test]
fn a_5_mb_log_parses_quickly_and_whole() {
    let mut text = String::new();
    let mut i = 0u64;
    while text.len() < 5 * 1024 * 1024 {
        let s = i / 2000;
        if i.is_multiple_of(2000) {
            text.push_str(&format!(
                "2026-01-02T03:{:02}:{:02}.0000000Z ##[group]Run step {s}\n",
                s / 60 % 60,
                s % 60
            ));
        }
        text.push_str(&format!(
            "2026-01-02T03:{:02}:{:02}.0000000Z compiling crate {i} of the workspace\n",
            s / 60 % 60,
            s % 60
        ));
        i += 1;
    }
    let steps: Vec<StepInfo> = (0..=i / 2000)
        .map(|s| StepInfo {
            name: format!("Run step {s}"),
            conclusion: Some("success".into()),
            start: Some(ms(Some("2026-01-02T03:00:00Z")).unwrap() + s as i64 * 1000),
            end: Some(ms(Some("2026-01-02T03:00:00Z")).unwrap() + s as i64 * 1000),
        })
        .collect();
    let t = Instant::now();
    let o = parse_all(text.as_bytes(), steps, Some("success"));
    let took = t.elapsed();
    check_invariants(&text, &o);
    assert_eq!(o.stages.len() as u64, i.div_ceil(2000) + 1);
    assert!(took < Duration::from_secs(10), "5 MB took {took:?}");
}
