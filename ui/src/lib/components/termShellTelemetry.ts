// Pass 5 shell telemetry, compiler-error worktree navigation, and redacted
// diagnostic bundles:
// - OT-05.12: Open compiler errors at the matching worktree and line
// - OT-05.13: Expose the shell working directory’s divergence from session root
// - OT-05.18: Bundle a redacted terminal excerpt with its exit code
// - OT-05.20: Show a broken shell integration separately from an idle process
// - OT-05.24: Display the last successful prompt timestamp for silent shells
//
// Pure TypeScript — zero DOM/xterm imports — wired into SessionP5Bar.svelte,
// TermP5Chrome.svelte, and terminal link/excerpt actions.

import { stripAnsiControlSequences } from './termScrollbackOps.ts';

// ── OT-05.12: Open compiler errors at the matching worktree and line ────────

export type CompilerTool = 'rustc' | 'tsc' | 'go' | 'python' | 'clang_gcc' | 'java' | 'generic';

export interface ParsedCompilerDiagnostic {
  tool: CompilerTool;
  rawPath: string;
  line: number;
  col: number | null;
  code: string | null;
  message: string;
}

export interface DiagnosticSessionContext {
  sessionId: string;
  /** Configured worktree / repository root for THIS session. */
  worktreeRoot: string;
  /** Current live shell working directory (if known via OSC 7). */
  shellCwd?: string | null;
}

export interface ResolvedDiagnosticTarget {
  sessionId: string;
  worktreeRoot: string;
  absolutePath: string;
  relativePath: string;
  line: number;
  col: number | null;
  tool: CompilerTool;
  code: string | null;
  message: string;
  /** True when the resolved path stays inside this session's worktree root. */
  withinWorktree: boolean;
}

const DIAGNOSTIC_PATTERNS: Array<{
  tool: CompilerTool;
  re: RegExp;
  extract: (m: RegExpExecArray) => ParsedCompilerDiagnostic;
}> = [
  // Rust: `   --> crates/otto-pty/src/ring.rs:42:13`
  {
    tool: 'rustc',
    re: /^\s*-->\s+([^\s:]+):(\d+)(?::(\d+))?(?:\s+(.*))?$/,
    extract: (m) => ({
      tool: 'rustc',
      rawPath: m[1],
      line: Number.parseInt(m[2], 10),
      col: m[3] ? Number.parseInt(m[3], 10) : null,
      code: null,
      message: (m[4] ?? '').trim(),
    }),
  },
  // TypeScript paren form: `src/app.ts(18,5): error TS2322: Type ...`
  {
    tool: 'tsc',
    re: /^\s*([^\s(]+)\((\d+),(\d+)\):\s*(?:error|warning)\s+(TS\d+):\s*(.+)$/,
    extract: (m) => ({
      tool: 'tsc',
      rawPath: m[1],
      line: Number.parseInt(m[2], 10),
      col: Number.parseInt(m[3], 10),
      code: m[4],
      message: m[5].trim(),
    }),
  },
  // TypeScript colon form: `src/app.ts:18:5 - error TS2322: Type ...`
  {
    tool: 'tsc',
    re: /^\s*([^\s:]+):(\d+):(\d+)\s+-\s+(?:error|warning)\s+(TS\d+):\s*(.+)$/,
    extract: (m) => ({
      tool: 'tsc',
      rawPath: m[1],
      line: Number.parseInt(m[2], 10),
      col: Number.parseInt(m[3], 10),
      code: m[4],
      message: m[5].trim(),
    }),
  },
  // Python traceback: `  File "/repo/app.py", line 27, in handle`
  {
    tool: 'python',
    re: /^\s*File\s+"([^"]+)",\s+line\s+(\d+)(?:,\s+in\s+(.+))?$/,
    extract: (m) => ({
      tool: 'python',
      rawPath: m[1],
      line: Number.parseInt(m[2], 10),
      col: null,
      code: null,
      message: m[3] ? `in ${m[3].trim()}` : '',
    }),
  },
  // Go / Clang / GCC / Java / generic file:line[:col]: `pkg/srv.go:91:12: undefined: Foo`
  {
    tool: 'clang_gcc',
    re: /^\s*([^\s:]+(?:\/[^\s:]+|\.[A-Za-z0-9_]+)):(\d+)(?::(\d+))?:\s*(?:(error|warning|fatal error):\s*)?(.+)$/,
    extract: (m) => {
      const path = m[1];
      const tool: CompilerTool = path.endsWith('.go')
        ? 'go'
        : path.endsWith('.java') || path.endsWith('.kt')
          ? 'java'
          : path.endsWith('.rs')
            ? 'rustc'
            : 'clang_gcc';
      return {
        tool,
        rawPath: path,
        line: Number.parseInt(m[2], 10),
        col: m[3] ? Number.parseInt(m[3], 10) : null,
        code: m[4] ?? null,
        message: m[5].trim(),
      };
    },
  },
];

/** Parse a compiler/linter error line into structured path + line + column (OT-05.12). */
export function parseCompilerDiagnostic(rawLine: string): ParsedCompilerDiagnostic | null {
  const line = stripAnsiControlSequences(rawLine).trimEnd();
  if (!line) return null;
  for (const p of DIAGNOSTIC_PATTERNS) {
    const m = p.re.exec(line);
    if (m) {
      const diag = p.extract(m);
      if (Number.isFinite(diag.line) && diag.line >= 1) return diag;
    }
  }
  return null;
}

/** Normalize a POSIX path resolving `.` and `..` without touching the filesystem. */
export function normalizePosixPath(p: string): string {
  const isAbs = p.startsWith('/');
  const parts = p.split('/');
  const stack: string[] = [];
  for (const seg of parts) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (stack.length > 0 && stack[stack.length - 1] !== '..') stack.pop();
      else if (!isAbs) stack.push('..');
    } else {
      stack.push(seg);
    }
  }
  const joined = stack.join('/');
  return isAbs ? `/${joined}` : joined || '.';
}

function stripTrailingSlash(p: string): string {
  const norm = normalizePosixPath(p);
  return norm.length > 1 && norm.endsWith('/') ? norm.slice(0, -1) : norm;
}

/**
 * Resolve a compiler diagnostic to the exact file, worktree, line, and column
 * belonging to `ctx` (OT-05.12). Never opens a sibling pane's worktree.
 */
export function resolveDiagnosticTarget(
  diag: ParsedCompilerDiagnostic,
  ctx: DiagnosticSessionContext,
): ResolvedDiagnosticTarget {
  const root = stripTrailingSlash(ctx.worktreeRoot);
  const base = ctx.shellCwd ? stripTrailingSlash(ctx.shellCwd) : root;
  const raw = diag.rawPath.replace(/\\/g, '/');
  const absolutePath = raw.startsWith('/')
    ? normalizePosixPath(raw)
    : normalizePosixPath(`${base}/${raw}`);

  const withinWorktree = absolutePath === root || absolutePath.startsWith(`${root}/`);
  const relativePath = withinWorktree
    ? absolutePath.slice(root.length).replace(/^\/+/, '') || '.'
    : absolutePath;

  return {
    sessionId: ctx.sessionId,
    worktreeRoot: root,
    absolutePath,
    relativePath,
    line: diag.line,
    col: diag.col,
    tool: diag.tool,
    code: diag.code,
    message: diag.message,
    withinWorktree,
  };
}

// ── OT-05.13: Shell working directory divergence from session root ──────────

export type CwdDivergenceKind = 'aligned' | 'subdirectory' | 'diverged';

export interface ShellCwdStatus {
  sessionId: string;
  rootCwd: string;
  currentCwd: string;
  kind: CwdDivergenceKind;
  relativePath: string | null;
  label: string;
  returnCommand: string | null;
}

const OSC_7_RE = /\x1b\]7;file:\/\/[^/\x07\x1b]*(\/[^\x07\x1b]*)(?:\x07|\x1b\\)/g;

/** Extract the latest OSC 7 path from PTY output, decoding percent-escapes. */
export function parseOsc7Cwd(chunk: string): string | null {
  if (!chunk || !chunk.includes(']7;')) return null;
  OSC_7_RE.lastIndex = 0;
  let last: string | null = null;
  let m: RegExpExecArray | null;
  while ((m = OSC_7_RE.exec(chunk)) !== null) {
    try {
      last = normalizePosixPath(decodeURIComponent(m[1]));
    } catch {
      last = normalizePosixPath(m[1]);
    }
  }
  return last;
}

/**
 * Tracks each session's live shell cwd (via OSC 7) against its configured
 * session root and exposes divergence clearly (OT-05.13).
 */
export class ShellCwdTracker {
  private readonly roots = new Map<string, string>();
  private readonly current = new Map<string, string>();

  setSessionRoot(sessionId: string, rootCwd: string): void {
    const norm = stripTrailingSlash(rootCwd);
    this.roots.set(sessionId, norm);
    if (!this.current.has(sessionId)) {
      this.current.set(sessionId, norm);
    }
  }

  observeOutput(sessionId: string, chunk: string): ShellCwdStatus | null {
    const parsed = parseOsc7Cwd(chunk);
    if (!parsed) return null;
    this.current.set(sessionId, stripTrailingSlash(parsed));
    return this.status(sessionId);
  }

  setCurrentCwd(sessionId: string, cwd: string): ShellCwdStatus | null {
    this.current.set(sessionId, stripTrailingSlash(cwd));
    return this.status(sessionId);
  }

  status(sessionId: string): ShellCwdStatus | null {
    const rootCwd = this.roots.get(sessionId);
    if (!rootCwd) return null;
    const currentCwd = this.current.get(sessionId) ?? rootCwd;
    if (currentCwd === rootCwd) {
      return {
        sessionId,
        rootCwd,
        currentCwd,
        kind: 'aligned',
        relativePath: '.',
        label: 'At session root',
        returnCommand: null,
      };
    }
    const quotedRoot = `'${rootCwd.replace(/'/g, `'\\''`)}'`;
    if (currentCwd.startsWith(`${rootCwd}/`)) {
      const rel = currentCwd.slice(rootCwd.length + 1);
      return {
        sessionId,
        rootCwd,
        currentCwd,
        kind: 'subdirectory',
        relativePath: rel,
        label: `In ./${rel}`,
        returnCommand: `cd ${quotedRoot}`,
      };
    }
    return {
      sessionId,
      rootCwd,
      currentCwd,
      kind: 'diverged',
      relativePath: null,
      label: `Shell outside root: ${currentCwd}`,
      returnCommand: `cd ${quotedRoot}`,
    };
  }
}

// ── OT-05.18: Bundle a redacted terminal excerpt with its exit code ─────────

const REDACTION_RULES: Array<{ category: string; re: RegExp; replacement: string }> = [
  // PEM private key blocks
  {
    category: 'private_key',
    re: /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g,
    replacement: '[REDACTED:private_key]',
  },
  // Bearer tokens (both `Authorization: Bearer <tok>` and standalone `Bearer <tok>`)
  {
    category: 'bearer_token',
    re: /\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}/gi,
    replacement: '$1[REDACTED:bearer_token]',
  },
  // Basic auth credentials inside URLs (https://user:pass@host)
  {
    category: 'url_credentials',
    re: /(https?:\/\/[^/\s:@]+:)([^/\s@]+)(@)/gi,
    replacement: '$1[REDACTED:url_credentials]$3',
  },
  // Known provider tokens (OpenAI/Anthropic sk-..., GitHub ghp_/gho_/github_pat_, AWS AKIA..., Slack xox...)
  {
    category: 'api_token',
    re: /\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{16,})\b/g,
    replacement: '[REDACTED:api_token]',
  },
  // JWTs (header.payload.signature)
  {
    category: 'jwt',
    re: /\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/g,
    replacement: '[REDACTED:jwt]',
  },
  // Env/config secret assignments: PASSWORD=..., API_KEY=..., SECRET=..., TOKEN=...
  {
    category: 'env_secret',
    re: /\b([A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|API_KEY|PRIVATE_KEY|ACCESS_KEY)[A-Z0-9_]*\s*[=:]\s*)(['"]?)([^\s'"\n]{4,})\2/gi,
    replacement: '$1$2[REDACTED:env_secret]$2',
  },
];

export interface RedactionResult {
  text: string;
  redactionsCount: number;
  categories: string[];
}

/** Strip ANSI codes and redact secrets before sharing or copying excerpts. */
export function redactSecrets(raw: string): RedactionResult {
  let text = stripAnsiControlSequences(raw);
  let redactionsCount = 0;
  const categories = new Set<string>();
  for (const rule of REDACTION_RULES) {
    text = text.replace(rule.re, (...args) => {
      redactionsCount++;
      categories.add(rule.category);
      // Apply capture-group replacements ($1, $2, $3) cleanly.
      return rule.replacement.replace(/\$(\d+)/g, (_, idxStr) => {
        const idx = Number.parseInt(idxStr, 10);
        return typeof args[idx] === 'string' ? args[idx] : '';
      });
    });
  }
  return { text, redactionsCount, categories: [...categories] };
}

export interface RedactedExitExcerpt {
  sessionId: string;
  sessionName: string;
  command: string;
  exitCode: number;
  statusLabel: string;
  cwd: string;
  timestampIso: string;
  redactionsCount: number;
  redactedCategories: string[];
  excerptLines: string[];
}

/** Build a redacted diagnostic bundle pairing a bounded terminal excerpt with its exit code (OT-05.18). */
export function buildRedactedExitExcerpt(opts: {
  sessionId: string;
  sessionName: string;
  command: string;
  exitCode: number;
  cwd: string;
  rawOutput: string;
  maxLines?: number;
  timestampMs?: number;
}): RedactedExitExcerpt {
  const maxLines = Math.max(1, opts.maxLines ?? 60);
  const redactedCmd = redactSecrets(opts.command);
  const redactedOut = redactSecrets(opts.rawOutput);
  const allLines = redactedOut.text.replace(/\r\n/g, '\n').split('\n');
  const excerptLines = allLines.slice(-maxLines);
  const cats = [...new Set([...redactedCmd.categories, ...redactedOut.categories])];

  return {
    sessionId: opts.sessionId,
    sessionName: opts.sessionName,
    command: redactedCmd.text.trim(),
    exitCode: opts.exitCode,
    statusLabel: opts.exitCode === 0 ? 'Succeeded (exit 0)' : `Failed (exit ${opts.exitCode})`,
    cwd: opts.cwd,
    timestampIso: new Date(opts.timestampMs ?? Date.now()).toISOString(),
    redactionsCount: redactedCmd.redactionsCount + redactedOut.redactionsCount,
    redactedCategories: cats,
    excerptLines,
  };
}

/** Render a redacted exit excerpt bundle as clean copyable Markdown. */
export function formatExcerptBundle(bundle: RedactedExitExcerpt): string {
  const header = [
    `Session: ${bundle.sessionName} (${bundle.sessionId})`,
    `Command: ${bundle.command || '(unknown)'}`,
    `Exit code: ${bundle.exitCode} — ${bundle.statusLabel}`,
    `Directory: ${bundle.cwd}`,
    `Captured: ${bundle.timestampIso}`,
    `Redactions: ${bundle.redactionsCount}${bundle.redactedCategories.length ? ` (${bundle.redactedCategories.join(', ')})` : ''}`,
  ].join('\n');
  return `${header}\n\n\`\`\`text\n${bundle.excerptLines.join('\n')}\n\`\`\``;
}

// ── OT-05.20: Broken shell integration vs idle process ──────────────────────

const SHELL_PROVIDERS = new Set(['shell', 'zsh', 'bash', 'fish', 'sh', 'ssh']);

/** True only for interactive shell sessions where OSC 133 shell prompt hooks
 *  apply. Terminal-mode agent TUIs (claude, codex, gemini, etc.) do not emit
 *  shell prompt hooks and must never be flagged as broken shell integration
 *  (OT-05.20). */
export function isShellProvider(provider?: string | null): boolean {
  if (!provider) return false;
  return SHELL_PROVIDERS.has(provider.trim().toLowerCase());
}

export type ShellIntegrationHealth =
  | 'uninitialized'
  | 'healthy'
  | 'idle_process'
  | 'broken_integration';

export interface ShellIntegrationReport {
  health: ShellIntegrationHealth;
  label: string;
  detail: string;
  actionHint: string | null;
  osc133MarkersSeen: number;
  commandsSubmitted: number;
}

/**
 * Distinguishes broken shell integration hooks (missing/unbalanced OSC 133)
 * from a genuinely idle process sitting at a healthy prompt (OT-05.20).
 */
export class ShellIntegrationHealthTracker {
  private markersSeen = 0;
  private commandsSubmitted = 0;
  private commandsSinceLastMarker = 0;
  private unbalancedCWithoutD = 0;
  private inCommand = false;

  observeOutput(chunk: string): void {
    if (!chunk || !chunk.includes(']133;')) return;
    const re = /\x1b\]133;([ABCD])(?:;[^;\x07\x1b]*)?(?:\x07|\x1b\\)/g;
    let m: RegExpExecArray | null;
    while ((m = re.exec(chunk)) !== null) {
      this.markersSeen++;
      this.commandsSinceLastMarker = 0;
      const kind = m[1];
      if (kind === 'A') {
        if (this.inCommand) {
          this.unbalancedCWithoutD++;
          this.inCommand = false;
        }
      } else if (kind === 'C') {
        this.inCommand = true;
      } else if (kind === 'D') {
        this.inCommand = false;
        this.unbalancedCWithoutD = 0;
      }
    }
  }

  onCommandSubmitted(): void {
    this.commandsSubmitted++;
    this.commandsSinceLastMarker++;
  }

  report(processIdle: boolean): ShellIntegrationReport {
    if (
      this.unbalancedCWithoutD >= 2 ||
      this.commandsSinceLastMarker >= 2 ||
      (this.markersSeen === 0 && this.commandsSubmitted >= 2)
    ) {
      return {
        health: 'broken_integration',
        label: 'Shell integration broken',
        detail:
          this.markersSeen === 0 || this.commandsSinceLastMarker >= 2
            ? 'Commands ran without shell prompt hooks (OSC 133). Process status is separate from idle.'
            : 'Prompt boundaries arrived without matching command completions (OSC 133 D).',
        actionHint: 'Check ~/.zshrc or ~/.bashrc for hooks that overwrite PROMPT_COMMAND / precmd.',
        osc133MarkersSeen: this.markersSeen,
        commandsSubmitted: this.commandsSubmitted,
      };
    }
    if (this.markersSeen === 0) {
      return {
        health: 'uninitialized',
        label: 'Waiting for shell prompt',
        detail: 'Shell integration has not reported its first prompt yet.',
        actionHint: null,
        osc133MarkersSeen: 0,
        commandsSubmitted: this.commandsSubmitted,
      };
    }
    if (processIdle && !this.inCommand) {
      return {
        health: 'idle_process',
        label: 'Idle at prompt',
        detail: 'Shell integration is healthy and the foreground process is idle.',
        actionHint: null,
        osc133MarkersSeen: this.markersSeen,
        commandsSubmitted: this.commandsSubmitted,
      };
    }
    return {
      health: 'healthy',
      label: 'Shell integration active',
      detail: 'Command boundaries and exit codes are reporting normally.',
      actionHint: null,
      osc133MarkersSeen: this.markersSeen,
      commandsSubmitted: this.commandsSubmitted,
    };
  }
}

// ── OT-05.24: Last successful prompt timestamp for silent shells ────────────

export interface SilentShellPromptStatus {
  silent: boolean;
  silentDurationMs: number;
  lastSuccessPromptAtMs: number | null;
  lastSuccessIso: string | null;
  lastSuccessCommand: string | null;
  label: string | null;
}

function formatHmsUtcOrLocal(ms: number): string {
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

function formatShortElapsed(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000));
  if (secs < 60) return `${secs}s ago`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hrs}h ${remMins}m ago` : `${hrs}h ago`;
}

/**
 * Records the last successful prompt (exit code 0) per session and displays a
 * calm timestamp when a shell has been silent past `silentThresholdMs` (OT-05.24).
 * Reconnect never overwrites the true last-prompt timestamp.
 */
export class SilentShellPromptTracker {
  private readonly lastSuccessAt = new Map<string, number>();
  private readonly lastSuccessCmd = new Map<string, string>();
  private readonly lastActivityAt = new Map<string, number>();
  private readonly silentThresholdMs: number;

  constructor(silentThresholdMs = 30_000) {
    this.silentThresholdMs = Math.max(1000, silentThresholdMs);
  }

  recordPromptCompletion(sessionId: string, exitCode: number, atMs: number, command?: string): void {
    this.lastActivityAt.set(sessionId, atMs);
    if (exitCode === 0) {
      this.lastSuccessAt.set(sessionId, atMs);
      if (command !== undefined) this.lastSuccessCmd.set(sessionId, command);
    }
  }

  recordOutputActivity(sessionId: string, atMs: number): void {
    this.lastActivityAt.set(sessionId, atMs);
  }

  /** Reconnect restores session presence without resetting the last OK prompt timestamp. */
  onReconnect(sessionId: string): void {
    // Intentionally preserves `lastSuccessAt` and `lastActivityAt`!
    void sessionId;
  }

  status(sessionId: string, nowMs: number): SilentShellPromptStatus {
    const lastOk = this.lastSuccessAt.get(sessionId) ?? null;
    const lastAct = this.lastActivityAt.get(sessionId) ?? lastOk;
    const silentDurationMs = lastAct !== null ? Math.max(0, nowMs - lastAct) : 0;
    const silent = lastOk !== null && silentDurationMs >= this.silentThresholdMs;

    return {
      silent,
      silentDurationMs,
      lastSuccessPromptAtMs: lastOk,
      lastSuccessIso: lastOk !== null ? new Date(lastOk).toISOString() : null,
      lastSuccessCommand: this.lastSuccessCmd.get(sessionId) ?? null,
      label:
        silent && lastOk !== null
          ? `Silent · last OK prompt ${formatHmsUtcOrLocal(lastOk)} (${formatShortElapsed(nowMs - lastOk)})`
          : null,
    };
  }
}
