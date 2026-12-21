<script lang="ts">
  import { plural } from '../../lib/plural';
  import { providerErrorText } from '../../lib/loadError';
  import { rel } from '../../lib/stores/now.svelte';
  // Focus view (GitKraken-style): everything "mine" across the whole install in
  // one place — MY PULL REQUESTS (open PRs aggregated across every registered
  // repo, grouped by forge) and MY WORK (Jira issues assigned to me, rebuilt
  // into project → epic → story → subtask hierarchy). Rows deep-link both ways:
  // into the Otto repo tab and out to the provider.
  import { untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import { getIssue, listIssueAccounts, myWork } from '../../lib/api/issues';
  import type { GitAccount, IssueAccount, IssueDetail, MyWorkIssue, PrSummary, Repo } from '../../lib/api/types';
  import { git } from '../../lib/stores/git.svelte';
  import { router } from '../../lib/router.svelte';
  import { openExternal } from '../../lib/external';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import IssueHandoff from './IssueHandoff.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import {
    emptyPrList, focusPrKeyAction, focusPrRowKey, freshPrs, groupPrRowsByForge, minePrRows,
    orderedFocusPrRows, prCandidateRepos, readFocusNavState, resolveFocusPrAction,
    saveFocusNavState, savePrs, stepFocusPrSelection, type FocusPrFilter, type FocusPrRow as PrRow,
  } from './focusPrHelpers';
  import { fetchFocusPrs } from './focusPrLoader'; import { fmtLocalDateTime } from '../../lib/dateFmt';

  const initialNav = readFocusNavState();
  let prRows = $state.raw<PrRow[]>([]);
  let prsLoading = $state(true);
  /** Repos whose PR listing failed (no forge account, network) — shown once. */
  let prErrors = $state(0);
  let prFilter = $state<FocusPrFilter>(initialNav.prFilter);
  let focusedPrKey = $state<string | null>(initialNav.activeKey);
  let focusMainEl: HTMLDivElement | undefined = $state();
  let restoredScroll = false;
  let myHandles = $state<Set<string>>(new Set());
  let prsRevision = 0;
  let prsAbort: AbortController | null = null;

  async function loadPrs(force = false): Promise<void> {
    const hit = !force && freshPrs(prCandidateRepos(git.allRepos));
    if (hit) return void ({ rows: prRows, errors: prErrors, handles: myHandles } = hit, (prsLoading = false));
    prsAbort?.abort();
    const ctl = new AbortController();
    prsAbort = ctl;
    const rev = ++prsRevision;
    const stale = () => ctl.signal.aborted || rev !== prsRevision;
    prsLoading = true;
    prErrors = 0;
    try {
      if (!git.allReposLoaded) await git.loadAllRepos();
      if (stale()) return;
      const accs = await api.get<GitAccount[]>('/git/accounts', ctl.signal).catch(() => null);
      if (stale()) return;
      if (accs) myHandles = new Set(accs.map((a) => a.username.toLowerCase()).filter(Boolean));
      const candidates = prCandidateRepos(git.allRepos);
      const res = await fetchFocusPrs({
        candidates,
        force,
        signal: ctl.signal,
        isStale: stale,
        bgGet: (path, sig) => api.bg.get(path, sig),
        onIncremental: (rows, errors) => {
          prRows = rows;
          prErrors = errors;
          if (rows.length > 0) prsLoading = false;
        },
      });
      if (!res || stale()) return;
      prErrors = res.errors;
      prRows = res.rows;
      savePrs(candidates, res.rows, res.errors, myHandles);
    } finally {
      if (prsAbort === ctl) prsAbort = null;
      if (!stale()) prsLoading = false;
    }
  }

  const visiblePrRows = $derived(prFilter === 'mine' && myHandles.size > 0 ? minePrRows(prRows) : prRows);
  const prGroups = $derived(groupPrRowsByForge(visiblePrRows));
  const orderedPrRows = $derived(orderedFocusPrRows(prGroups));
  const orderedPrKeys = $derived(orderedPrRows.map(focusPrRowKey));

  $effect(() => { saveFocusNavState({ prFilter, activeKey: focusedPrKey }); });
  $effect(() => {
    if (restoredScroll || prsLoading || !focusMainEl || orderedPrRows.length === 0) return;
    restoredScroll = true;
    const saved = readFocusNavState();
    requestAnimationFrame(() => {
      if (!focusMainEl) return;
      if (saved.scrollTop > 0) focusMainEl.scrollTop = saved.scrollTop;
      if (saved.activeKey) {
        const el = focusMainEl.querySelector<HTMLElement>(`[data-pr-key="${CSS.escape(saved.activeKey)}"]`);
        el?.scrollIntoView({ block: 'nearest' });
      }
    });
  });

  function openFocusPr(row: PrRow): void {
    const key = focusPrRowKey(row);
    focusedPrKey = key;
    saveFocusNavState({ prFilter, activeKey: key, scrollTop: focusMainEl?.scrollTop ?? 0 });
    const act = resolveFocusPrAction(row, git.allRepos);
    if (act.kind === 'otto') router.go(act.route);
    else if (act.kind === 'external') openExternal(act.url);
  }

  function onFocusKeydown(e: KeyboardEvent): void {
    const act = focusPrKeyAction(e);
    if (!act || orderedPrKeys.length === 0) return;
    if (act === 'open') {
      const targetKey = focusedPrKey ?? orderedPrKeys[0];
      const hit = orderedPrRows.find((r) => focusPrRowKey(r) === targetKey);
      if (hit) { e.preventDefault(); openFocusPr(hit); }
      return;
    }
    const nextKey = stepFocusPrSelection(orderedPrKeys, focusedPrKey, act === 'next' ? 1 : -1);
    if (!nextKey) return;
    e.preventDefault();
    focusedPrKey = nextKey;
    requestAnimationFrame(() => {
      const rowEl = focusMainEl?.querySelector<HTMLElement>(`[data-pr-key="${CSS.escape(nextKey)}"]`);
      rowEl?.scrollIntoView({ block: 'nearest' });
      rowEl?.querySelector<HTMLButtonElement>('.fx-pr-title')?.focus();
    });
  }

  // ── MY WORK (Jira) ──────────────────────────────────────────────────────────
  let issueAccounts = $state.raw<IssueAccount[]>([]);
  let accountsError = $state<string | null>(null);
  let issueAccountId = $state<string>('');
  /** The selected account's tracker name — copy and "Open in" follow it. */
  const tracker = $derived(issueAccounts.find((a) => a.id === issueAccountId)?.provider === 'linear' ? 'Linear' : 'Jira');
  let work = $state.raw<MyWorkIssue[]>([]);
  let workLoading = $state(true);
  let workError = $state<string | null>(null);

  async function loadAccounts(): Promise<void> {
    accountsError = null;
    workLoading = true;
    try {
      issueAccounts = await listIssueAccounts();
      if (!issueAccountId && issueAccounts[0]) issueAccountId = issueAccounts[0].id;
    } catch (e) {
      accountsError = providerErrorText(e) || 'The account service did not answer.';
    } finally {
      if (issueAccounts.length === 0) workLoading = false;
    }
  }

  let workRevision = 0;

  async function loadWork(accountId: string): Promise<void> {
    const revision = ++workRevision;
    workLoading = true;
    workError = null;
    try {
      const next = await myWork(accountId);
      if (revision === workRevision && accountId === issueAccountId) work = next;
    } catch (e) {
      if (revision !== workRevision || accountId !== issueAccountId) return;
      work = [];
      workError = providerErrorText(e);
    } finally {
      if (revision === workRevision && accountId === issueAccountId) workLoading = false;
    }
  }

  $effect(() => {
    // Once per mount: loadPrs reads git.allReposLoaded, whose flip re-ran both (a Retry replaced mid-click).
    untrack(() => { void loadPrs(); void loadAccounts(); });
    return () => {
      prsRevision++;
      prsAbort?.abort();
      prsAbort = null;
    };
  });
  $effect(() => {
    const id = issueAccountId;
    untrack(closeQuick);
    work = [];
    if (id) void loadWork(id); else { workLoading = false; workError = null; }
    return () => { workRevision++; };
  });

  // Hierarchy: project → (parent group | top-level issue) → children.
  interface WorkNode {
    issue: MyWorkIssue;
    children: WorkNode[];
  }
  interface ParentGroup {
    key: string;
    summary: string;
    type: string;
    /** True when the parent itself is one of MY issues (renders as a node). */
    children: WorkNode[];
  }
  interface ProjectGroup {
    key: string;
    name: string;
    groups: ParentGroup[];
    loose: WorkNode[];
  }

  const projects = $derived.by((): ProjectGroup[] => {
    const byKey = new Map<string, WorkNode>();
    for (const w of work) byKey.set(w.key, { issue: w, children: [] });

    const projs = new Map<string, ProjectGroup>();
    const projOf = (w: MyWorkIssue): ProjectGroup => {
      let p = projs.get(w.project_key);
      if (!p) {
        p = { key: w.project_key, name: w.project_name, groups: [], loose: [] };
        projs.set(w.project_key, p);
      }
      return p;
    };

    for (const w of work) {
      const node = byKey.get(w.key)!;
      if (w.parent_key && byKey.has(w.parent_key)) {
        // Parent is also mine → nest directly under it.
        byKey.get(w.parent_key)!.children.push(node);
        continue;
      }
      const proj = projOf(w);
      if (w.parent_key) {
        // Parent exists but isn't mine → synthetic group header (epic/story).
        let g = proj.groups.find((g) => g.key === w.parent_key);
        if (!g) {
          g = {
            key: w.parent_key,
            summary: w.parent_summary ?? w.parent_key,
            type: w.parent_type ?? '',
            children: [],
          };
          proj.groups.push(g);
        }
        g.children.push(node);
      } else {
        proj.loose.push(node);
      }
    }
    return [...projs.values()];
  });

  // ── Issue quick view: the page's Detail pane (inline while the lists keep
  // their room, else a right sheet; ⌥⌘B reopens the last issue) ─────────────
  let quickKey = $state<string | null>(null);
  let lastQuick: string | null = null;
  let quickIssue = $state<IssueDetail | null>(null);
  let quickLoading = $state(false);
  let quickError = $state<string | null>(null);

  let quickRevision = 0;

  async function openQuick(key: string): Promise<void> {
    const revision = ++quickRevision;
    const accountId = issueAccountId;
    quickError = null;
    quickKey = lastQuick = key;
    quickIssue = null;
    quickLoading = true;
    try {
      const next = await getIssue(accountId, key);
      if (revision === quickRevision && accountId === issueAccountId) quickIssue = next;
    } catch (e) {
      if (revision === quickRevision) {
        quickIssue = null;
        quickError = providerErrorText(e);
      }
    } finally {
      if (revision === quickRevision) quickLoading = false;
    }
  }

  function closeQuick(): void {
    quickRevision++;
    quickLoading = false;
    quickKey = null;
    quickIssue = null;
  }

  // ── Formatting ──────────────────────────────────────────────────────────────
  /** Dense "3m" / "2h" label via the shared clock (`rel`, compact style). */
  function ago(iso: string | null): string {
    return iso ? rel(iso, { compact: true }) : '';
  }

  const CI_LABEL: Record<string, string> = {
    success: 'CI passing',
    passing: 'CI passing',
    failure: 'CI failing',
    failed: 'CI failing',
    failing: 'CI failing',
    pending: 'CI running', unknown: 'CI unknown',
  };

  const forgeLabel: Record<string, string> = {
    github: 'GitHub',
    bitbucket: 'Bitbucket',
    gitlab: 'GitLab',
    other: 'Other',
  };
</script>

{#snippet issueRow(node: WorkNode, depth: number)}
  <div class="fx-issue" style="padding-inline-start:{10 + depth * 18}px">
    <button
      class="fx-issue-main"
      class:quick-open={quickKey === node.issue.key}
      onclick={(e) => { e.currentTarget.focus(); void openQuick(node.issue.key); }}
      title="Quick view {node.issue.key}"
    >
      <span class="fx-type t-{node.issue.issue_type.toLowerCase().replace(/[^a-z]+/g, '-')}">{node.issue.issue_type}</span>
      <span class="mono fx-key">{node.issue.key}</span>
      <span class="fx-summary">{node.issue.summary}</span>
      <span class="grow"></span>
      {#if node.issue.priority}<span class="fx-prio dim">{node.issue.priority}</span>{/if}
      <span class="fx-status">{node.issue.status}</span>
      <span class="fx-ago dim" title={node.issue.updated_at ? `Updated ${fmtLocalDateTime(node.issue.updated_at)}` : undefined}>{ago(node.issue.updated_at)}</span>
    </button>
    <button
      class="fx-ext"
      onclick={() => openExternal(node.issue.url)}
      title="Open in {tracker}"
      aria-label="Open {node.issue.key} in {tracker}"
    >
      <Icon name="external" size={12} />
    </button>
  </div>
  {#each node.children as child (child.issue.key)}
    {@render issueRow(child, depth + 1)}
  {/each}
{/snippet}

<div class="focus" {@attach (el) => { el.addEventListener('keydown', onFocusKeydown); return () => el.removeEventListener('keydown', onFocusKeydown); }}>
  <div class="focus-main" bind:this={focusMainEl} onscroll={() => { if (focusMainEl) saveFocusNavState({ scrollTop: focusMainEl.scrollTop }); }}>
    <!-- ── MY PULL REQUESTS ── -->
    <section class="fx-section">
      <header class="row fx-head">
        <!-- "All open" lists every open PR across the registered repos, not just
             the user's — the heading says which one is showing. -->
        <span class="section-title fx-title">{prFilter === 'mine' && myHandles.size > 0 ? 'My pull requests' : 'Open pull requests'}</span>
        <Badge tone="accent"><span class="num">{visiblePrRows.length}</span></Badge>
        <span class="grow"></span>
        <div class="pr-controls">
          {#if myHandles.size > 0}
            <div class="segmented" role="group" aria-label="Which pull requests">
              <button aria-pressed={prFilter === 'all'} class:active={prFilter === 'all'} onclick={() => (prFilter = 'all')}>All open</button>
              <button aria-pressed={prFilter === 'mine'} class:active={prFilter === 'mine'} onclick={() => (prFilter = 'mine')}>Opened by me</button>
            </div>
          {/if}
          <button class="icon-btn" onclick={() => void loadPrs(true)} title="Refresh pull requests" aria-label="Refresh pull requests">
            <Icon name="refresh" size={14} />
          </button>
        </div>
      </header>

      {#if prsLoading}
        <Skeleton rows={4} height={26} label="pull requests" />
      {:else if prGroups.length === 0}
        {@const linked = prCandidateRepos(git.allRepos).length}
        <div class="fx-empty dim">
          {emptyPrList(linked, prErrors, prFilter === 'mine')}
        </div>
      {:else}
        {#if prErrors > 0}
          <div class="fx-warn dim">Couldn’t list pull requests for {plural(prErrors, 'repo')} (missing account or permissions) — showing the rest.</div>
        {/if}
        {#each prGroups as [forge, rows] (forge)}
          <div class="fx-group-head">
            <ProviderIcon provider={forge} size={13} />
            <span>{forgeLabel[forge] ?? forge}</span>
            <Badge tone="accent"><span class="num">{rows.length}</span></Badge>
          </div>
          {#each rows as row (row.repo.id + '#' + row.pr.number)}
            {@const rowKey = focusPrRowKey(row)}
            <div class="fx-pr" class:kb-selected={focusedPrKey === rowKey} data-pr-key={rowKey}>
              <span class="fx-ago dim" title="Updated {fmtLocalDateTime(row.pr.updated_at)}">{ago(row.pr.updated_at)}</span>
              <button
                type="button"
                class="fx-pr-title"
                aria-current={focusedPrKey === rowKey ? 'true' : undefined}
                onfocus={() => (focusedPrKey = rowKey)}
                onclick={() => openFocusPr(row)}
                title="Open #{row.pr.number} in Otto"
              >
                <span class="mono fx-pr-num">#{row.pr.number}</span>
                {#if row.pr.draft}<span class="fx-draft">draft</span>{/if}
                <span class="fx-pr-text">{row.pr.title}</span>
              </button>
              <span class="dim fx-pr-author" title="Author">{row.pr.author}</span>
              <button
                type="button"
                class="fx-repo-link"
                onclick={() => {
                  saveFocusNavState({ prFilter, activeKey: rowKey, scrollTop: focusMainEl?.scrollTop ?? 0 });
                  git.openRepoTab(row.repo.id, 'prs');
                  router.go(`git/${row.repo.id}/prs`);
                }}
                title="Open {row.repo.name} pull requests in Otto"
              >
                <Icon name="branch" size={12} />
                <span class="fx-repo-name">{row.repo.name}</span>
              </button>
              <span class="fx-branch mono" title="{row.pr.source_branch} → {row.pr.target_branch}">
                {row.pr.source_branch}
              </span>
              {#if row.pr.ci_status}
                <span class="fx-ci ci-{row.pr.ci_status}" title="CI {row.pr.ci_status}">{CI_LABEL[row.pr.ci_status] ?? row.pr.ci_status}</span>
              {/if}
              <button
                type="button"
                class="fx-ext"
                onclick={() => openExternal(row.pr.url)}
                title="Open #{row.pr.number} on {forgeLabel[forge] ?? forge}"
                aria-label="Open #{row.pr.number} on {forgeLabel[forge] ?? forge}"
              >
                <Icon name="external" size={12} />
              </button>
            </div>
          {/each}
        {/each}
      {/if}
    </section>

    <!-- ── MY WORK (Jira) ── -->
    <section class="fx-section">
      <header class="row fx-head">
        <span class="section-title fx-title">My {tracker} work</span>
        {#if !workLoading && work.length > 0}<Badge tone="accent"><span class="num">{work.length}</span></Badge>{/if}
        <span class="grow"></span>
        {#if issueAccounts.length > 1}
          <select class="input fx-account" bind:value={issueAccountId} title="Issue-tracker account">
            {#each issueAccounts as a (a.id)}
              <option value={a.id}>{a.label}</option>
            {/each}
          </select>
        {/if}
        {#if issueAccountId}
          <button class="icon-btn" onclick={() => void loadWork(issueAccountId)} title="Refresh my {tracker} work" aria-label="Refresh my {tracker} work">
            <Icon name="refresh" size={14} />
          </button>
        {/if}
      </header>

      {#if accountsError}
        <LoadState variant="compact" what="issue-tracker accounts" error={accountsError} empty onretry={() => void loadAccounts()} />
      {:else if issueAccounts.length === 0 && !workLoading}
        <div class="row fx-empty dim fx-empty-row">
          <span>Connect a Jira or Linear account to see the issues assigned to you here.</span>
          <button class="btn small" onclick={() => router.go('settings/jira')}><Icon name="ticket" size={12} /> Add account…</button>
        </div>
      {:else if workLoading}
        <Skeleton rows={5} height={24} label="work items" />
      {:else if workError}
        <LoadState variant="compact" what="your {tracker} work" error={workError} empty onretry={() => void loadWork(issueAccountId)} />
      {:else if work.length === 0}
        <div class="fx-empty dim">No open issues are assigned to you.</div>
      {:else}
        {#each projects as proj (proj.key)}
          <div class="fx-group-head">
            <Icon name="folder" size={12} />
            <span>{proj.name || proj.key}</span>
            <span class="mono dim">{proj.key}</span>
          </div>
          {#each proj.groups as g (g.key)}
            <div class="fx-parent">
              <span class="fx-type t-epic">{g.type || 'Parent'}</span>
              <span class="mono fx-key dim">{g.key}</span>
              <span class="fx-parent-summary">{g.summary}</span>
            </div>
            {#each g.children as node (node.issue.key)}
              {@render issueRow(node, 1)}
            {/each}
          {/each}
          {#each proj.loose as node (node.issue.key)}
            {@render issueRow(node, 0)}
          {/each}
        {/each}
      {/if}
    </section>
  </div>
  <DetailPane module="git" pane="issue" open={quickKey !== null} title={quickKey ?? 'Issue'} onclose={closeQuick}
    ontoggle={() => (quickKey !== null ? closeQuick() : lastQuick && void openQuick(lastQuick))} testid="fx-quick">
    {#snippet action()}
      {#if quickIssue}<IssueHandoff issue={quickIssue} accountId={issueAccountId} label={issueAccounts.find(a => a.id === issueAccountId)?.label ?? tracker} />{/if}
      <button class="icon-btn" onclick={() => quickIssue && openExternal(quickIssue.url)} disabled={!quickIssue} aria-label="Open in {tracker}" title="Open in {tracker}">
        <Icon name="external" size={14} />
      </button>
    {/snippet}
    {#if quickLoading}
      <Skeleton rows={6} height={20} label="item details" />
    {:else if quickIssue}
      <div class="fx-quick-body">
        <div class="fx-quick-summary">{quickIssue.summary}</div>
        <div class="fx-quick-meta">
          <span class="fx-type">{quickIssue.issue_type}</span>
          <span class="fx-status">{quickIssue.status}</span>
          {#if quickIssue.assignee}<span class="dim">→ {quickIssue.assignee}</span>{/if}
        </div>
        {#if quickIssue.description}
          <pre class="fx-quick-desc">{quickIssue.description}</pre>
        {:else}
          <div class="dim" style="font-size: var(--fs-s)">No description.</div>
        {/if}
      </div>
    {:else}
      <div class="fx-empty">
        <LoadState variant="compact" what={quickKey ?? 'the issue'} error={quickError || 'Try again.'} empty onretry={() => quickKey && void openQuick(quickKey)} />
      </div>
    {/if}
  </DetailPane>
</div>

<style>
  .focus { display: flex; height: 100%; min-height: 0; }
  .focus-main { flex: 1; min-width: 0; overflow-y: auto; overscroll-behavior: contain; padding: 14px 16px 24px; display: flex; flex-direction: column; gap: 22px; }
  .fx-section { display: flex; flex-direction: column; }
  .fx-head, .fx-empty-row { flex-wrap: wrap; }
  .fx-head { padding-block-end: var(--sp-3); border-block-end: 1px solid var(--border); margin-block-end: var(--sp-2); }
  .pr-controls { display: flex; align-items: center; gap: var(--sp-3); white-space: nowrap; }
  @media (pointer: coarse) {
    .pr-controls button { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
    .pr-controls button::after { content: none; }
  }
  .fx-title { margin: 0; }
  .fx-empty { padding: 14px 10px; font-size: var(--fs-s); }
  .fx-empty-row > :global(svg) {
    color: var(--danger);
    flex-shrink: 0;
  }
  .fx-warn {
    padding: 4px 10px;
    font-size: var(--fs-xs);
  }
  .fx-group-head {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px 4px 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .fx-group-head .mono {
    font-weight: 500;
    font-size: var(--fs-xs);
  }

  /* ── PR rows ── */
  .fx-pr {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    min-height: 28px;
  }
  .fx-pr:hover { background: var(--hover); }
  .fx-pr.kb-selected { background: var(--accent-soft); outline: 1px solid var(--accent-line); }
  .fx-pr:hover .fx-ext, .fx-pr:focus-within .fx-ext { opacity: 1; }
  .fx-ago { font-size: var(--fs-xs); width: 26px; flex-shrink: 0; text-align: end; }
  .fx-pr-title {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 2 1 0;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
    padding: 0;
  }
  .fx-pr-title:hover .fx-pr-text {
    color: var(--accent-text);
    text-decoration: underline;
  }
  .fx-pr-num {
    color: var(--accent-text);
    font-size: var(--fs-xs);
    font-weight: 600;
    flex-shrink: 0;
  }
  .fx-draft {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    padding: 0 4px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    border: 1px dashed var(--border);
    flex-shrink: 0;
  }
  .fx-pr-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .fx-pr-author {
    font-size: var(--fs-xs);
    flex: 0 0 auto;
    max-width: 130px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fx-repo-link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: none;
    background: var(--accent-soft);
    color: var(--accent-text);
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 2px 8px;
    cursor: pointer;
    flex-shrink: 0;
    max-width: 160px;
    overflow: hidden;
    white-space: nowrap;
  }
  .fx-repo-link:hover {
    background: var(--accent-soft-strong);
  }
  .fx-repo-link > :global(svg) {
    flex-shrink: 0;
  }
  .fx-repo-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .fx-branch {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--surface-2);
    border-radius: var(--radius-s);
    padding: 1px 6px;
    max-width: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex-shrink: 1;
  }
  .fx-ci {
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 1px 6px;
    border-radius: 999px;
    flex-shrink: 0;
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .fx-ci.ci-success,
  .fx-ci.ci-passing {
    background: color-mix(in srgb, var(--success) 18%, transparent);
    color: var(--success);
  }
  .fx-ci.ci-failed,
  .fx-ci.ci-failing,
  .fx-ci.ci-failure {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
    color: var(--danger);
  }

  /* ── Jira rows ── */
  .fx-parent {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fx-parent-summary {
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .fx-issue {
    display: flex;
    align-items: center;
    gap: 2px;
    border-radius: var(--radius-s);
  }
  .fx-issue:hover {
    background: var(--hover);
  }
  .fx-issue-main {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    min-height: 28px;
    border: none;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
    padding: 2px 6px;
    border-radius: var(--radius-s);
  }
  .fx-issue-main.quick-open {
    background: var(--accent-soft);
  }
  .fx-type {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 4px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  /* Issue types are kinds, not statuses: one neutral chip for all of them
     (no per-type rainbow — green "Story" read as success, red "Bug" as a
     failure). The word carries the type. */
  .fx-key {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .fx-summary {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .fx-prio {
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .fx-status {
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    flex-shrink: 0;
    white-space: nowrap;
  }
  .fx-ext {
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    border-radius: var(--radius-s);
    opacity: 0;
    flex-shrink: 0;
  }
  .fx-issue:hover .fx-ext,
  .fx-issue:focus-within .fx-ext,
  .fx-ext:focus-visible {
    opacity: 1;
  }
  /* No hover on touch: the external-link action stays visible. */
  @media (hover: none) {
    .fx-ext {
      opacity: 1;
    }
  }
  .fx-ext:hover { color: var(--accent-text); background: var(--accent-soft); }
  .fx-account { height: 26px; font-size: var(--fs-xs); max-width: 180px; }
  .fx-quick-body { flex: 1; min-height: 0; overflow-y: auto; padding: 12px; display: flex; flex-direction: column; gap: 10px; }
  .fx-quick-summary { font-size: var(--fs-m); font-weight: 600; line-height: 1.4; }
  .fx-quick-meta { display: flex; align-items: center; gap: 8px; font-size: var(--fs-xs); flex-wrap: wrap; }
  .fx-quick-desc { margin: 0; font-size: var(--fs-s); line-height: 1.55; white-space: pre-wrap; word-break: break-word; font-family: inherit; color: var(--text); }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }

  @media (max-width: 1024px) {
    .fx-pr { flex-wrap: wrap; row-gap: 2px; }
    .fx-pr-title { flex: 1 1 calc(100% - 40px); min-height: 44px; } /* the title owns its line: never "#42 Di…" */
    .fx-pr-text { white-space: normal; overflow-wrap: anywhere; }
    .fx-issue-main { min-height: 38px; }
    .fx-ext { opacity: 1; width: 34px; height: 34px; }
  }
</style>
