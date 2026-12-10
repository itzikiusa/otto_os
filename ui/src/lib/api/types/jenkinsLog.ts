// Jenkins log engine (design `otto-ci-redesign` §4, §11): the console is
// cached on disk by the daemon and parsed into an outline of stages and typed
// blocks; the page loads three lazy levels — stages, a stage's blocks (paged),
// a block's lines (windowed) — and never holds the whole log.
// Contract: docs/contracts/api.md "Jenkins log engine".

/** What a block (or one part of a block's body) is. */
export type JenkinsLogKind =
  | 'setup' | 'marker' | 'step' | 'echo' | 'shell' | 'command' | 'sleep' | 'loop'
  | 'http' | 'json' | 'yaml' | 'file' | 'table' | 'docker_build' | 'docker_push'
  | 'tests' | 'frontend' | 'stack' | 'fields' | 'app_log' | 'git' | 'input'
  | 'k8s' | 'group' | 'plain';

export type JenkinsLogStageStatus =
  | 'success' | 'failed' | 'unstable' | 'aborted' | 'skipped' | 'running' | 'waiting';
export type JenkinsLogBlockStatus = 'ok' | 'failed' | 'warning' | 'running' | 'waiting';

/** A line range: `[first, end)`, 0-based line indexes (shown as index + 1). */
export type JenkinsLogRange = [number, number];

/** Where a line sits: its index, innermost stage and top-level block. */
export interface JenkinsLogPos {
  line: number;
  stage: number;
  block: number;
}

/** A stage (or parallel branch). Stage 0 is the whole log (`kind: 'root'`). */
export interface JenkinsLogStage {
  id: number;
  parent?: number;
  depth: number;
  name: string;
  kind: 'root' | 'stage' | 'branch';
  status: JenkinsLogStageStatus;
  lines: JenkinsLogRange;
  /** Byte range in the cached text. */
  bytes: [number, number];
  /** Unix ms of its first / last timestamped line (consoles with timestamps). */
  start_ms?: number;
  end_ms?: number;
  /** Its own top-level blocks (child stages not counted). */
  blocks: number;
  errors: number;
  warnings: number;
  /** Line index of its first error line. */
  first_error?: number;
}

/** `GET …/log/outline`. Each call continues the download (bounded); call again while `!complete`. */
export interface JenkinsLogOutline {
  job: string;
  number: number;
  /** Raw console bytes read from Jenkins so far, and its size when known ("38 of 104 MB"). */
  fetched: number;
  total?: number;
  /** Lines parsed so far (a trailing line without its newline is counted once the log completes). */
  lines: number;
  /** Jenkins is still writing this console. */
  more: boolean;
  /** The whole console is cached and the build finished: this outline is final (served from disk next time). */
  complete: boolean;
  /** A running build: how soon asking again can show something new (1 s while the log grows, up to 15 s quiet or waiting for input). */
  poll_after_ms?: number;
  /** From the "Finished: X" line. */
  result?: 'SUCCESS' | 'FAILURE' | 'UNSTABLE' | 'ABORTED' | 'NOT_BUILT';
  errors: number;
  warnings: number;
  first_error?: JenkinsLogPos;
  /** Pre-order (a parent before its children); stage 0 first. */
  stages: JenkinsLogStage[];
}

/**
 * A block: one step's output (or a run of light steps), with its summary.
 * `fields` by kind: shell { command, commands, exit_code? } · http { method, url,
 * status?, reason? } · echo { messages } · sleep { seconds } · loop { checks,
 * period, seconds?, last? } · docker_build { steps, cached, image? } · docker_push
 * { layers, pushed | pulled, existed, digest? } · tests { passed, failed, skipped } ·
 * input { message, outcome: 'waiting' | 'approved' | 'aborted', by? } · git
 * { commit?, branch?, subject?, remote? (without user:token) } · setup { template?, libraries? } · step { steps }.
 */
export interface JenkinsLogBlock {
  id: number;
  stage: number;
  kind: JenkinsLogKind;
  title: string;
  /** One-line result shown on the right of the header ("exit 1", "200", "→ 1.27", "14 checks"). */
  summary?: string;
  status: JenkinsLogBlockStatus;
  lines: JenkinsLogRange;
  /** Byte range in the cached text. */
  bytes: [number, number];
  errors: number;
  warnings: number;
  start_ms?: number;
  duration_ms?: number;
  fields?: Record<string, string | number>;
  /** Over the formatting cap: its body is plain windowed lines unless asked with `force`. */
  oversize?: boolean;
}

/** `GET …/log/blocks`: a stage's own top-level blocks, one page. Child stages sit between them by `lines`. */
export interface JenkinsLogBlocks {
  stage: number;
  blocks: JenkinsLogBlock[];
  total: number;
  offset: number;
  next_offset?: number;
}

/**
 * One part of a block's body; parts cover the block's lines exactly, in order.
 * `data` by kind:
 * - command: { command }                       (a `+ cmd` xtrace line)
 * - http: { method, url, status?, reason?, request_headers: [k, v][], response_headers: [k, v][], body_lines?: JenkinsLogRange }
 * - json: { value }                            (parsed; absent past 256 KiB → the page shows the lines)
 * - yaml / file: { language: 'yaml' | 'dockerfile' | 'properties' | 'env' | 'xml' | 'sql' | 'groovy' | 'shell', name? }
 * - table: { header: string[], rows: string[][] }
 * - docker_build: { steps: { id: string, name: string, instruction: string, cached: boolean, done: boolean, error: boolean, seconds?: number, lines: JenkinsLogRange }[], image? }
 * - docker_push: { layers, pushed, pulled, existed, digest?, tag? }   (title 'docker pull' or 'docker push')
 * - tests: { framework: 'go' | 'maven' | 'gradle' | 'junit' | 'karma' | 'jest' | 'playwright', passed, failed, skipped, coverage?, rows: { name: string, result: 'pass' | 'fail' | 'skip', seconds?: number, coverage?: string, line: number }[] }   (failures first, ≤ 500 rows)
 * - frontend: { chunks: { name: string, size: string, raw?: string }[], diagnostics: { level: 'error' | 'warning', file?: string, line?: number, message: string, at: number }[] }
 * - stack: { language: 'java' | 'go' | 'python' | 'node', message: string, frames: number, app_frames: number[] }   (line indexes of application frames)
 * - fields: { rows: { line: number, fields: [k, v][], changed: string[] }[] }
 * - app_log: { rows: { line: number, time?: string, level: string, logger?: string, message: string }[] }
 * - git: { branch?, commit?, subject?, remote? }
 * - input: { message, outcome: 'waiting' | 'approved' | 'aborted', by? }
 * - k8s: { rows: { line: number, resource: string, outcome: string }[] }
 * - group: { title, tool: 'github' | 'azure' | 'gitlab' | 'teamcity' | 'travis' }
 * - loop: (the block of a loop) one part per check — kind 'fields', data { rows } of its key=value line, and `title` = the check's one-line summary
 * - plain / echo / step / marker / setup / sleep: no data
 */
export interface JenkinsLogPart {
  kind: JenkinsLogKind;
  lines: JenkinsLogRange;
  title?: string;
  data?: Record<string, unknown>;
}

/** `GET …/log/block`: a block's formatted body. */
export interface JenkinsLogBlockBody {
  block: JenkinsLogBlock;
  parts: JenkinsLogPart[];
  /** False when the block is over the formatting cap (one plain part); ask again with `force=true`. */
  formatted: boolean;
}

/** A line as the log view shows it. */
export interface JenkinsLogLine {
  /** Without the timestamp prefix and newline; ANSI colour kept. */
  text: string;
  /** Unix ms of the line's timestamp (consoles with timestamps). */
  ts?: number;
  /** Bytes cut from a line longer than 64 KiB. */
  cut?: number;
}

/** `GET …/log/lines`: a window of lines; `lines[i]` is line `from + i`. */
export interface JenkinsLogLines {
  from: number;
  lines: JenkinsLogLine[];
  /** Lines cached so far. */
  total: number;
  complete: boolean;
}

/** `GET …/log/search`: lines containing `q`. */
export interface JenkinsLogSearch {
  q: string;
  /** Matching lines in the cached part (all of them, not just this page). */
  count: number;
  hits: { line: number; stage: number; block: number; col: number; excerpt: string }[];
  offset: number;
  next_offset?: number;
  complete: boolean;
}

/** `GET …/log/filter`: lines matching every given condition, with their block headers. */
export interface JenkinsLogFilter {
  total: number;
  hits: { line: number; stage: number; block: number; text: string; ts?: number }[];
  /** The headers of the blocks this page's hits are in. */
  blocks: JenkinsLogBlock[];
  offset: number;
  next_offset?: number;
  complete: boolean;
}

/** `GET …/log/agent-outline` (behind `otto.jenkins_build_outline`): compact and redacted. */
export interface JenkinsLogAgentOutline {
  job: string;
  number: number;
  result?: string;
  complete: boolean;
  lines: number;
  /** One per stage: "Build › Unit" with its status and counts. */
  stages: { id: number; path: string; status: JenkinsLogStageStatus; lines: JenkinsLogRange; errors: number }[];
  /** Failing blocks (≤ 10), each with a short redacted excerpt. */
  failing: { block: number; stage: string; kind: JenkinsLogKind; title: string; summary?: string; lines: JenkinsLogRange; excerpt: string }[];
  /** With `block`: that block's text (redacted, ≤ 400 lines / 64 KiB). */
  block_text?: { block: number; lines: JenkinsLogRange; text: string; truncated: boolean };
  /** How many secrets the redaction replaced. */
  redacted: number;
}

/** `GET /jenkins/log-cache` (Settings → Storage). */
export interface JenkinsLogCacheUsage {
  bytes: number;
  builds: number;
  cap_bytes: number;
}

/** `DELETE /jenkins/log-cache`. */
export interface JenkinsLogCacheCleared {
  removed_bytes: number;
  removed_builds: number;
}

/** `POST …/log/download/save` and `POST …/artifact/save`: where Save to Downloads wrote the file. */
export interface JenkinsSaved {
  path: string;
  bytes: number;
}
