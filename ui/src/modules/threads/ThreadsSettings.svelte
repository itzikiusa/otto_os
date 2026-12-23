<script lang="ts">
  // Settings › Threads (mounted by settings/Settings.svelte; it lives with
  // the Threads stores it edits): the per-device Threads prefs in one calm place. Each
  // lives in its own store (threadPrefs, the thread store's sidebar grouping,
  // threadsChrome's details card); the toolbar ⋯ › View offers the same
  // switches as shortcuts.
  import { onDestroy } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { api, ApiError } from '../../lib/api/client';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { threadPrefs, type SubagentOpenIn } from './runtime/threadPrefs.svelte';
  import type { MidTurn } from './runtime/composerSend';
  import type { ToolVisibility } from './runtime/workLog';
  import { threads } from './threadsStore.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { sectionLabel } from '../settings/sections'; // ui-guards: allow — the Settings registry names this page

  const DEFAULT_MAX_LINKED_OPEN = 20;
  const DEFAULT_WF_MAX_PARALLEL_STEPS = 4;
  const DEFAULT_MAX_AGENT_HOPS = 200;
  const CAP_MIN = 1;
  const CAP_MAX = 100;
  const HOPS_MIN = 0;
  const HOPS_MAX = 10_000;

  let capsLoading = $state(false);
  let capsError = $state('');
  let capsSaving = $state(false);
  let capsSaved = $state(false);
  let maxLinkedInput = $state('');
  let wfParallelInput = $state('');
  let maxHopsInput = $state('');
  let savedMaxLinked = $state('');
  let savedWfParallel = $state('');
  let savedMaxHops = $state('');

  function parseCap(raw: string | number | null | undefined, min = CAP_MIN, max = CAP_MAX): { value: number | null; error: string } {
    const trimmed = String(raw ?? '').trim();
    if (!trimmed) return { value: null, error: '' };
    if (!/^\d+$/.test(trimmed)) return { value: null, error: `Enter a whole number between ${min} and ${max}.` };
    const n = Number(trimmed);
    if (n < min || n > max) return { value: null, error: `Must be between ${min} and ${max}.` };
    return { value: n, error: '' };
  }

  const maxLinkedParsed = $derived(parseCap(maxLinkedInput, CAP_MIN, CAP_MAX));
  const wfParallelParsed = $derived(parseCap(wfParallelInput, CAP_MIN, CAP_MAX));
  const maxHopsParsed = $derived(parseCap(maxHopsInput, HOPS_MIN, HOPS_MAX));
  const capsDirty = $derived(
    String(maxLinkedInput ?? '').trim() !== savedMaxLinked
    || String(wfParallelInput ?? '').trim() !== savedWfParallel
    || String(maxHopsInput ?? '').trim() !== savedMaxHops,
  );
  const capsValid = $derived(!maxLinkedParsed.error && !wfParallelParsed.error && !maxHopsParsed.error);

  $effect(() => guardUnsaved(() => capsDirty && !capsSaving, { what: 'shared Threads limits' }));
  // Limits saved from another window or device: re-read quietly unless edited here.
  useResourceSync({ kinds: ['settings'], refetch: () => { if (auth.isRoot && !capsDirty && !capsSaving) return loadCaps(true); } });

  let capsSeq = 0;
  let capsAbort: AbortController | null = null;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    capsSeq++;
    capsAbort?.abort();
    capsAbort = null;
  });

  async function loadCaps(quiet = false): Promise<void> {
    const seq = ++capsSeq;
    capsAbort?.abort();
    const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    capsAbort = ctl;
    if (!quiet) capsLoading = true;
    capsError = '';
    try {
      const all = await api.get<Record<string, unknown>>('/settings', ctl?.signal);
      if (destroyed || seq !== capsSeq || ctl?.signal.aborted) return;
      const ml = typeof all.thread_max_linked_open === 'number' ? String(all.thread_max_linked_open) : '';
      const wf = typeof all.wf_max_parallel_steps === 'number' ? String(all.wf_max_parallel_steps) : '';
      const hops = typeof all.thread_max_agent_hops === 'number' ? String(all.thread_max_agent_hops) : '';
      maxLinkedInput = ml;
      wfParallelInput = wf;
      maxHopsInput = hops;
      savedMaxLinked = ml;
      savedWfParallel = wf;
      savedMaxHops = hops;
    } catch (e) {
      if (!destroyed && seq === capsSeq && !ctl?.signal.aborted) {
        capsError = e instanceof ApiError ? e.message : 'Couldn’t load concurrency limits.';
      }
    } finally {
      if (!destroyed && seq === capsSeq) capsLoading = false;
      if (capsAbort === ctl) capsAbort = null;
    }
  }

  async function saveCaps(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!capsValid || capsSaving) return;
    capsSeq++;
    capsAbort?.abort();
    capsAbort = null;
    capsLoading = false;
    capsSaving = true;
    capsError = '';
    capsSaved = false;
    try {
      const updated = await api.put<Record<string, unknown>>('/settings', {
        thread_max_linked_open: maxLinkedParsed.value,
        wf_max_parallel_steps: wfParallelParsed.value,
        thread_max_agent_hops: maxHopsParsed.value,
      });
      if (destroyed) return;
      const ml = typeof updated.thread_max_linked_open === 'number' ? String(updated.thread_max_linked_open) : '';
      const wf = typeof updated.wf_max_parallel_steps === 'number' ? String(updated.wf_max_parallel_steps) : '';
      const hops = typeof updated.thread_max_agent_hops === 'number' ? String(updated.thread_max_agent_hops) : '';
      maxLinkedInput = ml;
      wfParallelInput = wf;
      maxHopsInput = hops;
      savedMaxLinked = ml;
      savedWfParallel = wf;
      savedMaxHops = hops;
      capsSaved = true;
    } catch (err) {
      if (!destroyed) capsError = err instanceof ApiError ? err.message : 'Couldn’t save concurrency limits.';
    } finally {
      if (!destroyed) capsSaving = false;
    }
  }

  $effect(() => {
    if (auth.isRoot) void loadCaps();
  });

  const MID: { id: MidTurn; label: string }[] = [
    { id: 'queue', label: 'Queue' },
    { id: 'steer', label: 'Steer' },
  ];
  const TOOLS: { id: ToolVisibility; label: string }[] = [
    { id: 'all', label: 'Show all' },
    { id: 'hide-ok', label: 'Hide successful' },
    { id: 'none', label: 'Hide all' },
  ];
  const SUB: { id: SubagentOpenIn; label: string }[] = [
    { id: 'panel', label: 'Side panel' },
    { id: 'main', label: 'Main view' },
  ];

  /** Arrow keys move between a radio group's options (WAI-ARIA radio group). */
  function radioKey<T>(e: KeyboardEvent, list: { id: T }[], cur: T, pick: (v: T) => void): void {
    const d = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
    if (!d) return;
    e.preventDefault();
    const i = (list.findIndex((o) => o.id === cur) + d + list.length) % list.length;
    pick(list[i].id);
    ((e.currentTarget as HTMLElement).parentElement?.children[i] as HTMLElement | undefined)?.focus();
  }
</script>

{#snippet toggle(id: string, label: string, hint: string, on: boolean, set: (v: boolean) => void)}
  <label class="tg">
    <input type="checkbox" checked={on} onchange={(e) => set(e.currentTarget.checked)} data-testid={id} aria-describedby="{id}-hint" />
    <span class="tg-text"><span class="tg-label">{label}</span><span class="tg-hint" id="{id}-hint">{hint}</span></span>
  </label>
{/snippet}

<div class="settings-section" data-testid="settings-threads">
  <PageHeader title={sectionLabel('threads')} subtitle="How Threads behaves on this device" />
  <PageBody width="readable">
    <p class="intro"><strong>This device</strong> · Changes here save immediately.</p>

    <div class="section-title" id="th-mid">While the agent works, Enter</div>
    <div class="segmented" role="radiogroup" aria-labelledby="th-mid" aria-describedby="th-mid-help">
      {#each MID as o (o.id)}
        <button
          type="button"
          role="radio"
          aria-checked={threadPrefs.midTurn === o.id}
          tabindex={threadPrefs.midTurn === o.id ? 0 : -1}
          onkeydown={(e) => radioKey(e, MID, threadPrefs.midTurn, (v) => threadPrefs.setMidTurn(v))}
          onclick={() => threadPrefs.setMidTurn(o.id)}
        >{o.label}</button>
      {/each}
    </div>
    <p class="hint-line" id="th-mid-help">
      Queue waits for the turn to finish. Steer sends your message at the next step if supported, otherwise it queues.
      ⌘↵ uses the other option.
    </p>

    <div class="section-title" id="th-tools">Tool calls</div>
    <div class="segmented" role="radiogroup" aria-labelledby="th-tools" aria-describedby="th-tools-help">
      {#each TOOLS as o (o.id)}
        <button
          type="button"
          role="radio"
          aria-checked={threadPrefs.tools === o.id}
          tabindex={threadPrefs.tools === o.id ? 0 : -1}
          onkeydown={(e) => radioKey(e, TOOLS, threadPrefs.tools, (v) => threadPrefs.setTools(v))}
          onclick={() => threadPrefs.setTools(o.id)}
        >{o.label}</button>
      {/each}
    </div>
    <p class="hint-line" id="th-tools-help">
      Failures, replies, questions and approvals stay visible even when you hide tool calls.
    </p>

    <div class="section-title" id="th-sub">Open a subagent in</div>
    {#if viewport.isPhone}
      <p class="hint-line">Full screen on this phone. Use Back to return to the parent thread.</p>
    {:else}
    <div class="segmented" role="radiogroup" aria-labelledby="th-sub">
      {#each SUB as o (o.id)}
        <button
          type="button"
          role="radio"
          aria-checked={threadPrefs.subagentIn === o.id}
          tabindex={threadPrefs.subagentIn === o.id ? 0 : -1}
          onkeydown={(e) => radioKey(e, SUB, threadPrefs.subagentIn, (v) => threadPrefs.setSubagentIn(v))}
          onclick={() => threadPrefs.setSubagentIn(o.id)}
        >{o.label}</button>
      {/each}
    </div>
    <p class="hint-line">Where a subagent’s thread opens when you pick it from its parent. A phone always opens it full screen.</p>
    {/if}

    <div class="toggle-block">
      {@render toggle('threads-pref-delegation', 'Include subagent instructions', 'On the first message in a new or fresh conversation, tell the agent how to delegate through Otto. Turn this off to compare with the terminal. Tools, permissions and shared workspace context stay the same.', threadPrefs.delegationInstructions, (v) => threadPrefs.setDelegationInstructions(v))}
    </div>

    <div class="section-title">Layout</div>
    <div class="toggle-block">
      {@render toggle('threads-pref-group', 'Group the sidebar by project', 'Folders per project instead of one inbox of every thread.', threads.groupByProject, (v) => threads.setGroupByProject(v))}
      {@render toggle('threads-pref-card', 'Show the thread details card', 'The card beside the conversation with the thread’s folder, branch, changes and agents, where there is room. It always heads the right panel.', threadsChrome.cardVisible, (v) => { if (v !== threadsChrome.cardVisible) threadsChrome.toggleCard(); })}
    </div>

    {#if auth.isRoot}
      <div class="section-title">Shared limits · Sub-threads &amp; workflows</div>
      <p class="hint-line">Save to apply limits to everyone on this Otto daemon across all devices. Leave blank to use the default.</p>
      <LoadState
        what="concurrency limits"
        variant="panel"
        rows={2}
        loading={capsLoading}
        error={capsError && !capsDirty ? capsError : null}
        empty={capsLoading || (!!capsError && !capsDirty)}
        onretry={() => void loadCaps()}
      >
        <p class="hint-line" role="status">{capsDirty ? 'Unsaved shared limits' : capsSaved ? 'Shared limits saved' : 'No pending changes'}</p>
        <form class="caps-form" onsubmit={saveCaps}>
          <div class="cap-field">
            <label for="th-max-linked">Open sub-threads per group</label>
            <input
              id="th-max-linked"
              class="input cap-num"
              type="number"
              disabled={capsSaving}
              min={CAP_MIN}
              max={CAP_MAX}
              step="1"
              placeholder={String(DEFAULT_MAX_LINKED_OPEN)}
              value={maxLinkedInput}
              oninput={(e) => { maxLinkedInput = e.currentTarget.value; capsSaved = false; }}
              aria-invalid={!!maxLinkedParsed.error}
              aria-describedby="th-max-linked-hint{maxLinkedParsed.error ? ' th-max-linked-err' : ''}"
              data-testid="threads-pref-max-linked"
            />
            {#if maxLinkedParsed.error}
              <span class="cap-err" id="th-max-linked-err" use:announceShown={maxLinkedParsed.error}>{maxLinkedParsed.error}</span>
            {/if}
            <p class="hint-line" id="th-max-linked-hint">
              Applies to both interactive thread groups and workflow step sub-threads ({CAP_MIN}–{CAP_MAX}; blank = {DEFAULT_MAX_LINKED_OPEN}).
            </p>
          </div>

          <div class="cap-field">
            <label for="th-wf-parallel">Parallel workflow steps per run</label>
            <input
              id="th-wf-parallel"
              class="input cap-num"
              type="number"
              disabled={capsSaving}
              min={CAP_MIN}
              max={CAP_MAX}
              step="1"
              placeholder={String(DEFAULT_WF_MAX_PARALLEL_STEPS)}
              value={wfParallelInput}
              oninput={(e) => { wfParallelInput = e.currentTarget.value; capsSaved = false; }}
              aria-invalid={!!wfParallelParsed.error}
              aria-describedby="th-wf-parallel-hint{wfParallelParsed.error ? ' th-wf-parallel-err' : ''}"
              data-testid="threads-pref-wf-parallel"
            />
            {#if wfParallelParsed.error}
              <span class="cap-err" id="th-wf-parallel-err" use:announceShown={wfParallelParsed.error}>{wfParallelParsed.error}</span>
            {/if}
            <p class="hint-line" id="th-wf-parallel-hint">
              How many steps in one workflow run may run concurrently ({CAP_MIN} = serial, up to {CAP_MAX}; blank = {DEFAULT_WF_MAX_PARALLEL_STEPS}).
            </p>
          </div>

          <div class="cap-field">
            <label for="th-max-hops">Agent-to-agent messages before pause</label>
            <input
              id="th-max-hops"
              class="input cap-num"
              type="number"
              disabled={capsSaving}
              min={HOPS_MIN}
              max={HOPS_MAX}
              step="1"
              placeholder={String(DEFAULT_MAX_AGENT_HOPS)}
              value={maxHopsInput}
              oninput={(e) => { maxHopsInput = e.currentTarget.value; capsSaved = false; }}
              aria-invalid={!!maxHopsParsed.error}
              aria-describedby="th-max-hops-hint{maxHopsParsed.error ? ' th-max-hops-err' : ''}"
              data-testid="threads-pref-max-hops"
            />
            {#if maxHopsParsed.error}
              <span class="cap-err" id="th-max-hops-err" use:announceShown={maxHopsParsed.error}>{maxHopsParsed.error}</span>
            {/if}
            <p class="hint-line" id="th-max-hops-hint">
              Brake on runaway ping-pong between linked threads before asking you to continue (0 = unlimited, up to {HOPS_MAX}; blank = {DEFAULT_MAX_AGENT_HOPS}).
            </p>
          </div>

          {#if capsError && capsDirty}
            <p class="cap-err" use:announceShown={capsError}>{capsError}</p>
          {/if}

          <div class="caps-actions">
            <button type="submit" class="btn primary" disabled={!capsDirty || !capsValid || capsSaving} data-testid="threads-pref-caps-save">
              {capsSaving ? 'Saving…' : 'Save limits'}
            </button>
            {#if capsSaved && !capsDirty}
              <span class="cap-saved" use:announceShown={'Concurrency limits saved.'}>Saved</span>
            {/if}
          </div>
        </form>
      </LoadState>
    {/if}
  </PageBody>
</div>

<style>
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .intro {
    margin-block: 0 var(--sp-4);
    max-inline-size: var(--settings-col);
    color: var(--text-dim);
    font-size: var(--fs-m);
  }
  .hint-line {
    margin-block: 6px 0;
    max-inline-size: var(--settings-col);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .toggle-block {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-inline-size: var(--settings-col);
  }
  /* A toggle after a choice's help text needs the gap a section title gives. */
  .hint-line + .toggle-block { margin-block-start: 14px; }
  .tg {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    cursor: pointer;
  }
  .tg input {
    margin-block-start: 2px;
  }
  .tg-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tg-label {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .tg-hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  @media (pointer: coarse) {
    .tg {
      min-block-size: calc(var(--hit-min) + 8px);
    }
  }
  .segmented > button:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  @media (pointer: coarse) {
    .segmented > button {
      min-block-size: calc(var(--hit-min) + 8px);
    }
  }
  .caps-form {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    margin-block-start: var(--sp-3);
    max-inline-size: var(--settings-col);
  }
  .cap-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .cap-field label {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .cap-num {
    max-inline-size: 140px;
  }
  .caps-actions {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    margin-block-start: 4px;
  }
  .cap-err {
    margin: 0;
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .cap-saved {
    color: var(--success);
    font-size: var(--fs-s);
  }
</style>
