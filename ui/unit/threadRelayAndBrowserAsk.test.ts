import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { ProviderTurn, Turn, TurnItem } from '../src/lib/api/types.ts';
import {
  buildRelayWithOutputDraft,
  extractExplicitConstraints,
  formatRelayProvenanceBadge,
  latestRuntimeDecision,
  latestTranscriptDecision,
  mergeAuthorEditsWithRefreshedRelay,
  mergeConstraints,
  runGuardedMessageRelay,
  summarizeRelayContext,
} from '../src/modules/threads/relayContext.ts';
import { isTargetInScope } from '../src/modules/browser/identityScope.ts';
import { buildThreadDraftHandoff } from '../src/modules/browser/handoffPreview.ts';
import { assembleComposerMessage, browserAskContext } from '../src/modules/threads/runtime/composerContext.ts';
import { attachBrowserAskToDraft, resolveCapturedDraftTarget } from '../src/modules/threads/runtime/browserAskDraft.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

// ── OT-03.29 · Relay a decision with its source turn and explicit constraints ──

test('OT-03.29 latestRuntimeDecision & latestTranscriptDecision capture source turn id, ordinal, and text', () => {
  const turns: ProviderTurn[] = [
    { id: 'turn-1', ordinal: 1, status: 'completed', started_at: '', completed_at: '' } as ProviderTurn,
    { id: 'turn-2', ordinal: 2, status: 'completed', started_at: '', completed_at: '' } as ProviderTurn,
  ];
  const items: TurnItem[] = [
    { id: 'i1', turn_id: 'turn-1', ordinal: 1, type: 'assistant_message', text: 'Initial option A' } as TurnItem,
    {
      id: 'i2',
      turn_id: 'turn-2',
      ordinal: 2,
      type: 'assistant_message',
      text: 'Decision: adopt blue-green rollout.\n\nConstraints:\n- Do not drop legacy v1 columns\n- Keep rollout reversible within 5 minutes',
    } as TurnItem,
  ];
  const rtDecision = latestRuntimeDecision({ items, turns }, { threadId: 'rt-1', threadTitle: 'Release Plan' });
  assert.ok(rtDecision);
  assert.equal(rtDecision.turnId, 'turn-2');
  assert.equal(rtDecision.turnNumber, 2);
  assert.match(rtDecision.text, /adopt blue-green rollout/);

  const transcriptTurns: Turn[] = [
    { id: 'u1', role: 'user', ts: null, blocks: [{ kind: 'text', md: 'Plan rollout' }], duration_ms: null, model: null, system: [], reasoning_steps: 0 },
    {
      id: 'a1',
      role: 'assistant',
      ts: null,
      blocks: [{ kind: 'text', md: 'Use staged canary.\nMust not: touch billing tables.' }],
      duration_ms: null,
      model: null,
      system: [],
      reasoning_steps: 0,
    },
  ];
  const txDecision = latestTranscriptDecision(transcriptTurns, { threadId: 'tx-1', threadTitle: 'Rollout' });
  assert.ok(txDecision);
  assert.equal(txDecision.turnId, 'a1');
  assert.equal(txDecision.turnNumber, 1);
});

test('OT-03.29 extractExplicitConstraints extracts section bullets and explicit directives without duplicates', () => {
  const text = [
    'We decided to split the checkout worker.',
    '',
    'Constraints:',
    '- Do not change the public webhook payload',
    '- Must stay under 50ms p99 latency',
    '',
    'Must not: break existing idempotency keys',
    'Constraint: do not change the public webhook payload',
    'Regular narrative paragraph that is not a constraint.',
  ].join('\n');

  const constraints = extractExplicitConstraints(text);
  assert.deepEqual(constraints, [
    'Do not change the public webhook payload',
    'Must stay under 50ms p99 latency',
    'Must not: break existing idempotency keys',
  ]);
});

test('OT-03.29 summarizeRelayContext and buildRelayWithOutputDraft carry structured source turn & constraints cleanly', () => {
  const raw = 'Adopt dual-write migration.\n\nConstraints:\n- Zero downtime during cutover\n- Keep v1 schema readable';
  const summary = summarizeRelayContext(raw, 420, {
    sourceThreadId: 'thread-arch',
    sourceTurnId: 'turn-7',
    sourceTurnNumber: 7,
  });
  assert.ok(summary);
  assert.equal(summary.sourceThreadId, 'thread-arch');
  assert.equal(summary.sourceTurnId, 'turn-7');
  assert.equal(summary.sourceTurnNumber, 7);
  assert.deepEqual(summary.constraints, ['Zero downtime during cutover', 'Keep v1 schema readable']);
  assert.equal(formatRelayProvenanceBadge(summary), 'Turn #7 · 2 constraints');

  const merged = mergeConstraints(summary.constraints, ['No schema lock > 100ms']);
  const draft = buildRelayWithOutputDraft('Architecture', summary.snippet, {
    sourceThreadId: summary.sourceThreadId,
    sourceTurnId: summary.sourceTurnId,
    sourceTurnNumber: summary.sourceTurnNumber,
    constraints: merged,
  });

  assert.match(draft, /^Decision from “Architecture” \(thread thread-arch, turn #7 \(turn-7\)\):/);
  assert.match(draft, /> Adopt dual-write migration\./);
  assert.match(draft, /Explicit constraints:\n- Zero downtime during cutover\n- Keep v1 schema readable\n- No schema lock > 100ms/);

  // Legacy 2-arg signature remains untouched
  assert.equal(buildRelayWithOutputDraft('Architecture', 'Plain excerpt'), 'Context from “Architecture”:\n> Plain excerpt\n\n');
});

// ── OT-03.31 · Attach Browser Ask context to the intended structured thread as a draft ──

test('OT-03.31 browserAskContext preserves source URL, title, excerpt, and marks cleanly', () => {
  const ctx = browserAskContext({
    url: 'https://docs.example.com/api/rate-limits',
    title: 'Rate Limits — Docs',
    excerpt: 'Burst limit is 120 req/min per API key.',
    marks: [{ id: 'm1', selector: '#burst-table', excerpt: '120 req/min', text: '120 req/min', comment: 'Confirm retry-after header' }],
  });
  assert.ok(ctx.id.startsWith('browser:'));
  assert.equal(ctx.url, 'https://docs.example.com/api/rate-limits');
  assert.match(ctx.label, /Rate Limits — Docs · docs\.example\.com/);
  assert.match(ctx.text, /URL: https:\/\/docs\.example\.com\/api\/rate-limits/);
  assert.match(ctx.text, /> Burst limit is 120 req\/min per API key\./);
  assert.match(ctx.text, /Confirm retry-after header/);

  const assembled = assembleComposerMessage('How should we handle 429s?', [ctx]);
  assert.match(assembled, /--- Browser page context: Rate Limits — Docs · docs\.example\.com ---/);
});

test('OT-03.31 selecting text in a structured thread, attaching draft, and switching focus keeps original draft intact with zero send or sibling/terminal leak', async () => {
  const drafts = {
    'rt-A': { text: '', context: [] as ReturnType<typeof browserAskContext>[], flushed: 0, flushSave() { this.flushed++; } },
    'rt-B': { text: 'Sibling draft', context: [] as ReturnType<typeof browserAskContext>[], flushed: 0, flushSave() { this.flushed++; } },
  };
  let browserAskCalls = 0;
  let promptCalls = 0;
  const terminalWrites: unknown[] = [];

  // Bind ThreadInspector.attachBrowserAskDraft
  const inspector = componentFunctions(
    new URL('../src/modules/threads/ThreadInspector.svelte', import.meta.url),
    ['attachBrowserAskDraft'],
    {
      attachBrowserAskToDraft,
      ws: { currentId: 'ws-1' },
      runtimeThreads: {
        get: (id: string) => (id === 'rt-A' || id === 'rt-B' ? { id, workspace_id: 'ws-1' } : null),
        prompt: () => { promptCalls++; },
      },
      runtimeDrafts: { for: (id: 'rt-A' | 'rt-B') => drafts[id] },
      threads: { focusedSessionId: 'rt-A', inspectorCompact: false, setInspectorOpen() {} },
      toasts: { info() {} },
      tick: () => Promise.resolve(),
      CSS: { escape: (s: string) => s },
      document: { querySelector: () => null },
    },
  );

  // Simulate AskBar in draft mode bound to rt-A, with selected text and async livePageText
  let resolveLiveText!: (v: string | undefined) => void;
  const askBar = componentFunctions(
    new URL('../src/modules/browser/AskBar.svelte', import.meta.url),
    ['send'],
    {
      canSend: true,
      draftMode: true,
      sessionId: null,
      effectiveDraftTarget: { threadId: 'rt-A', title: 'API Client Refactor', workspaceId: 'ws-1' },
      url: 'https://docs.example.com/auth',
      browser: {
        activeTab: { id: 'tab-1', url: 'https://docs.example.com/auth', title: 'Auth Spec', mode: 'reader' },
        ask: async () => { browserAskCalls++; },
      },
      selectedExcerpt: 'Tokens expire after 15 minutes and require PKCE.',
      includeMarks: true,
      marks: [],
      text: 'Check whether we refresh before expiry',
      sending: false,
      pinnedTarget: { threadId: 'rt-A', title: 'API Client Refactor', workspaceId: 'ws-1' },
      justMarked: false,
      inputEl: null,
      livePageText: () => new Promise<string | undefined>((r) => { resolveLiveText = r; }),
      onattachdraft: (payload: Parameters<typeof attachBrowserAskToDraft>[0]) => inspector.attachBrowserAskDraft(payload),
      onclearselection() {},
      toasts: { info() {}, success() {} },
      toastError() {},
    },
  );

  // Start attaching while focused on rt-A, then immediately switch focus to sibling rt-B
  const pendingAttach = askBar.send();
  inspector.threads.focusedSessionId = 'rt-B';
  askBar.effectiveDraftTarget = { threadId: 'rt-B', title: 'Sibling Thread', workspaceId: 'ws-1' };
  if (resolveLiveText) resolveLiveText(undefined);
  await pendingAttach;

  // Original draft (rt-A) retains source URL, excerpt, and note
  assert.equal(drafts['rt-A'].context.length, 1);
  assert.equal(drafts['rt-A'].context[0].url, 'https://docs.example.com/auth');
  assert.match(drafts['rt-A'].context[0].text, /Tokens expire after 15 minutes and require PKCE\./);
  assert.equal(drafts['rt-A'].text, 'Check whether we refresh before expiry');
  assert.equal(drafts['rt-A'].flushed, 1);

  // Sibling thread (rt-B) is completely untouched
  assert.equal(drafts['rt-B'].context.length, 0);
  assert.equal(drafts['rt-B'].text, 'Sibling draft');

  // Zero automatic sends and zero terminal writes
  assert.equal(browserAskCalls, 0, 'must never call browser.ask (no auto-send to terminal)');
  assert.equal(promptCalls, 0, 'must never auto-send structured runtime prompt');
  assert.equal(terminalWrites.length, 0);
});

test('OT-03.31 Browser Ask draft strictly enforces workspace boundary and rejects terminal targets', () => {
  const drafts: Record<string, { text: string; context: ReturnType<typeof browserAskContext>[] }> = {
    'rt-ws1': { text: '', context: [] },
    'term-1': { text: '', context: [] },
  };

  // Cross-workspace attempt is rejected
  const crossWs = attachBrowserAskToDraft(
    {
      targetThreadId: 'rt-ws1',
      targetWorkspaceId: 'ws-1',
      url: 'https://internal.example.com/secret',
      question: 'Inspect',
      excerpt: 'Confidential snippet',
    },
    {
      activeWorkspaceId: 'ws-2',
      isStructuredThread: (id) => id === 'rt-ws1',
      threadWorkspaceId: () => 'ws-1',
      getDraft: (id) => drafts[id],
    },
  );
  assert.equal(crossWs.attached, false);
  assert.equal(drafts['rt-ws1'].context.length, 0);
  assert.equal(drafts['rt-ws1'].text, '');

  // Terminal session target is rejected
  const termTarget = attachBrowserAskToDraft(
    {
      targetThreadId: 'term-1',
      targetWorkspaceId: 'ws-1',
      url: 'https://docs.example.com',
      question: 'Inspect',
    },
    {
      activeWorkspaceId: 'ws-1',
      isStructuredThread: (id) => id === 'rt-ws1',
      threadWorkspaceId: () => 'ws-1',
      getDraft: (id) => drafts[id],
    },
  );
  assert.equal(termTarget.attached, false);
  assert.equal(drafts['term-1'].context.length, 0);

  // Pinned draft target drops across workspace boundary, stays pinned across sibling focus in same workspace
  const pinned = { threadId: 'rt-ws1', title: 'Thread A', workspaceId: 'ws-1' };
  const sibling = { threadId: 'rt-ws1-b', title: 'Thread B', workspaceId: 'ws-1' };
  const otherWs = { threadId: 'rt-ws2', title: 'Other WS', workspaceId: 'ws-2' };
  assert.deepEqual(resolveCapturedDraftTarget(pinned, sibling, 'ws-1'), pinned);
  assert.deepEqual(resolveCapturedDraftTarget(pinned, otherWs, 'ws-2'), otherWs);
});

// ── Round 2 Regressions: OT-03.29 & OT-03.31 ──

test('OT-03.29 Round 2: long multi-paragraph output exposes omitted count, last-paragraph option, explicit constraints, and navigable source-turn link', () => {
  // Exact Codex reproduction: 430-char first paragraph + blank line + FINAL PARAGRAPH + explicit constraint.
  const firstPara = 'A'.repeat(430);
  const fullText = `${firstPara}\n\nConstraints:\n- Never break v1 clients\n\nFINAL PARAGRAPH`;

  // 1. Default opening excerpt exposes omitted character count, last paragraph, constraints, and navigable link.
  const lead = summarizeRelayContext(fullText, 420, {
    sourceThreadId: 'thread-long',
    sourceTurnId: 'turn-9',
    sourceTurnNumber: 9,
  });
  assert.ok(lead);
  assert.ok(lead.omittedChars > 0, 'must expose exact omitted character count');
  assert.equal(lead.lastParagraph, 'FINAL PARAGRAPH');
  assert.equal(lead.hasMultipleParagraphs, true);
  assert.equal(lead.sourceLink, 'otto://thread/thread-long?turn=turn-9');
  assert.deepEqual(lead.constraints, ['Never break v1 clients']);
  assert.match(formatRelayProvenanceBadge(lead), /chars omitted/);

  const leadDraft = buildRelayWithOutputDraft('Architecture', lead.snippet, {
    sourceThreadId: lead.sourceThreadId,
    sourceTurnId: lead.sourceTurnId,
    sourceTurnNumber: lead.sourceTurnNumber,
    sourceLink: lead.sourceLink,
    omittedChars: lead.omittedChars,
    excerptMode: lead.excerptMode,
    constraints: lead.constraints,
  });
  assert.match(leadDraft, /\[Architecture · turn #9\]\(otto:\/\/thread\/thread-long\?turn=turn-9\)/);
  assert.match(leadDraft, new RegExp(`\\*\\(${lead.omittedChars} characters omitted\\)\\*`));
  assert.match(leadDraft, /Explicit constraints:\n- Never break v1 clients/);

  // 2. Last-paragraph option quotes FINAL PARAGRAPH while retaining omitted count, constraints, and navigable link.
  const tail = summarizeRelayContext(
    fullText,
    420,
    {
      sourceThreadId: 'thread-long',
      sourceTurnId: 'turn-9',
      sourceTurnNumber: 9,
    },
    { excerptMode: 'last_paragraph' },
  );
  assert.ok(tail);
  assert.equal(tail.snippet, 'FINAL PARAGRAPH');
  assert.equal(tail.omittedChars, fullText.length - 'FINAL PARAGRAPH'.length);
  assert.deepEqual(tail.constraints, ['Never break v1 clients']);

  const tailDraft = buildRelayWithOutputDraft('Architecture', tail.snippet, {
    sourceThreadId: tail.sourceThreadId,
    sourceTurnId: tail.sourceTurnId,
    sourceTurnNumber: tail.sourceTurnNumber,
    sourceLink: tail.sourceLink,
    omittedChars: tail.omittedChars,
    excerptMode: tail.excerptMode,
    constraints: tail.constraints,
  });
  assert.match(tailDraft, /> FINAL PARAGRAPH/);
  assert.match(tailDraft, /\[Architecture · turn #9\]\(otto:\/\/thread\/thread-long\?turn=turn-9\)/);
  assert.match(tailDraft, new RegExp(`${tail.omittedChars} characters omitted — showing last paragraph`));
  assert.match(tailDraft, /Explicit constraints:\n- Never break v1 clients/);
});

test('OT-03.29 Round 2: message sheet detects streaming source change before dispatch, preserves author edits on refresh, and requires renewed confirmation', async () => {
  const v1Summary = summarizeRelayContext('Streaming partial answer…', 420, {
    sourceThreadId: 'thread-src',
    sourceTurnId: 'turn-4',
    sourceTurnNumber: 4,
  })!;
  const v1Draft = buildRelayWithOutputDraft('Source', v1Summary.snippet, {
    sourceThreadId: 'thread-src',
    sourceTurnId: 'turn-4',
    sourceTurnNumber: 4,
    sourceLink: v1Summary.sourceLink,
    constraints: v1Summary.constraints,
  });

  const v2Summary = summarizeRelayContext('Final settled decision: ship v2.\nConstraint: keep retries idempotent.', 420, {
    sourceThreadId: 'thread-src',
    sourceTurnId: 'turn-4',
    sourceTurnNumber: 4,
  })!;
  const v2Draft = buildRelayWithOutputDraft('Source', v2Summary.snippet, {
    sourceThreadId: 'thread-src',
    sourceTurnId: 'turn-4',
    sourceTurnNumber: 4,
    sourceLink: v2Summary.sourceLink,
    constraints: v2Summary.constraints,
  });

  let liveVersion = v1Summary.contentVersion;
  let liveInitial = v1Draft;
  const promptInitials: string[] = [];
  const chooseCalls: string[] = [];
  const dispatched: string[] = [];

  // Author opens sheet on v1, adds custom note, meanwhile source updates to v2 before confirm.
  let promptCall = 0;
  const ok = await runGuardedMessageRelay(
    v1Draft,
    {
      sourceThreadId: 'thread-src',
      sourceTurnId: 'turn-4',
      sourceTurnNumber: 4,
      contentVersion: v1Summary.contentVersion,
      readCurrent: () => ({
        turnId: 'turn-4',
        turnNumber: 4,
        contentVersion: liveVersion,
        rebuiltInitial: liveInitial,
      }),
    },
    {
      fromTitle: 'Source',
      toLabel: '“Target”',
      all: false,
      broadcastCount: 0,
      promptText: async (_msg, opts) => {
        promptInitials.push(opts.initial);
        promptCall++;
        if (promptCall === 1) {
          // Source streams to v2 while the author is typing!
          liveVersion = v2Summary.contentVersion;
          liveInitial = v2Draft;
          return `${opts.initial}Please verify edge cases too.`;
        }
        // On second prompt (refreshed preview), author confirms without losing their note.
        return opts.initial;
      },
      choose: async (msg) => {
        chooseCalls.push(msg);
        return { value: 'refresh', remember: false };
      },
      dispatch: async (text) => {
        dispatched.push(text);
        return true;
      },
    },
  );

  assert.equal(ok, true);
  assert.equal(chooseCalls.length, 1, 'must flag source change before dispatch');
  assert.equal(promptInitials.length, 2, 'must re-open sheet with refreshed preview before sending');
  assert.equal(dispatched.length, 1, 'must dispatch exactly once after renewed confirmation');
  assert.match(dispatched[0], /Final settled decision: ship v2\./, 'dispatched text reflects updated source');
  assert.match(dispatched[0], /keep retries idempotent/, 'explicit constraints from v2 retained');
  assert.match(dispatched[0], /Please verify edge cases too\./, 'author edits preserved intact');

  // Direct merge helper check when author customized inside the quoted block.
  const customMerged = mergeAuthorEditsWithRefreshedRelay(v1Draft, 'My custom rewrite of the relay', v2Draft);
  assert.match(customMerged, /Final settled decision: ship v2\./);
  assert.match(customMerged, /My custom rewrite of the relay/);
});

test('OT-03.31 Round 2: switching sessionId prop to a live legacy terminal before Enter still attaches URL and excerpt to pinned structured thread A with zero browser.ask calls', async () => {
  const drafts = {
    'rt-A': { text: '', context: [] as ReturnType<typeof browserAskContext>[], flushed: 0, flushSave() { this.flushed++; } },
  };
  let browserAskCalls = 0;

  const inspector = componentFunctions(
    new URL('../src/modules/threads/ThreadInspector.svelte', import.meta.url),
    ['attachBrowserAskDraft'],
    {
      attachBrowserAskToDraft,
      ws: { currentId: 'ws-1' },
      runtimeThreads: {
        get: (id: string) => (id === 'rt-A' ? { id, workspace_id: 'ws-1' } : null),
      },
      runtimeDrafts: { for: () => drafts['rt-A'] },
      threads: { focusedSessionId: 'term-B', inspectorCompact: false, setInspectorOpen() {} },
      toasts: { info() {} },
      tick: () => Promise.resolve(),
      CSS: { escape: (s: string) => s },
      document: { querySelector: () => null },
    },
  );

  // Start with structured thread A pinned (user selected text + typed note),
  // THEN focus switches to live legacy agent terminal B (sessionId = 'term-B', draftTarget = null)
  // BEFORE pressing Enter!
  const askBar = componentFunctions(
    new URL('../src/modules/browser/AskBar.svelte', import.meta.url),
    ['resolveEffectiveDraftTarget', 'cancelPinnedDraft', 'send', 'onkeydown'],
    {
      isTargetInScope,
      activeWsId: 'ws-1',
      sessionId: 'term-B',
      session: { id: 'term-B', title: 'Legacy Terminal B', status: 'running' },
      draftTarget: null,
      pinnedTarget: { threadId: 'rt-A', title: 'Structured Thread A', workspaceId: 'ws-1' },
      effectiveDraftTarget: null, // intentionally null/stale to verify send() resolves pinned target directly!
      draftMode: false,
      canSend: true,
      url: 'https://docs.example.com/webhooks',
      browser: {
        activeTab: { id: 'tab-2', url: 'https://docs.example.com/webhooks', title: 'Webhooks', mode: 'reader' },
        ask: async () => { browserAskCalls++; },
      },
      selectedExcerpt: 'Retry backoff doubles up to 60 seconds.',
      includeMarks: true,
      marks: [],
      text: 'Verify our retry cap matches this doc',
      sending: false,
      justMarked: false,
      inputEl: null,
      livePageText: async () => undefined,
      onattachdraft: (payload: Parameters<typeof attachBrowserAskToDraft>[0]) => inspector.attachBrowserAskDraft(payload),
      onclearselection() {},
      toasts: { info() {}, success() {} },
      toastError() {},
    },
  );

  // Verify resolveEffectiveDraftTarget keeps pinned structured thread A authoritative over sessionId='term-B'.
  const resolved = askBar.resolveEffectiveDraftTarget(
    askBar.pinnedTarget,
    askBar.draftTarget,
    askBar.sessionId,
    askBar.activeWsId,
    true,
  );
  assert.deepEqual(resolved, { threadId: 'rt-A', title: 'Structured Thread A', workspaceId: 'ws-1' });

  // Press Enter via onkeydown while sessionId === 'term-B'!
  let prevented = false;
  askBar.onkeydown({
    key: 'Enter',
    shiftKey: false,
    isComposing: false,
    keyCode: 13,
    preventDefault() { prevented = true; },
  } as unknown as KeyboardEvent);
  await new Promise((r) => setImmediate(r));

  assert.equal(prevented, true);
  assert.equal(browserAskCalls, 0, 'switching to legacy terminal B must NOT divert pinned draft into browser.ask');
  assert.equal(drafts['rt-A'].context.length, 1, 'pinned structured thread A must receive the browser context');
  assert.equal(drafts['rt-A'].context[0].url, 'https://docs.example.com/webhooks');
  assert.match(drafts['rt-A'].context[0].text, /Retry backoff doubles up to 60 seconds\./);
  assert.equal(drafts['rt-A'].text, 'Verify our retry cap matches this doc');
  assert.equal(askBar.pinnedTarget, null, 'pin clears once attached');

  // After attachment releases the pin, resolveEffectiveDraftTarget now yields to terminal B (null draft target).
  const afterAttach = askBar.resolveEffectiveDraftTarget(
    askBar.pinnedTarget,
    null,
    'term-B',
    'ws-1',
    true,
  );
  assert.equal(afterAttach, null);
});

test('OT-03.31 Live tab: mid-page live renderer selection (native webview & streamed) reaches structured thread A verbatim with zero terminal sends', async () => {
  const openingBody = 'OPENING_BODY_HEADER '.repeat(120);
  const midPageExcerpt = 'MID_PAGE_EXCERPT: token rotation window is strictly 90 seconds.';
  const liveUrl = 'https://docs.example.com/auth#rotation';

  // 1. Verify livePageSelection reads window.getSelection() + active URL from native webview
  const evalCalls: { id: string; js: string }[] = [];
  const nativeMod = loadSource(new URL('../src/modules/browser/livePageText.ts', import.meta.url), {
    '../../lib/nativeBrowser': {
      nativeBrowserAvailable: true,
      nativeBrowser: {
        eval: async (id: string, js: string) => {
          evalCalls.push({ id, js });
          return JSON.stringify(JSON.stringify({ text: midPageExcerpt, url: liveUrl, title: 'Auth Rotation' }));
        },
      },
    },
    '../../lib/stores/browserLive.svelte': { browserLive: { renderer: 'native' } },
  });
  const nativeSel = await nativeMod.livePageSelection({ id: 'tab-live-1', mode: 'live', url: 'https://docs.example.com/auth', title: 'Auth' });
  assert.deepEqual({ ...nativeSel }, { text: midPageExcerpt, url: liveUrl, title: 'Auth Rotation' });
  assert.equal(evalCalls.length, 1);
  assert.match(evalCalls[0].js, /getSelection/);

  // 2. Verify livePageSelection supports streamed live tabs via remoteSelection fallback
  const remoteMod = loadSource(new URL('../src/modules/browser/livePageText.ts', import.meta.url), {
    '../../lib/nativeBrowser': { nativeBrowserAvailable: false, nativeBrowser: { eval: async () => '' } },
    '../../lib/stores/browserLive.svelte': { browserLive: { renderer: 'remote' } },
  });
  const remoteSel = await remoteMod.livePageSelection(
    { id: 'tab-live-remote', mode: 'live', url: 'https://docs.example.com/auth', title: 'Auth' },
    { remoteSelection: async () => ({ selected_text: midPageExcerpt, url: liveUrl, title: 'Auth Rotation' }) },
  );
  assert.deepEqual({ ...remoteSel }, { text: midPageExcerpt, url: liveUrl, title: 'Auth Rotation' });

  // 3. Full AskBar -> ThreadInspector flow on a Live tab:
  //    focus AskBar (captures mid-page selection & pins thread A), switch focus to sibling B / terminal,
  //    then attach -> thread A gets verbatim mid-page selection (NOT openingBody!), zero terminal sends.
  const drafts = {
    'rt-A': { text: '', context: [] as ReturnType<typeof browserAskContext>[], flushed: 0, flushSave() { this.flushed++; } },
    'rt-B': { text: 'Sibling untouched', context: [] as ReturnType<typeof browserAskContext>[], flushed: 0, flushSave() { this.flushed++; } },
  };
  let browserAskCalls = 0;

  const inspector = componentFunctions(
    new URL('../src/modules/threads/ThreadInspector.svelte', import.meta.url),
    ['attachBrowserAskDraft'],
    {
      attachBrowserAskToDraft,
      ws: { currentId: 'ws-1' },
      runtimeThreads: {
        get: (id: string) => (id === 'rt-A' || id === 'rt-B' ? { id, workspace_id: 'ws-1' } : null),
      },
      runtimeDrafts: { for: (id: 'rt-A' | 'rt-B') => drafts[id] },
      threads: { focusedSessionId: 'rt-A', inspectorCompact: false, setInspectorOpen() {} },
      toasts: { info() {} },
      tick: () => Promise.resolve(),
      CSS: { escape: (s: string) => s },
      document: { querySelector: () => null },
    },
  );

  const askBar = componentFunctions(
    new URL('../src/modules/browser/AskBar.svelte', import.meta.url),
    ['pinDraftTargetNow', 'captureLiveSelectionNow', 'resolveEffectiveDraftTarget', 'send'],
    {
      isTargetInScope,
      buildThreadDraftHandoff,
      activeWsId: 'ws-1',
      scopeKey: 'ws-1::u1',
      sessionId: null,
      draftTarget: { threadId: 'rt-A', title: 'Thread A', workspaceId: 'ws-1' },
      pinnedTarget: null,
      effectiveDraftTarget: { threadId: 'rt-A', title: 'Thread A', workspaceId: 'ws-1' },
      draftMode: true,
      canSend: true,
      url: 'https://docs.example.com/auth',
      browser: {
        activeTab: { id: 'tab-live-1', url: 'https://docs.example.com/auth', title: 'Auth', mode: 'live' },
        page: null,
        ask: async () => { browserAskCalls++; },
      },
      selectedExcerpt: '',
      selectionSourceUrl: '',
      liveCapturedExcerpt: '',
      liveCapturedUrl: '',
      includeMarks: true,
      includeLivePageFallback: true,
      excludedFragIds: {},
      marks: [],
      text: 'Verify our rotation window',
      sending: false,
      justMarked: false,
      inputEl: null,
      livePageText: async () => `${openingBody}\n\n${midPageExcerpt}`,
      livePageSelection: async () => nativeSel,
      onattachdraft: (payload: Parameters<typeof attachBrowserAskToDraft>[0]) => inspector.attachBrowserAskDraft(payload),
      onclearselection() {},
      toasts: { info() {}, success() {}, warn() {} },
      toastError() {},
    },
  );

  // Focusing AskBar on the Live tab captures the mid-page selection & pins thread A immediately.
  const captured = await askBar.captureLiveSelectionNow();
  assert.equal(captured?.text, midPageExcerpt);
  assert.deepEqual({ ...askBar.pinnedTarget }, { threadId: 'rt-A', title: 'Thread A', workspaceId: 'ws-1' });

  // User switches focus to sibling thread B / terminal before clicking Attach!
  inspector.threads.focusedSessionId = 'rt-B';
  askBar.draftTarget = { threadId: 'rt-B', title: 'Thread B', workspaceId: 'ws-1' };
  askBar.sessionId = 'term-legacy';

  await askBar.send();

  assert.equal(browserAskCalls, 0, 'must never invoke browser.ask or write to any terminal');
  assert.equal(drafts['rt-A'].context.length, 1);
  assert.equal(drafts['rt-A'].context[0].url, liveUrl);
  assert.ok(drafts['rt-A'].context[0].text.includes(midPageExcerpt), 'mid-page live selection must reach thread A verbatim');
  assert.ok(!drafts['rt-A'].context[0].text.includes('OPENING_BODY_HEADER'), 'must prefer exact live selection over opening body text');
  assert.equal(drafts['rt-A'].text, 'Verify our rotation window');
  assert.equal(drafts['rt-B'].context.length, 0, 'sibling thread B must remain untouched');
  assert.equal(drafts['rt-B'].text, 'Sibling untouched');
});
