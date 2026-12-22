<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import { onMount, onDestroy, tick } from 'svelte';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import type { GitRecoveryEntry, GitInteractivePlan, GitBisectState, RepoStatusResp, MergeResult, RefsResp } from '../../lib/api/types';
  import { git } from '../../lib/stores/git.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { gitBridge, type RecoveryMode } from '../../lib/diff/gitBridge.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { rebasePublishedNote } from './operationState';
  import { planRowKey } from './gitopsPlan';
  import { useSideLists } from './sideLists.svelte';

  let { repoId, initialMode = 'history', initialOnto, onclose, onresolve }: {
    repoId: string; initialMode?: RecoveryMode; initialOnto?: string;
    onclose: () => void; onresolve: () => void;
  } = $props();
  // This component is mounted per repository. Requests capture that identity;
  // closing while one runs cannot apply its result to another repository.
  // svelte-ignore state_referenced_locally
  const id = repoId;
  let alive = true;
  onDestroy(() => { alive = false; });
  // svelte-ignore state_referenced_locally
  let mode = $state<RecoveryMode>(initialMode);
  let busy = $state(false);
  // Spoken through the shell's always-mounted region: a status element
  // inserted together with its text is silent in VoiceOver.
  $effect(() => {
    if (busy) announce('Working…');
  });
  let error = $state('');
  let entries = $state.raw<GitRecoveryEntry[]>([]);
  let reflogFilter = $state('');
  let refSuggestions = $state.raw<string[]>([]);
  let more = $state(true);
  // svelte-ignore state_referenced_locally
  let onto = $state(initialOnto ?? '');
  let plan = $state<GitInteractivePlan | null>(null);
  function firstKeptIndex(): number {
    return plan?.commits.findIndex(c => c.action !== 'drop') ?? -1;
  }
  const firstKept = $derived(firstKeptIndex());
  const invalidFold = $derived(firstKept >= 0 && ['squash', 'fixup'].includes(plan!.commits[firstKept].action));
  let bisect = $state.raw<GitBisectState | null>(null);
  let good = $state(gitBridge.bisectTargets[id]?.good ?? '');
  let bad = $state(gitBridge.bisectTargets[id]?.bad ?? 'HEAD');
  const op = $derived(git.statusById[id]?.op_in_progress);

  const entryHayCache = new WeakMap<GitRecoveryEntry, string>();
  function entryHay(e: GitRecoveryEntry): string {
    let h = entryHayCache.get(e);
    if (h === undefined) { h = `${e.selector}\0${e.sha}\0${e.subject}`.toLowerCase(); entryHayCache.set(e, h); }
    return h;
  }
  const filteredEntries = $derived.by(() => {
    const q = reflogFilter.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter((e) => entryHay(e).includes(q));
  });
  let scrollEl = $state<HTMLDivElement | null>(null);
  const histLw = new ListWindow('.entry', { min: 60, overscan: 15, rowH: 52, selfScroll: true });
  const histWin = $derived(histLw.range(filteredEntries.length));
  $effect(() => {
    void histWin;
    histLw.measure(scrollEl);
  });

  /** Branch + recent reflog SHA suggestions for rebase/bisect revision inputs. */
  const revisionOptions = $derived.by(() => {
    const seen = new Set<string>(['HEAD']);
    for (const r of refSuggestions) seen.add(r);
    for (const e of entries.slice(0, 20)) seen.add(e.sha.slice(0, 10));
    return [...seen];
  });

  function copySha(e: MouseEvent, sha: string): void {
    e.stopPropagation();
    const val = e.shiftKey ? sha : sha.slice(0, 10);
    void copyWithToast(val, e.shiftKey ? 'full commit SHA' : 'commit SHA');
  }

  async function run(action: () => Promise<void>): Promise<void> {
    if (!alive || busy) return;
    busy = true; error = '';
    try { await action(); }
    catch (e) { if (alive) error = loadErrorText(e); }
    finally { if (alive) busy = false; }
  }
  async function loadHistory(reset = false): Promise<void> {
    const targetId = id;
    // Kept tips come only with the first page and are not reflog rows (G-005).
    const reflogRows = (list: GitRecoveryEntry[]) => list.filter((e) => !e.kept).length;
    const offset = reset ? 0 : reflogRows(entries);
    const rows = await api.get<GitRecoveryEntry[]>(`/repos/${encodeURIComponent(targetId)}/reflog?limit=50&skip=${offset}`);
    if (alive && id === targetId) { entries = reset ? rows : [...entries, ...rows]; more = reflogRows(rows) === 50; }
  }
  async function loadRefs(): Promise<void> {
    const targetId = id;
    try {
      const r = await api.get<RefsResp>(`/repos/${encodeURIComponent(targetId)}/refs`);
      if (!alive || id !== targetId) return;
      refSuggestions = [
        ...r.local.map((b) => b.name),
        ...r.remote.map((b) => b.name),
        ...r.tags.slice(0, 20).map((t) => t.name),
      ];
    } catch {
      /* best-effort suggestions */
    }
  }
  async function refresh(): Promise<void> {
    const targetId = id;
    await git.refreshStatus(targetId);
    const state = await api.get<GitBisectState>(`/repos/${encodeURIComponent(targetId)}/bisect`);
    if (alive && id === targetId) bisect = state;
    if (alive && id === targetId && mode === 'history') await loadHistory(true);
  }
  onMount(() => {
    void loadRefs();
    void run(async () => { await refresh(); if (mode !== 'history') await loadHistory(true); });
  });

  // HEAD, a branch or the bisect moved elsewhere: re-read the rows held (the
  // daemon answers at most 200 per read) and the bisect state. The filter, the
  // scroll position, a rebase plan and the revisions typed here stay.
  useSideLists(() => id, async () => {
    if (busy) return;
    const base = `/repos/${encodeURIComponent(id)}`;
    const held = Math.max(50, entries.filter((e) => !e.kept).length);
    const rows: GitRecoveryEntry[] = [];
    for (let skip = 0; skip < held; skip += 200) {
      const page = await api.bg.get<GitRecoveryEntry[]>(`${base}/reflog?limit=${Math.min(200, held - skip)}&skip=${skip}`);
      rows.push(...page);
      if (page.filter((e) => !e.kept).length < Math.min(200, held - skip)) break;
    }
    const state = await api.bg.get<GitBisectState>(`${base}/bisect`);
    if (!alive || busy) return;
    if (JSON.stringify(rows) !== JSON.stringify(entries)) entries = rows;
    more = rows.filter((e) => !e.kept).length >= held;
    if (JSON.stringify(state) !== JSON.stringify(bisect)) bisect = state;
    void loadRefs();
  });

  async function recover(entry: GitRecoveryEntry): Promise<void> {
    if (!alive || busy) return;
    const targetId = id;
    const name = await confirmer.promptText(`Create a branch at ${entry.sha.slice(0, 10)}. Your current branch and files stay in place.`, {
      title: 'Recover a commit', placeholder: `recovery/${entry.sha.slice(0, 8)}`, confirmLabel: 'Create branch',
    });
    if (!name || !alive || busy || id !== targetId) return;
    await run(async () => {
      const status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetId)}/branch`, { name, start_point: entry.sha, checkout: false });
      git.setStatus(targetId, status); toasts.success('Recovery branch created', name);
    });
  }
  function inspect(sha: string): void { gitBridge.focusCommit(id, sha); onclose(); }
  async function preview(): Promise<void> {
    const targetId = id;
    await run(async () => {
      plan = null;
      const result = await api.get<GitInteractivePlan>(`/repos/${encodeURIComponent(targetId)}/rebase/plan?onto=${encodeURIComponent(onto)}`);
      if (alive && id === targetId) plan = result;
    });
  }
  function move(index: number, delta: number): void {
    if (!plan || busy) return;
    const commits = [...plan.commits];
    const other = index + delta;
    if (other < 0 || other >= commits.length) return;
    [commits[index], commits[other]] = [commits[other], commits[index]];
    plan = { ...plan, commits };
  }
  /** G-272: on a row's action menu p/e/s/f set the action, Alt+↑/↓ move the row (focus follows). */
  async function planKey(e: KeyboardEvent, index: number): Promise<void> {
    if (!plan || busy) return;
    const k = planRowKey(e);
    if (!k) return;
    e.preventDefault();
    if ('action' in k) {
      const first = firstKeptIndex();
      if ((first >= 0 && index > first) || (k.action !== 'squash' && k.action !== 'fixup')) plan.commits[index].action = k.action;
      return;
    }
    move(index, k.move);
    await tick();
    document.querySelector<HTMLElement>(`[data-plan-row="${index + k.move}"] select`)?.focus();
  }
  async function startRebase(): Promise<void> {
    if (!alive || busy || !plan || invalidFold || firstKept < 0) return;
    const targetId = id;
    const snapshot = $state.snapshot(plan);
    const st = git.statusById[targetId];
    const published = st ? rebasePublishedNote(snapshot.commits.length, st.upstream, st.ahead) : '';
    const yes = await confirmer.ask(`Replay ${plural(snapshot.commits.length, 'commit')} in the displayed order onto ${snapshot.onto_sha.slice(0, 10)}? This rewrites local history.${published}`, {
      title: 'Start interactive rebase', confirmLabel: 'Start rebase', danger: true,
    });
    if (!yes || !alive || busy || id !== targetId) return;
    await run(async () => {
      const status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetId)}/rebase/plan`, snapshot);
      git.setStatus(targetId, status); if (alive && id === targetId) plan = null;
      await refresh();
      if (alive && id === targetId && status.changes.some(c => c.kind === 'conflicted')) onresolve();
    });
  }
  async function rebaseAction(action: 'continue' | 'skip' | 'abort'): Promise<void> {
    if (!alive || busy) return;
    const targetId = id;
    if (action !== 'continue' && !await confirmer.ask(action === 'skip' ? 'Skip the current commit and discard all uncommitted changes in this worktree?' : 'Abort the rebase and restore the original branch?', {
      title: action === 'skip' ? 'Skip commit' : 'Abort rebase', confirmLabel: action === 'skip' ? 'Skip' : 'Abort', danger: true,
    })) return;
    if (!alive || busy || id !== targetId) return;
    await run(async () => {
      let status: RepoStatusResp;
      if (action === 'continue') {
        const result = await api.post<MergeResult>(`/repos/${encodeURIComponent(targetId)}/merge/commit`, {}); status = result.repo_status;
      } else { status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetId)}/${action === 'skip' ? 'rebase/skip' : 'merge/abort'}`, {}); }
      git.setStatus(targetId, status); await refresh();
      if (alive && id === targetId && status.changes.some(c => c.kind === 'conflicted')) onresolve();
    });
  }
  async function bisectAction(action: 'start' | 'good' | 'bad' | 'skip' | 'reset'): Promise<void> {
    if (!alive || busy) return;
    const targetId = id;
    if (action === 'start' && !await confirmer.ask('Start bisect? Git will check out candidate commits for you to test, and End bisect returns to your current branch.', { title: 'Start bisect', confirmLabel: 'Start', danger: false })) return;
    if (!alive || busy || id !== targetId) return;
    await run(async () => {
      gitBridge.bisectTargets[targetId] = { good, bad };
      const state = await api.post<GitBisectState>(`/repos/${encodeURIComponent(targetId)}/bisect`, { op: action, good, bad, expected_head: bisect?.current_sha });
      if (alive && id === targetId) bisect = state;
      await git.refreshStatus(targetId);
    });
  }
</script>

<Modal title="Git recovery tools" width={820} dismissable={!busy} {onclose}>
  <div class="tools">
    <nav aria-label="Recovery tools">
      <!-- Mode switch is a segmented control, not three buttons with the active
           one painted as the primary action (which read as "click me"). -->
      <div class="segmented" role="group" aria-label="Recovery tool">
        {#each [{ id: 'history', label: 'Recovery history' }, { id: 'rebase', label: 'Interactive rebase' }, { id: 'bisect', label: 'Bisect' }] as tab}
          <button class:active={mode === tab.id} aria-pressed={mode === tab.id} onclick={() => { mode = tab.id as RecoveryMode; }}>{tab.label}</button>
        {/each}
      </div>
      <button class="btn" disabled={busy} onclick={() => run(refresh)}>Refresh</button>
    </nav>
    {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
    {#if busy}<p>Working…</p>{/if}
    <datalist id="git-recovery-refs-{id}">
      {#each revisionOptions as opt (opt)}
        <option value={opt}></option>
      {/each}
    </datalist>
    {#if mode === 'history'}
      <p>Browse previous HEAD positions and the tips Otto kept before a delete, reset, amend, rebase or discard (30 days). Recover creates a new branch without moving your current branch.</p>
      {#if entries.length > 0}
        <input
          type="search"
          dir="auto"
          placeholder="Filter reflog by selector, SHA, or message…"
          aria-label="Filter recovery history"
          bind:value={reflogFilter}
        />
      {/if}
      <div class="scroll" bind:this={scrollEl} bind:clientHeight={histLw.viewH} onscroll={histLw.onscroll}>
        {#if histWin.top}<div style:height="{histWin.top}px" aria-hidden="true"></div>{/if}
        {#each filteredEntries.slice(histWin.start, histWin.end) as entry (entry.selector)}
          <div class="entry">
            <div><code>{entry.selector} · {entry.sha.slice(0, 10)}</code><p>{entry.subject}</p></div>
            <button
              type="button"
              class="icon-btn"
              onclick={(e) => copySha(e, entry.sha)}
              title="Copy SHA ({entry.sha.slice(0, 10)}) — Shift-click for full SHA"
              aria-label="Copy SHA {entry.sha.slice(0, 10)}"
            ><Icon name="copy" size={12} /></button>
            <button type="button" class="btn small" onclick={() => inspect(entry.sha)}>Inspect</button>
            <button type="button" class="btn small" disabled={busy} onclick={() => recover(entry)}>Recover…</button>
          </div>
        {/each}
        {#if histWin.bottom}<div style:height="{histWin.bottom}px" aria-hidden="true"></div>{/if}
        {#if entries.length === 0 && !busy}<p>No recovery history is available.</p>{/if}
        {#if entries.length > 0 && filteredEntries.length === 0}<p>No reflog entries match “{reflogFilter}”.</p>{/if}
      </div>
      <button type="button" class="btn" disabled={busy || !more} onclick={() => run(() => loadHistory())}>Load more</button>
    {:else if mode === 'rebase'}
      {#if op === 'rebase'}
        <p>A rebase is in progress. At an Edit stop, amend the current commit from the graph’s WIP row, then continue.</p>
        <div class="actions">
          <button class="btn primary" disabled={busy} onclick={() => rebaseAction('continue')}>Continue rebase</button>
          <button class="btn" disabled={busy} onclick={onresolve}>Open conflict resolver</button>
          <button class="btn" disabled={busy} onclick={() => rebaseAction('skip')}>Skip commit…</button>
          <button class="btn danger" disabled={busy} onclick={() => rebaseAction('abort')}>Abort…</button>
        </div>
      {:else}
        <p>Preview linear commits, reorder them, squash or fix up into the previous commit, drop one, or stop to edit. Commit or stash changes before starting.</p>
        <div class="actions"><label>Onto revision <input dir="auto" list="git-recovery-refs-{id}" bind:value={onto} oninput={() => { plan = null; }} placeholder="main or a commit SHA" disabled={busy} /></label>
          <button class="btn" disabled={busy || !onto.trim()} onclick={preview}>Preview plan</button></div>
        {#if plan}
          <p>{plural(plan.commits.length, 'commit')} · current {plan.head_sha.slice(0, 10)} → onto {plan.onto_sha.slice(0, 10)}</p>
          <div class="scroll">
            {#each plan.commits as commit, index (commit.sha)}
              <div class="entry" data-plan-row={index}>
                <span>{index + 1}</span>
                <select aria-label="Action for {commit.subject}" title="p pick · e edit · s squash · f fixup · ⌥↑/⌥↓ move" bind:value={commit.action} disabled={busy} onkeydown={(e) => planKey(e, index)}>
                  <option value="pick">Pick</option><option value="edit">Edit</option><option value="squash" disabled={firstKept < 0 || index <= firstKept}>Squash</option><option value="fixup" disabled={firstKept < 0 || index <= firstKept}>Fixup (keep the previous message)</option><option value="drop">Drop</option>
                </select>
                <div><code>{commit.sha.slice(0, 10)}</code><p>{commit.subject}</p></div>
                <button
                  type="button"
                  class="icon-btn"
                  onclick={(e) => copySha(e, commit.sha)}
                  title="Copy SHA ({commit.sha.slice(0, 10)}) — Shift-click for full SHA"
                  aria-label="Copy SHA {commit.sha.slice(0, 10)}"
                ><Icon name="copy" size={12} /></button>
                <button class="btn small" aria-label="Move {commit.subject} up" title="Move {commit.subject} up" disabled={busy || index === 0} onclick={() => move(index, -1)}><Icon name="arrowUp" size={12} /></button>
                <button class="btn small" aria-label="Move {commit.subject} down" title="Move {commit.subject} down" disabled={busy || index === plan!.commits.length - 1} onclick={() => move(index, 1)}><Icon name="arrowDown" size={12} /></button>
              </div>
            {/each}
          </div>
          {#if invalidFold}<p class="error">The first commit you keep must be Pick or Edit.</p>{/if}
          <button class="btn primary" disabled={busy || firstKept < 0 || invalidFold} onclick={startRebase}>Start rebase…</button>
        {/if}
      {/if}
    {:else}
      {#if bisect?.active}
        <p>{bisect.finished ? 'First bad commit found' : 'Test the current candidate, then mark the result.'}</p>
        <div class="entry"><div><code>{bisect.first_bad ?? bisect.current_sha}</code><p>{bisect.current_subject}</p></div>
          <button
            type="button"
            class="icon-btn"
            onclick={(e) => copySha(e, bisect!.first_bad ?? bisect!.current_sha)}
            title="Copy SHA — Shift-click for full SHA"
            aria-label="Copy bisect commit SHA"
          ><Icon name="copy" size={12} /></button>
          <button class="btn" onclick={() => inspect(bisect!.first_bad ?? bisect!.current_sha)}>Inspect in graph</button></div>
        {#if bisect.remaining !== null && !bisect.finished}<p>{plural(bisect.remaining, 'commit')} {bisect.remaining === 1 ? 'remains' : 'remain'} in the range.</p>{/if}
        <div class="actions">
          {#if !bisect.finished}
            <button class="btn primary" disabled={busy} onclick={() => bisectAction('good')}>Works (good)</button>
            <button class="btn" disabled={busy} onclick={() => bisectAction('bad')}>Broken (bad)</button>
            <button class="btn" disabled={busy} onclick={() => bisectAction('skip')}>Can’t test (skip)</button>
          {/if}
          <button class="btn" disabled={busy} onclick={() => bisectAction('reset')}>End bisect / return to branch</button>
        </div>
        {#if bisect.output}<pre>{bisect.output}</pre>{/if}
        <details><summary>Bisect history</summary><pre>{bisect.log}</pre></details>
      {:else}
        <p>Choose known good and bad revisions, or select them from a commit’s graph menu. Progress survives closing Otto.</p>
        <label>Known good <input dir="auto" list="git-recovery-refs-{id}" bind:value={good} placeholder="Commit SHA or revision" disabled={busy} /></label>
        <label>Known bad <input dir="auto" list="git-recovery-refs-{id}" bind:value={bad} placeholder="HEAD" disabled={busy} /></label>
        <button class="btn primary" disabled={busy || !good.trim() || !bad.trim()} onclick={() => bisectAction('start')}>Start bisect…</button>
      {/if}
    {/if}
  </div>
</Modal>
<style>
  .tools { padding: 16px; display: flex; flex-direction: column; gap: 12px; min-width: 0; }
  nav, .actions { display: flex; flex-wrap: wrap; align-items: end; gap: 8px; }
  nav { align-items: center; justify-content: space-between; }
  p { margin: 4px 0; overflow-wrap: anywhere; }
  label { display: flex; flex-direction: column; gap: 4px; flex: 1; }
  input, select { padding: 6px; color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); min-width: 0; }
  .scroll { max-height: 45vh; overflow: auto; }
  .entry { display: flex; align-items: center; gap: 8px; padding: 10px 0; border-bottom: 1px solid var(--border); }
  .entry > div { flex: 1; min-width: 0; }
  code { font-size: var(--fs-xs); overflow-wrap: anywhere; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 25vh; overflow: auto; }
  .error { color: var(--danger); }
  @media (max-width: 640px) { .entry { flex-wrap: wrap; } .entry > div { flex-basis: 55%; } }
</style>
