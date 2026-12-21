// Pass 2 Agents / Terminal UX verification (OT-05.06, OT-05.28, OT-05.30, OT-05.31, OT-05.32, OT-05.33).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Script } from 'node:vm';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { compileModule } from 'svelte/compiler';
import type { AgentTask, Session, TrailEvent, Turn, TurnItem, User } from '../src/lib/api/types.ts';
import {
  BRACKETED_PASTE_MAX_LINES,
  exposeInvisibleChars,
  inspectPasteSafety,
  pasteReviewDialog,
} from '../src/lib/components/termFlow.ts';
import {
  MAX_HELD_CHARS,
  MAX_HELD_CHUNKS,
  TermResumeController,
  resumeOverlayModel,
} from '../src/lib/components/termResumeState.ts';
import {
  buildTakeoverSnapshot,
  formatAccountabilityBrief,
  hasUnfinishedWork,
  shouldPreserveTakeoverOnStatus,
  toWorkspaceTakeoverSummary,
} from '../src/lib/stores/takeoverAccountability.ts';
import {
  canClosePaneWithoutEndingSession,
  isPickerRef,
  leaf,
  leaves,
  mirrorInfoForLeaf,
  pickerRef,
  pickerSourceId,
  replaceLeafRef,
  sessionRef,
  split,
  storeTree,
} from '../src/lib/stores/splitLayout.ts';
import * as realSessionBuckets from '../src/lib/stores/sessionBuckets.ts';
import { EDIT_MINUTES, editPatchGapReason, sharedEdits } from '../src/modules/agents/editOverlap.ts';
import { classifySplitPickerChoices, pickerChoiceTitle } from '../src/modules/agents/splitPickerChoices.ts';
import { timelineRows } from '../src/modules/threads/runtime/timeline.ts';
import { resolveRuntimeTurnFocusTarget, focusRuntimeTurnElement } from '../src/modules/threads/runtime/runtimeTurnFocus.ts';
import { terminalReply } from '../src/lib/components/terminalInput.ts';
import { renderSvelteComponent } from './svelteRenderHarness.ts';
import {
  clearAllTurnFocus,
  consumeTurnFocus,
  normalizeTurnId,
  peekTurnFocus,
  requestTurnFocus,
  resolveTurnFocusTarget,
} from '../src/modules/agents/turnFocus.ts';
import { groupTurns } from '../src/modules/agents/conversation/format.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

function mkSession(id: string, extra: Partial<Session> = {}): Session {
  return {
    id,
    title: `Session ${id}`,
    workspace_id: 'ws-1',
    cwd: '/repo/main',
    status: 'working',
    kind: 'agent',
    provider: 'claude',
    provider_session_id: null,
    connection_id: null,
    archived: false,
    created_by: 'alice',
    created_at: '2026-12-20T09:00:00Z',
    last_active_at: '2026-12-20T10:00:00Z',
    meta: {},
    ...extra,
  } as Session;
}

// ── OT-05.06: Mode-aware multiline paste review ─────────────────────────────

test('OT-05.06: bracketed paste allows benign 3–200 line pastes while unbracketed mode reviews them', () => {
  const tenLines = Array.from({ length: 10 }, (_, i) => `const line${i} = ${i};`).join('\n');
  const bracketed = inspectPasteSafety(tenLines, { bracketedPasteMode: true });
  assert.equal(bracketed.needsConfirm, false);
  assert.equal(bracketed.dangerous, false);
  assert.equal(bracketed.lineCount, 10);
  assert.equal(bracketed.bracketedPasteMode, true);

  const unbracketed = inspectPasteSafety(tenLines, { bracketedPasteMode: false });
  assert.equal(unbracketed.needsConfirm, true);
  assert.equal(unbracketed.dangerous, false);
  assert.equal(unbracketed.reason, 'multiline_unbracketed');

  // Extreme pastes (>200 lines) still require confirmation in bracketed paste mode.
  const extreme = Array.from({ length: BRACKETED_PASTE_MAX_LINES + 5 }, (_, i) => `row ${i}`).join('\n');
  const extremeCheck = inspectPasteSafety(extreme, { bracketedPasteMode: true });
  assert.equal(extremeCheck.needsConfirm, true);
  assert.equal(extremeCheck.exceedsBracketedLimit, true);
  assert.equal(extremeCheck.reason, 'large_paste');
});

test('OT-05.06: dangerous commands, bracketed breakout, control bytes, and bidi chars prompt in every mode with visible markers', () => {
  const risky = inspectPasteSafety('echo start\nsudo rm -rf /tmp/demo', { bracketedPasteMode: true });
  assert.equal(risky.needsConfirm, true);
  assert.equal(risky.dangerous, true);
  assert.equal(risky.reason, 'dangerous_command');

  const breakout = inspectPasteSafety('hello\x1b[201~rm -rf /', { bracketedPasteMode: true });
  assert.equal(breakout.needsConfirm, true);
  assert.equal(breakout.dangerous, true);
  assert.equal(breakout.breaksBracketedPaste, true);
  assert.equal(breakout.reason, 'bracketed_breakout');
  assert.match(breakout.preview, /⟨ESC⟩/);

  const ctrl = inspectPasteSafety('normal\x03stop', { bracketedPasteMode: true });
  assert.equal(ctrl.needsConfirm, true);
  assert.equal(ctrl.hasControlChars, true);
  assert.match(ctrl.preview, /⟨\^C⟩/);

  const bidi = inspectPasteSafety('safe \u202etext', { bracketedPasteMode: true });
  assert.equal(bidi.needsConfirm, true);
  assert.equal(bidi.hasInvisibleChars, true);
  assert.equal(bidi.reason, 'invisible_chars');
  assert.equal(exposeInvisibleChars('a\u202eb'), 'a⟨U+202E⟩b');
  assert.match(pasteReviewDialog(bidi).body, /⟨U\+202E⟩/);
});

test('OT-05.06: Terminal.svelte pasteTextWithGuard respects live bracketedPasteMode, cancel, and single confirmed delivery', async () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const delivered: string[] = [];
  const prompts: string[] = [];
  let allowConfirm = true;
  const xterm = {
    modes: { bracketedPasteMode: true },
    paste(text: string) { delivered.push(text); },
  };
  const sock = { readyState: 1 };
  const fns = componentFunctions(termUrl, ['pasteTextWithGuard'], {
    readOnly: false,
    term: xterm,
    sessionId: 's1',
    sock,
    transformFrame: undefined,
    WebSocket: { OPEN: 1 },
    inspectPasteSafety,
    pasteReviewDialog,
    confirmer: {
      ask: async (_body: string, opts: { title: string }) => {
        prompts.push(opts.title);
        return allowConfirm;
      },
    },
  });

  const benignMulti = 'line 1\nline 2\nline 3\nline 4';
  // 1. Bracketed paste ON: delivers immediately once, zero modal.
  fns.pasteTextWithGuard(benignMulti, xterm, 's1', sock, undefined);
  assert.equal(prompts.length, 0);
  assert.deepEqual(delivered, [benignMulti]);

  // 2. Mode switches OFF: review modal appears; cancellation delivers nothing.
  xterm.modes.bracketedPasteMode = false;
  allowConfirm = false;
  fns.pasteTextWithGuard(benignMulti, xterm, 's1', sock, undefined);
  await Promise.resolve();
  assert.equal(prompts.length, 1);
  assert.equal(delivered.length, 1, 'cancelled paste must not deliver');

  // 3. Confirmed unbracketed paste delivers exactly once.
  allowConfirm = true;
  fns.pasteTextWithGuard(benignMulti, xterm, 's1', sock, undefined);
  await Promise.resolve();
  assert.equal(prompts.length, 2);
  assert.equal(delivered.length, 2, 'confirmed paste delivers exactly once');
});

// ── OT-05.28: Running agent accountability on takeover & handoff ────────────

test('OT-05.28: snapshot lists outstanding requests, last confirmed command, actual modified files vs unapplied suggestions, and blocks auto-restart', () => {
  const session = mkSession('s-run', { title: 'Billing refactor', prompt_waiting: true });
  const tasks: AgentTask[] = [
    {
      id: 't1', session_id: 's-run', workspace_id: 'ws-1', ext_id: null, title: 'Update Stripe webhook',
      status: 'in_progress', position: 0, source: 'agent', description: null, nudge_pending: false,
      nudged_at: null, created_at: '2026-12-20T09:30:00Z', updated_at: '2026-12-20T09:40:00Z',
    },
    {
      id: 't2', session_id: 's-run', workspace_id: 'ws-1', ext_id: null, title: 'Run integration tests',
      status: 'pending', position: 1, source: 'user', description: null, nudge_pending: true,
      nudged_at: null, created_at: '2026-12-20T09:31:00Z', updated_at: '2026-12-20T09:40:00Z',
    },
  ];
  const turns: Turn[] = [
    {
      id: 'u1', role: 'user', ts: '2026-12-20T09:45:00Z', duration_ms: null, model: null, reasoning_steps: 0, system: [],
      blocks: [{ kind: 'text', md: 'Migrate webhook retries and add idempotency checks.' }],
    },
    {
      id: 'a1', role: 'assistant', ts: '2026-12-20T09:46:00Z', duration_ms: null, model: null, reasoning_steps: 0, system: [],
      blocks: [
        {
          kind: 'tool_call', id: 'c1', name: 'Bash', tool: 'shell', title: 'Run tests',
          input: { command: 'cargo test -p billing' },
          result: { ok: true, text: 'ok', truncated: false, bytes: 2, image_ids: [], patch: null, file_path: null },
        },
        {
          kind: 'tool_call', id: 'e1', name: 'Edit', tool: 'edit', title: 'Edit webhook.rs',
          input: { file_path: 'src/webhook.rs' },
          result: { ok: true, text: null, truncated: false, bytes: 10, image_ids: [], patch: '@@ -1 +1 @@\n-a\n+b', file_path: 'src/webhook.rs' },
        },
        {
          kind: 'tool_call', id: 'e2', name: 'Edit', tool: 'edit', title: 'Edit retries.rs',
          input: { file_path: 'src/retries.rs' },
          result: null, // interrupted mid-turn!
        },
        {
          kind: 'tool_call', id: 'c2', name: 'Bash', tool: 'shell', title: 'Deploy staging',
          input: { command: './scripts/deploy.sh' },
          result: null, // interrupted command — must NEVER auto-restart
        },
      ],
    },
  ];
  const trail: TrailEvent[] = [];

  const snap = buildTakeoverSnapshot({
    session,
    liveStatus: 'working',
    actor: 'Itzik',
    reason: 'manual_takeover',
    now: '2026-12-20T10:00:00Z',
    tasks,
    turns,
    trail,
    liveDraft: 'Next I suggest updating src/config.rs to set max_retries = 5',
  });

  assert.equal(snap.actor, 'Itzik');
  assert.equal(snap.takenOverAt, '2026-12-20T10:00:00Z');
  assert.equal(snap.autoRestartBlocked, true);
  assert.equal(hasUnfinishedWork(snap), true);

  assert.equal(snap.lastConfirmedCommand?.summary, 'cargo test -p billing');
  assert.equal(snap.lastConfirmedCommand?.confirmed, true);

  assert.deepEqual(snap.modifiedFiles.map((f) => f.path), ['src/webhook.rs']);
  assert.equal(snap.modifiedFiles[0].applied, true);

  // Interrupted edit + interrupted draft are clearly separated as unapplied suggestions.
  assert.ok(snap.unappliedSuggestions.some((u) => u.path === 'src/retries.rs' && u.applied === false));
  assert.ok(snap.unappliedSuggestions.some((u) => u.tool === 'draft' && u.applied === false));

  assert.ok(snap.outstandingRequests.some((r) => r.includes('Update Stripe webhook')));
  assert.ok(snap.outstandingRequests.some((r) => r.includes('Run integration tests')));
  assert.ok(snap.outstandingRequests.some((r) => r.includes('Waiting for operator reply')));
  assert.ok(snap.outstandingRequests.some((r) => r.includes('Interrupted command (not auto-restarted)')));

  const brief = formatAccountabilityBrief(snap);
  assert.match(brief, /Itzik/);
  assert.match(brief, /not restarted automatically/);
  assert.match(brief, /cargo test -p billing/);
  assert.match(brief, /src\/webhook\.rs/);
  assert.match(brief, /src\/retries\.rs/);

  const summary = toWorkspaceTakeoverSummary(snap);
  assert.equal(shouldPreserveTakeoverOnStatus(summary, 'working', 'idle'), true);
});

test('OT-05.28: workspace store preserves takeover accountability across working->idle status drop and surfaces it on archive', async () => {
  const asks: string[] = [];
  const mod = loadSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), {
    '../api/client': {
      api: { get: async () => [], post: async () => mkSession('s1', { archived: true }), del: async () => {}, patch: async () => ({}) },
      getToken: () => 'tok',
    },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router: { module: 'agents', parts: ['agents'], go() {}, mayChangeWorkspace: () => true } },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': { confirmer: { ask: async (msg: string) => { asks.push(msg); return false; }, choose: async () => ({ value: 'cancel', remember: false }) } },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: 'ask' }, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
    './splitLayout.svelte': { layout: { panes: ['s1'], focusedIndex: 0, axis: 'col', focusIndex() {}, bindKey() {}, restore() {}, retain() {}, setFocusedSession() {}, replaceSession() {}, persist() {}, splitFocused() { return true; }, addBeside() { return true; }, removeAt() {} } },
    './splitLayout': { MAX_PANES: 15, LS_PANES: 'p_', keepPane: () => true, parseTabRefs: () => [], sessionRef, storeTabs: () => '[]' },
    '../desktop': { isEmbedded: false },
    './sessionScope': { SCRATCH_WORKSPACE_ID: 'ws-scratch', sessionVerbsApply: () => true },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': { applyStatusPatches: (x: unknown) => x, canDropExited: () => false, patchSessionIn: (x: unknown) => x, staleStatusIds: () => [], recordSessionChange() {}, replaySessionChanges: (x: unknown) => x, mergeWorkspaceDiscovery: (x: unknown) => x },
    './sessionBuckets': { BUCKET_COLLATOR: { compare: (a: string, b: string) => a.localeCompare(b) }, bucketSessions: () => ({ active: [], agent: [], scratch: [], telegram: [], slack: [], plainAgent: [], foregroundActive: [], threads: [] }), hiddenFromAgents: () => false, idChunks: () => [], inThreadsScope: () => false, isForeground: () => true, isShownKind: () => true, isThreadSurfaceSession: () => false, partitionSessionsForWorkspace: () => ({ sessions: [], otherWsSessions: [] }), sessionRoute: (_s: unknown, id: string) => `agents/${id}`, shownListQuery: () => '', visibleWorkingCount: () => 0, visibleNeedsYouCount: () => 0 },
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError() {} },
    '../freshRestart': { respawnChoice: async () => 'save' },
  });

  const s1 = mkSession('s1', { title: 'Checkout worker', status: 'working' });
  mod.ws.sessions = [s1];
  mod.ws.statusMap['s1'] = 'working';
  mod.ws.tabRefs = [sessionRef('s1')];

  mod.ws.recordTakeover('s1', {
    sessionId: 's1',
    actor: 'Itzik',
    takenOverAt: '2026-12-20T10:00:00Z',
    reason: 'manual_takeover',
    priorStatus: 'working',
    outstandingCount: 2,
    modifiedCount: 1,
    unappliedCount: 1,
    lastConfirmedCommand: 'npm test',
    inFlightSummary: 'Editing checkout.ts',
    autoRestartBlocked: true,
  });

  // Daemon transitions working -> idle: accountability stays intact and does not falsely mark unread "done".
  mod.ws.applyEvent({ type: 'session_status', session_id: 's1', status: 'idle' });
  assert.ok(mod.ws.takeovers['s1'], 'takeover accountability must survive status transition to idle');
  assert.equal(mod.ws.unread['s1'], undefined, 'interrupted taken-over turn must not be marked silently complete');

  // Archiving surfaces the unfinished work accountability even after status dropped to idle.
  const archived = await mod.ws.requestArchive('s1');
  assert.equal(archived, false);
  assert.equal(asks.length, 1);
  assert.match(asks[0], /Unfinished work recorded by Itzik/);
  assert.match(asks[0], /not restarted automatically/);

  // Explicit resolution clears accountability.
  mod.ws.clearTakeover('s1');
  assert.equal(mod.ws.takeovers['s1'], undefined);
});

// ── OT-05.30: Three-way shared-file overlap proof ───────────────────────────

test('OT-05.30: distinguishes proven overlap, proven disjoint lines, and unprovable overlap across all patch gap causes', () => {
  const now = Date.parse('2026-12-20T10:00:00Z');
  const at = new Date(now - 5000).toISOString();
  const rowA = { session: mkSession('a', { cwd: '/repo', status: 'idle', created_at: '2026-12-20T09:00:00Z' }), stale: false };
  const rowB = { session: mkSession('b', { cwd: '/repo', status: 'idle', created_at: '2026-12-20T09:00:00Z' }), stale: false };
  const rowR = { session: mkSession('r', { cwd: '/repo', status: 'idle', created_at: '2026-12-20T09:00:00Z', meta: { runtime: 'structured' } }), stale: false };

  const mkTurn = (file: string, patch: string | null, extraResult: Record<string, unknown> = {}): Turn => ({
    id: `turn-${file}`, role: 'assistant', ts: at, duration_ms: null, model: null, reasoning_steps: 0, system: [],
    blocks: [{
      kind: 'tool_call', id: 'tc1', tool: 'edit', name: 'Edit', title: 'Edit', input: { file_path: file },
      result: { ok: true, bytes: 10, file_path: file, patch, truncated: false, text: null, image_ids: [], ...extraResult },
    }],
  });

  // 1. Confirmed overlap
  const ov = sharedEdits([rowA, rowB], [], {
    transcript: (id) => [mkTurn('src/a.ts', id === 'a' ? '@@ -10,1 +10,2 @@\n-old\n+new\n+more\n' : '@@ -11,1 +11,1 @@\n-x\n+y\n')],
  }, now);
  assert.equal(ov.windowMinutes, EDIT_MINUTES);
  assert.equal(ov.until - ov.since, EDIT_MINUTES * 60_000);
  assert.equal(ov.shared[0].overlap.status, 'overlap');
  assert.deepEqual(ov.shared[0].range, { start: 11, end: 11 });

  // 2. Proven disjoint edits
  const disj = sharedEdits([rowA, rowB], [], {
    transcript: (id) => [mkTurn('src/b.ts', id === 'a' ? '@@ -5,1 +5,1 @@\n-a\n+b\n' : '@@ -50,1 +50,1 @@\n-c\n+d\n')],
  }, now);
  assert.equal(disj.shared[0].overlap.status, 'disjoint');
  assert.equal(disj.shared[0].range, null);
  assert.deepEqual(disj.shared[0].overlap.reasons, []);

  // 3. Unprovable cases: missing patch, truncated patch, binary file, renamed path, elided detail, delete-only hunk
  const cases: { name: string; patch: string | null; extra?: Record<string, unknown>; expectedReason: string }[] = [
    { name: 'missing', patch: null, expectedReason: 'missing_patch' },
    { name: 'elided', patch: '@@ -1 +1 @@\n-a\n+b\n', extra: { elided: true }, expectedReason: 'elided_patch' },
    { name: 'truncated', patch: '@@ -50,1 +50,1 @@\n-c\n+d\n', extra: { truncated: true }, expectedReason: 'truncated_patch' },
    { name: 'binary', patch: 'Binary files a/logo.png and b/logo.png differ\n', expectedReason: 'binary_file' },
    { name: 'renamed', patch: 'rename from src/old.ts\nrename to src/new.ts\n@@ -50,1 +50,1 @@\n-c\n+d\n', expectedReason: 'renamed_path' },
    { name: 'delete_only', patch: '@@ -50,1 +49,0 @@\n-removed\n', expectedReason: 'delete_only_hunk' },
  ];
  for (const c of cases) {
    const rep = sharedEdits([rowA, rowB], [], {
      transcript: (id) => [
        id === 'a'
          ? mkTurn('src/c.ts', '@@ -5,1 +5,1 @@\n-a\n+b\n')
          : mkTurn('src/c.ts', c.patch, c.extra),
      ],
    }, now);
    assert.equal(rep.shared[0].overlap.status, 'unprovable', c.name);
    assert.equal(rep.shared[0].range, null, c.name);
    assert.ok(rep.shared[0].overlap.reasons.includes(c.expectedReason as never), `${c.name}: got ${rep.shared[0].overlap.reasons}`);
    assert.match(rep.shared[0].overlap.explanation, /cannot be proven/i, c.name);
  }

  // Runtime item with detail_omitted is also classified as unprovable (elided_patch).
  const rtItem: TurnItem = {
    id: 'fc1', ordinal: 1, turn_id: 'rt-turn-9', type: 'file_change', status: 'completed', title: null,
    started_at: at, completed_at: at, updated_at: at, file_name: '/repo/src/c.ts', detail_omitted: true,
  };
  const rtRep = sharedEdits([rowA, rowR], [], {
    transcript: () => [mkTurn('src/c.ts', '@@ -5,1 +5,1 @@\n-a\n+b\n')],
    runtime: () => [rtItem],
  }, now);
  assert.equal(rtRep.shared[0].overlap.status, 'unprovable');
  assert.deepEqual(rtRep.shared[0].overlap.reasons, ['elided_patch']);
  assert.equal(editPatchGapReason({ patch: '--- a/old.ts\n+++ b/new.ts\n@@ -1 +1 @@\n-a\n+b\n' }), 'renamed_path');
});

// ── OT-05.31: Both running and waiting counts in nav badge explanation ──────

test('OT-05.31: Agents badge keeps one count while reporting both running and waiting counts + scope, and clears when unavailable', () => {
  // Wire through navBadge() + formatDualCountBadge() with reactive workspace store stub.
  const wsStub = {
    workingCount: 2,
    needsYouCount: 1,
    threadsWorkingCount: 0,
    threadsNeedsYouCount: 0,
    multiWorkspaceScope: false,
    current: { name: 'Atlas' },
    sessionsError: null as string | null,
    activeWorkflowRuns: [],
  };
  const { formatDualCountBadge, navBadge, runningCount } = loadSource(new URL('../src/lib/navBadge.ts', import.meta.url), {
    './stores/workspace.svelte': { ws: wsStub },
  });

  const dual = formatDualCountBadge({ working: 2, waiting: 1, scope: 'in this workspace' });
  assert.ok(dual);
  assert.equal(dual.count, 1, 'single primary badge count stays waiting-on-you');
  assert.equal(dual.tone, 'needs');
  assert.equal(dual.working, 2);
  assert.equal(dual.waiting, 1);
  assert.equal(dual.title, '2 working · 1 waiting on you (in this workspace)');
  assert.equal(dual.spoken, ', 2 working, 1 waiting on you, in this workspace');

  const singleWs = navBadge('agents');
  assert.equal(singleWs.count, 1);
  assert.equal(singleWs.tone, 'needs');
  assert.equal(singleWs.title, '2 working · 1 waiting on you (in Atlas)');
  assert.equal(singleWs.spoken, ', 2 working, 1 waiting on you, in Atlas');
  assert.equal(runningCount(), 2);

  wsStub.multiWorkspaceScope = true;
  const allWs = navBadge('agents');
  assert.equal(allWs.title, '2 working · 1 waiting on you (across all workspaces)');
  assert.equal(allWs.spoken, ', 2 working, 1 waiting on you, across all workspaces');

  // When status becomes unavailable, both counts clear everywhere.
  wsStub.sessionsError = 'Daemon offline';
  assert.equal(navBadge('agents'), null);
  assert.equal(runningCount(), 0);
});

// ── OT-05.32: Suspended terminal resuming & pending input disposition ───────

test('OT-05.32: delayed first frame + failed reconnect distinguishes accepted vs unsent input and retries without duplicating keystrokes', () => {
  const ctl = new TermResumeController();
  assert.equal(resumeOverlayModel(ctl.snapshot()).visible, false);

  // 1. Suspended terminal begins resuming (status === 'starting').
  ctl.onServerStatus('starting');
  let ov = resumeOverlayModel(ctl.snapshot());
  assert.equal(ov.visible, true);
  assert.equal(ov.headline, 'Resuming session…');
  assert.equal(ov.detail, 'Input held until ready');

  // 2. Wake input accepted on open socket vs subsequent input held while PTY is still starting.
  assert.equal(ctl.recordInput('ls', true).action, 'send');
  assert.equal(ctl.recordInput(' -la\r', false).action, 'hold');
  ov = resumeOverlayModel(ctl.snapshot());
  assert.match(ov.detail, /2 keystrokes accepted/);
  assert.match(ov.detail, /5 buffered keystrokes held/);

  // 3. First frame delayed and reconnect fails before ready.
  ctl.onConnectionFailed('Socket closed');
  ov = resumeOverlayModel(ctl.snapshot());
  assert.equal(ov.phase, 'failed');
  assert.equal(ov.headline, 'Resume interrupted');
  assert.equal(ov.canRetry, true);
  assert.equal(ov.canDiscardUnsent, true);
  assert.match(ov.detail, /2 keystrokes already sent \(won’t repeat on retry\)/);
  assert.match(ov.detail, /5 unsent keystrokes held/);

  // 4. Retry resumes and delivers ONLY the unsent held input ONCE — never duplicates the 2 accepted keystrokes.
  ctl.retry();
  assert.equal(ctl.snapshot().phase, 'resuming');
  assert.equal(ctl.snapshot().acceptedKeystrokes, 2);
  assert.equal(ctl.snapshot().unsentKeystrokes, 5);

  const flushed = ctl.onServerStatus('running');
  assert.deepEqual(flushed, [' -la\r']);
  assert.equal(ctl.snapshot().phase, 'idle');
  assert.equal(ctl.snapshot().unsentKeystrokes, 0);
  assert.equal(ctl.snapshot().acceptedKeystrokes, 7);
  // A follow-up live output frame flushes nothing more (no duplication).
  assert.deepEqual(ctl.onFirstLiveOutput(), []);
});

test('OT-05.32: Terminal.svelte onTermData on dormant terminal enters resuming, holds keystroke, and flushes once on ready status', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const ctl = new TermResumeController();
  const sent: unknown[] = [];
  let connectedCalls = 0;
  const fns = componentFunctions(termUrl, ['onTermData', 'sendResumeChunk', 'flushResumeResult'], {
    readOnly: false,
    terminalReply: () => false,
    dormantView: true,
    exitCode: 0,
    resumeCtl: ctl,
    connect() { connectedCalls++; },
    socketFactory: null,
    inputFrames: (d: string) => [{ type: 'input', data: d }],
    sendJson: (f: unknown) => { sent.push(f); return true; },
    resyncOnInput() {},
    keyLat: null,
  });

  fns.onTermData('hi');
  assert.equal(connectedCalls, 1);
  assert.equal(sent.length, 0, 'keystroke is held until the resumed session is ready');
  assert.equal(ctl.snapshot().phase, 'resuming');
  assert.equal(ctl.snapshot().unsentKeystrokes, 2);

  // Another keystroke while still resuming is also queued.
  fns.onTermData('!');
  assert.equal(ctl.snapshot().unsentKeystrokes, 3);
  assert.equal(sent.length, 0);

  // Ready status flushes queued keystrokes once in order via sendResumeChunk.
  const flushed = ctl.onServerStatus('running', fns.sendResumeChunk);
  fns.flushResumeResult(flushed);
  assert.deepEqual(sent, [{ type: 'input', data: 'hi' }, { type: 'input', data: '!' }]);
});

// ── OT-05.33: Mirrored pane vs fresh session on split ───────────────────────

test('OT-05.33: Split defaults to a fresh picker (never persisted), distinguishes mirror vs independent, and closing one mirror never ends the shared session', () => {
  const a = leaf(sessionRef('s-alpha'));
  const p = leaf(pickerRef('s-alpha'));
  const pickerTree = split('col', a, p);

  assert.equal(isPickerRef(p.ref), true);
  assert.equal(pickerSourceId(p.ref), 's-alpha');
  // Transient picker is stripped on persistence so reload only restores real sessions.
  const stored = storeTree(pickerTree) as { kind: string; session: string };
  assert.equal(stored.kind, 'leaf');
  assert.equal(stored.session, 's-alpha');

  // Resolving picker to a fresh independent session -> different IDs, not mirrored.
  const independentTree = replaceLeafRef(pickerTree, p.key, sessionRef('s-beta'))!;
  assert.deepEqual(leaves(independentTree).map((l) => l.ref.id), ['s-alpha', 's-beta']);
  assert.equal(mirrorInfoForLeaf(independentTree, a.key)?.isMirrored, false);
  assert.equal(mirrorInfoForLeaf(independentTree, p.key)?.isMirrored, false);
  assert.equal(canClosePaneWithoutEndingSession(independentTree, p.key), false);

  // Explicit mirror -> same session ID, both leaves report Mirror 1/2 and 2/2, closing one keeps session alive.
  const mirroredTree = replaceLeafRef(pickerTree, p.key, sessionRef('s-alpha'))!;
  const m1 = mirrorInfoForLeaf(mirroredTree, a.key);
  const m2 = mirrorInfoForLeaf(mirroredTree, p.key);
  assert.equal(m1?.isMirrored, true);
  assert.equal(m1?.paneIndex, 1);
  assert.equal(m1?.totalMirrors, 2);
  assert.equal(m2?.isMirrored, true);
  assert.equal(m2?.paneIndex, 2);
  assert.equal(m2?.totalMirrors, 2);
  assert.equal(canClosePaneWithoutEndingSession(mirroredTree, p.key), true);

  // SplitNode.svelte closeLeafPane: closing a mirrored pane calls ws.closeSplitLeaf and NEVER ws.requestCloseTab.
  const splitNodeUrl = new URL('../src/modules/agents/SplitNode.svelte', import.meta.url);
  const removedKeys: string[] = [];
  const endedSessions: string[] = [];
  const nodeFns = componentFunctions(splitNodeUrl, ['closeLeafPane'], {
    ws: {
      closeSplitLeaf(key: string) { removedKeys.push(key); },
      requestCloseTab(id: string) { endedSessions.push(id); },
    },
  });

  nodeFns.closeLeafPane(p.key, 's-alpha', true);
  assert.deepEqual(removedKeys, [p.key]);
  assert.deepEqual(endedSessions, [], 'closing one mirrored pane must never end the shared session');

  // Closing the sole non-mirrored pane still delegates to ws.requestCloseTab.
  nodeFns.closeLeafPane(a.key, 's-alpha', false);
  assert.deepEqual(endedSessions, ['s-alpha']);
});

test('OT-05.33: SplitLayoutStore splitFocused defaults to fresh picker and mirrorFocused creates a mirror', () => {
  const { layout } = loadSource(new URL('../src/lib/stores/splitLayout.svelte.ts', import.meta.url), {
    '../safeJson.ts': { safeJsonParseArray: () => [], safeJsonParseObject: () => ({}) },
    '../win': { winKey: (k: string) => k },
    './splitLayout': loadSource(new URL('../src/lib/stores/splitLayout.ts', import.meta.url), {
      '../safeJson.ts': { safeJsonParse: (_r: unknown, fb: unknown) => fb },
    }),
  });

  layout.setFocusedSession(sessionRef('s1'));
  // Default split opens a fresh picker pane, NOT a duplicate of s1.
  assert.equal(layout.splitFocused('col'), true);
  let curLeaves = leaves(layout.tree);
  assert.equal(curLeaves.length, 2);
  assert.equal(curLeaves[0].ref.id, 's1');
  assert.equal(isPickerRef(curLeaves[1].ref), true);
  assert.equal(pickerSourceId(curLeaves[1].ref), 's1');

  // Resolving the picker to a new independent session yields two distinct IDs.
  layout.resolveLeaf(curLeaves[1].key, sessionRef('s2'));
  curLeaves = leaves(layout.tree);
  assert.deepEqual(curLeaves.map((l) => l.ref.id), ['s1', 's2']);

  // Explicit mirrorFocused duplicates the focused session s2 into a mirrored pane.
  assert.equal(layout.mirrorFocused('row'), true);
  curLeaves = leaves(layout.tree);
  assert.deepEqual(curLeaves.map((l) => l.ref.id), ['s1', 's2', 's2']);
});

// ── Round 2 Codex Regression Suite (OT-05.06, .28, .30, .31, .32, .33) ──────

test('OT-05.06 (R2): dangerous command with terminating newline prompts in both modes, supports mode switch, cancel, and one confirmed send', async () => {
  const payload = 'sudo example\n';
  for (const bracketedPasteMode of [true, false]) {
    const res = inspectPasteSafety(payload, { bracketedPasteMode });
    assert.equal(res.dangerous, true, `mode=${bracketedPasteMode}`);
    assert.equal(res.needsConfirm, true, `terminating newline must trigger review in mode=${bracketedPasteMode}`);
    assert.equal(res.reason, 'dangerous_command');
    assert.equal(res.lineCount, 1);
  }

  // Exercise Terminal.svelte pasteTextWithGuard across mode switch, cancellation, and one confirmed delivery.
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const delivered: string[] = [];
  const prompts: string[] = [];
  let allow = false;
  const xterm = {
    modes: { bracketedPasteMode: true },
    paste(text: string) { delivered.push(text); },
  };
  const sock = { readyState: 1 };
  const fns = componentFunctions(termUrl, ['pasteTextWithGuard'], {
    readOnly: false,
    term: xterm,
    sessionId: 's-r2',
    sock,
    transformFrame: undefined,
    WebSocket: { OPEN: 1 },
    inspectPasteSafety,
    pasteReviewDialog,
    confirmer: {
      ask: async (_body: string, opts: { title: string }) => {
        prompts.push(opts.title);
        return allow;
      },
    },
  });

  // Bracketed ON: cancel delivers nothing.
  fns.pasteTextWithGuard(payload, xterm, 's-r2', sock, undefined);
  await Promise.resolve();
  assert.equal(prompts.length, 1);
  assert.deepEqual(delivered, []);

  // Switch bracketed OFF: cancel still delivers nothing.
  xterm.modes.bracketedPasteMode = false;
  fns.pasteTextWithGuard(payload, xterm, 's-r2', sock, undefined);
  await Promise.resolve();
  assert.equal(prompts.length, 2);
  assert.deepEqual(delivered, []);

  // Confirm once -> exactly one delivery.
  allow = true;
  fns.pasteTextWithGuard(payload, xterm, 's-r2', sock, undefined);
  await Promise.resolve();
  assert.equal(prompts.length, 3);
  assert.deepEqual(delivered, [payload]);
});

test('OT-05.06 (R2): line and column truncation still surface visible escaped excerpts and coordinates for flagged characters', () => {
  // 1. Line truncation: 4 benign lines followed by a 5th containing U+0003.
  const lineClipped = 'line 1\nline 2\nline 3\nline 4\npayload\x03end';
  for (const bracketedPasteMode of [true, false]) {
    const check = inspectPasteSafety(lineClipped, { bracketedPasteMode });
    assert.equal(check.needsConfirm, true);
    assert.equal(check.hasControlChars, true);
    assert.match(check.preview, /⟨\^C⟩/, `mode=${bracketedPasteMode}: control marker must be visible`);
    assert.match(check.preview, /line 5, col 8/, `mode=${bracketedPasteMode}: location must be visible`);
    assert.match(pasteReviewDialog(check).body, /⟨\^C⟩/);
  }

  // 2. Column truncation: >80 benign chars before a control char, invisible char, or bracketed breakout.
  const pad = 'a'.repeat(95);
  const colCtrl = inspectPasteSafety(`${pad}\x03tail`, { bracketedPasteMode: true });
  assert.equal(colCtrl.needsConfirm, true);
  assert.match(colCtrl.preview, /⟨\^C⟩/);
  assert.match(colCtrl.preview, /line 1, col 96/);

  const colBidi = inspectPasteSafety(`${pad}\u202esecret`, { bracketedPasteMode: false });
  assert.equal(colBidi.needsConfirm, true);
  assert.match(colBidi.preview, /⟨U\+202E⟩/);
  assert.match(colBidi.preview, /line 1, col 96/);

  const colBreak = inspectPasteSafety(`${pad}\x1b[201~rm -rf /`, { bracketedPasteMode: true });
  assert.equal(colBreak.needsConfirm, true);
  assert.match(colBreak.preview, /⟨ESC⟩\[201~/);
  assert.match(colBreak.preview, /line 1, col 96/);
});

test('OT-05.28 (R2): real takeoverAccountability store handles cold PTY without loadedEdits.runtime, distinguishes unavailable evidence vs zero changes, and reads User.display_name/username + actor override', () => {
  const coldSession = mkSession('cold-pty', { title: 'Cold PTY worker', status: 'working' });
  const warmSession = mkSession('warm-pty', { title: 'Warm PTY worker', status: 'idle' });
  const authStub: { me: User | null } = {
    me: {
      id: 'u1',
      username: 'ilavon',
      display_name: 'Itzik Lavon',
      is_root: true,
      disabled: false,
      created_at: '2026-01-01T00:00:00Z',
    },
  };
  const loadedEditsStub: Record<string, unknown> = {}; // NO runtime provider registered (Threads not loaded)!
  const convMap = new Map<string, { transcript: object | null; turns: Turn[]; missed: boolean; error: string | null; unavailable: string | null; liveDraft: string }>();
  convMap.set('warm-pty', {
    transcript: { id: 'warm-pty' },
    turns: [],
    missed: false,
    error: null,
    unavailable: null,
    liveDraft: '',
  });
  const recordedTakeovers: Record<string, unknown> = {};

  const pureMod = loadSource(new URL('../src/lib/stores/takeoverAccountability.ts', import.meta.url), {});
  const storeMod = loadSource(new URL('../src/lib/stores/takeoverAccountability.svelte.ts', import.meta.url), {
    './activity.svelte': { activity: { tasks: () => [], summary: () => null, trail: () => [] } },
    './auth.svelte': { auth: authStub },
    './loadedEdits.svelte': { loadedEdits: loadedEditsStub },
    './transcript.svelte': { transcript: { peek: (id: string) => convMap.get(id) ?? null } },
    './workspace.svelte': {
      ws: {
        statusMap: { 'cold-pty': 'working', 'warm-pty': 'idle' },
        getAnySession: (id: string) => (id === 'cold-pty' ? coldSession : id === 'warm-pty' ? warmSession : null),
        recordTakeover: (id: string, sum: unknown) => { recordedTakeovers[id] = sum; },
        clearTakeover: (id: string) => { delete recordedTakeovers[id]; },
      },
    },
    './takeoverAccountability': pureMod,
  });

  // 1. Cold PTY with NO loadedEdits.runtime registration + interrupted working turn MUST NOT throw!
  const coldSnap = storeMod.takeoverAccountability.preview('cold-pty', { reason: 'handover', now: '2026-12-20T10:00:00Z' });
  assert.ok(coldSnap);
  assert.equal(coldSnap.actor, 'Itzik Lavon', 'reads User.display_name');
  assert.equal(coldSnap.inFlightSummary, 'Agent turn interrupted in progress');
  assert.equal(coldSnap.evidenceAvailable, false, 'cold PTY without transcript must mark evidence unavailable');
  assert.match(coldSnap.evidenceUnavailableReason ?? '', /transcript has not loaded/i);
  const coldBrief = formatAccountabilityBrief(coldSnap);
  assert.match(coldBrief, /unavailable \(session history not loaded\)/);
  assert.doesNotMatch(coldBrief, /Modified files \(actual changes\): none recorded/);

  // 2. Loaded transcript with zero edits explicitly marks evidenceAvailable=true and "none recorded".
  const warmSnap = storeMod.takeoverAccountability.preview('warm-pty', { reason: 'handover', now: '2026-12-20T10:00:00Z' });
  assert.ok(warmSnap);
  assert.equal(warmSnap.evidenceAvailable, true);
  assert.equal(warmSnap.evidenceUnavailableReason, null);
  assert.match(formatAccountabilityBrief(warmSnap), /Modified files \(actual changes\): none recorded/);

  // 3. Username fallback when display_name is blank, 'You' fallback when signed out, and explicit actor override.
  authStub.me = { ...authStub.me!, display_name: '   ' };
  assert.equal(storeMod.takeoverAccountability.preview('cold-pty')?.actor, 'ilavon');
  authStub.me = null;
  assert.equal(storeMod.takeoverAccountability.preview('cold-pty')?.actor, 'You');
  assert.equal(storeMod.takeoverAccountability.preview('cold-pty', { actor: 'On-call Engineer' })?.actor, 'On-call Engineer');
});

test('OT-05.30 (R2): SharedEdits openTurn targets distinct earlier and later turns in the same session, and shows session-only when turn is unavailable', () => {
  clearAllTurnFocus();
  const sharedEditsUrl = new URL('../src/modules/agents/SharedEdits.svelte', import.meta.url);

  const session = mkSession('s-shared', { cwd: '/repo', status: 'idle' });
  const viewsWritten: Array<[string, string]> = [];
  const opened: Session[] = [];
  let closed = 0;

  const fns = componentFunctions(sharedEditsUrl, ['openTurn'], {
    normalizeTurnId,
    requestTurnFocus,
    lsSet: (k: string, v: string) => viewsWritten.push([k, v]),
    onopen: (s: Session) => opened.push(s),
    onclose: () => { closed++; },
  });

  // Conversation containing two edits in different turns of the same session
  // (including a consecutive grouped assistant turn).
  const turns: Turn[] = [
    { id: 'u1', role: 'user', ts: '2026-12-20T09:50:00Z', duration_ms: null, model: null, reasoning_steps: 0, system: [], blocks: [{ kind: 'text', md: 'first' }] },
    { id: 'turn-early', role: 'assistant', ts: '2026-12-20T09:51:00Z', duration_ms: 100, model: null, reasoning_steps: 0, system: [], blocks: [{ kind: 'text', md: 'edit 1' }] },
    { id: 'u2', role: 'user', ts: '2026-12-20T09:55:00Z', duration_ms: null, model: null, reasoning_steps: 0, system: [], blocks: [{ kind: 'text', md: 'second' }] },
    { id: 'turn-mid', role: 'assistant', ts: '2026-12-20T09:56:00Z', duration_ms: 100, model: null, reasoning_steps: 0, system: [], blocks: [{ kind: 'text', md: 'thinking' }] },
    { id: 'turn-late', role: 'assistant', ts: '2026-12-20T09:57:00Z', duration_ms: 100, model: null, reasoning_steps: 0, system: [], blocks: [{ kind: 'text', md: 'edit 2' }] },
  ];
  const groups = groupTurns(turns);

  // 1. Open earlier edit's turn.
  fns.openTurn(session, 'turn-early');
  const reqEarly = peekTurnFocus('s-shared');
  assert.ok(reqEarly);
  assert.equal(reqEarly.turnId, 'turn-early');
  const earlyTarget = resolveTurnFocusTarget(turns, groups, reqEarly.turnId);
  assert.deepEqual(earlyTarget, { turnIndex: 1, renderId: 'turn-early' });
  assert.equal(consumeTurnFocus('s-shared', reqEarly.nonce), true);

  // 2. Open later edit's turn in the SAME session -> resolves to a distinct turn/group!
  fns.openTurn(session, 'turn-late');
  const reqLate = peekTurnFocus('s-shared');
  assert.ok(reqLate);
  assert.equal(reqLate.turnId, 'turn-late');
  const lateTarget = resolveTurnFocusTarget(turns, groups, reqLate.turnId);
  assert.equal(lateTarget?.turnIndex, 4);
  assert.equal(lateTarget?.renderId, 'turn-mid', 'grouped consecutive assistant turn resolves to its rendered group id');
  assert.notEqual(earlyTarget?.renderId, lateTarget?.renderId);
  assert.equal(consumeTurnFocus('s-shared', reqLate.nonce), true);

  // 3. Session-only action when no turn identifier is available does not queue a turn focus or force chat view.
  const viewsBefore = viewsWritten.length;
  fns.openTurn(session, '');
  assert.equal(peekTurnFocus('s-shared'), null);
  assert.equal(viewsWritten.length, viewsBefore);
  assert.equal(opened.length, 3);
  assert.equal(closed, 3);
  clearAllTurnFocus();
});

// Compile a `.svelte.ts` store with the real Svelte 5 compiler + client runtime
// so `$state` and `$derived` getters evaluate reactively in Node tests.
type ClientSignal<T> = { readonly v: T };
type SvelteClientRuntime = Record<string, unknown> & {
  state<T>(initial: T): ClientSignal<T>;
  get<T>(signal: ClientSignal<T>): T;
  set<T>(signal: ClientSignal<T>, value: T): T;
  flush(): void;
  effect_root(run: () => void): () => void;
};
function assertClientRuntime(client: Record<string, unknown>): asserts client is SvelteClientRuntime {
  for (const name of ['state', 'get', 'set', 'flush', 'effect_root']) {
    assert.equal(typeof client[name], 'function', 'Expected Svelte client export ' + name);
  }
}
let cachedSvelteClient: SvelteClientRuntime | null = null;
async function getSvelteClientInternal(): Promise<SvelteClientRuntime> {
  if (!cachedSvelteClient) {
    const client: Record<string, unknown> = await import(
      new URL('../node_modules/svelte/src/internal/client/index.js', import.meta.url).href
    );
    assertClientRuntime(client);
    cachedSvelteClient = client;
  }
  return cachedSvelteClient;
}
function loadRunesSource(
  path: URL,
  svelteInternal: Record<string, unknown>,
  imports: Record<string, unknown>,
  globals: Record<string, unknown> = {},
): Record<string, any> {
  const src = readFileSync(path, 'utf8');
  const esm = ts.transpileModule(src, {
    compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, verbatimModuleSyntax: false },
  }).outputText;
  const compiled = compileModule(esm, {
    filename: fileURLToPath(path).replace(/\.ts$/, '.js'),
    generate: 'client',
    dev: false,
  }).js.code;
  const cjs = ts.transpileModule(compiled, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exports: Record<string, any> = {};
  const storage = new Map<string, string>();
  new Script(cjs, { filename: path.pathname }).runInNewContext({
    exports,
    require: (name: string) => {
      if (name === 'svelte/internal/client') return svelteInternal;
      if (name === 'svelte/internal/disclose-version' || name === 'svelte/internal/flags/async' || name === 'svelte/internal/flags/legacy') return {};
      if (name === '../attention') return loadSource(new URL('../src/lib/attention.ts', import.meta.url), {}, globals);
      if (name === '../loadError') return { loadErrorText: (e: unknown) => String(e) };
      if (name === '../telemetry' || name === './telemetry') return loadSource(new URL('../src/lib/telemetry.ts', import.meta.url), {}, globals);
      if (name in imports) return imports[name];
      throw new Error(`Missing runes fixture import: ${name}`);
    },
    localStorage: {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => void storage.set(k, v),
      removeItem: (k: string) => void storage.delete(k),
    },
    console, setTimeout, clearTimeout, queueMicrotask, structuredClone, URLSearchParams, TextEncoder, TextDecoder,
    ...globals,
  });
  return exports;
}

test('OT-05.31 (R2): real workspace store + navBadge include remote waiting agents in all-workspaces scope, invalidate on remote-only stale refresh, and recover on scope switch or refresh', async () => {
  const svelteInternal = await getSvelteClientInternal();
  const local1 = mkSession('loc-1', { workspace_id: 'ws-1', status: 'working' });
  const local2 = mkSession('loc-2', { workspace_id: 'ws-1', status: 'working' });
  const remoteWait = mkSession('rem-1', { workspace_id: 'ws-2', status: 'idle', prompt_waiting: true });

  let remoteShouldFail = false;
  const wsMod = loadRunesSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), svelteInternal, {
    '../api/client': {
      api: {
        get: async (url: string) => {
          if (url.startsWith('/sessions?archived=false&foreground=true')) {
            if (remoteShouldFail) throw new Error('remote refresh failed');
            return [local1, local2, remoteWait];
          }
          return [];
        },
        post: async () => ({}),
        del: async () => {},
        patch: async () => ({}),
      },
      getToken: () => 'tok',
    },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router: { module: 'agents', parts: ['agents'], go() {}, mayChangeWorkspace: () => true } },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': { confirmer: { ask: async () => false, choose: async () => ({ value: 'cancel', remember: false }) } },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: 'ask' }, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
    './splitLayout.svelte': { layout: { panes: [], focusedIndex: 0, axis: 'col', focusIndex() {}, bindKey() {}, restore() {}, retain() {}, setFocusedSession() {}, replaceSession() {}, persist() {}, splitFocused() { return true; }, addBeside() { return true; }, removeAt() {}, removeKey() {}, resolveLeaf() { return true; } } },
    './splitLayout': { MAX_PANES: 15, LS_PANES: 'p_', keepPane: () => true, parseTabRefs: () => [], sessionRef, storeTabs: () => '[]' },
    '../desktop': { isEmbedded: false },
    './sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch', sessionVerbsApply: () => true },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': {
      applyStatusPatches: (x: unknown) => x,
      canDropExited: () => false,
      patchSessionIn: (x: unknown) => x,
      staleStatusIds: () => [],
      recordSessionChange() {},
      replaySessionChanges: (x: unknown) => x,
      mergeWorkspaceDiscovery: (x: unknown) => x,
    },
    './sessionBuckets': realSessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError() {} },
    '../freshRestart': { respawnChoice: async () => 'save' },
  });

  const { navBadge, runningCount } = loadSource(new URL('../src/lib/navBadge.ts', import.meta.url), {
    './stores/workspace.svelte': { ws: wsMod.ws },
  });

  // Seed workspaces + local sessions + enable all-workspaces scope.
  wsMod.ws.workspaces = [
    { id: 'ws-1', name: 'Alpha', role: 'owner', created_at: '2026-01-01T00:00:00Z' },
    { id: 'ws-2', name: 'Beta', role: 'owner', created_at: '2026-01-01T00:00:00Z' },
  ];
  wsMod.ws.currentId = 'ws-1';
  wsMod.ws.sessions = [local1, local2];
  wsMod.ws.statusMap['loc-1'] = 'working';
  wsMod.ws.statusMap['loc-2'] = 'working';
  wsMod.ws.allWorkspaces = true;

  // 1. Successful all-workspaces load: 2 local working + 1 remote waiting agent.
  await wsMod.ws.refreshOtherSessions();
  assert.equal(wsMod.ws.otherWsStale, false);
  assert.equal(wsMod.ws.workingCount, 2);
  assert.equal(wsMod.ws.needsYouCount, 1, 'remote waiting agent MUST be included in all-workspaces needsYouCount');
  const allBadge = navBadge('agents');
  assert.ok(allBadge);
  assert.equal(allBadge.count, 1);
  assert.equal(allBadge.tone, 'needs');
  assert.equal(allBadge.title, '2 working · 1 waiting on you (across all workspaces)');
  assert.equal(allBadge.spoken, ', 2 working, 1 waiting on you, across all workspaces');
  assert.equal(runningCount(), 2);

  // 2. Fail ONLY the remote refresh while local sessionsError stays null -> stale counts clear!
  remoteShouldFail = true;
  await wsMod.ws.refreshOtherSessions();
  assert.equal(wsMod.ws.sessionsError, null);
  assert.equal(wsMod.ws.otherWsStale, true);
  assert.equal(wsMod.ws.otherWsSessions.length, 1, 'stale rows retained internally');
  assert.equal(navBadge('agents'), null, 'stale remote source must make all-workspaces badge unavailable');
  assert.equal(runningCount(), 0);

  // 3. Switch scope to single workspace -> local badge is healthy again immediately!
  wsMod.ws.allWorkspaces = false;
  const localBadge = navBadge('agents');
  assert.ok(localBadge);
  assert.equal(localBadge.count, 2);
  assert.equal(localBadge.tone, 'working');
  assert.equal(localBadge.title, '2 working (in Alpha)');
  assert.equal(localBadge.spoken, ', 2 working, in Alpha');
  assert.equal(runningCount(), 2);

  // 4. Switch back to all workspaces and recover remote refresh -> full dual badge restores.
  wsMod.ws.allWorkspaces = true;
  assert.equal(navBadge('agents'), null, 'still stale until refresh succeeds');
  remoteShouldFail = false;
  await wsMod.ws.refreshOtherSessions();
  assert.equal(wsMod.ws.otherWsStale, false);
  const recovered = navBadge('agents');
  assert.equal(recovered?.count, 1);
  assert.equal(recovered?.title, '2 working · 1 waiting on you (across all workspaces)');
});

test('OT-05.32 (R2): closing socket at first status frame and partial flush credit only transmitted chars and send each char once across retry', () => {
  const termUrl = new URL('../src/lib/components/Terminal.svelte', import.meta.url);
  const ctl = new TermResumeController();
  const wire: string[] = [];
  const sock = {
    readyState: 2, // WebSocket.CLOSING
    send(raw: string) { wire.push(raw); },
  };
  const fns = componentFunctions(termUrl, ['sendJson', 'sendResumeChunk', 'flushResumeResult'], {
    sock,
    socketFactory: null,
    transformFrame: undefined,
    WebSocket: { OPEN: 1 },
    inputAtGrid: (x: unknown) => x,
    inputFrames: (d: string) => [{ type: 'input', data: d }],
    resyncOnInput() {},
  });

  // 1. Closing socket at first `running` status frame: nothing sent, nothing credited, retry exposed!
  ctl.beginResume(false);
  assert.deepEqual(ctl.recordInput('a', false), { action: 'hold', heldChars: 1, rejectedChars: 0 });
  const flushedWhileClosing = ctl.onServerStatus('running', fns.sendResumeChunk);
  assert.deepEqual(flushedWhileClosing, []);
  assert.equal(wire.length, 0);
  assert.equal(ctl.snapshot().acceptedKeystrokes, 0, 'failed/skipped send must NOT credit keystroke');
  assert.equal(ctl.snapshot().unsentKeystrokes, 1, 'unsent keystroke must stay queued');
  assert.equal(ctl.snapshot().phase, 'failed');
  assert.equal(resumeOverlayModel(ctl.snapshot()).canRetry, true);

  // Subsequent onclose / onConnectionFailed keeps state intact.
  ctl.onConnectionFailed();
  assert.equal(ctl.snapshot().unsentKeystrokes, 1);
  assert.equal(ctl.snapshot().acceptedKeystrokes, 0);

  // Retry with OPEN socket sends 'a' exactly once.
  ctl.retry();
  sock.readyState = 1;
  const flushedOnRetry = ctl.onServerStatus('running', fns.sendResumeChunk);
  assert.deepEqual(flushedOnRetry, ['a']);
  assert.equal(wire.length, 1);
  assert.equal(ctl.snapshot().acceptedKeystrokes, 1);
  assert.equal(ctl.snapshot().unsentKeystrokes, 0);
  assert.equal(ctl.snapshot().phase, 'idle');

  // 2. Partial flush: 3 chunks queued, socket drops after chunk 1 -> chunk 1 credited, chunks 2 & 3 stay queued;
  //    retry transmits ONLY chunks 2 & 3 (exactly 1 send per character across retry).
  const ctl2 = new TermResumeController();
  const transmitted: string[] = [];
  ctl2.beginResume(false);
  ctl2.recordInput('a', false);
  ctl2.recordInput('b', false);
  ctl2.recordInput('c', false);

  let budget = 1;
  const partialSent = ctl2.onServerStatus('running', (chunk) => {
    if (budget <= 0) return false;
    budget--;
    transmitted.push(chunk);
    return true;
  });
  assert.deepEqual(partialSent, ['a']);
  assert.equal(ctl2.snapshot().acceptedKeystrokes, 1);
  assert.equal(ctl2.snapshot().unsentKeystrokes, 2);
  assert.equal(ctl2.snapshot().phase, 'failed');
  assert.equal(resumeOverlayModel(ctl2.snapshot()).canRetry, true);

  ctl2.retry();
  const remainderSent = ctl2.onServerStatus('running', (chunk) => {
    transmitted.push(chunk);
    return true;
  });
  assert.deepEqual(remainderSent, ['b', 'c']);
  assert.deepEqual(transmitted, ['a', 'b', 'c'], 'every character transmitted exactly once across partial flush + retry');
  assert.equal(ctl2.snapshot().acceptedKeystrokes, 3);
  assert.equal(ctl2.snapshot().unsentKeystrokes, 0);
  assert.equal(ctl2.snapshot().phase, 'idle');
});

test('OT-05.32 (R2): queue enforces MAX_HELD_CHARS and MAX_HELD_CHUNKS with visible rejection and preserves every acknowledged char once on retry', () => {
  // 1. Oversized chunk > MAX_HELD_CHARS
  const ctlChars = new TermResumeController();
  ctlChars.beginResume(false);
  assert.equal(ctlChars.recordInput('ok', false).action, 'hold');
  const huge = 'x'.repeat(MAX_HELD_CHARS + 1);
  const resHuge = ctlChars.recordInput(huge, false);
  assert.equal(resHuge.action, 'reject');
  assert.equal(resHuge.heldChars, 0);
  assert.equal(resHuge.rejectedChars, huge.length);
  assert.equal(resHuge.reason, 'char_limit');
  assert.equal(ctlChars.snapshot().unsentKeystrokes, 2);
  assert.equal(ctlChars.snapshot().rejectedKeystrokes, huge.length);
  const ovChars = resumeOverlayModel(ctlChars.snapshot());
  assert.equal(ovChars.tone, 'warning');
  assert.match(ovChars.detail, /not buffered/);

  ctlChars.onConnectionFailed();
  ctlChars.retry();
  const sentChars: string[] = [];
  ctlChars.onServerStatus('running', (c) => { sentChars.push(c); return true; });
  assert.deepEqual(sentChars, ['ok']);

  // 2. Fill MAX_HELD_CHUNKS and add one more key
  const ctlChunks = new TermResumeController();
  ctlChunks.beginResume(false);
  for (let i = 0; i < MAX_HELD_CHUNKS; i++) {
    const r = ctlChunks.recordInput('k', false);
    assert.equal(r.action, 'hold');
    assert.equal(r.heldChars, 1);
  }
  const overflow = ctlChunks.recordInput('Z', false);
  assert.equal(overflow.action, 'reject');
  assert.equal(overflow.heldChars, 0);
  assert.equal(overflow.rejectedChars, 1);
  assert.equal(overflow.reason, 'chunk_limit');
  assert.equal(ctlChunks.snapshot().unsentChunks, MAX_HELD_CHUNKS);
  assert.equal(ctlChunks.snapshot().rejectedKeystrokes, 1);
  assert.match(resumeOverlayModel(ctlChunks.snapshot()).detail, /1 character not buffered/);

  ctlChunks.onConnectionFailed();
  ctlChunks.retry();
  const sentChunks: string[] = [];
  ctlChunks.onServerStatus('running', (c) => { sentChunks.push(c); return true; });
  assert.equal(sentChunks.length, MAX_HELD_CHUNKS);
  assert.equal(sentChunks.join(''), 'k'.repeat(MAX_HELD_CHUNKS));
});

test('OT-05.33 (R2): SplitPickerPane and SplitNode use only public workspace APIs; exercises new, existing, mirror choices and narrow-view close', async () => {
  const svelteInternal = await getSvelteClientInternal();

  // Wire REAL Svelte 5 compiled splitLayout.svelte.ts + workspace.svelte.ts.
  const pureLayout = loadSource(new URL('../src/lib/stores/splitLayout.ts', import.meta.url), {
    '../safeJson.ts': { safeJsonParse: (_r: unknown, fb: unknown) => fb },
  });
  const { layout } = loadRunesSource(new URL('../src/lib/stores/splitLayout.svelte.ts', import.meta.url), svelteInternal, {
    '../safeJson.ts': { safeJsonParseArray: () => [], safeJsonParseObject: () => ({}) },
    '../win': { winKey: (k: string) => k },
    './splitLayout': pureLayout,
  });

  const navRoutes: string[] = [];
  const lsWrites: Array<[string, string]> = [];
  const wsMod = loadRunesSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), svelteInternal, {
    '../api/client': { api: { get: async () => [], post: async () => ({}), del: async () => {}, patch: async () => ({}) }, getToken: () => 'tok' },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router: { module: 'agents', parts: ['agents'], go: (r: string) => navRoutes.push(r), mayChangeWorkspace: () => true } },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': { confirmer: { ask: async () => false, choose: async () => ({ value: 'cancel', remember: false }) } },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: 'ask' }, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet: (k: string, v: string) => lsWrites.push([k, v]), lsRemove() {} },
    './splitLayout.svelte': { layout },
    './splitLayout': pureLayout,
    '../desktop': { isEmbedded: false },
    './sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch', sessionVerbsApply: () => true },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': { applyStatusPatches: (x: unknown) => x, canDropExited: () => false, patchSessionIn: (x: unknown) => x, staleStatusIds: () => [], recordSessionChange() {}, replaySessionChanges: (x: unknown) => x, mergeWorkspaceDiscovery: (x: unknown) => x },
    './sessionBuckets': realSessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError() {} },
    '../freshRestart': { respawnChoice: async () => 'save' },
  });

  const sAlpha = mkSession('s-alpha');
  const sBeta = mkSession('s-beta');
  const sGamma = mkSession('s-gamma');
  wsMod.ws.sessions = [sAlpha, sBeta, sGamma];
  wsMod.ws.openSession('s-alpha');
  assert.deepEqual([...wsMod.ws.panes], ['s-alpha']);

  const uiStub = { newSessionOpen: false };
  const closeTabCalls: string[] = [];
  const origRequestClose = wsMod.ws.requestCloseTab.bind(wsMod.ws);
  wsMod.ws.requestCloseTab = async (id: string) => { closeTabCalls.push(id); return origRequestClose(id); };

  // 1. Existing choice via SplitPickerPane.openExisting -> independent session IDs.
  wsMod.ws.split('col', 'fresh');
  const picker1 = layout.leaves[1];
  assert.equal(isPickerRef(picker1.ref), true);
  const picker1Fns = componentFunctions(new URL('../src/modules/agents/SplitPickerPane.svelte', import.meta.url), ['openExisting', 'openMirror', 'openNewIndependent'], {
    paneKey: picker1.key,
    sourceId: 's-alpha',
    onfocus() {},
    layout,
    ui: uiStub,
    ws: wsMod.ws,
  });
  picker1Fns.openExisting(sBeta);
  assert.deepEqual([...wsMod.ws.panes], ['s-alpha', 's-beta']);
  assert.ok(wsMod.ws.openTabs.includes('s-beta'));
  assert.equal(mirrorInfoForLeaf(layout.tree, layout.leaves[1].key)?.isMirrored, false);

  // 2. Mirror choice via SplitPickerPane.openMirror -> shared session ID with 1/2 & 2/2 mirror badges.
  wsMod.ws.split('col', 'fresh');
  const picker2 = layout.leaves[2];
  const picker2Fns = componentFunctions(new URL('../src/modules/agents/SplitPickerPane.svelte', import.meta.url), ['openMirror'], {
    paneKey: picker2.key,
    sourceId: 's-beta',
    ws: wsMod.ws,
  });
  picker2Fns.openMirror();
  assert.deepEqual([...wsMod.ws.panes], ['s-alpha', 's-beta', 's-beta']);
  const mirrorLeaf = layout.leaves[2];
  assert.equal(mirrorInfoForLeaf(layout.tree, mirrorLeaf.key)?.isMirrored, true);
  assert.equal(mirrorInfoForLeaf(layout.tree, mirrorLeaf.key)?.totalMirrors, 2);

  // 3. Narrow-view close on focused mirrored leaf closes ONLY that leaf, preserving shared session s-beta.
  const narrowVisibleLeaf = layout.leaves[layout.focusedIndex];
  assert.equal(narrowVisibleLeaf.key, mirrorLeaf.key);
  const paneOnly = canClosePaneWithoutEndingSession(layout.tree, narrowVisibleLeaf.key);
  assert.equal(paneOnly, true);
  const nodeFns = componentFunctions(new URL('../src/modules/agents/SplitNode.svelte', import.meta.url), ['closeLeafPane'], {
    ws: wsMod.ws,
  });
  nodeFns.closeLeafPane(narrowVisibleLeaf.key, narrowVisibleLeaf.ref.id, paneOnly);
  assert.deepEqual([...wsMod.ws.panes], ['s-alpha', 's-beta']);
  assert.deepEqual(closeTabCalls, [], 'closing mirrored pane in narrow view must NEVER end shared session');
  assert.ok(wsMod.ws.openTabs.includes('s-beta'));

  // 4. New independent choice via SplitPickerPane.openNewIndependent + creating/opening s-gamma -> 3 distinct IDs.
  wsMod.ws.split('col', 'fresh');
  const picker3 = layout.leaves[2];
  const picker3Fns = componentFunctions(new URL('../src/modules/agents/SplitPickerPane.svelte', import.meta.url), ['openNewIndependent'], {
    paneKey: picker3.key,
    sourceId: 's-beta',
    onfocus() {},
    layout,
    ui: uiStub,
    ws: wsMod.ws,
  });
  picker3Fns.openNewIndependent();
  assert.equal(uiStub.newSessionOpen, true);
  assert.equal(layout.focusedLeaf?.key, picker3.key);
  wsMod.ws.openSession('s-gamma');
  assert.deepEqual([...wsMod.ws.panes], ['s-alpha', 's-beta', 's-gamma']);
  assert.ok(lsWrites.length > 0, 'tab persistence ran through public workspace operations');
});

test('OT-05.06 (R2-fix): leading-space dangerous command on line 1 and clipped line 5 prompts in both modes, reveals command text, cancels cleanly, and delivers once on confirm', async () => {
  const indentedLine1 = ' sudo example\n';
  const indentedLine5 = 'line1\nline2\nline3\nline4\n  sudo example\n';

  for (const bracketedPasteMode of [true, false]) {
    const c1 = inspectPasteSafety(indentedLine1, { bracketedPasteMode });
    assert.equal(c1.dangerous, true, `indented line 1 must be flagged dangerous (bracketed=${bracketedPasteMode})`);
    assert.equal(c1.needsConfirm, true, `indented line 1 must prompt (bracketed=${bracketedPasteMode})`);
    assert.equal(c1.reason, 'dangerous_command');
    assert.match(c1.preview, /sudo example/, 'preview must expose the indented command on line 1');

    const c5 = inspectPasteSafety(indentedLine5, { bracketedPasteMode });
    assert.equal(c5.dangerous, true, `indented line 5 must be flagged dangerous (bracketed=${bracketedPasteMode})`);
    assert.equal(c5.needsConfirm, true, `indented line 5 must prompt (bracketed=${bracketedPasteMode})`);
    assert.equal(c5.reason, 'dangerous_command');
    assert.match(c5.preview, /Flagged at line 5, col 3:/, 'clipped indented line 5 must include flagged coordinates');
    assert.match(c5.preview, /sudo example/, 'clipped indented line 5 must visibly show sudo example');
    assert.match(pasteReviewDialog(c5).body, /sudo example/);
  }

  // Exercise Terminal.svelte's real pasteTextWithGuard: cancel delivers 0, confirm delivers once.
  for (const payload of [indentedLine1, indentedLine5]) {
    for (const bracketedPasteMode of [true, false]) {
      const pasted: string[] = [];
      const prompts: Array<{ body: string; opts: Record<string, unknown> }> = [];
      let confirmResult = false;
      const xterm = { modes: { bracketedPasteMode }, paste: (s: string) => pasted.push(s) };
      const sock = { readyState: 1 };
      const fn = componentFunctions(new URL('../src/lib/components/Terminal.svelte', import.meta.url), ['pasteTextWithGuard'], {
        readOnly: false,
        term: xterm,
        sessionId: 's1',
        sock,
        transformFrame: undefined,
        WebSocket: { OPEN: 1 },
        inspectPasteSafety,
        pasteReviewDialog,
        confirmer: {
          ask: async (body: string, opts: Record<string, unknown>) => {
            prompts.push({ body, opts });
            return confirmResult;
          },
        },
      });
      await fn.pasteTextWithGuard(payload, xterm, 's1', sock, undefined);
      assert.equal(prompts.length, 1);
      assert.match(prompts[0].body, /sudo example/);
      assert.equal(pasted.length, 0, 'cancel must not deliver');

      confirmResult = true;
      await fn.pasteTextWithGuard(payload, xterm, 's1', sock, undefined);
      assert.equal(prompts.length, 2);
      assert.deepEqual(pasted, [payload], 'confirm must deliver payload exactly once');
    }
  }
});

test('OT-05.28 (R2-fix): cold vs loaded takeover across working → idle → archive uses unavailable wording and current idle status instead of fake zeros or working copy', async () => {
  const svelteInternal = await getSvelteClientInternal();
  const pureLayout = loadSource(new URL('../src/lib/stores/splitLayout.ts', import.meta.url), {
    '../safeJson.ts': { safeJsonParse: (_r: unknown, fb: unknown) => fb },
  });
  const { layout } = loadRunesSource(new URL('../src/lib/stores/splitLayout.svelte.ts', import.meta.url), svelteInternal, {
    '../safeJson.ts': { safeJsonParseArray: () => [], safeJsonParseObject: () => ({}) },
    '../win': { winKey: (k: string) => k },
    './splitLayout': pureLayout,
  });

  const confirmCalls: Array<{ body: string; opts: Record<string, unknown> }> = [];
  const wsMod = loadRunesSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), svelteInternal, {
    '../api/client': {
      api: {
        get: async () => [],
        post: async () => ({ ...mkSession('s-cold', { status: 'idle' }), archived: true }),
        del: async () => {},
        patch: async () => ({}),
      },
      getToken: () => 'tok',
    },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router: { module: 'agents', parts: ['agents'], go() {}, mayChangeWorkspace: () => true } },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': {
      confirmer: {
        ask: async (body: string, opts: Record<string, unknown>) => {
          confirmCalls.push({ body, opts });
          return false;
        },
        choose: async () => ({ value: 'cancel', remember: false }),
      },
    },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: 'ask' }, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
    './splitLayout.svelte': { layout },
    './splitLayout': pureLayout,
    '../desktop': { isEmbedded: false },
    './sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch', sessionVerbsApply: () => true },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': { applyStatusPatches: (x: unknown) => x, canDropExited: () => false, patchSessionIn: (x: unknown) => x, staleStatusIds: () => [], recordSessionChange() {}, replaySessionChanges: (x: unknown) => x, mergeWorkspaceDiscovery: (x: unknown) => x },
    './sessionBuckets': realSessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError() {} },
    '../freshRestart': { respawnChoice: async () => 'save' },
  });

  // 1. Cold PTY (no loaded transcript) taken over while working, then drops to idle, then user requests archive.
  const coldSession = mkSession('s-cold', { status: 'working' });
  coldSession.title = 'Cold PTY Agent';
  wsMod.ws.sessions = [coldSession];
  wsMod.ws.statusMap['s-cold'] = 'working';
  const coldSnap = buildTakeoverSnapshot({
    session: coldSession,
    liveStatus: 'working',
    actor: 'Dana',
    reason: 'manual_takeover',
    turns: undefined,
    evidenceAvailable: false,
    evidenceUnavailableReason: 'Session history has not loaded yet.',
  });
  const coldSummary = toWorkspaceTakeoverSummary(coldSnap);
  assert.equal(coldSummary.evidenceAvailable, false, 'compact summary must preserve evidenceAvailable=false');
  wsMod.ws.recordTakeover('s-cold', coldSummary);

  // Transition working -> idle before archiving.
  wsMod.ws.statusMap['s-cold'] = 'idle';
  coldSession.status = 'idle';
  const archivedCold = await wsMod.ws.requestArchive('s-cold');
  assert.equal(archivedCold, false);
  assert.equal(confirmCalls.length, 1);
  assert.equal(confirmCalls[0].opts.title, 'Archive taken-over session?');
  assert.match(confirmCalls[0].body, /is currently idle/, 'archive dialog must report current idle status');
  assert.doesNotMatch(confirmCalls[0].body, /working right now/i, 'idle session must never claim it is working right now');
  assert.match(confirmCalls[0].body, /history unavailable/i, 'unloaded transcript must report unavailable history');
  assert.doesNotMatch(confirmCalls[0].body, /0 modified|0 unapplied/, 'unloaded transcript must never display fake zero counts');

  // 2. Loaded PTY with confirmed zero edits, working -> idle -> archive.
  const loadedSession = mkSession('s-loaded', { status: 'working' });
  loadedSession.title = 'Loaded PTY Agent';
  wsMod.ws.sessions = [coldSession, loadedSession];
  wsMod.ws.statusMap['s-loaded'] = 'working';
  const loadedSnap = buildTakeoverSnapshot({
    session: loadedSession,
    liveStatus: 'working',
    actor: 'Dana',
    reason: 'manual_takeover',
    turns: [],
    evidenceAvailable: true,
  });
  const loadedSummary = toWorkspaceTakeoverSummary(loadedSnap);
  assert.equal(loadedSummary.evidenceAvailable, true);
  wsMod.ws.recordTakeover('s-loaded', loadedSummary);

  wsMod.ws.statusMap['s-loaded'] = 'idle';
  loadedSession.status = 'idle';
  await wsMod.ws.requestArchive('s-loaded');
  assert.equal(confirmCalls.length, 2);
  assert.equal(confirmCalls[1].opts.title, 'Archive taken-over session?');
  assert.match(confirmCalls[1].body, /is currently idle/);
  assert.doesNotMatch(confirmCalls[1].body, /working right now/i);
  assert.match(confirmCalls[1].body, /0 pending, 0 modified, 0 unapplied/, 'loaded zero-edit history reports confirmed zero counts');
});

test('OT-05.30 (R2-fix): structured runtime thread pane consumes SharedEdits turn focus for two distinct turns, expands folded work & window, focuses each turn, and retains session-only fallback', async () => {
  clearAllTurnFocus();
  const svelteInternal = await getSvelteClientInternal();
  const now = Date.parse('2026-06-01T12:00:00Z');
  const createdAt = new Date(now - 60 * 60_000).toISOString();
  const threadA: Session = { ...mkSession('rt-a', { status: 'idle' }), title: 'Thread A', created_at: createdAt, cwd: '/repo', meta: { runtime: 'structured' } };
  const threadB: Session = { ...mkSession('rt-b', { status: 'idle' }), title: 'Thread B', created_at: createdAt, cwd: '/repo', meta: { runtime: 'structured' } };

  const mkFileChange = (id: string, turnId: string, minsAgo: number, diff: string): TurnItem => ({
    id,
    turn_id: turnId,
    type: 'file_change',
    status: 'completed',
    file_name: '/repo/shared.ts',
    diff_str: diff,
    updated_at: new Date(now - minsAgo * 60_000).toISOString(),
    completed_at: new Date(now - minsAgo * 60_000).toISOString(),
  } as TurnItem);

  const itemsA: TurnItem[] = [
    { id: 'u1', turn_id: 'turn-early', type: 'user_message', status: 'completed', text: 'First edit', updated_at: new Date(now - 10 * 60_000).toISOString() } as TurnItem,
    mkFileChange('fc-early', 'turn-early', 9, '--- a/shared.ts\n+++ b/shared.ts\n@@ -1,2 +1,2 @@\n-a\n+a1\n keep\n'),
    { id: 'a1', turn_id: 'turn-early', type: 'assistant_message', status: 'completed', text: 'Done early', streaming: false, updated_at: new Date(now - 8 * 60_000).toISOString() } as TurnItem,
    { id: 'u2', turn_id: 'turn-late', type: 'user_message', status: 'completed', text: 'Second edit', updated_at: new Date(now - 3 * 60_000).toISOString() } as TurnItem,
    mkFileChange('fc-late', 'turn-late', 2, '--- a/shared.ts\n+++ b/shared.ts\n@@ -1,2 +1,2 @@\n-a1\n+a2\n keep\n'),
    { id: 'a2', turn_id: 'turn-late', type: 'assistant_message', status: 'completed', text: 'Done late', streaming: false, updated_at: new Date(now - 1 * 60_000).toISOString() } as TurnItem,
  ];
  const itemsB: TurnItem[] = [
    mkFileChange('fc-b', 'turn-b1', 4, '--- a/shared.ts\n+++ b/shared.ts\n@@ -1,2 +1,2 @@\n-a\n+b1\n keep\n'),
  ];
  const turnsA = [
    { id: 'turn-early', ordinal: 1, status: 'completed' },
    { id: 'turn-late', ordinal: 2, status: 'completed' },
  ] as never[];

  // Confirm SharedEdits sees both threads and both distinct turns on Thread A within 15 minutes.
  const overlap = sharedEdits(
    [{ session: threadA, stale: false }, { session: threadB, stale: false }],
    [{ workspace_id: 'w1', path: '/repo' }],
    { runtime: (id) => (id === 'rt-a' ? itemsA : itemsB) },
    now,
  );
  assert.equal(overlap.shared.length, 1);
  const ownerA = overlap.shared[0].owners.find((o) => o.session.id === 'rt-a')!;
  assert.deepEqual(ownerA.edits.map((e) => e.turn), ['turn-early', 'turn-late']);

  const rowsA = timelineRows(itemsA, turnsA);
  const earlyTarget = resolveRuntimeTurnFocusTarget(rowsA, 'turn-early');
  const lateTarget = resolveRuntimeTurnFocusTarget(rowsA, 'turn-late');
  assert.ok(earlyTarget && lateTarget);
  assert.notEqual(earlyTarget.rowKey, lateTarget.rowKey, 'earlier and later turns resolve to distinct work rows');

  // Build fake DOM elements for both work rows (each with a folded <details class="rf">).
  const makeNode = (selector: string) => {
    const details = { open: false };
    const attrs = new Map<string, string>();
    const node = {
      selector,
      dataset: {} as Record<string, string>,
      scrolled: 0,
      focused: 0,
      details,
      querySelectorAll: (q: string) => (q.includes('details') ? [details] : []),
      scrollIntoView() { this.scrolled++; },
      hasAttribute: (k: string) => attrs.has(k),
      setAttribute: (k: string, v: string) => attrs.set(k, v),
      focus() { this.focused++; },
    };
    return node;
  };
  const earlyEl = makeNode(earlyTarget.selector);
  const lateEl = makeNode(lateTarget.selector);
  const allNodes = [earlyEl, lateEl];
  const fakeStreamEl = {
    querySelector: (sel: string) => allNodes.find((n) => n.selector === sel) ?? null,
    querySelectorAll: (sel: string) => (sel === '[data-turn-focused="true"]' ? allNodes.filter((n) => n.dataset.turnFocused === 'true') : []),
  } as unknown as HTMLElement;

  // Drive SharedEdits.openTurn for earlier edit BEFORE rows arrive (simulating opening AgentsThreadPane).
  const opened: string[] = [];
  const seFns = componentFunctions(new URL('../src/modules/agents/SharedEdits.svelte', import.meta.url), ['openTurn'], {
    normalizeTurnId,
    requestTurnFocus,
    lsSet: () => { throw new Error('structured thread must not flip PTY chat view'); },
    onopen: (s: Session) => opened.push(s.id),
    onclose: () => {},
  });
  seFns.openTurn(threadA, 'turn-early');
  assert.deepEqual(opened, ['rt-a']);
  assert.equal(peekTurnFocus('rt-a')?.turnId, 'turn-early');

  // Load REAL Svelte-5-compiled runtimeTurnFocus.svelte.ts and mount with reactive projection/rows.
  const turnFocusMod = await import('../src/lib/turnFocus.ts');
  const rtFocusMod = loadRunesSource(new URL('../src/modules/threads/runtime/runtimeTurnFocus.svelte.ts', import.meta.url), svelteInternal, {
    svelte: { tick: () => Promise.resolve() },
    '../../../lib/turnFocus': turnFocusMod,
    './runtimeTurnFocus': { resolveRuntimeTurnFocusTarget, focusRuntimeTurnElement },
  });

  const choices = new Map<string, boolean>();
  const revealed: Array<{ rowIndex: number; rowKey: string }> = [];
  let loadOlderCalls = 0;
  let projSignal = svelteInternal.state<{ hasOlder: boolean } | null>(null);
  let rowsSignal = svelteInternal.state<typeof rowsA>([]);
  let loadingOlderSignal = svelteInternal.state(false);
  let ctl!: ReturnType<typeof rtFocusMod.runtimeTurnFocus>;

  const teardown = svelteInternal.effect_root(() => {
    ctl = rtFocusMod.runtimeTurnFocus({
      get sessionId() { return 'rt-a'; },
      get projection() { return svelteInternal.get(projSignal); },
      get rows() { return svelteInternal.get(rowsSignal); },
      get loadingOlder() { return svelteInternal.get(loadingOlderSignal); },
      get streamEl() { return fakeStreamEl; },
      rowChoices: () => choices,
      reveal: (rowIndex: number, target: { rowKey: string }) => revealed.push({ rowIndex, rowKey: target.rowKey }),
      loadOlder: () => { loadOlderCalls++; },
    });
  });

  try {
    svelteInternal.flush();
    // Projection not ready yet: pending request MUST wait instead of dropping!
    assert.equal(peekTurnFocus('rt-a')?.turnId, 'turn-early');

    // Projection and rows arrive: controller consumes request, expands fold & window, and focuses turn-early.
    svelteInternal.set(projSignal, { hasOlder: false });
    svelteInternal.set(rowsSignal, rowsA);
    svelteInternal.flush();
    await Promise.resolve();

    assert.equal(peekTurnFocus('rt-a'), null, 'pending focus request consumed once rows ready');
    assert.equal(ctl.focusedRowKey, earlyTarget.rowKey);
    assert.equal(choices.get(earlyTarget.workFoldKey!), true, 'folded work stretch marked open');
    assert.equal(earlyEl.details.open, true, 'DOM details opened');
    assert.equal(earlyEl.dataset.turnFocused, 'true');
    assert.equal(earlyEl.scrolled, 1);
    assert.equal(earlyEl.focused, 1);
    assert.equal(revealed.at(-1)?.rowKey, earlyTarget.rowKey);

    // Choose the later edit from the SAME thread -> moves focus to turn-late!
    seFns.openTurn(threadA, 'turn-late');
    svelteInternal.flush();
    await Promise.resolve();

    assert.equal(peekTurnFocus('rt-a'), null);
    assert.equal(ctl.focusedRowKey, lateTarget.rowKey);
    assert.equal(lateEl.details.open, true);
    assert.equal(lateEl.dataset.turnFocused, 'true');
    assert.equal(earlyEl.dataset.turnFocused, undefined, 'previous turn highlight cleared');
    assert.equal(lateEl.focused, 1);
    assert.equal(revealed.at(-1)?.rowKey, lateTarget.rowKey);

    // Missing turn ID triggers loadOlder when hasOlder=true, then falls back cleanly to session-only when exhausted.
    svelteInternal.set(projSignal, { hasOlder: true });
    svelteInternal.flush();
    seFns.openTurn(threadA, 'turn-does-not-exist');
    svelteInternal.flush();
    assert.equal(loadOlderCalls, 1, 'attempts loading older page when turn not yet in loaded rows');
    svelteInternal.set(projSignal, { hasOlder: false });
    svelteInternal.flush();
    assert.equal(peekTurnFocus('rt-a'), null, 'missing turn ID clears cleanly after history exhausted');

    // Empty/undefined turn ID uses session-only fallback without enqueuing focus.
    seFns.openTurn(threadA, null);
    assert.equal(peekTurnFocus('rt-a'), null);
  } finally {
    teardown();
    clearAllTurnFocus();
  }
});

test('OT-05.32 (R2-fix A): refused wake (starting → reconnectable/exited) keeps failed-resume overlay above exit hint; retry delivers held input once and discard delivers none', () => {
  const driveRefusedWake = (refuseStatus: 'reconnectable' | 'exited') => {
    let resumeSnap = new TermResumeController().snapshot();
    const resumeCtl = new TermResumeController((next) => { resumeSnap = next; });
    const sentFrames: Array<Record<string, unknown>> = [];
    let connectCalls = 0;

    const ctx = componentFunctions(
      new URL('../src/lib/components/Terminal.svelte', import.meta.url),
      ['onTermData', 'sendResumeChunk', 'flushResumeResult', 'retryResume', 'discardUnsentResumeInput'],
      {
        readOnly: false,
        dormantView: true,
        exitCode: 0,
        socketFactory: null,
        resumeCtl,
        terminalReply,
        inputFrames: (data: string) => [{ type: 'input', data }],
        sendJson: (frame: Record<string, unknown>) => { sentFrames.push(frame); return true; },
        connect: () => { connectCalls++; },
        resetRetries: () => {},
        resyncOnInput: () => {},
      },
    );

    // 1. User types 'a' into suspended tile -> wakes and holds 'a'.
    ctx.onTermData('a');
    assert.equal(connectCalls, 1);
    assert.equal(sentFrames.length, 0);
    assert.equal(resumeSnap.phase, 'resuming');
    assert.equal(resumeSnap.unsentKeystrokes, 1);

    // 2. Server reports starting, then refuses wake (leaving session reconnectable/exited -> Terminal sets exitCode=0).
    ctx.flushResumeResult(resumeCtl.onServerStatus('starting', ctx.sendResumeChunk));
    ctx.exitCode = 0;
    ctx.flushResumeResult(resumeCtl.onServerStatus(refuseStatus, ctx.sendResumeChunk));

    const overlay = resumeOverlayModel(resumeSnap);
    // Exact Terminal.svelte template precedence condition:
    const failedResumeWinsOverExit = overlay.visible && (overlay.phase === 'failed' || ctx.exitCode === null);
    assert.equal(failedResumeWinsOverExit, true, `failed resume overlay must take precedence over exitCode=${ctx.exitCode}`);
    assert.equal(overlay.canRetry, true);
    assert.equal(overlay.canDiscardUnsent, true);
    assert.match(overlay.detail, /1 unsent keystroke held/);
    assert.equal(sentFrames.length, 0);
    return { ctx, resumeCtl, getSnap: () => resumeSnap, sentFrames, getConnects: () => connectCalls };
  };

  // Branch 1: Retry after refused wake (reconnectable) -> delivers 'a' exactly once when ready.
  const retryCase = driveRefusedWake('reconnectable');
  retryCase.ctx.retryResume();
  assert.equal(retryCase.getConnects(), 2);
  assert.equal(retryCase.ctx.exitCode, null);
  retryCase.ctx.flushResumeResult(retryCase.resumeCtl.onServerStatus('running', retryCase.ctx.sendResumeChunk));
  retryCase.ctx.flushResumeResult(retryCase.resumeCtl.onFirstLiveOutput(retryCase.ctx.sendResumeChunk));
  assert.deepEqual(retryCase.sentFrames, [{ type: 'input', data: 'a' }], 'retry must deliver held keystroke exactly once');

  // Branch 2: Discard after refused wake (exited) -> delivers ZERO held keystrokes on subsequent retry.
  const discardCase = driveRefusedWake('exited');
  discardCase.ctx.discardUnsentResumeInput();
  assert.equal(discardCase.getSnap().unsentKeystrokes, 0);
  assert.equal(resumeOverlayModel(discardCase.getSnap()).canDiscardUnsent, false);
  discardCase.ctx.retryResume();
  discardCase.ctx.flushResumeResult(discardCase.resumeCtl.onServerStatus('running', discardCase.ctx.sendResumeChunk));
  assert.deepEqual(discardCase.sentFrames, [], 'discard must prevent any held input from ever being sent');
});

test('OT-05.32 (R2-fix B): typing a, Shift+Enter during CONNECTING, and phone shortcut before ready keep exact order across failed reconnect and deliver once after retry', () => {
  let resumeSnap = new TermResumeController().snapshot();
  const resumeCtl = new TermResumeController((next) => { resumeSnap = next; });
  const sent: string[] = [];
  let socketOpen = false;
  let connectCalls = 0;

  const ctx = componentFunctions(
    new URL('../src/lib/components/Terminal.svelte', import.meta.url),
    ['onTermData', 'termKeyHandler', 'sendSeqToTerm', 'sendResumeChunk', 'flushResumeResult', 'retryResume'],
    {
      readOnly: false,
      dormantView: true,
      exitCode: 0,
      socketFactory: null,
      resumeCtl,
      terminalReply,
      noteTerminalKey: () => {},
      optionMetaHintDeps: {},
      term: { hasSelection: () => false },
      inputFrames: (data: string) => [{ type: 'input', data }],
      sendJson: (frame: { type: string; data: string }) => {
        if (!socketOpen) return false;
        sent.push(frame.data);
        return true;
      },
      connect: () => { connectCalls++; },
      resetRetries: () => {},
      resyncOnInput: () => {},
    },
  );

  // 1. Type 'a' into suspended tile -> replacement socket is CONNECTING (socketOpen=false).
  ctx.onTermData('a');
  assert.equal(connectCalls, 1);
  assert.deepEqual(sent, []);

  // 2. Press Shift+Enter while replacement socket is CONNECTING.
  let prevented = false;
  let stopped = false;
  const shiftEnterHandled = ctx.termKeyHandler({
    type: 'keydown',
    key: 'Enter',
    shiftKey: true,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    isComposing: false,
    keyCode: 13,
    preventDefault: () => { prevented = true; },
    stopPropagation: () => { stopped = true; },
  });
  assert.equal(shiftEnterHandled, false);
  assert.equal(prevented, true);
  assert.equal(stopped, true);
  assert.deepEqual(sent, [], 'Shift+Enter must not be dropped or sent while CONNECTING');

  // 3. Replacement socket opens BEFORE server readiness; tap a phone accessory shortcut (Ctrl+C).
  socketOpen = true;
  ctx.sendSeqToTerm('\x03');
  assert.deepEqual(sent, [], 'phone shortcut must queue behind held input rather than jumping ahead before readiness');

  // 4. Reconnect fails before readiness -> all 3 inputs remain held in exact order.
  resumeCtl.onConnectionFailed('socket closed before ready');
  assert.equal(resumeSnap.phase, 'failed');
  assert.equal(resumeSnap.unsentChunks, 3);
  assert.equal(resumeSnap.unsentKeystrokes, 4); // 'a' (1) + '\x1b\r' (2) + '\x03' (1)
  assert.equal(resumeSnap.acceptedKeystrokes, 0);

  // 5. Retry succeeds -> delivers ['a', '\x1b\r', '\x03'] in exact original order, exactly once.
  ctx.retryResume();
  ctx.flushResumeResult(resumeCtl.onServerStatus('running', ctx.sendResumeChunk));
  ctx.flushResumeResult(resumeCtl.onFirstLiveOutput(ctx.sendResumeChunk));
  assert.deepEqual(sent, ['a', '\x1b\r', '\x03'], 'held typing, Shift+Enter, and phone shortcut deliver in original order once');
  assert.equal(resumeSnap.phase, 'idle');
  assert.equal(resumeSnap.unsentKeystrokes, 0);
});

test('OT-05.32 (R2-fix C): failed parent-driven Restart session on non-resumable exited agent keeps exit UI retryable with old socket open and succeeds on retry', async () => {
  const svelteInternal = await getSvelteClientInternal();
  const pureLayout = loadSource(new URL('../src/lib/stores/splitLayout.ts', import.meta.url), {
    '../safeJson.ts': { safeJsonParse: (_r: unknown, fb: unknown) => fb },
  });
  const { layout } = loadRunesSource(new URL('../src/lib/stores/splitLayout.svelte.ts', import.meta.url), svelteInternal, {
    '../safeJson.ts': { safeJsonParseArray: () => [], safeJsonParseObject: () => ({}) },
    '../win': { winKey: (k: string) => k },
    './splitLayout': pureLayout,
  });

  let restartAttempts = 0;
  const toastErrors: string[] = [];
  const wsMod = loadRunesSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), svelteInternal, {
    '../api/client': {
      api: {
        get: async () => [],
        post: async (url: string) => {
          if (url.endsWith('/restart')) {
            restartAttempts++;
            if (restartAttempts === 1) throw new Error('daemon refused restart');
            return mkSession('s-dead', { status: 'running' });
          }
          return {};
        },
        del: async () => {},
        patch: async () => ({}),
      },
      getToken: () => 'tok',
    },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router: { module: 'agents', parts: ['agents'], go() {}, mayChangeWorkspace: () => true } },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': { confirmer: { ask: async () => true, choose: async () => ({ value: 'cancel', remember: false }) } },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: 'ask' }, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
    './splitLayout.svelte': { layout },
    './splitLayout': pureLayout,
    '../desktop': { isEmbedded: false },
    './sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch', sessionVerbsApply: () => true },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': { applyStatusPatches: (x: unknown) => x, canDropExited: () => false, patchSessionIn: (x: unknown) => x, staleStatusIds: () => [], recordSessionChange() {}, replaySessionChanges: (x: unknown) => x, mergeWorkspaceDiscovery: (x: unknown) => x },
    './sessionBuckets': realSessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError: (title: string) => toastErrors.push(title) },
    '../freshRestart': { respawnChoice: async () => 'save' },
  });

  const deadSession = mkSession('s-dead', { status: 'exited' });
  wsMod.ws.sessions = [deadSession];
  wsMod.ws.statusMap['s-dead'] = 'exited';

  const resumeCtl = new TermResumeController();
  let connectCalls = 0;
  let lastRestartPromise: Promise<boolean> | null = null;
  const ctx = componentFunctions(
    new URL('../src/lib/components/Terminal.svelte', import.meta.url),
    ['triggerSuspendedResume'],
    {
      resumeCtl,
      exitCode: 1,
      dormantView: false,
      onrestart: () => {
        lastRestartPromise = wsMod.ws.requestRestart('s-dead');
        return lastRestartPromise;
      },
      connect: () => { connectCalls++; },
    },
  );

  // 1. User clicks "Restart session" on non-resumable exited agent; POST fails while old socket stays open.
  ctx.triggerSuspendedResume(true);
  const firstOk = await lastRestartPromise!;
  assert.equal(firstOk, false);
  assert.equal(toastErrors.length, 1);
  assert.equal(wsMod.ws.restartNonces['s-dead'] ?? 0, 0);
  assert.equal(ctx.exitCode, 1, 'exit UI must stay visible when restart POST fails');
  assert.equal(resumeCtl.currentPhase, 'idle', 'must not get stuck in resuming phase holding typing');
  assert.equal(connectCalls, 0);

  // 2. User retries "Restart session"; POST succeeds and bumps restartNonces so Terminal reconnects.
  ctx.triggerSuspendedResume(true);
  const secondOk = await lastRestartPromise!;
  assert.equal(secondOk, true);
  assert.equal(wsMod.ws.restartNonces['s-dead'], 1, 'successful retry bumps restartNonces');
});

test('OT-05.33 (R2-fix A): keyboard activation of non-focused pane B More menu mirrors B and fresh-splits with source B (never focused pane A)', async () => {
  const svelteInternal = await getSvelteClientInternal();
  const pureLayout = loadSource(new URL('../src/lib/stores/splitLayout.ts', import.meta.url), {
    '../safeJson.ts': { safeJsonParse: (_r: unknown, fb: unknown) => fb },
  });
  const { layout } = loadRunesSource(new URL('../src/lib/stores/splitLayout.svelte.ts', import.meta.url), svelteInternal, {
    '../safeJson.ts': { safeJsonParseArray: () => [], safeJsonParseObject: () => ({}) },
    '../win': { winKey: (k: string) => k },
    './splitLayout': pureLayout,
  });

  const wsMod = loadRunesSource(new URL('../src/lib/stores/workspace.svelte.ts', import.meta.url), svelteInternal, {
    '../api/client': { api: { get: async () => [], post: async () => ({}), del: async () => {}, patch: async () => ({}) }, getToken: () => 'tok' },
    '../plural': { plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}` },
    './workflowRuns.svelte': { workflowRuns: { list: [], clear() {}, refresh: async () => {}, apply() {} } },
    '../router.svelte': { router: { module: 'agents', parts: ['agents'], go() {}, mayChangeWorkspace: () => true } },
    '../toast.svelte': { toasts: { info() {}, error() {}, push() {} } },
    '../confirm.svelte': { confirmer: { ask: async () => false, choose: async () => ({ value: 'cancel', remember: false }) } },
    './ui.svelte': { ui: { sessionIsolation: false, closeTabPref: 'ask' }, clientId: () => 'c1' },
    '../win': { winKey: (k: string) => k },
    '../storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
    './splitLayout.svelte': { layout },
    './splitLayout': pureLayout,
    '../desktop': { isEmbedded: false },
    './sessionScope': { SCRATCH_WORKSPACE_ID: 'scratch', sessionVerbsApply: () => true },
    './runtimeAttention.svelte': { runtimeFlagged: () => 0 },
    './sessionPatch': { applyStatusPatches: (x: unknown) => x, canDropExited: () => false, patchSessionIn: (x: unknown) => x, staleStatusIds: () => [], recordSessionChange() {}, replaySessionChanges: (x: unknown) => x, mergeWorkspaceDiscovery: (x: unknown) => x },
    './sessionBuckets': realSessionBuckets,
    '../lazy-component.svelte': { whenIdle: () => () => {} },
    '../toastError': { toastError() {} },
    '../freshRestart': { respawnChoice: async () => 'save' },
  });

  const sA = mkSession('s-A');
  const sB = mkSession('s-B');
  wsMod.ws.sessions = [sA, sB];
  wsMod.ws.openSession('s-A');
  wsMod.ws.openInSplit('s-B');
  // Focus A so B is explicitly NOT layout-focused.
  wsMod.ws.focusPane(0);
  assert.equal(layout.focusedLeaf?.ref.id, 's-A');
  const bLeafKey = layout.leaves[1].key;

  let shownItems: Array<{ label?: string; children?: Array<{ label?: string; action?: () => void }> }> = [];
  const ctxMenuStub = {
    open: true,
    seq: 1,
    items: [] as typeof shownItems,
    show(_e: unknown, items: typeof shownItems) {
      shownItems = items;
      this.items = items;
    },
  };

  // Bind SessionView's real openPaneMenu + sessionMenuItems to non-focused pane B (no mousedown!).
  const svB = componentFunctions(
    new URL('../src/modules/agents/SessionView.svelte', import.meta.url),
    ['sessionMenuItems', 'openPaneMenu'],
    {
      sessionId: 's-B',
      session: sB,
      dragKey: bLeafKey,
      headEl: { clientWidth: 600 },
      viewport: { isPhone: false },
      view: 'terminal',
      findLabel: 'Find…',
      chatOk: true,
      showZoom: false,
      maximized: false,
      readOnly: false,
      isAgent: true,
      canUsage: false,
      usageLabel: '',
      paneMenuSeq: 0,
      mcpToolsShown: false,
      uiToggleShown: false,
      keepAlive: false,
      status: 'idle',
      networkProfileId: null,
      attachedIssue: null,
      onunpin: null,
      showClose: true,
      closeTitle: 'Close pane',
      ws: wsMod.ws,
      ui: {},
      auth: { can: () => false },
      router: { go() {} },
      ctxMenu: ctxMenuStub,
      tierAtMost: () => false,
      paneTier: () => 'wide',
      sessionHandoffItems: () => [],
      popoutItems: () => [],
      detailItems: () => [],
      routeAllowed: () => false,
      openSessionFind: () => {},
      startRename: () => {},
      openShare: () => {},
      openHandover: () => {},
      openDirs: () => {},
      toggleUiControl: () => {},
      toggleKeepAlive: () => {},
      restart: () => {},
      archive: () => {},
      del: () => {},
      openAttachIssue: () => {},
      detachIssue: () => {},
      openAttachProductStory: () => {},
      openCanvas: () => {},
      onclosepane: () => {},
      onfocus: () => wsMod.ws.focusPane(1),
    },
  );

  // 1. Keyboard activation of B's More menu -> Mirror this session beside -> mirrors B (NOT A)!
  svB.openPaneMenu({ type: 'keydown', key: 'Enter' });
  const splitSub = shownItems.find((it) => it.label === 'Split pane')!;
  const mirrorItem = splitSub.children!.find((it) => it.label === 'Mirror this session beside')!;
  mirrorItem.action!();
  assert.deepEqual([...wsMod.ws.panes], ['s-A', 's-B', 's-B'], 'keyboard Mirror from B must mirror B, not A');

  // 2. Reset to [A, B] with A focused -> keyboard Split with fresh session… from B -> picker source is B (NOT A)!
  wsMod.ws.closeSplitLeaf(layout.leaves[2].key);
  wsMod.ws.focusPane(0);
  assert.equal(layout.focusedLeaf?.ref.id, 's-A');
  svB.openPaneMenu({ type: 'keydown', key: 'Enter' });
  const freshItem = shownItems.find((it) => it.label === 'Split pane')!.children!.find((it) => it.label === 'Split with fresh session…')!;
  freshItem.action!();
  assert.equal(layout.leaves.length, 3);
  assert.equal(isPickerRef(layout.leaves[2].ref), true);
  assert.equal(pickerSourceId(layout.leaves[2].ref), 's-B', 'fresh split from B must record B as picker source, not A');
});

test('OT-05.33 (R2-fix B): two-pane layout [A, B] splitting B excludes A from independent choices and explicitly presents A as a Same PTY mirror in rendered SplitPickerPane', async () => {
  const sA = { ...mkSession('s-A'), title: 'Alpha PTY' };
  const sB = { ...mkSession('s-B'), title: 'Beta PTY' };
  const sC = { ...mkSession('s-C'), title: 'Gamma Idle' };

  const leafA = leaf(sessionRef('s-A'));
  const leafB = leaf(sessionRef('s-B'));
  const leafPicker = leaf(pickerRef('s-B'));
  const treeLeaves = [leafA, leafB, leafPicker];

  // Pure partition check with [A, B, picker(B)] and non-visible session C:
  const choices = classifySplitPickerChoices([sA, sB, sC], treeLeaves, leafPicker.key, 's-B');
  assert.deepEqual(choices.independent.map((s) => s.id), ['s-C'], 'only non-visible session C is independent');
  assert.deepEqual(choices.otherMirrors.map((s) => s.id), ['s-A'], 'already-visible session A is classified as an explicit mirror');
  assert.match(pickerChoiceTitle('Alpha PTY', 'mirror'), /shares live PTY/i);
  assert.match(pickerChoiceTitle('Gamma Idle', 'independent'), /independent session/i);

  // When ONLY A and B exist (both already visible), independent choices must be empty.
  const onlyAB = classifySplitPickerChoices([sA, sB], treeLeaves, leafPicker.key, 's-B');
  assert.deepEqual(onlyAB.independent, []);
  assert.deepEqual(onlyAB.otherMirrors.map((s) => s.id), ['s-A']);

  // Server-render the REAL SplitPickerPane.svelte for the 3rd pane and inspect actual labels & sections.
  const html = await renderSvelteComponent(
    new URL('../src/modules/agents/SplitPickerPane.svelte', import.meta.url),
    {
      paneKey: leafPicker.key,
      sourceId: 's-B',
      focused: true,
      onfocus: () => {},
      onclose: () => {},
    },
    {
      '../../lib/components/Badge.svelte': 'export default function Badge(renderer, props) { renderer.push(String(props.label ?? "")); }',
      '../../lib/components/Icon.svelte': 'export default function Icon() {}',
      '../../lib/components/StatusDot.svelte': 'export default function StatusDot() {}',
      '../../lib/events.svelte': 'export const events = { state: "connected" };',
      '../../lib/focusOnMount': 'export function focusOnMount() {}',
      '../../lib/status': 'export function sessionState() { return "idle"; }',
      '../../lib/stores/splitLayout.svelte': `export const layout = { leaves: ${JSON.stringify(treeLeaves)}, focusKey() {} };`,
      '../../lib/stores/ui.svelte': 'export const ui = { newSessionOpen: false };',
      '../../lib/stores/workspace.svelte': `export const ws = { myRole: "owner", mainSessions: ${JSON.stringify([sA, sB, sC])}, statusMap: {}, needsYou: {}, getAnySession: (id) => (${JSON.stringify([sA, sB, sC])}).find((s) => s.id === id) ?? null, resolveSplitLeaf() {} };`,
      './splitPickerChoices': new URL('../src/modules/agents/splitPickerChoices.ts', import.meta.url).href,
    },
  );

  // Extract the independent section vs the mirror section from rendered HTML.
  const indepSection = html.match(/data-testid="split-picker-independent"[\s\S]*?<\/div>\s*<\/div>/)?.[0] ?? '';
  const mirrorSection = html.match(/data-testid="split-picker-other-mirrors"[\s\S]*?<\/div>\s*<\/div>/)?.[0] ?? '';
  assert.match(indepSection, /Gamma Idle/, 'non-visible session C renders under Open existing session (independent)');
  assert.doesNotMatch(indepSection, /Alpha PTY/, 'visible session A must NEVER be listed as independent');
  assert.match(mirrorSection, /Mirror “Alpha PTY”/, 'visible session A is explicitly labeled as a mirror');
  assert.match(mirrorSection, /Same PTY/, 'mirror choice discloses shared live PTY');
  assert.match(mirrorSection, /data-choice-kind="mirror"/);
});
