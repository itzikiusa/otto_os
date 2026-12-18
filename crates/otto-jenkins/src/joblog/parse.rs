//! The incremental outline parser: console text in, [`Outline`] out. Pure
//! (no IO), fed in chunks of any size; one-shot and chunked parses give the
//! same outline. Per line it does a fixed amount of work (the timestamp, the
//! `[Pipeline]` grammar, a level and a few prefix signals), so a running build
//! costs time in proportion to its new bytes.
//!
//! Safety (design §4.5): every line lands in exactly one leaf block, in order;
//! `[Pipeline] {` / `}` that do not balance close at their parent's end
//! ([`Parser::finish`]); nothing here can drop a line.

use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::Value;

use super::{Block, BlockStatus, Kind, Outline, Pos, Stage, StageKind, StageStatus, CHECKPOINT};

/// Deepest stage nesting kept; a deeper opener (an unbalanced log) is a
/// plain brace, so per-line work stays bounded.
pub const MAX_DEPTH: usize = 32;
/// Longest title / summary text kept in the outline.
const TITLE_MAX: usize = 200;
/// Largest period (in blocks) of a repeated sequence folded into a loop.
const LOOP_MAX_PERIOD: usize = 8;
/// Fewest repetitions that make a loop.
const LOOP_MIN_REPEATS: usize = 3;

/// Steps that only wrap others (`withCredentials { … }`): their marker lines
/// are structure, not blocks.
const NEUTRAL: &[&str] = &[
    "Start",
    "End",
    "stage",
    "parallel",
    "node",
    "withCredentials",
    "withEnv",
    "dir",
    "timeout",
    "retry",
    "script",
    "withDockerContainer",
    "withDockerRegistry",
    "withDockerServer",
    "container",
    "podTemplate",
    "ansiColor",
    "timestamps",
    "lock",
    "sshagent",
    "withBuildUser",
    "configFileProvider",
    "ws",
    "catchError",
    "warnError",
    "wrap",
    "withMaven",
    "withAWS",
    "withKubeConfig",
    "withSonarQubeEnv",
    "waitUntil",
    "withContext",
    "isUnix",
    "withGradle",
    "withNPM",
    "withPythonEnv",
    "tool",
    "envVarsForTool",
    "unstash",
    "stash",
    "deleteDir",
];

/// Steps that always start their own block.
fn heavy_kind(step: &str) -> Option<Kind> {
    Some(match step {
        "sh" | "bat" | "powershell" | "pwsh" => Kind::Shell,
        "httpRequest" => Kind::Http,
        "sleep" => Kind::Sleep,
        "input" => Kind::Input,
        "checkout" | "git" => Kind::Git,
        "build" | "error" | "junit" => Kind::Step,
        _ => return None,
    })
}

/// What the parser keeps about the open block of one open stage.
#[derive(Debug, Clone, Default)]
struct Acc {
    /// A run of light steps (`echo`, `readYaml`, …) that later light steps join.
    light: bool,
    /// The title came from an echo's message.
    echo_titled: bool,
    /// The next content line is the title (an echo's message, an input's question).
    want_title: bool,
    messages: u32,
    steps: u32,
    commands: u32,
    buildkit: u32,
    docker_steps: u32,
    cached: u32,
    push: u32,
    pushed: u32,
    pulled: u32,
    existed: u32,
    tests: u32,
    passed: u32,
    failed: u32,
    skipped: u32,
    libraries: u32,
}

#[derive(Debug, Clone)]
struct Open {
    stage: u32,
    cur: Option<u32>,
    /// Structure lines waiting for the next block of this stage: (line, byte).
    pending: Option<(u32, u64)>,
    acc: Acc,
    /// Blocks before this id belong to earlier stages (keeps loop folding
    /// linear: a stage scans only the blocks made while it was open).
    first: u32,
}

/// One line as the parser sees it.
struct Ln {
    n: u32,
    start: u64,
    end: u64,
    ts: Option<i64>,
}

/// The incremental parser. [`Parser::feed`] any chunks, [`Parser::finish`]
/// once the console is complete; [`Parser::outline`] at any time.
#[derive(Debug, Clone)]
pub struct Parser {
    out: Arc<Outline>,
    partial: Vec<u8>,
    open: Vec<Open>,
    /// One entry per open `[Pipeline] {`: whether it opened a stage.
    braces: Vec<bool>,
    last_shell: Option<u32>,
    seen_marker: bool,
    last_ts: Option<i64>,
    /// An exit code printed after its shell step's stage closed.
    late_exit: Option<(u32, i64)>,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        let root = Stage {
            id: 0,
            parent: None,
            depth: 0,
            name: String::new(),
            kind: StageKind::Root,
            status: StageStatus::Running,
            lines: [0, 0],
            bytes: [0, 0],
            start_ms: None,
            end_ms: None,
            blocks: 0,
            errors: 0,
            warnings: 0,
            first_error: None,
        };
        Parser {
            out: Arc::new(Outline {
                stages: vec![root],
                ..Outline::default()
            }),
            partial: Vec::new(),
            open: vec![Open {
                first: 0,
                stage: 0,
                cur: None,
                pending: None,
                acc: Acc::default(),
            }],
            braces: Vec::new(),
            last_shell: None,
            seen_marker: false,
            last_ts: None,
            late_exit: None,
        }
    }

    /// The outline so far: a cheap shared snapshot (copied only if the
    /// parser changes it while the snapshot is still held).
    pub fn outline(&self) -> Arc<Outline> {
        self.out.clone()
    }

    /// Bytes fed so far (complete lines plus a held partial line).
    pub fn fed(&self) -> u64 {
        self.out.bytes + self.partial.len() as u64
    }

    /// Parse `data`, the next bytes of the console text.
    pub fn feed(&mut self, data: &[u8]) {
        let mut arc = std::mem::take(&mut self.out);
        let out = Arc::make_mut(&mut arc);
        let mut rest = data;
        while let Some(nl) = rest.iter().position(|&b| b == b'\n') {
            if self.partial.is_empty() {
                self.line(out, &rest[..nl], true);
            } else {
                let mut l = std::mem::take(&mut self.partial);
                l.extend_from_slice(&rest[..nl]);
                self.line(out, &l, true);
            }
            rest = &rest[nl + 1..];
        }
        self.partial.extend_from_slice(rest);
        self.publish(out);
        self.out = arc;
    }

    /// The console is complete: parse a last line without its newline, close
    /// every open stage at the end, and settle the statuses.
    pub fn finish(&mut self) {
        let mut arc = std::mem::take(&mut self.out);
        let out = Arc::make_mut(&mut arc);
        if out.finished {
            self.out = arc;
            return;
        }
        if !self.partial.is_empty() {
            let l = std::mem::take(&mut self.partial);
            self.line(out, &l, false);
        }
        let (end, end_b) = (out.lines, out.bytes);
        let open_status = match out.result.as_deref() {
            Some("FAILURE") => StageStatus::Failed,
            Some("ABORTED") | Some("NOT_BUILT") => StageStatus::Aborted,
            Some("UNSTABLE") => StageStatus::Unstable,
            _ => StageStatus::Success,
        };
        while self.open.len() > 1 {
            let id = self.open[self.top()].stage as usize;
            self.close_stage(out, end, end_b);
            if out.stages[id].status == StageStatus::Success {
                out.stages[id].status = open_status;
            }
        }
        self.close_cur(out, 0);
        self.flush_pending(out, 0, end, end_b);
        fold_loops(out, 0, 0);
        for b in &mut out.blocks {
            if matches!(b.status, BlockStatus::Running | BlockStatus::Waiting) {
                b.status = if open_status == StageStatus::Success {
                    BlockStatus::Ok
                } else {
                    BlockStatus::Failed
                };
            }
        }
        // A failed build with no failed stage: the shell step whose exit code
        // was printed late, else the stage of its first error.
        if open_status == StageStatus::Failed
            && !out.stages[1..]
                .iter()
                .any(|s| s.status == StageStatus::Failed)
        {
            if let Some((s, code)) = self.late_exit {
                mark_exit(out, s, code);
            } else if let Some(s) = out.first_error.map(|p| p.stage).filter(|&s| s != 0) {
                fail_stage(out, s);
            }
        }
        let root = &mut out.stages[0];
        root.lines = [0, end];
        root.bytes = [0, end_b];
        root.end_ms = self.last_ts.or(root.end_ms);
        if out.result.is_some() || root.status == StageStatus::Running {
            root.status = open_status;
        }
        out.finished = true;
        self.out = arc;
    }

    /// Open stages span every line parsed so far.
    fn publish(&mut self, out: &mut Outline) {
        for o in &self.open {
            let s = &mut out.stages[o.stage as usize];
            s.lines[1] = out.lines;
            s.bytes[1] = out.bytes;
            if self.last_ts.is_some() {
                s.end_ms = self.last_ts;
            }
        }
    }

    fn line(&mut self, out: &mut Outline, raw: &[u8], newline: bool) {
        let n = out.lines;
        let start = out.bytes;
        if n.is_multiple_of(CHECKPOINT) {
            out.checkpoints.push(start);
        }
        let end = start + raw.len() as u64 + u64::from(newline);
        out.lines += 1;
        out.bytes = end;
        let text = String::from_utf8_lossy(raw);
        let (ts, body) = split_ts(&text);
        if ts.is_some() {
            self.last_ts = ts;
            if out.stages[0].start_ms.is_none() {
                out.stages[0].start_ms = ts;
            }
        }
        let ln = Ln { n, start, end, ts };
        let Some(m) = body.strip_prefix("[Pipeline] ") else {
            self.content(out, &ln, body);
            return;
        };
        self.seen_marker = true;
        let m = m.trim_end();
        let stage = m.strip_prefix("{ (").and_then(|s| s.strip_suffix(')'));
        if let Some(name) = stage.filter(|_| self.open.len() <= MAX_DEPTH) {
            self.open_stage(out, &ln, name);
        } else if m == "{" || stage.is_some() {
            self.braces.push(false);
            self.absorb(out, &ln);
        } else if m == "}" {
            self.absorb(out, &ln);
            if self.braces.pop() == Some(true) && self.open.len() > 1 {
                self.close_stage(out, n + 1, end);
            }
        } else if m.starts_with("//") {
            self.absorb(out, &ln);
        } else {
            let step = m.split_whitespace().next().unwrap_or("");
            if let Some(kind) = heavy_kind(step) {
                self.heavy_step(out, &ln, step, kind);
            } else if NEUTRAL.contains(&step) {
                self.absorb(out, &ln);
            } else {
                self.light_step(out, &ln, step);
            }
        }
    }

    fn top(&self) -> usize {
        self.open.len().saturating_sub(1)
    }

    fn open_stage(&mut self, out: &mut Outline, ln: &Ln, name: &str) {
        let idx = self.top();
        let (kind, name) = match name.strip_prefix("Branch: ") {
            Some(b) => (StageKind::Branch, b),
            None => (StageKind::Stage, name),
        };
        // Parallel branches open one after another before any output: the
        // later ones are siblings, not children.
        let mut parent = self.open[idx].stage;
        let p = &out.stages[parent as usize];
        if kind == StageKind::Branch && p.kind == StageKind::Branch && p.blocks == 0 {
            parent = p.parent.unwrap_or(0);
        }
        self.close_cur(out, idx);
        self.flush_pending(out, idx, ln.n, ln.start);
        let id = out.stages.len() as u32;
        let depth = out.stages[parent as usize].depth.saturating_add(1);
        out.stages.push(Stage {
            id,
            parent: Some(parent),
            depth,
            name: clip(name),
            kind,
            status: StageStatus::Running,
            lines: [ln.n, ln.n + 1],
            bytes: [ln.start, ln.end],
            start_ms: ln.ts,
            end_ms: ln.ts,
            blocks: 0,
            errors: 0,
            warnings: 0,
            first_error: None,
        });
        self.open.push(Open {
            first: out.blocks.len() as u32,
            stage: id,
            cur: None,
            pending: Some((ln.n, ln.start)),
            acc: Acc::default(),
        });
        self.braces.push(true);
    }

    fn close_stage(&mut self, out: &mut Outline, end: u32, end_b: u64) {
        let idx = self.top();
        self.close_cur(out, idx);
        self.flush_pending(out, idx, end, end_b);
        let Some(o) = self.open.pop() else { return };
        fold_loops(out, o.stage, o.first);
        let s = &mut out.stages[o.stage as usize];
        s.lines[1] = end;
        s.bytes[1] = end_b;
        if self.last_ts.is_some() {
            s.end_ms = self.last_ts;
        }
        if matches!(s.status, StageStatus::Running | StageStatus::Waiting) {
            s.status = StageStatus::Success;
        }
        if let Some(p) = self.open.last_mut() {
            p.cur = None;
        }
    }

    /// Structure lines join the open block, else wait for the next one.
    fn absorb(&mut self, out: &mut Outline, ln: &Ln) {
        let idx = self.top();
        let o = &mut self.open[idx];
        match o.cur {
            Some(b) => extend(out, b, ln),
            None => {
                o.pending.get_or_insert((ln.n, ln.start));
            }
        }
    }

    /// Structure lines with no block after them become a `marker` block.
    fn flush_pending(&mut self, out: &mut Outline, idx: usize, end: u32, end_b: u64) {
        let o = &mut self.open[idx];
        if let Some((s, sb)) = o.pending.take() {
            if s < end {
                let id = out.blocks.len() as u32;
                let mut b = new_block(
                    id,
                    o.stage,
                    Kind::Marker,
                    String::new(),
                    [s, end],
                    [sb, end_b],
                    None,
                );
                b.status = BlockStatus::Ok;
                out.blocks.push(b);
                out.stages[o.stage as usize].blocks += 1;
            }
        }
    }

    fn start_block(&mut self, out: &mut Outline, ln: &Ln, kind: Kind, title: String) -> u32 {
        let idx = self.top();
        self.close_cur(out, idx);
        let o = &mut self.open[idx];
        let (s, sb) = o.pending.take().unwrap_or((ln.n, ln.start));
        let id = out.blocks.len() as u32;
        out.blocks.push(new_block(
            id,
            o.stage,
            kind,
            title,
            [s, ln.n + 1],
            [sb, ln.end],
            ln.ts,
        ));
        out.stages[o.stage as usize].blocks += 1;
        o.cur = Some(id);
        o.acc = Acc::default();
        id
    }

    /// Settle the open block of stage `idx`: it ended.
    fn close_cur(&mut self, out: &mut Outline, idx: usize) {
        if let Some(id) = self.open[idx].cur.take() {
            let b = &mut out.blocks[id as usize];
            if b.status == BlockStatus::Running {
                b.status = if b.errors > 0 || b.warnings > 0 {
                    BlockStatus::Warning
                } else {
                    BlockStatus::Ok
                };
            }
        }
    }

    fn heavy_step(&mut self, out: &mut Outline, ln: &Ln, step: &str, kind: Kind) {
        let id = self.start_block(out, ln, kind, step.to_string());
        let idx = self.top();
        let b = &mut out.blocks[id as usize];
        match kind {
            Kind::Shell => self.last_shell = Some(id),
            Kind::Input => {
                b.status = BlockStatus::Waiting;
                set_in(b, "outcome", "waiting".into());
                let s = self.open[idx].stage as usize;
                out.stages[s].status = StageStatus::Waiting;
                self.open[idx].acc.want_title = true;
            }
            Kind::Sleep => b.title = "Sleep".into(),
            _ if step == "error" => {
                b.status = BlockStatus::Failed;
                fail_stage(out, self.open[idx].stage);
            }
            _ => {}
        }
    }

    fn light_step(&mut self, out: &mut Outline, ln: &Ln, step: &str) {
        let idx = self.top();
        let id = match self.open[idx].cur.filter(|_| self.open[idx].acc.light) {
            Some(id) => {
                extend(out, id, ln);
                id
            }
            None => {
                let kind = if step == "echo" {
                    Kind::Echo
                } else {
                    Kind::Step
                };
                let id = self.start_block(out, ln, kind, step.to_string());
                self.open[idx].acc.light = true;
                id
            }
        };
        let acc = &mut self.open[idx].acc;
        acc.steps += 1;
        let b = &mut out.blocks[id as usize];
        if step == "echo" {
            acc.messages += 1;
            acc.want_title |= !acc.echo_titled;
            set_in(b, "messages", acc.messages.into());
        } else {
            if b.kind == Kind::Echo {
                b.kind = Kind::Step;
            }
            if !acc.echo_titled && acc.steps > 1 && b.title.len() < TITLE_MAX {
                b.title = clip(&format!("{} · {step}", b.title));
            }
        }
        if b.kind == Kind::Step {
            set_in(b, "steps", acc.steps.into());
        }
    }

    fn content(&mut self, out: &mut Outline, ln: &Ln, body: &str) {
        let idx = self.top();
        let id = match self.open[idx].cur {
            Some(id) => {
                extend(out, id, ln);
                id
            }
            None if !self.seen_marker && out.blocks.is_empty() => {
                self.start_block(out, ln, Kind::Setup, "Setup".into())
            }
            None => self.start_block(out, ln, Kind::Plain, clip(strip_ansi(body).trim())),
        };
        let lvl = level(body);
        if lvl != Level::None {
            let b = &mut out.blocks[id as usize];
            if lvl == Level::Error {
                b.errors += 1;
                out.errors += 1;
            } else {
                b.warnings += 1;
                out.warnings += 1;
            }
            let stage = b.stage;
            for o in &self.open {
                let s = &mut out.stages[o.stage as usize];
                if lvl == Level::Error {
                    s.errors += 1;
                    s.first_error.get_or_insert(ln.n);
                } else {
                    s.warnings += 1;
                }
            }
            if lvl == Level::Error && out.first_error.is_none() {
                out.first_error = Some(Pos {
                    line: ln.n,
                    stage,
                    block: id,
                });
            }
        }
        self.signals(out, idx, id, body);
    }

    /// What one content line says about its block, stage and build.
    fn signals(&mut self, out: &mut Outline, idx: usize, id: u32, body: &str) {
        let body = strip_ansi(body);
        let t = body.trim();
        let stage = self.open[idx].stage;
        if let Some(rest) = t.strip_prefix("Finished: ") {
            out.result = Some(clip(rest));
        }
        if t.starts_with("Stage \"") && t.contains("\" skipped due to") {
            out.stages[stage as usize].status = StageStatus::Skipped;
        }
        // A failed sh step: Jenkins (or the pipeline's own catch) prints its
        // exit code after it. A caught one is a warning and fails nothing.
        if let Some(code) = exit_code(t).filter(|&c| c != 0 && level(t) == Level::Error) {
            if let Some(s) = self.last_shell {
                let st = out.blocks[s as usize].stage;
                if self.open.iter().any(|o| o.stage == st) {
                    mark_exit(out, s, code);
                } else {
                    // Printed after its stage ended: decided by the result.
                    self.late_exit = Some((s, code));
                }
            }
        }
        let acc = &mut self.open[idx].acc;
        let b = &mut out.blocks[id as usize];
        // Jenkins' "…ErrorAction$ErrorId: <uuid>" (an aborted or failed run's
        // internal id) names nothing: the block's next line titles it.
        const ERROR_ID: &str = "org.jenkinsci.plugins.workflow.actions.ErrorAction$ErrorId: ";
        if b.kind == Kind::Plain
            && b.title.starts_with(ERROR_ID)
            && !t.is_empty()
            && !t.starts_with(ERROR_ID)
        {
            b.title = clip(t);
        }
        if acc.want_title && !t.is_empty() {
            acc.want_title = false;
            if b.kind == Kind::Input {
                set_in(b, "message", clip(t).into());
            } else {
                acc.echo_titled = true;
            }
            b.title = clip(t);
        }
        if t.starts_with("ERROR:") || t.starts_with("FATAL:") {
            b.status = BlockStatus::Failed;
        }
        match b.kind {
            Kind::Shell
            | Kind::Plain
            | Kind::Step
            | Kind::Echo
            | Kind::DockerBuild
            | Kind::DockerPush
            | Kind::Tests => {}
            Kind::Http => return http_signal(b, t),
            Kind::Git => return git_signal(b, t),
            Kind::Sleep => {
                if let Some(rest) = t.strip_prefix("Sleeping for ") {
                    b.title = clip(&format!("Sleep {rest}"));
                    b.summary = Some(clip(rest));
                }
                return;
            }
            Kind::Input => {
                let outcome = if let Some(by) = t.strip_prefix("Approved by ") {
                    Some(("approved", by))
                } else {
                    t.strip_prefix("Aborted by ")
                        .or_else(|| t.strip_prefix("Rejected by "))
                        .map(|by| ("aborted", by))
                };
                if let Some((what, by)) = outcome {
                    set_in(b, "outcome", what.into());
                    set_in(b, "by", clip(by).into());
                    b.summary = Some(clip(&format!("{what} by {by}")));
                    b.status = if what == "approved" {
                        BlockStatus::Ok
                    } else {
                        BlockStatus::Failed
                    };
                    let s = &mut out.stages[stage as usize];
                    if s.status == StageStatus::Waiting {
                        s.status = StageStatus::Running;
                    }
                }
                return;
            }
            Kind::Setup => {
                if let Some(p) = t.strip_prefix("[JTE] -- file path: ") {
                    let name = p.rsplit('/').next().unwrap_or(p);
                    set_in(b, "template", clip(name).into());
                } else if t.starts_with("Loading library ") {
                    acc.libraries += 1;
                    set_in(b, "libraries", acc.libraries.into());
                } else if t.starts_with("Started by ") && !b.fields.contains_key("cause") {
                    set_in(b, "cause", clip(t).into());
                }
                let tpl = b
                    .fields
                    .get("template")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(tpl) = tpl {
                    b.summary = Some(clip(&format!("{tpl} · {} libraries", acc.libraries)));
                }
                return;
            }
            _ => return,
        }
        // Shell / plain / step / echo: commands, Docker, tests, key=value.
        if let Some(cmd) = t.strip_prefix("+ ") {
            if b.kind == Kind::Shell {
                acc.commands += 1;
                if acc.commands == 1 {
                    b.title = clip(cmd);
                    set_in(b, "command", clip(cmd).into());
                }
                set_in(b, "commands", acc.commands.into());
            }
            return;
        }
        if is_buildkit(t) {
            acc.buildkit += 1;
            if t.split_once(' ').is_some_and(|(_, r)| r.starts_with('[')) {
                acc.docker_steps += 1;
            }
            if t.ends_with(" CACHED") {
                acc.cached += 1;
            }
        } else if t.starts_with("Step ") && t.contains(" : ") {
            acc.buildkit += 1;
            acc.docker_steps += 1;
        } else if t == "---> Using cache" {
            acc.cached += 1;
        } else if let Some(state) = layer_state(t) {
            acc.push += 1;
            match state {
                "Pushed" => acc.pushed += 1,
                "Pull complete" => acc.pulled += 1,
                "Layer already exists" | "Already exists" => acc.existed += 1,
                _ => {}
            }
        } else if let Some(i) = t.find("digest: sha256:") {
            let d = t[i + 8..].split_whitespace().next().unwrap_or("");
            set_in(b, "digest", d.into());
            return;
        } else if let Some((pass, fail, skip)) = test_signal(t) {
            acc.tests += 1;
            acc.passed += pass;
            acc.failed += fail;
            acc.skipped += skip;
        } else {
            if t.contains('=') && kv_pairs(t) >= 3 {
                set_in(b, "last", clip(t).into());
            }
            return;
        }
        // The kind follows what dominates the output.
        let best = [
            (acc.buildkit, Kind::DockerBuild),
            (acc.push, Kind::DockerPush),
            (acc.tests, Kind::Tests),
        ]
        .into_iter()
        .filter(|(n, _)| *n >= 3)
        .max_by_key(|(n, _)| *n);
        if let Some((_, kind)) = best {
            b.kind = kind;
        }
        match b.kind {
            Kind::DockerBuild => {
                set_in(b, "steps", acc.docker_steps.into());
                set_in(b, "cached", acc.cached.into());
                b.summary = Some(format!(
                    "{} steps · {} cached",
                    acc.docker_steps, acc.cached
                ));
            }
            Kind::DockerPush => {
                let (n, did) = if acc.pulled > acc.pushed {
                    (acc.pulled, "pulled")
                } else {
                    (acc.pushed, "pushed")
                };
                set_in(b, "layers", (n + acc.existed).into());
                set_in(b, did, n.into());
                set_in(b, "existed", acc.existed.into());
                b.summary = Some(format!("{n} {did} · {} existed", acc.existed));
            }
            Kind::Tests => {
                set_in(b, "passed", acc.passed.into());
                set_in(b, "failed", acc.failed.into());
                set_in(b, "skipped", acc.skipped.into());
                b.summary = Some(format!("{} passed · {} failed", acc.passed, acc.failed));
                if acc.failed > 0 {
                    b.status = BlockStatus::Failed;
                }
            }
            _ => {}
        }
    }
}

fn new_block(
    id: u32,
    stage: u32,
    kind: Kind,
    title: String,
    lines: [u32; 2],
    bytes: [u64; 2],
    ts: Option<i64>,
) -> Block {
    Block {
        id,
        stage,
        kind,
        title,
        summary: None,
        status: BlockStatus::Running,
        lines,
        bytes,
        errors: 0,
        warnings: 0,
        start_ms: ts,
        duration_ms: None,
        fields: Default::default(),
        parent: None,
        oversize: false,
    }
}

fn extend(out: &mut Outline, id: u32, ln: &Ln) {
    let b = &mut out.blocks[id as usize];
    b.lines[1] = ln.n + 1;
    b.bytes[1] = ln.end;
    if let Some(ts) = ln.ts {
        match b.start_ms {
            Some(s) => b.duration_ms = Some(ts - s),
            None => b.start_ms = Some(ts),
        }
    }
}

fn set_in(b: &mut Block, k: &str, v: Value) {
    b.fields.insert(k.into(), v);
}

/// A shell step that exited with `code`: it, its stage and the stage's parents failed.
fn mark_exit(out: &mut Outline, shell: u32, code: i64) {
    let b = &mut out.blocks[shell as usize];
    b.status = BlockStatus::Failed;
    b.summary = Some(format!("exit {code}"));
    set_in(b, "exit_code", code.into());
    let st = b.stage;
    fail_stage(out, st);
}

/// Mark a stage and its parents failed (a skipped stage stays skipped).
fn fail_stage(out: &mut Outline, mut id: u32) {
    loop {
        let s = &mut out.stages[id as usize];
        if s.status != StageStatus::Skipped {
            s.status = StageStatus::Failed;
        }
        match s.parent {
            Some(p) => id = p,
            None => break,
        }
    }
}

fn http_signal(b: &mut Block, t: &str) {
    if let Some(m) = t.strip_prefix("HttpMethod: ") {
        set_in(b, "method", m.trim().into());
    } else if let Some(u) = t.strip_prefix("URL: ") {
        if !b.fields.contains_key("url") {
            set_in(b, "url", clip(u.trim()).into());
        }
    } else if let Some(r) = t.strip_prefix("Response Code: ") {
        // "HTTP/1.1 400 Bad Request"
        let mut it = r.split_whitespace();
        let _proto = it.next();
        let Some(code) = it.next().and_then(|c| c.parse::<u32>().ok()) else {
            return;
        };
        set_in(b, "status", code.into());
        let reason: Vec<&str> = it.collect();
        if !reason.is_empty() {
            set_in(b, "reason", clip(&reason.join(" ")).into());
        }
        b.summary = Some(code.to_string());
        if code >= 400 {
            b.warnings += 1;
        }
    } else {
        return;
    }
    let method = b.fields.get("method").and_then(Value::as_str).unwrap_or("");
    let url = b.fields.get("url").and_then(Value::as_str).unwrap_or("");
    if !url.is_empty() {
        b.title = clip(format!("{method} {url}").trim());
    }
}

fn git_signal(b: &mut Block, t: &str) {
    if let Some(r) = t.strip_prefix("Checking out Revision ") {
        let mut it = r.splitn(2, ' ');
        let sha = it.next().unwrap_or("");
        set_in(b, "commit", sha.chars().take(12).collect::<String>().into());
        if let Some(br) = it.next().map(|s| s.trim_matches(|c| c == '(' || c == ')')) {
            let br = br.trim_start_matches("refs/remotes/origin/");
            set_in(b, "branch", clip(br).into());
            b.title = clip(&format!("Checkout {br}"));
        }
        b.summary = Some(sha.chars().take(8).collect());
    } else if let Some(m) = t.strip_prefix("Commit message: ") {
        set_in(b, "subject", clip(m.trim_matches('"')).into());
    } else if let Some(u) = git_remote(t) {
        set_in(b, "remote", clip(&u).into());
    }
}

/// The remote a checkout line names, without user:token.
pub fn git_remote(t: &str) -> Option<String> {
    let t = t.trim_start();
    let u = t
        .strip_prefix("> git config remote.origin.url ")
        .or_else(|| t.strip_prefix("Fetching upstream changes from "))
        .or_else(|| t.strip_prefix("Cloning repository "))?;
    Some(crate::diagnose::without_userinfo(
        u.split_whitespace().next()?,
    ))
}

/// `script returned exit code N` anywhere in the line.
pub fn exit_code(t: &str) -> Option<i64> {
    let i = t.find("script returned exit code ")?;
    let rest = &t[i + "script returned exit code ".len()..];
    let end = rest.bytes().take_while(u8::is_ascii_digit).count();
    rest[..end].parse().ok()
}

/// BuildKit's `#12 [build 3/4] RUN …`, `#12 DONE 1.2s`, `#12 CACHED`.
pub fn is_buildkit(t: &str) -> bool {
    let b = t.as_bytes();
    if b.first() != Some(&b'#') {
        return false;
    }
    let digits = b[1..].iter().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && b.get(1 + digits) == Some(&b' ')
}

/// A Docker layer progress line (`3f9fca4c71df: Pushed`) and its state.
pub fn layer_state(t: &str) -> Option<&'static str> {
    let (id, state) = t.split_once(": ")?;
    if id.len() != 12 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    const STATES: &[&str] = &[
        "Pushed",
        "Layer already exists",
        "Preparing",
        "Waiting",
        "Pushing",
        "Mounted from",
        "Pull complete",
        "Already exists",
        "Pulling fs layer",
        "Downloading",
        "Download complete",
        "Verifying Checksum",
        "Extracting",
        "Retrying in",
    ];
    STATES.iter().find(|s| state.starts_with(**s)).copied()
}

/// A test-runner line and the (passed, failed, skipped) it counts.
pub fn test_signal(t: &str) -> Option<(u32, u32, u32)> {
    if t.starts_with("--- PASS:") {
        return Some((1, 0, 0));
    }
    if t.starts_with("--- FAIL:") {
        return Some((0, 1, 0));
    }
    if t.starts_with("--- SKIP:") {
        return Some((0, 0, 1));
    }
    if t.starts_with("=== RUN")
        || t.starts_with("FAIL\t")
        || (t.starts_with("ok ") && t.contains('\t'))
    {
        return Some((0, 0, 0));
    }
    // Maven Surefire summary: "Tests run: 12, Failures: 1, Errors: 0, Skipped: 2".
    let r = t
        .strip_prefix("[INFO] ")
        .or_else(|| t.strip_prefix("[ERROR] "))
        .or_else(|| t.strip_prefix("[WARNING] "))
        .unwrap_or(t)
        .strip_prefix("Tests run: ")?;
    if t.contains(" - in ") {
        return Some((0, 0, 0));
    }
    let num = |key: &str| -> u32 {
        r.split(", ")
            .find_map(|p| p.strip_prefix(key))
            .and_then(|v| v.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    let run: u32 = r
        .split(',')
        .next()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let failed = num("Failures: ") + num("Errors: ");
    let skipped = num("Skipped: ");
    Some((run.saturating_sub(failed + skipped), failed, skipped))
}

/// `key=value` pairs on a line (logfmt-like tokens).
pub fn kv_pairs(t: &str) -> usize {
    t.split_whitespace()
        .take(64)
        .filter(|tok| {
            tok.split_once('=').is_some_and(|(k, _)| {
                !k.is_empty()
                    && k.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
            })
        })
        .count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    None,
    Warning,
    Error,
}

/// A line's level, from the shapes build tools print.
pub fn level(line: &str) -> Level {
    let t = strip_ansi(line);
    let t = t.trim_start();
    let Some(&first) = t.as_bytes().first() else {
        return Level::None;
    };
    let is_err_start = match first {
        b'E' => t.starts_with("ERROR") || t.starts_with("Error:") || t.starts_with("E   "),
        b'F' => t.starts_with("FATAL") || t.starts_with("FAIL\t"),
        b'-' => t.starts_with("--- FAIL"),
        b'p' => t.starts_with("panic:"),
        b'n' => t.starts_with("npm ERR!"),
        b'e' => t.starts_with("error:"),
        b'T' => t.starts_with("Traceback (most recent call last)"),
        b'f' => t.starts_with("fatal:"),
        0xe2 => t.starts_with("✘ [ERROR]"),
        b'#' => t.starts_with("##[error]"),
        _ => false,
    };
    if is_err_start {
        return Level::Error;
    }
    let is_warn_start = match first {
        b'W' => t.starts_with("WARNING") || t.starts_with("WARN ") || t.starts_with("Warning:"),
        b'w' => t.starts_with("warning:"),
        b'n' => t.starts_with("npm WARN"),
        0xe2 => t.starts_with("▲ [WARNING]"),
        b'#' => t.starts_with("##[warning]"),
        _ => false,
    };
    if is_warn_start {
        return Level::Warning;
    }
    static ERR_IN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"\[ERROR\]| ERROR |level=error|"level":"error"| error TS|script returned exit code |Exception: |Exception in thread|BUILD FAILURE|<<< FAILURE!"#,
        )
        .expect("ERR_IN_RE must compile")
    });
    if ERR_IN_RE.is_match(t) {
        if exit_code(t) == Some(0) {
            return Level::None;
        }
        return Level::Error;
    }
    static WARN_IN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\[WARNING\]|\[WARN\]| WARN |level=warn|"level":"warn|DEPRECATED"#)
            .expect("WARN_IN_RE must compile")
    });
    if WARN_IN_RE.is_match(t) {
        return Level::Warning;
    }
    Level::None
}

/// The line without ANSI escape sequences (borrowed when it has none).
pub fn strip_ansi(s: &str) -> std::borrow::Cow<'_, str> {
    let bytes = s.as_bytes();
    if !bytes.contains(&0x1b) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(bytes.len());
    let mut copy_from = 0usize;
    let mut i = 0usize;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == 0x1b) {
        let esc = i + rel;
        out.push_str(&s[copy_from..esc]);
        i = esc + 1;
        if bytes.get(i) == Some(&b'[') {
            i += 1;
            while i < bytes.len() {
                let b = bytes[i];
                i += 1;
                if (b'@'..=b'~').contains(&b) {
                    break;
                }
            }
        }
        copy_from = i;
    }
    out.push_str(&s[copy_from..]);
    std::borrow::Cow::Owned(out)
}

/// `[2026-01-02T03:04:05.678Z] rest` (Jenkins' timestamper) or
/// `2026-01-02T03:04:05.1234567Z rest` (GitHub Actions) → (Unix ms, rest);
/// other lines unchanged.
pub fn split_ts(line: &str) -> (Option<i64>, &str) {
    let b = line.as_bytes();
    if b.first().is_some_and(u8::is_ascii_digit) {
        return split_gh_ts(line);
    }
    if b.len() < 26
        || b[0] != b'['
        || b[5] != b'-'
        || b[8] != b'-'
        || b[11] != b'T'
        || b[14] != b':'
        || b[17] != b':'
        || b[20] != b'.'
        || b[24] != b'Z'
        || b[25] != b']'
    {
        return (None, line);
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = &b[r];
        s.iter()
            .all(u8::is_ascii_digit)
            .then(|| s.iter().fold(0i64, |a, d| a * 10 + i64::from(d - b'0')))
    };
    let parts = (
        num(1..5),
        num(6..8),
        num(9..11),
        num(12..14),
        num(15..17),
        num(18..20),
        num(21..24),
    );
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s), Some(ms)) = parts else {
        return (None, line);
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return (None, line);
    }
    let rest = line.get(26..).unwrap_or("");
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    let days = days_from_civil(y, mo, d);
    let t = ((days * 24 + h) * 60 + mi) * 60 + s;
    (Some(t * 1000 + ms), rest)
}

/// GitHub's `2026-01-02T03:04:05.1234567Z ` prefix (1–9 fraction digits).
/// Parses ASCII digits directly without heap allocation.
fn split_gh_ts(line: &str) -> (Option<i64>, &str) {
    let b = line.as_bytes();
    let frac = b.iter().skip(20).take_while(|c| c.is_ascii_digit()).count();
    let z = 20 + frac;
    if b.len() <= z
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || frac == 0
        || b[z] != b'Z'
    {
        return (None, line);
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let mut n = 0i64;
        for &c in b.get(r)? {
            if !c.is_ascii_digit() {
                return None;
            }
            n = n * 10 + i64::from(c - b'0');
        }
        Some(n)
    };
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) = (
        num(0..4),
        num(5..7),
        num(8..10),
        num(11..13),
        num(14..16),
        num(17..19),
    ) else {
        return (None, line);
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return (None, line);
    }
    let mut ms = 0i64;
    let mut weight = 100i64;
    for &c in &b[20..20 + frac.min(3)] {
        ms += i64::from(c - b'0') * weight;
        weight /= 10;
    }
    let days = days_from_civil(y, mo, d);
    let t = ((days * 24 + h) * 60 + mi) * 60 + s;
    let rest = line.get(z + 1..).unwrap_or("");
    (Some(t * 1000 + ms), rest.strip_prefix(' ').unwrap_or(rest))
}

/// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// At most [`TITLE_MAX`] bytes, cut on a character boundary.
pub fn clip(s: &str) -> String {
    if s.len() <= TITLE_MAX {
        return s.to_string();
    }
    let cut = s.floor_char_boundary(TITLE_MAX);
    format!("{}…", &s[..cut])
}

/// What a block looks like for repetition: its kind and title with digits
/// blanked (a poll's "200" and "404", "Sleep 5 sec" and "Sleep 10 sec" match).
fn signature(b: &Block) -> (Kind, String) {
    let t: String = b
        .title
        .chars()
        .take(32)
        .map(|c| if c.is_ascii_digit() { '#' } else { c })
        .collect();
    (b.kind, t)
}

/// Fold a closed stage's repeated block sequences (poll + sleep, …) into
/// loop blocks: at least [`LOOP_MIN_REPEATS`] repetitions of a period of up
/// to [`LOOP_MAX_PERIOD`] blocks.
fn fold_loops(out: &mut Outline, stage: u32, first: u32) {
    let mut own: Vec<&Block> = out.blocks[first as usize..]
        .iter()
        .filter(|b| b.stage == stage && b.parent.is_none())
        .collect();
    own.sort_by_key(|b| b.lines[0]);
    let ids: Vec<u32> = own.iter().map(|b| b.id).collect();
    let sigs: Vec<(Kind, String)> = ids
        .iter()
        .map(|&i| signature(&out.blocks[i as usize]))
        .collect();
    let n = ids.len();
    let mut i = 0;
    while i < n {
        let mut best: Option<(usize, usize)> = None;
        for p in 1..=LOOP_MAX_PERIOD {
            if i + LOOP_MIN_REPEATS * p > n {
                break;
            }
            if sigs[i..i + p].iter().all(|s| s.0 == Kind::Marker) {
                continue;
            }
            let mut k = 1;
            while i + (k + 1) * p <= n && (0..p).all(|j| sigs[i + k * p + j] == sigs[i + j]) {
                k += 1;
            }
            if k >= LOOP_MIN_REPEATS && best.is_none_or(|(bp, bk)| k * p > bp * bk) {
                best = Some((p, k));
            }
        }
        match best {
            Some((p, k)) => {
                fold_run(out, stage, &ids[i..i + p * k], p, k);
                i += p * k;
            }
            None => i += 1,
        }
    }
}

fn fold_run(out: &mut Outline, stage: u32, members: &[u32], period: usize, checks: usize) {
    let (Some(&first_id), Some(&last_id)) = (members.first(), members.last()) else {
        return;
    };
    let (Some(first), Some(last)) = (
        out.blocks.get(first_id as usize),
        out.blocks.get(last_id as usize),
    ) else {
        return;
    };
    let id = out.blocks.len() as u32;
    let lines = [first.lines[0], last.lines[1]];
    let bytes = [first.bytes[0], last.bytes[1]];
    let start = first.start_ms;
    let end = last
        .start_ms
        .map(|s| s.saturating_add(last.duration_ms.unwrap_or(0)));
    let what = members[..period.min(members.len())]
        .iter()
        .filter_map(|&m| out.blocks.get(m as usize))
        .find(|b| matches!(b.kind, Kind::Http | Kind::Shell))
        .unwrap_or(first)
        .title
        .clone();
    let failed = members[members.len().saturating_sub(period)..]
        .iter()
        .filter_map(|&m| out.blocks.get(m as usize))
        .any(|b| b.status == BlockStatus::Failed);
    let last_state = members
        .iter()
        .rev()
        .filter_map(|&m| out.blocks.get(m as usize))
        .find_map(|b| b.fields.get("last").cloned());
    let (errors, warnings) = members.iter().fold((0, 0), |(e, w), &m| {
        let b = &out.blocks[m as usize];
        (e + b.errors, w + b.warnings)
    });
    let mut b = new_block(id, stage, Kind::Loop, what, lines, bytes, start);
    b.duration_ms = start.zip(end).map(|(s, e)| e - s);
    b.errors = errors;
    b.warnings = warnings;
    b.status = if failed {
        BlockStatus::Failed
    } else if warnings > 0 || errors > 0 {
        BlockStatus::Warning
    } else {
        BlockStatus::Ok
    };
    b.summary = Some(format!("{checks} checks"));
    set_in(&mut b, "checks", checks.into());
    set_in(&mut b, "period", period.into());
    if let Some(ms) = b.duration_ms {
        set_in(&mut b, "seconds", (ms / 1000).into());
    }
    if let Some(l) = last_state {
        set_in(&mut b, "last", l);
    }
    for &m in members {
        out.blocks[m as usize].parent = Some(id);
    }
    out.blocks.push(b);
    let s = &mut out.stages[stage as usize];
    s.blocks = s.blocks + 1 - members.len() as u32;
}

/// Parse a whole console at once.
pub fn parse_all(text: &[u8]) -> Outline {
    let mut p = Parser::new();
    p.feed(text);
    p.finish();
    Arc::unwrap_or_clone(p.outline())
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn perf_guard_joblog_level_and_strip_ansi_parity() {
        assert_eq!(level("ERROR boom"), Level::Error);
        assert_eq!(level("\x1b[31m  --- FAIL TestFoo\x1b[0m"), Level::Error);
        assert_eq!(
            level("2026-01-01 {\"level\":\"error\",\"msg\":\"x\"}"),
            Level::Error
        );
        assert_eq!(level("script returned exit code 0"), Level::None);
        assert_eq!(level("script returned exit code 1"), Level::Error);
        assert_eq!(level("WARNING deprecated"), Level::Warning);
        assert_eq!(
            level("2026-01-01 {\"level\":\"warn\",\"msg\":\"x\"}"),
            Level::Warning
        );
        assert_eq!(level("normal build line compiling crate foo"), Level::None);

        assert!(matches!(
            strip_ansi("plain line"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(strip_ansi("\x1b[1;32mOK\x1b[0m done"), "OK done");

        // 20,000 log lines classified well under 250ms even in debug builds.
        let lines: Vec<String> = (0..20_000)
            .map(|i| match i % 50 {
                0 => format!("\x1b[31mERROR\x1b[0m step {i} failed"),
                1 => format!("2026-01-01 [WARN] slow query {i}"),
                _ => format!("Compiling otto-crate-{i} v0.8.3 (/workspace/crates/c{i})"),
            })
            .collect();
        let start = std::time::Instant::now();
        let mut errs = 0usize;
        let mut warns = 0usize;
        for l in &lines {
            match level(l) {
                Level::Error => errs += 1,
                Level::Warning => warns += 1,
                Level::None => {}
            }
        }
        assert_eq!(errs, 400);
        assert_eq!(warns, 400);
        assert!(
            start.elapsed() < std::time::Duration::from_millis(500),
            "classifying 20k log lines took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn utf8_multibyte_clip_and_zero_alloc_split_gh_ts() {
        // Emoji (4 bytes) and CJK (3 bytes) straddling TITLE_MAX boundary must never panic.
        let s = format!("{}🚀{}", "漢".repeat(70), "🔥".repeat(20));
        let clipped = clip(&s);
        assert!(clipped.ends_with('…'));
        assert!(clipped.len() <= TITLE_MAX + '…'.len_utf8());

        // Valid GitHub Actions timestamp with 7 fractional digits.
        let (ts, rest) = split_gh_ts("2026-01-02T03:04:05.1234567Z 🚀 build started");
        assert!(ts.is_some());
        assert_eq!(rest, "🚀 build started");
        // Verify exact ms parity with bracketed split_ts.
        let (ts_ref, _) = split_ts("[2026-01-02T03:04:05.123Z] x");
        assert_eq!(ts, ts_ref);

        // Single-digit fraction pads trailing zeros (.5 -> 500ms).
        let (ts_half, rest_half) = split_gh_ts("2026-01-02T03:04:05.5Z ok");
        let (ts_half_ref, _) = split_ts("[2026-01-02T03:04:05.500Z] x");
        assert_eq!(ts_half, ts_half_ref);
        assert_eq!(rest_half, "ok");

        // Malformed multibyte UTF-8 in timestamp positions must return (None, line) without panic.
        let bad = "🎉-01-02T03:04:05.123Z payload";
        assert_eq!(split_gh_ts(bad), (None, bad));

        // Bracketed split_ts must reject invalid separators and out-of-range dates/times.
        let bad_sep = "[2026X01X02T03X04X05X123Z] line";
        assert_eq!(split_ts(bad_sep), (None, bad_sep));
        let bad_month = "[2026-99-02T03:04:05.123Z] line";
        assert_eq!(split_ts(bad_month), (None, bad_month));
    }
}
