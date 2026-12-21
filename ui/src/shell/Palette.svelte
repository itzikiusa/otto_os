<script lang="ts">
  // ⌘K searches commands and workspace artifacts. Plain English runs
  // literal commands directly and asks for confirmation on proposed plans.
  import { titleSegments } from './titleSegments';
  import { dialogFocus } from '../lib/dialogFocus';
  import { NO_WORKSPACE } from '../lib/labels';
  import { toastError } from '../lib/toastError';
  import { loadErrorText } from '../lib/loadError';
  import { api, isAbortError } from '../lib/api/client';
  import type { Action, SearchHit } from '../lib/api/types';
  import { tick, untrack } from 'svelte';
  import { registry, type Command } from '../lib/commands.svelte';
  import { RESULT_LIMIT, recordUsage as rememberCommand } from '../lib/commandSearch';
  const recordUsage = (id: string) => rememberCommand(id, Date.now(), auth.me?.id);
  import { preview, threadQuery } from '../lib/artifactSearch';
  import { ArtifactResults } from '../lib/artifactResults.svelte';
  import ArtifactMore from '../lib/components/ArtifactMore.svelte';
  import {
    describeAction,
    executePlan as runPlan,
    runEnglish,
    type EnglishOutcome,
  } from '../lib/orchestrate';
  import { plural } from '../lib/plural';
  import { ui } from '../lib/stores/ui.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { storeContext } from '../lib/ask';
  import { toasts } from '../lib/toast.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { applyClose } from '../lib/orchestrate';
  import { closeConfirm } from './closeConfirm';
  import Icon, { type IconName } from '../lib/components/Icon.svelte';
  import { lsGet, lsSet } from '../lib/storage';
  import { COPY_FAILED_BODY, copyText } from '../lib/clipboard';
  import { openHitInApp, runHitPowerAction } from '../lib/searchHitOpen';
  import { hitActions, hitContext, resolveHitKeyAction, type HitAction } from '../lib/floatingBar';
  import { hitIcon } from '../lib/components/floatingBarRowIcon';
  import { threadCommands } from '../lib/paletteThreads.svelte';
  import { paletteFocusReturn } from './paletteFocus';

  const HIT_ACTION_LABEL: Record<HitAction, string> = {
    open: 'Open', rerun: 'Run again', review: 'Review', 'copy-context': 'Copy context', 'send-to-agent': 'Send to agent',
  };

  /** The keys that run a hit's actions from the keyboard (shown on the selected hit). */
  const HIT_ACTION_KEY: Record<HitAction, string> = {
    open: '⏎', rerun: '⌘⏎', review: '⌘⏎', 'copy-context': '⌥⏎', 'send-to-agent': '⇧⏎',
  };

  let mode: 'commands' | 'english' = $state('commands');
  let query = $state('');
  let englishText = $state('');
  let optimize = $state(lsGet('otto_orch_optimize') === '1');
  let aiFallback = $state(lsGet('otto_orch_fallback') !== '0');
  let selected = $state(0);
  let busy = $state(false);
  let executing = $state(false);
  let plan: Action[] | null = $state(null);
  let planPrompt: string | null = $state(null);
  let optimizedText: string | null = $state(null);
  let planWorkspace = $state<string | null>(null);
  function clearPlan(): void {
    plan = null;
    planPrompt = null;
    planWorkspace = null;
    optimizedText = null;
  }
  $effect(() => {
    if (planWorkspace && planWorkspace !== ws.currentId) clearPlan();
  });
  const planMatchesPrompt = $derived(plan !== null && planPrompt !== null && englishText.trim() === planPrompt);
  /** Monotonic counters guarding async planner completion against reopen / mode switch / superseded request. */
  let paletteInstanceId = 0;
  let plannerRequestSeq = 0;
  let inputEl: HTMLInputElement | null = $state(null);
  let textareaEl: HTMLTextAreaElement | null = $state(null);
  /** The proposed plan's heading: focused when a plan arrives, so it is read. */
  let planTitleEl: HTMLElement | null = $state(null);
  let downOnBackdrop = false;

  // ---- cross-module search ----
  // Debounced fan-out to GET /workspaces/{id}/search when the query is
  // non-trivial and a workspace is active. Results render as a second section.
  let searchHits: SearchHit[] = $state.raw([]);
  let searchBusy = $state(false);
  let searchAbort: AbortController | null = null;

  const SEARCH_DEBOUNCE_MS = 250;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  let searchError = $state<string | null>(null);

  /** Kick off a debounced cross-module search. Cancels any in-flight request. */
  function scheduleSearch(q: string): void {
    if (searchTimer !== null) clearTimeout(searchTimer);
    // Cancel in-flight request immediately so we don't show stale hits.
    searchAbort?.abort();
    searchAbort = null;
    searchError = null;
    searchHits = [];
    if (q.trim().length < 2 || !ws.currentId) {
      searchBusy = false;
      return;
    }
    searchBusy = true;
    const workspaceId = ws.currentId;
    searchTimer = setTimeout(() => {
      void doSearch(q.trim(), workspaceId);
    }, SEARCH_DEBOUNCE_MS);
  }

  async function doSearch(q: string, wsId: string): Promise<void> {
    const ctrl = new AbortController();
    searchAbort = ctrl;
    searchBusy = true;
    searchError = null;
    try {
      const hits = await api.get<SearchHit[]>(
        `/workspaces/${wsId}/search?q=${encodeURIComponent(q)}`,
        ctrl.signal,
      );
      if (searchAbort === ctrl && !ctrl.signal.aborted) searchHits = hits ?? [];
    } catch (e) {
      if (searchAbort === ctrl && !ctrl.signal.aborted && !isAbortError(e)) {
        searchHits = [];
        searchError = loadErrorText(e);
      }
    } finally {
      if (searchAbort === ctrl) {
        searchAbort = null;
        searchBusy = false;
      }
    }
  }

  /** Run a search hit's action. `open` navigates the way the floating bar
   *  does (`openHitInApp`); copy-context copies the hit's description; send-to-
   *  agent hands it to the plain-English box as a draft and focuses it at end. */
  async function hitAction(hit: SearchHit, action: HitAction): Promise<void> {
    if (action === 'send-to-agent') {
      const instanceId = paletteInstanceId;
      plannerRequestSeq++;
      busy = false;
      englishText = `${hitContext(hit)}\n\n`;
      mode = 'english';
      ui.paletteMode = 'english';
      clearPlan();
      await tick();
      if (ui.paletteOpen && paletteInstanceId === instanceId && mode === 'english' && textareaEl) {
        textareaEl.focus();
        const len = englishText.length;
        textareaEl.setSelectionRange(len, len);
      }
      return;
    }
    close();
    if (action === 'open') {
      openHitInApp(hit);
    } else if (action === 'rerun' || action === 'review') {
      void runHitPowerAction(hit, action);
    } else if (await copyText(hitContext(hit))) {
      toasts.success('Copied', hit.title);
    } else {
      toasts.error('Couldn’t copy', COPY_FAILED_BODY);
    }
  }

  const threadPick = threadCommands(() => (ui.paletteOpen && mode === 'commands' ? threadQuery(query) : null), () => close());
  const results = new ArtifactResults({
    input: () => query, commands: () => registry.all, threads: () => threadPick.commands,
    hits: () => searchHits, pageSize: RESULT_LIMIT, inApp: true,
  });
  const filtered = $derived([
    ...results.rows.map(r => ({ ...r, recent: !query.trim() && r.score > 0 })),
    ...(results.scoped ? [] : threadPick.tail.map(cmd => ({ cmd, score: 0, indices: [] as number[], recent: false }))),
  ]);
  const firstRecentIdx = $derived(query.trim() === '' ? filtered.findIndex((x) => x.recent) : -1);

  $effect(() => {
    void auth.me?.id; void auth.isRoot; void auth.capabilities;
    if (ui.paletteOpen && mode === 'commands' && auth.phase === 'ready') {
      scheduleSearch(results.query.remote);
    } else {
      searchHits = [];
      searchBusy = false;
      if (searchTimer !== null) { clearTimeout(searchTimer); searchTimer = null; }
      searchAbort?.abort();
      searchAbort = null;
    }
  });

  function focusModeInput(): void {
    void tick().then(() => {
      if (!ui.paletteOpen) return;
      if (mode === 'commands') {
        inputEl?.focus();
      } else {
        textareaEl?.focus();
        const len = englishText.length;
        textareaEl?.setSelectionRange(len, len);
      }
    });
  }

  $effect(() => {
    const open = ui.paletteOpen;
    const returnFocus = open ? paletteFocusReturn() : null;
    untrack(() => {
      paletteInstanceId++;
      plannerRequestSeq++;
      busy = false;
      executing = false;
      if (open) {
        registry.want();
        mode = ui.paletteMode;
        threadPick.freeze();
        query = '';
        selected = 0;
        clearPlan();
        searchHits = [];
        searchBusy = false;
        if (mode === 'english') englishText = ui.palettePrefill;
        ui.palettePrefill = '';
        focusModeInput();
      }
    });
    return () => {
      paletteInstanceId++;
      plannerRequestSeq++;
      busy = false;
      executing = false;
      returnFocus?.();
      if (searchTimer !== null) { clearTimeout(searchTimer); searchTimer = null; }
      searchAbort?.abort();
      searchAbort = null;
    };
  });

  // React to external mode switches (e.g. ⌘I) while the palette is already open.
  $effect(() => {
    const open = ui.paletteOpen;
    const requested = ui.paletteMode;
    const prefill = ui.palettePrefill;
    if (!open) return;
    untrack(() => {
      if (executing) return;
      if (requested !== mode) {
        plannerRequestSeq++;
        busy = false;
        mode = requested;
        clearPlan();
        if (mode === 'english' && prefill) {
          englishText = prefill;
          ui.palettePrefill = '';
        }
        focusModeInput();
      } else if (mode === 'english' && prefill) {
        onEnglishInput(prefill);
        englishText = prefill;
        ui.palettePrefill = '';
      }
    });
  });

  const askRow = $derived(!results.scoped && query.trim() !== '');
  // One keyboard row model: commands, then the ask row, then search hits —
  // ↑/↓ walk all three, so a cross-module hit is reachable without a mouse.
  const hitBase = $derived(filtered.length + (askRow ? 1 : 0));
  const totalRows = $derived(hitBase + results.hits.length);
  // The combobox's live line (always mounted, OUTSIDE the listbox, which may
  // only own options and groups): empty, searching, failed, or the hit count.
  const statusText = $derived(searchError ? `Search failed: ${searchError}` : searchBusy ? 'Searching…'
    : filtered.length === 0 && !askRow && !results.hits.length && !results.query.help ? 'No matching commands' : results.hits.length > 0 ? plural(results.hits.length, 'result') : '');

  $effect(() => {
    void totalRows;
    if (selected >= totalRows) selected = Math.max(0, totalRows - 1);
  });
  // A new query puts the selection back on the best match (row 0): without
  // this, arrowing to row 3 and typing more made Enter run whatever landed on
  // row 3 of the NEW list. Hits arriving later only append (see above).
  $effect(() => {
    void query;
    untrack(() => (selected = 0));
  });

  // Keep the keyboard selection visible in the scrolling list.
  let listEl: HTMLDivElement | null = $state(null);
  $effect(() => {
    const id = `pal-opt-${selected}`;
    listEl?.querySelector(`#${id}`)?.scrollIntoView({ block: 'nearest' });
  });

  /** Run the action matching Enter (+ ⌘ / ⌥ / ⇧ modifier) on a selected hit. */
  function hitDefault(hit: SearchHit, e?: KeyboardEvent): void {
    const a = resolveHitKeyAction(hitActions(hit), e);
    if (a) void hitAction(hit, a);
  }

  function askOtto(): void {
    if (executing) return;
    englishText = query;
    mode = 'english';
    ui.paletteMode = 'english';
    clearPlan();
    void submitEnglish();
    void tick().then(() => {
      if (ui.paletteOpen && mode === 'english' && !plan) textareaEl?.focus();
    });
  }

  function close(): void {
    if (executing) return;
    ui.paletteOpen = false;
  }

  /** Drop the proposed plan and put focus back in the request box (the plan
   *  block — and the focused Cancel inside it — is unmounted). */
  function cancelPlan(): void {
    if (executing) return;
    plannerRequestSeq++;
    busy = false;
    clearPlan();
    void tick().then(() => {
      if (ui.paletteOpen && mode === 'english') textareaEl?.focus();
    });
  }

  function toggleMode(): void {
    if (executing) return;
    plannerRequestSeq++;
    busy = false;
    mode = mode === 'commands' ? 'english' : 'commands';
    ui.paletteMode = mode;
    clearPlan();
    focusModeInput();
  }

  function onEnglishInput(value: string): void {
    if (executing) return;
    if (plan && value.trim() !== planPrompt) clearPlan();
    if (busy) {
      plannerRequestSeq++;
      busy = false;
    }
  }

  /** Dedicated mode-switch chord (`⌘.` or `⌥⇥`) that never hijacks Tab/Shift+Tab
   *  so keyboard users can tab to Clear, Retry, and planning options normally. */
  function onPaletteKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key === '.') || (e.altKey && !e.metaKey && !e.ctrlKey && e.key === 'Tab')) {
      e.preventDefault();
      e.stopPropagation();
      toggleMode();
    }
  }

  function setOptimize(v: boolean): void {
    optimize = v;
    lsSet('otto_orch_optimize', v ? '1' : '0');
  }
  function setFallback(v: boolean): void {
    aiFallback = v;
    lsSet('otto_orch_fallback', v ? '1' : '0');
  }

  async function run(cmd: Command): Promise<void> {
    if (cmd.disabled) return;
    if (!cmd.artifact?.temporary) recordUsage(cmd.id);
    close();
    try {
      await cmd.run();
    } catch (e) {
      toastError('Couldn’t run the command', e);
    }
  }

  function onCommandsKey(e: KeyboardEvent): void {
    // An IME composition's Enter/arrows belong to the IME (CJK input), not
    // to the list — confirming a composition must not run the top command.
    if (e.isComposing || e.keyCode === 229) return;
    const ctrlOnly = e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey;
    if (e.key === 'ArrowDown' || (ctrlOnly && e.key.toLowerCase() === 'n')) {
      e.preventDefault();
      selected = totalRows > 0 ? (selected + 1) % totalRows : 0;
    } else if (e.key === 'ArrowUp' || (ctrlOnly && e.key.toLowerCase() === 'p')) {
      e.preventDefault();
      selected = totalRows > 0 ? (selected - 1 + totalRows) % totalRows : 0;
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const item = filtered[selected];
      if (item && (e.metaKey || e.ctrlKey) && !item.cmd.disabled && threadPick.openBeside(item.cmd.id)) return;
      if (item) {
        if (item.cmd.disabled) return;
        const hit = results.actionsFor(item.cmd);
        if (hit && (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey)) hitDefault(hit, e);
        else void run(item.cmd);
      } else if (askRow && selected === filtered.length) askOtto();
      else if (results.hits[selected - hitBase]) hitDefault(results.hits[selected - hitBase], e);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  }

  function onEnglishKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return; // IME composition (see onCommandsKey)
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      if (executing) return;
      // Only execute a proposed plan when it still matches the current prompt.
      if (plan && plan.length > 0 && planMatchesPrompt && !busy) void executePlan();
      else void submitEnglish();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (executing) return;
      if (plan) cancelPlan();
      else close();
    }
  }

  async function submitEnglish(): Promise<void> {
    const promptSnapshot = englishText.trim();
    if (promptSnapshot === '' || busy || executing) return;
    if (!ws.currentId) {
      toasts.error(NO_WORKSPACE, 'Pick one in the navigator, then try again.');
      return;
    }
    const instanceId = paletteInstanceId;
    const workspace = ws.currentId;
    const requestSeq = ++plannerRequestSeq;
    const isCurrent = (): boolean =>
      ui.paletteOpen && ws.currentId === workspace
      && paletteInstanceId === instanceId
      && mode === 'english'
      && plannerRequestSeq === requestSeq
      && englishText.trim() === promptSnapshot;
    busy = true;
    clearPlan();
    // Remember which sessions exist now, so we can OPEN whatever gets spawned.
    const before = new Set(ws.sessions.map((s) => s.id));
    try {
      // The shared engine (lib/orchestrate.ts): close → addressed send →
      // deterministic plan (runs at once) → AI planner (confirm below).
      // A permanent delete comes back as `confirm-close` and asks first — the
      // same guard the floating bar has (⌘I lands here).
      const out = await runEnglish(promptSnapshot, {
        ...storeContext(ws.currentId),
        optimize,
        aiFallback,
        confirmDestructive: true,
      });
      if (!isCurrent()) return;
      await applyOutcome(out, before, isCurrent, promptSnapshot);
    } catch (e) {
      if (isCurrent()) toastError('Couldn’t build the plan', e);
    } finally {
      if (paletteInstanceId === instanceId && plannerRequestSeq === requestSeq) busy = false;
    }
  }

  /** Render an engine outcome: toast + close, or show the plan to confirm. */
  async function applyOutcome(
    out: EnglishOutcome,
    before: Set<string>,
    isCurrent: () => boolean,
    promptSnapshot?: string,
  ): Promise<void> {
    const done = (): void => {
      if (!isCurrent()) return;
      executing = false;
      ui.paletteOpen = false;
      englishText = '';
    };
    switch (out.kind) {
      case 'empty':
        return;
      case 'confirm-close': {
        if (!isCurrent()) return;
        const { message, ...opts } = closeConfirm(out);
        if (!(await confirmer.ask(message, opts)) || !isCurrent() || !ws.currentId) return;
        const count = await applyClose(storeContext(ws.currentId), out.ids, out.permanent);
        toasts.success(out.permanent ? 'Sessions deleted' : 'Sessions closed', `${plural(count, 'session')} ${out.permanent ? 'removed' : 'archived'}`);
        return done();
      }
      case 'closed':
        toasts.success(out.permanent ? 'Sessions deleted' : 'Sessions closed', `${plural(out.count, 'session')} ${out.permanent ? 'removed' : 'archived'}`);
        return done();
      case 'nothing-to-close':
        toasts.warn('Nothing to close', 'No matching open session.');
        return done();
      case 'no-session':
        toasts.warn('No matching session', 'Couldn’t find that session to send to.');
        return done();
      case 'not-delivered':
        toasts.warn('Not delivered', 'No running session accepted the message.');
        return done();
      case 'sent':
        toasts.success(`${out.broadcast ? 'Broadcast to' : 'Sent to'} ${plural(out.count, 'session')}`, out.message);
        return done();
      case 'unparsed':
        toasts.warn("Couldn’t parse that", 'Try e.g. "open 2 claude sessions", or enable AI fallback for free-form requests.');
        return;
      case 'plan':
        if (!isCurrent()) return;
        planWorkspace = ws.currentId;
        plan = out.plan;
        planPrompt = promptSnapshot ?? englishText.trim();
        optimizedText = out.optimizedText;
        await tick();
        if (!isCurrent()) return;
        planTitleEl?.focus();
        return;
      case 'executed': {
        if (out.fail === 0) toasts.success('Plan executed', `${plural(out.ok, 'action')} completed`);
        else toasts.warn('Plan partially executed', `${out.ok} ok, ${out.fail} failed`);
        await ws.refreshSessions();
        if (!isCurrent()) return;
        // Recipients and concurrent spawns outside this plan must not take focus.
        const affected = new Set(out.created);
        const created = ws.sessions.filter(s => affected.has(s.id) && !before.has(s.id) && !s.archived);
        if (created.length > 1) ws.setViewMode('tiled');
        for (const s of created.slice(0, -1)) ws.openSession(s.id);
        if (created.length > 0) ws.navigateToSession(created[created.length - 1].id);
        clearPlan();
        return done();
      }
    }
  }

  async function executePlan(): Promise<void> {
    if (!ws.currentId || ws.currentId !== planWorkspace || !plan || !planMatchesPrompt || busy || executing) return;
    const planToRun = plan;
    const instanceId = paletteInstanceId;
    const workspace = ws.currentId;
    const requestSeq = ++plannerRequestSeq;
    const isCurrent = (): boolean =>
      ui.paletteOpen && ws.currentId === workspace && paletteInstanceId === instanceId && mode === 'english' && plannerRequestSeq === requestSeq;
    busy = true;
    executing = true;
    const before = new Set(ws.sessions.map((s) => s.id));
    try {
      const out = await runPlan(workspace, planToRun);
      if (isCurrent()) await applyOutcome(out, before, isCurrent);
    } catch (e) {
      if (isCurrent()) toastError('Couldn’t run the plan', e);
    } finally {
      if (paletteInstanceId === instanceId && plannerRequestSeq === requestSeq) {
        busy = false;
        executing = false;
      }
    }
  }
</script>

{#if ui.paletteOpen}
  <div
    class="pal-backdrop"
    role="presentation"
    onpointerdown={(e) => {
      downOnBackdrop = e.target === e.currentTarget;
    }}
    onclick={(e) => {
      if (downOnBackdrop && e.target === e.currentTarget) close();
      downOnBackdrop = false;
    }}
  >
    <div class="palette glass-raised" use:dialogFocus={() => { if (plan) cancelPlan(); else close(); }} onkeydown={onPaletteKey} role="dialog" aria-modal="true" aria-label="Command palette" tabindex="-1">
      <div class="pal-mode-row">
        <div class="segmented" role="group" aria-label="Palette mode">
          <button type="button" class:active={mode === 'commands'} aria-pressed={mode === 'commands'} aria-keyshortcuts="Meta+. Alt+Tab" disabled={executing} onclick={() => mode !== 'commands' && toggleMode()}>
            Commands
          </button>
          <button type="button" class:active={mode === 'english'} aria-pressed={mode === 'english'} aria-keyshortcuts="Meta+. Alt+Tab" disabled={executing} onclick={() => mode !== 'english' && toggleMode()}>
            Plain English
          </button>
        </div>
        <span class="pal-hint" title="Switch mode with ⌘. or ⌥⇥" aria-label="Switch mode with Command Period or Option Tab">⌘. to switch</span>
      </div>

      {#if mode === 'commands'}
        <div class="pal-input-row">
          <Icon name="search" size={14} />
          <input dir="auto"
            bind:this={inputEl}
            bind:value={query}
            placeholder="Type a command…"
            onkeydown={onCommandsKey}
            spellcheck="false"
            role="combobox"
            aria-label="Search commands" title="Type in: for source filters"
            aria-expanded="true"
            aria-controls="pal-listbox"
            aria-autocomplete="list"
            aria-activedescendant={totalRows > 0 ? `pal-opt-${selected}` : undefined}
            aria-describedby="pal-status"
          />
          {#if query}
            <button
              type="button"
              class="icon-btn pal-clear"
              aria-label="Clear search"
              title="Clear search"
              onclick={() => {
                query = '';
                inputEl?.focus();
              }}
            >
              <Icon name="x" size={12} />
            </button>
          {/if}
        </div>
        <div class="pal-status" id="pal-status" role="status" class:pal-error={!!searchError}><ArtifactMore {results} input={inputEl} />{#if searchError}{statusText} <button class="btn small" onclick={() => { scheduleSearch(results.query.remote); inputEl?.focus(); }}>Retry</button>{:else if results.hits.length > 0 && !searchBusy}<span class="sr-only">{statusText}</span>{:else}{statusText}{/if}</div>
        <div class="pal-list" role="listbox" id="pal-listbox" aria-label="Commands" bind:this={listEl}>
          {#snippet hitButtons(hit: SearchHit, index: number)}
              <div class="pal-hit-actions" aria-hidden="true">
                {#each hitActions(hit) as action (action)}
                  <button type="button" class="pal-hit-btn" tabindex="-1" onmousedown={(e) => e.preventDefault()} onclick={() => void hitAction(hit, action)}>{HIT_ACTION_LABEL[action]}{selected === index ? ` ${HIT_ACTION_KEY[action]}` : ''}</button>
                {/each}
              </div>
          {/snippet}
          {#each filtered as item, i (item.cmd.id)}
            {@const linked = results.actionsFor(item.cmd)}
            {#if i === 0 && item.cmd.id.startsWith('thread:') && item.cmd.id !== 'thread:new'}<div class="pal-section-header pal-first" aria-hidden="true">{threadPick.label}</div>{/if}
            {#if i === firstRecentIdx}<div class="pal-section-header" class:pal-first={i === 0} aria-hidden="true">Recent</div>{/if}
            <button
              id="pal-opt-{i}" tabindex="-1" class="pal-item"
              class:selected={i === selected}
              class:expanded-result={(item.cmd.disabled || item.cmd.id.startsWith('repo.') || item.cmd.id.startsWith('window.') || item.cmd.id === 'split.locate' || item.cmd.detail === 'Hidden in sidebar')}
              class:disabled={item.cmd.disabled}
              role="option"
              aria-selected={i === selected}
              aria-disabled={item.cmd.disabled ? 'true' : undefined}
              data-cmd={item.cmd.id}
              onmousemove={(e) => { if (e.movementX || e.movementY) selected = i; }}
              onclick={() => run(item.cmd)}
            >
              <span class="pal-item-title" dir="auto" title={item.cmd.title.length > 48 ? item.cmd.title : undefined}
                >{#each titleSegments(item.cmd.title, item.indices) as seg, si (si)}{#if seg.hl}<mark class="pal-hl">{seg.text}</mark>{:else}{seg.text}{/if}{/each}</span
              >
              {#if item.cmd.detail}<span class="pal-detail">{item.cmd.detail}</span>{/if}
              <span class="grow"></span>
              {#if item.cmd.group}<span class="pal-group" data-tone={threadPick.tone(item.cmd.id)}>{item.cmd.group}</span>{/if}
              {#if linked && selected === i}<span class="sr-only">{hitActions(linked).map((a) => `${HIT_ACTION_LABEL[a]} ${HIT_ACTION_KEY[a]}`).join(', ')}</span>{/if}
              {#if item.cmd.shortcut}<kbd>{item.cmd.shortcut}</kbd>{/if}
            </button>
            {#if linked}{@render hitButtons(linked, i)}{/if}
          {/each}
          {#if askRow}
            <button
              id="pal-opt-{filtered.length}" tabindex="-1" class="pal-item pal-ask"
              class:selected={selected === filtered.length}
              role="option"
              aria-selected={selected === filtered.length}
              onmousemove={(e) => { if (e.movementX || e.movementY) selected = filtered.length; }}
              onclick={askOtto}
            >
              <Icon name="sparkle" size={13} />
              <span class="pal-item-title" title={query}>Ask Otto: "{query}"</span>
              <span class="grow"></span>
              <span class="pal-group">Plain English</span>
            </button>
          {/if}

          {#if results.hits.length > 0}
          <div role="group" aria-label="Results">
          <div class="pal-section-header" aria-hidden="true">Results</div>
          {#each results.hits as hit, h (hit.kind + ':' + hit.id)}
            <div
              class="pal-hit"
              class:selected={selected === hitBase + h}
              id="pal-opt-{hitBase + h}"
              role="option"
              tabindex="-1"
              aria-selected={selected === hitBase + h}
              onmousemove={(e) => { if (e.movementX || e.movementY) selected = hitBase + h; }}
            >
              <div class="pal-hit-main" class:repo-hit={hit.kind === 'repo'}>
                <Icon name={hitIcon(hit.kind)} size={12} />
                <span class="pal-hit-title" dir="auto" title={hit.title}>{hit.title}</span>
                {#if preview(hit)}<span class="pal-hit-sub" title={preview(hit)}>{preview(hit)}</span>{/if}
                <span class="grow"></span>
                <span class="pal-group pal-hit-kind">{hit.kind.replace('_', ' ')}</span>
                {#if selected === hitBase + h}<span class="sr-only">{hitActions(hit).map((a) => `${HIT_ACTION_LABEL[a]} ${HIT_ACTION_KEY[a]}`).join(', ')}</span>{/if}
              </div>
              {@render hitButtons(hit, hitBase + h)}
            </div>
          {/each}
          </div>
          {/if}
        </div>
      {:else}
        <div class="pal-english">
          <textarea dir="auto"
            aria-label="Describe what you want Otto to do"
            bind:this={textareaEl}
            bind:value={englishText}
            oninput={(e) => onEnglishInput(e.currentTarget.value)}
            disabled={executing}
            placeholder="Describe what you want… e.g. 'spawn 3 claude agents and tell them to fix the failing tests'"
            onkeydown={onEnglishKey}
            rows="3"
            spellcheck="false"
          ></textarea>
          <div class="pal-english-row">
            <button
              class="pill-toggle"
              class:on={optimize}
              aria-pressed={optimize}
              disabled={executing}
              title="Rewrite your request into a clearer prompt before planning (remembered on this Mac)"
              onclick={() => setOptimize(!optimize)}
            >
              <Icon name="zap" size={12} /> Optimize prompt
            </button>
            <button
              class="pill-toggle"
              class:on={aiFallback}
              aria-pressed={aiFallback}
              disabled={executing}
              title="When the request isn’t a known command, ask the AI planner for a plan (you still confirm it)"
              onclick={() => setFallback(!aiFallback)}
            >
              <Icon name="sparkle" size={12} /> AI planner fallback
            </button>
            <span class="grow"></span>
            <button class="btn primary" disabled={busy || executing || englishText.trim() === ''} onclick={submitEnglish}>
              {busy && !plan ? 'Planning…' : 'Plan it'}
              {#if !(busy && !plan)}<kbd class="pal-kbd-in">⌘↵</kbd>{/if}
            </button>
          </div>

          {#if optimizedText}
            <div class="pal-optimized">
              <span class="dim">Optimized:</span>
              {optimizedText}
            </div>
          {/if}

          {#if plan}
            <div class="pal-plan">
              <h3 class="pal-plan-title" tabindex="-1" bind:this={planTitleEl}>
                {executing ? 'Executing plan…' : 'Proposed plan — confirm to execute'}<span class="sr-only">, {plural(plan.length, 'step')}</span>
              </h3>
              {#if plan.length > 0}
                <ol class="pal-plan-steps">
                  {#each plan as a, i (i)}
                    <li class="pal-plan-item">{describeAction(a)}</li>
                  {/each}
                </ol>
              {:else}
                <div class="pal-empty">The planner found nothing to do. Try rephrasing the request.</div>
              {/if}
              <div class="pal-plan-actions">
                <button class="btn" disabled={executing} onclick={cancelPlan}>Cancel</button>
                <button class="btn primary" disabled={busy || executing || !planMatchesPrompt || plan.length === 0} onclick={executePlan}>
                  {executing ? 'Executing…' : 'Execute plan'}
                  {#if !busy && !executing && planMatchesPrompt && plan.length > 0}<kbd class="pal-kbd-in">⌘↵</kbd>{/if}
                </button>
              </div>
            </div>
          {/if}
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .pal-backdrop { position: fixed; inset: 0; z-index: var(--z-command); background: var(--scrim-soft); display: flex; flex-direction: column; align-items: center; animation: otto-fade-in var(--dur-fast) var(--ease-out); }
  .pal-backdrop::before { content: ''; flex: 0 0 12%; }
  .palette.glass-raised { background: var(--surface); backdrop-filter: none; -webkit-backdrop-filter: none; }
  .palette { width: 560px; max-width: calc(100% - 48px); max-height: 60%; min-height: 0; flex: 0 1 auto; display: flex; flex-direction: column; border-radius: var(--radius-l); overflow: hidden; animation: otto-pop-in var(--dur-enter) var(--ease-out); }
  .pal-mode-row { display: flex; align-items: center; justify-content: space-between; padding: 10px 12px 0; }
  .pal-hint { font-size: var(--fs-xs); color: var(--text-dim); }
  .pal-input-row { display: flex; align-items: center; gap: 8px; padding: 10px 14px; border-bottom: 1px solid var(--border); color: var(--text-dim); }
  .pal-input-row input { min-inline-size: 0; flex: 1; border: none; background: transparent; font-size: var(--fs-l); color: var(--text); outline: none; }
  .pal-input-row:focus-within { box-shadow: inset 0 -2px 0 var(--accent-text); }
  .pal-list { overflow-y: auto; padding: 6px; background: var(--surface); }
  .pal-item { display: flex; align-items: center; gap: 8px; width: 100%; height: 30px; padding: 0 10px; border: none; background: transparent; border-radius: var(--radius-s); font-size: var(--fs-m); color: var(--text); cursor: pointer; text-align: start; }
  .pal-item.selected { background: var(--accent-soft); }
  .pal-item.disabled { color: var(--text-dim); cursor: default; }
  .pal-hl { color: var(--accent-text); font-weight: 600; background: transparent; padding: 0; }
  .pal-clear { flex-shrink: 0; }
  .pal-item-title { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pal-group, .pal-item > kbd { flex-shrink: 0; white-space: nowrap; }
  .pal-group { font-size: var(--fs-xs); color: var(--text-dim); }
  .pal-group[data-tone='warning'] { color: var(--warning); font-weight: 600; }
  .pal-group[data-tone='danger'] { color: var(--danger); font-weight: 600; }
  .pal-group[data-tone='success'] { color: var(--success); }
  .pal-section-header.pal-first { border-top: 0; margin-top: 0; }
  @media (pointer: coarse), (max-width: 640px) {
    .pal-mode-row, .pal-english-row, .pal-plan-actions { flex-wrap: wrap; }
    .pal-hint { display: none; }
    .pal-item, .pal-hit-btn, .pal-status button { height: auto; min-height: 44px; }
    .pal-hit:has(.pal-hit-btn:only-child) { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; }
  }
  .pal-detail { font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  kbd { font-family: var(--font-ui); font-size: var(--fs-xs); color: var(--text-dim); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 1px 4px; }
  .pal-ask { border-top: 1px solid var(--border); border-radius: 0 0 var(--radius-s) var(--radius-s); color: var(--accent-text); }
  .pal-kbd-in { margin-inline-start: 6px; background: transparent; color: inherit; border-color: color-mix(in srgb, currentColor 45%, transparent); }
  .pal-status { flex: 0 0 auto; max-height: 16vh; padding: 4px 14px 6px; font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; overflow-y: auto; }
  .pal-status:empty { display: none; }
  .pal-status.pal-error { color: var(--danger); }
  .pal-empty { padding: 16px; text-align: center; font-size: var(--fs-s); color: var(--text-dim); }
  .pal-english { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 8px; overflow-y: auto; }
  .pal-english textarea { border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); padding: 8px 10px; font-size: var(--fs-m); line-height: 1.5; resize: vertical; color: var(--text); }
  .pal-english textarea:focus { outline: none; border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .pal-english-row { display: flex; align-items: center; gap: 6px; }
  .pal-optimized { font-size: var(--fs-s); padding: 8px 10px; border-radius: var(--radius-s); background: var(--accent-faint); border: 1px solid var(--accent-soft-strong); }
  .pal-plan { border: 1px solid var(--border); border-radius: var(--radius-m); padding: 10px; display: flex; flex-direction: column; gap: 6px; }
  .pal-plan-title { margin: 0; font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); }
  .pal-plan-steps { margin: 0; padding-inline-start: 22px; display: flex; flex-direction: column; gap: 6px; }
  .pal-plan-item { font-size: var(--fs-m); padding: 4px 2px; }
  .pal-plan-item::marker { color: var(--text-dim); font-size: var(--fs-xs); }
  .pal-plan-actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
  .pal-section-header { padding: 6px 10px 2px; font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: 0.06em; color: var(--text-dim); border-top: 1px solid var(--border); margin-top: 4px; }
  .pal-hit { padding-block: 4px; padding-inline: 10px 8px; border-radius: var(--radius-s); display: flex; flex-direction: column; gap: 2px; }
  .pal-hit:hover { background: var(--hover); }
  .pal-hit.selected { background: var(--accent-soft); }
  .pal-hit-main { display: flex; align-items: center; gap: 6px; font-size: var(--fs-m); color: var(--text); min-width: 0; }
  .pal-hit-title { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 220px; }
  .repo-hit { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; }
  .repo-hit .pal-hit-title { white-space: normal; overflow-wrap: anywhere; max-width: none; }
  .repo-hit .grow { display: none; }
  .repo-hit .pal-hit-sub { grid-column: 2 / -1; grid-row: 2; }
  .pal-hit-sub { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 140px; }
  .pal-hit-kind { flex-shrink: 0; }
  .pal-hit-actions { display: flex; flex-wrap: wrap; gap: 4px; padding-inline-start: 18px; }
  .pal-hit-btn { padding: 2px 6px; font-family: inherit; font-size: var(--fs-xs); border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); cursor: pointer; line-height: 1.6; }
  .pal-hit-btn:hover { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-text); }

  .pal-item.expanded-result { height: auto; display: grid; grid-template-columns: minmax(0, 1fr) auto; padding-block: 6px; row-gap: 2px; }
  .expanded-result .grow { display: none; }
  .expanded-result .pal-detail { grid-column: 1; grid-row: 2; }
  .expanded-result .pal-item-title, .expanded-result .pal-detail {
    white-space: normal;
    overflow-wrap: anywhere;
    unicode-bidi: isolate;
  }
</style>
