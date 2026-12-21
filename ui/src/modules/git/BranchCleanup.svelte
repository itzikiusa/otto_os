<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  // Bulk branch delete: tick many local branches (optionally with their
  // upstream copies) or remote branches and delete them in one go. The
  // checked-out branch, the default branch (main / master / the repo's base)
  // and branches held by another worktree can't be ticked. Unmerged locals get
  // their own force warning; any remote deletion confirms the exact
  // `remote: branch` list first (outward-facing). Results are reported per
  // branch, inline and in a toast.
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { api } from '../../lib/api/client';
  import type { BranchDeleteItem, BranchDeleteResp, BranchDeleteResult, RefBranch, RefsResp, RepoStatusResp } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmOutward } from '../../lib/confirmOutward';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import {
    describeRemoteTargets,
    isStale,
    isUnmerged,
    planBranchDelete,
    protectionReason,
    resultLine,
    staleQuickPick,
    summarizeDelete,
    type ProtectContext,
  } from './gitopsPlan';
  import { explainBranchRowLanded } from './gitWorktreeBranchInsights';

  interface Props {
    repoId: string;
    refs: RefsResp;
    currentBranch: string | null;
    /** Branches checked out in another worktree. */
    inWorktree: Set<string>;
    /** Pre-ticked branch names (local names, or `remote/branch` for remote refs). */
    preselect?: string[];
    /** The list it opens on (the REMOTE header's trash opens on Remote). */
    initialTab?: 'local' | 'remote';
    onclose: () => void;
    ondone: (status: RepoStatusResp) => void;
  }
  let { repoId, refs, currentBranch, inWorktree, preselect = [], initialTab = 'local', onclose, ondone }: Props = $props();

  const branchKey = (b: Pick<RefBranch, 'remote' | 'name'>): string => `${b.remote ? 'remote' : 'local'}:${b.name}`;

  type Tab = 'local' | 'remote';
  let tab = $state<Tab>(untrack(() => initialTab));
  let filter = $state('');
  let alsoRemote = $state(false);
  let picked = $state.raw(
    untrack(
      () =>
        new Set<string>(
          preselect.map((n) => (n.startsWith('local:') || n.startsWith('remote:') ? n : `${initialTab}:${n}`)),
        ),
    ),
  );
  let busy = $state(false);
  let results = $state.raw<BranchDeleteResult[] | null>(null);
  /** What each row of `results` sent (the daemon answers in item order) — a
   *  "force" follow-up re-sends those rows; a name alone can be local AND remote. */
  let sent = $state.raw<BranchDeleteItem[]>([]);

  const ctx = $derived<ProtectContext>({ current: currentBranch, base: refs.base_branch ?? null, inWorktree });

  // OT-13.04: Fetch real patch-ID squash-merge matches for local branches so
  // squash-landed branches display their base, matching commit, and reason
  // independently of direct git ancestry.
  interface DaemonSquashMatch {
    branch: string;
    base: string;
    landed: boolean;
    mechanism: 'direct_merge' | 'squash_merge' | 'patch_equivalent' | 'not_landed';
    matching_base_commit_sha?: string | null;
    matching_base_subject?: string | null;
    patch_id?: string | null;
    reason: string;
    safe_to_delete: boolean;
  }
  let squashMatches = $state.raw<Record<string, DaemonSquashMatch>>({});
  $effect(() => {
    const id = repoId;
    const base = refs.base_branch ?? '';
    const unmergedLocalNames = refs.local
      .filter((b) => !b.merged_into_base && b.name !== base)
      .map((b) => b.name);
    const ctl = new AbortController();
    squashMatches = {};
    void (async () => {
      const BATCH_SIZE = 40;
      const accumulated: Record<string, DaemonSquashMatch> = {};
      if (unmergedLocalNames.length === 0) {
        const q = base ? `?base=${encodeURIComponent(base)}` : '';
        try {
          const res = await api.get<Record<string, DaemonSquashMatch>>(
            `/repos/${encodeURIComponent(id)}/branches/squash-matches${q}`,
            ctl.signal,
          );
          if (!ctl.signal.aborted && id === repoId && res) squashMatches = res;
        } catch {
          /* best-effort squash detection */
        }
        return;
      }
      for (let i = 0; i < unmergedLocalNames.length; i += BATCH_SIZE) {
        if (ctl.signal.aborted || id !== repoId) return;
        const chunk = unmergedLocalNames.slice(i, i + BATCH_SIZE);
        const params = new URLSearchParams();
        if (base) params.set('base', base);
        params.set('branches', chunk.join(','));
        try {
          const res = await api.get<Record<string, DaemonSquashMatch>>(
            `/repos/${encodeURIComponent(id)}/branches/squash-matches?${params.toString()}`,
            ctl.signal,
          );
          if (!ctl.signal.aborted && id === repoId && res) {
            Object.assign(accumulated, res);
            squashMatches = { ...accumulated };
          }
        } catch {
          /* best-effort squash detection for this batch */
        }
      }
    })();
    return () => ctl.abort();
  });

  function squashMatchFor(b: RefBranch): { sha: string; subject: string; patchId?: string | null } | null {
    if (b.remote) return null;
    const m = squashMatches[b.name];
    if (!m || !m.landed || m.mechanism === 'direct_merge') return null;
    if (m.matching_base_commit_sha) {
      return {
        sha: m.matching_base_commit_sha,
        subject: m.matching_base_subject ?? '',
        patchId: m.patch_id ?? null,
      };
    }
    return null;
  }

  const remoteNames = $derived(new Set(refs.remote.map((b) => b.name)));
  const isGone = (b: RefBranch): boolean => !b.remote && !!b.upstream_gone;
  const rows = $derived(tab === 'local' ? refs.local : refs.remote);
  const branchLowerCache = new WeakMap<RefBranch, string>();
  const branchLower = (b: RefBranch): string => {
    let low = branchLowerCache.get(b);
    if (low === undefined) { low = b.name.toLowerCase(); branchLowerCache.set(b, low); }
    return low;
  };
  const visible = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    return q ? rows.filter((b) => branchLower(b).includes(q)) : rows;
  });
  let listEl = $state<HTMLDivElement | null>(null);
  const bcLw = new ListWindow('.bc-row', { min: 80, overscan: 15, rowH: 28, selfScroll: true });
  const bcWin = $derived(bcLw.range(visible.length));
  $effect(() => {
    void bcWin;
    bcLw.measure(listEl);
  });
  const selectable = $derived(visible.filter((b) => protectionReason(b, ctx) === null));
  const mergedSelectable = $derived(
    selectable.filter((b) => b.merged_into_base || (b.merged_into?.length ?? 0) > 0 || Boolean(squashMatchFor(b))),
  );
  const goneSelectable = $derived(selectable.filter(isGone));
  const nowSec = Date.now() / 1000;
  const staleSelectable = $derived(staleQuickPick(selectable, nowSec));
  const allBranches = $derived([...refs.local, ...refs.remote]);
  const selected = $derived(allBranches.filter((b) => picked.has(branchKey(b)) && protectionReason(b, ctx) === null));
  const selLocal = $derived(selected.filter((b) => !b.remote));
  const selRemote = $derived(selected.filter((b) => b.remote));
  const withUpstream = $derived(selLocal.filter((b) => b.upstream && !isGone(b) && remoteNames.has(b.upstream)).length);
  const allVisiblePicked = $derived(selectable.length > 0 && selectable.every((b) => picked.has(branchKey(b))));

  function toggle(key: string): void {
    const next = new Set(picked);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    picked = next;
  }
  function toggleAllVisible(): void {
    const next = new Set(picked);
    for (const b of selectable) {
      const k = branchKey(b);
      if (allVisiblePicked) next.delete(k);
      else next.add(k);
    }
    picked = next;
  }
  function selectMerged(): void {
    const next = new Set(picked);
    for (const b of mergedSelectable) next.add(branchKey(b));
    picked = next;
  }
  function selectGone(): void {
    const next = new Set(picked);
    for (const b of goneSelectable) next.add(branchKey(b));
    picked = next;
  }
  function selectStale(): void {
    const next = new Set(picked);
    for (const b of staleSelectable) next.add(branchKey(b));
    picked = next;
  }
  function clearSelection(): void {
    picked = new Set();
  }

  let destroyed = false;
  onDestroy(() => { destroyed = true; });

  async function send(items: BranchDeleteItem[], targetRepo = repoId): Promise<BranchDeleteResult[] | null> {
    if (busy || destroyed || repoId !== targetRepo) return null;
    busy = true;
    try {
      const resp = await api.post<BranchDeleteResp>(`/repos/${encodeURIComponent(targetRepo)}/branches/delete`, { items });
      if (!destroyed && repoId === targetRepo) ondone(resp.status);
      return resp.results;
    } catch (e) {
      if (!destroyed) toastError('Couldn’t delete the branches', e);
      return null;
    } finally {
      if (!destroyed) busy = false;
    }
  }

  /** G-006: recreate the deleted local branches at the tips the daemon reported. */
  let restoring = false;
  async function restore(rs: BranchDeleteResult[], targetRepo = repoId): Promise<void> {
    if (typeof restoring === 'boolean' && restoring) return;
    if (typeof restoring === 'boolean') restoring = true;
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    let status: RepoStatusResp | null = null;
    try {
      for (const r of rs) {
        status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetRepo)}/branch`, { name: r.name, start_point: r.tip, checkout: false });
      }
      if (status && !isDestroyed() && repoId === targetRepo) ondone(status);
      toasts.success(`Restored ${plural(rs.length, 'local branch', 'local branches')}`);
    } catch (e) {
      if (typeof toastError === 'function') toastError('Couldn’t restore deleted branches', e);
    } finally {
      if (typeof restoring === 'boolean') restoring = false;
    }
  }

  function report(rs: BranchDeleteResult[], targetRepo = repoId): void {
    const s = summarizeDelete(rs);
    const back = rs.filter((r) => r.local_deleted && r.tip);
    const action = back.length > 0 ? { label: rs.some((r) => r.remote_deleted) ? 'Restore local' : 'Undo', run: () => restore(back, targetRepo) } : undefined;
    if (s.failed.length === 0) toasts.push('success', `Deleted ${plural(s.okCount, 'branch', 'branches')}`, undefined, 8000, { action });
    else if (rs.some((r) => r.local_deleted || r.remote_deleted)) {
      const partial = s.failed.some((r) => r.local_deleted || r.remote_deleted);
      toasts.push('warn', partial ? 'Branch deletion partially completed' : `Deleted ${s.okCount} of ${rs.length}`,
        `${plural(s.failed.length, 'branch', 'branches')} had errors — see the list`, 8000, { action });
    }
    else toasts.error('No branches deleted', `${plural(s.failed.length, 'branch', 'branches')} failed — see the list`);
  }

  async function deleteSelected(): Promise<void> {
    if (busy || selected.length === 0) return;
    const targetRepo = repoId;
    const unmerged = selLocal.filter(isUnmerged).map((b) => b.name);
    let forceUnmerged = false;
    if (unmerged.length > 0) {
      forceUnmerged = await confirmer.ask(
        `${plural(unmerged.length, 'branch', 'branches')} ${unmerged.length === 1 ? 'has' : 'have'} commits that aren’t in ${refs.base_branch ?? 'the default branch'} or any integration branch:\n\n${unmerged.map((n) => `• ${n}`).join('\n')}\n\nForce-deleting drops those commits from this repo. This cannot be undone.`,
        { title: 'Force-delete unmerged branches', confirmLabel: `Force delete ${unmerged.length}`, danger: true },
      );
      if (!forceUnmerged || destroyed || busy || repoId !== targetRepo) return;
    }
    const plan = planBranchDelete(selected, { alsoRemote, forceUnmerged, liveRemotes: remoteNames });
    const remoteCount = [...plan.remoteTargets.values()].reduce((n, l) => n + l.length, 0);
    if (remoteCount > 0) {
      const ok = await confirmOutward({
        verb: `Delete ${plural(remoteCount, 'remote branch', 'remote branches')}`,
        where: describeRemoteTargets(plan.remoteTargets),
        what: selLocal.length > 0 ? `Also deletes ${plural(selLocal.length, 'local branch', 'local branches')}: ${selLocal.map((b) => b.name).join(', ')}` : undefined,
        who: 'Everyone with access to the remote loses these branches; open pull requests from them may close.',
        danger: true,
      });
      if (!ok || destroyed || busy || repoId !== targetRepo) return;
    } else if (unmerged.length === 0) {
      const names = selLocal.map((b) => b.name);
      const ok = await confirmer.ask(
        `Delete ${plural(names.length, 'local branch', 'local branches')}?\n\n${names.map((n) => `• ${n}`).join('\n')}`,
        { title: 'Delete branches', confirmLabel: `Delete ${names.length}`, danger: true },
      );
      if (!ok || destroyed || busy || repoId !== targetRepo) return;
    }
    const rs = await send(plan.items, targetRepo);
    if (!rs || destroyed || repoId !== targetRepo) return;
    sent = plan.items;
    results = rs;
    report(rs, targetRepo);
  }

  async function forceRetry(): Promise<void> {
    const prev = results;
    if (busy || !prev) return;
    const targetRepo = repoId;
    const idx = prev.flatMap((r, i) => (r.error && r.needs_force ? [i] : []));
    const names = idx.map((i) => prev[i].name);
    if (names.length === 0) return;
    const ok = await confirmer.ask(
      `Git refused to delete ${names.length === 1 ? 'this branch' : 'these branches'} because ${names.length === 1 ? 'it isn’t' : 'they aren’t'} fully merged:\n\n${names.map((n) => `• ${n}`).join('\n')}\n\nForce-delete and drop the unmerged commits? This cannot be undone.`,
      { title: 'Force-delete unmerged branches', confirmLabel: `Force delete ${names.length}`, danger: true },
    );
    if (!ok || destroyed || busy || repoId !== targetRepo) return;
    const items = idx.map((i) => ({ ...sent[i], force: true }));
    const rs = await send(items, targetRepo);
    if (!rs || destroyed || repoId !== targetRepo) return;
    const next = [...prev];
    idx.forEach((i, k) => { next[i] = rs[k]; sent[i] = items[k]; });
    results = next;
    report(rs, targetRepo);
  }

  function badge(b: RefBranch, landedInfo: ReturnType<typeof explainBranchRowLanded>): string {
    if (b.merged_into_base || (b.merged_into?.length ?? 0) > 0) {
      return `in ${(b.merged_into?.length ? b.merged_into : [refs.base_branch ?? 'base']).join(', ')}`;
    }
    if (landedInfo?.landed) {
      return landedInfo.badgeLabel;
    }
    return b.remote ? '' : 'unmerged';
  }
</script>

<Modal title="Delete branches" width={620} height={640} {onclose} dismissable={!busy}>
  {#if results}
    <div class="results" role="list" aria-label="Delete results">
      {#each results as r, i (i)}
        <div class="res" role="listitem" class:fail={!!r.error}>
          <Icon name={r.error ? 'warning' : 'check'} size={12} />
          <span class="mono name">{sent[i]?.local === false ? `${r.remote}/${r.name}` : r.name}</span>
          <span class="dim line">{resultLine(r)}</span>
        </div>
      {/each}
    </div>
  {:else}
    <div class="body">
      <div class="bar">
        <Tabs
          label="Branch kind"
          size="s"
          tabs={[{ id: 'local', label: 'Local', count: refs.local.length }, { id: 'remote', label: 'Remote', count: refs.remote.length }]}
          value={tab}
          onchange={(id) => (tab = id as Tab)}
        />
        <input class="filter" dir="ltr" type="search" placeholder="Filter branches" aria-label="Filter branches" bind:value={filter} />
      </div>
      <div class="bar small">
        <label class="chk"><input type="checkbox" checked={allVisiblePicked} disabled={selectable.length === 0} onchange={toggleAllVisible} /> Select all shown</label>
        <div class="quick-picks">
          <button
            type="button"
            class="btn small ghost"
            onclick={selectMerged}
            disabled={mergedSelectable.length === 0}
            title="Tick every shown branch already contained in an integration branch"
          >Select merged ({mergedSelectable.length})</button>
          {#if tab === 'local'}
            <button
              type="button"
              class="btn small ghost"
              onclick={selectGone}
              disabled={goneSelectable.length === 0}
              title="Tick every shown local branch whose upstream remote branch is gone"
            >Select gone ({goneSelectable.length})</button>
            <button
              type="button"
              class="btn small ghost"
              onclick={selectStale}
              disabled={staleSelectable.length === 0}
              title="Tick every shown merged local branch with no commit in 90 days; stale unmerged branches need their own tick"
            >Select stale ({staleSelectable.length})</button>
          {/if}
          {#if selected.length > 0}
            <button
              type="button"
              class="btn small ghost"
              onclick={clearSelection}
              title="Clear all selected branches"
            >Clear ({selected.length})</button>
          {/if}
        </div>
      </div>
      <div class="list" role="list" bind:this={listEl} bind:clientHeight={bcLw.viewH} onscroll={bcLw.onscroll}>
        {#if bcWin.top}<div style:height="{bcWin.top}px" aria-hidden="true"></div>{/if}
        {#each visible.slice(bcWin.start, bcWin.end) as b (branchKey(b))}
          {@const key = branchKey(b)}
          {@const why = protectionReason(b, ctx)}
          {@const squash = squashMatchFor(b)}
          {@const landedInfo = explainBranchRowLanded(b, refs.base_branch ?? null, squash)}
          {@const mark = badge(b, landedInfo)}
          {@const gone = isGone(b)}
          <label class="bc-row" class:locked={!!why} role="listitem" title={why ? `${b.name} — ${why}, can’t be deleted here` : landedInfo ? `${b.name} — ${landedInfo.reason}` : b.name}>
            <input type="checkbox" checked={!why && picked.has(key)} disabled={!!why || busy} onchange={() => toggle(key)} aria-label={`Select ${b.remote ? 'remote ' : 'local '}${b.name}`} />
            <span class="mono name">{b.name}</span>
            {#if why}
              <span class="tag dim"><Icon name="lock" size={12} />{why}</span>
            {:else if mark}
              <span class="tag" class:warn={mark === 'unmerged'} class:ok={mark !== 'unmerged'} title={landedInfo?.reason} data-testid={squash ? 'branch-squash-landed' : undefined}>{mark}</span>
            {/if}
            {#if gone}
              <span class="tag warn" title={landedInfo?.reason ?? `Upstream ${b.upstream} no longer exists on the remote`}>gone</span>
            {/if}
            {#if isStale(b, nowSec)}
              <span class="tag dim" title="No commit in 90 days">stale</span>
            {/if}
            {#if (b.ahead ?? 0) > 0 && (b.behind ?? 0) > 0}
              <span class="tag warn" title="{b.name} and {b.upstream} both have commits the other lacks">diverged</span>
            {/if}
            {#if !b.remote && ((b.ahead ?? 0) > 0 || (b.behind ?? 0) > 0)}
              <span class="tag dim">{#if (b.ahead ?? 0) > 0}↑{b.ahead}{/if}{#if (b.behind ?? 0) > 0} ↓{b.behind}{/if}</span>
            {/if}
            {#if !b.remote && b.upstream}<span class="tag dim mono">{b.upstream}</span>{/if}
          </label>
        {:else}
          <EmptyState icon="branch" title={filter ? 'No branches match' : tab === 'local' ? 'No local branches' : 'No remote branches'} variant="panel" headingLevel={4} />
        {/each}
        {#if bcWin.bottom}<div style:height="{bcWin.bottom}px" aria-hidden="true"></div>{/if}
      </div>
      {#if selLocal.length > 0}
        <label class="chk opt">
          <input type="checkbox" bind:checked={alsoRemote} disabled={withUpstream === 0 || busy} />
          Also delete their remote branches ({withUpstream} of {selLocal.length} have a live remote upstream)
        </label>
      {/if}
    </div>
  {/if}

  {#snippet footer()}
    {#if results}
      {@const needForce = summarizeDelete(results).needForce}
      {#if needForce.length > 0}
        <button class="btn danger" disabled={busy} onclick={forceRetry}>Force delete {needForce.length} unmerged…</button>
      {/if}
      <button class="btn primary" disabled={busy} onclick={onclose}>Done</button>
    {:else}
      <span class="dim summary">
        {plural(selLocal.length, 'local')}{selRemote.length ? ` · ${plural(selRemote.length, 'remote')}` : ''}{alsoRemote && withUpstream ? ` · ${withUpstream} upstream` : ''}
      </span>
      <button class="btn ghost" onclick={onclose} disabled={busy}>Cancel</button>
      <button class="btn danger" disabled={busy || selected.length === 0} onclick={deleteSelected}>
        {busy ? `Deleting ${plural(selected.length, 'branch', 'branches')}…` : `Delete ${plural(selected.length, 'branch', 'branches')}…`}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    min-height: 0;
    height: 100%;
  }
  .bar {
    display: flex;
    gap: var(--sp-2);
    align-items: center;
    flex-wrap: wrap;
  }
  .bar.small {
    font-size: var(--fs-xs);
    justify-content: space-between;
  }
  .quick-picks {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    flex-wrap: wrap;
  }
  .filter {
    flex: 1;
    min-width: 140px;
  }
  .list {
    flex: 1;
    min-height: 160px;
    max-height: 50vh;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .bc-row {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-1) var(--sp-2);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .bc-row:hover {
    background: var(--hover);
  }
  .bc-row.locked {
    cursor: default;
    color: var(--text-dim);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tag {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    max-width: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tag.warn {
    color: var(--warning);
  }
  .tag.ok {
    color: var(--success);
  }
  .chk {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    font-size: var(--fs-xs);
  }
  .opt {
    font-size: var(--fs-s);
  }
  .summary {
    margin-inline-end: auto;
    font-size: var(--fs-xs);
  }
  .results {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 60vh;
    overflow-y: auto;
  }
  .res {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--success);
    padding: var(--sp-1) 0;
  }
  .res.fail {
    color: var(--danger);
  }
  .res .name {
    color: var(--text);
    flex: 0 1 auto;
  }
  .res .line {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
</style>
