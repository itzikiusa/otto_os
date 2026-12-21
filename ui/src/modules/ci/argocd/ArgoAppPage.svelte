<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  // One Argo CD application (DESIGN §8, mockups 6 and phone 10): the status
  // row, then the tabs Resources (the resource tree as foldable rows with the
  // health of each node, a Rollout's steps above it), History (each sync, with
  // Roll back… on the earlier ones), Diff, Events, Logs and Manifest — the last
  // four read when their tab opens (ArgoReads, its own chunk). On a phone a
  // bottom bar holds Sync…, Refresh and Actions…. Presentational: the console
  // owns the reads, the kept state and the actions.
  import type {
    ArgoCdApp,
    ArgoCdAppDetail,
    ArgoCdConnection,
    ArgoCdHistoryEntry,
    ArgoCdNode,
    ArgoCdRollout,
    ArgoCdTree,
  } from '../../../lib/api/types';
  import type { ArgoAppRef } from '../../../lib/api/argocd';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import Tabs, { type TabItem } from '../../../lib/components/Tabs.svelte';
  import StatusBadge from '../../../lib/components/StatusBadge.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { RESTARTABLE, appVersion, healthTone, nodeFacts, rolloutProgress, shortRev, syncOf, syncTone, treeRows, type TreeRow } from './argoModel';
  import { RESOURCE_ACTIONS, resourceActionLabel, rollbackBlocked, type ArgoTarget } from './argoActions';
  import type { ArgoTab } from './argoViewState';
  import DeploymentEvidence from './DeploymentEvidence.svelte';
  import { chronology, compareHealth, failures, traffic } from './deployment';
  import { copyWithToast } from '../../../lib/clipboard';
  import { keepScroll } from './keepScroll';

  const Reads = lazyComponent(() => import('./ArgoReads.svelte'));

  interface Props {
    conn: ArgoCdConnection;
    ref: ArgoAppRef;
    /** The list's row (shown until the detail arrives). */
    app: ArgoCdApp;
    detail: ArgoCdAppDetail | null;
    tree: ArgoCdTree | null;
    rollouts: readonly ArgoCdRollout[];
    error: string;
    verification: {state:string; message:string} | null;
    ondismiss: () => void;
    canEdit: boolean;
    tab: ArgoTab;
    closed: ReadonlySet<string>;
    tabScroll: Partial<Record<ArgoTab, number>>;
    logPod: string | null;
    ontab: (t: ArgoTab) => void;
    ontoggle: (uid: string) => void;
    onscroll: (tab: ArgoTab, top: number) => void;
    onlogpod: (pod: string) => void;
    onretry: () => void;
    onsync: () => void;
    onrefresh: () => void;
    onactions: () => void;
    onrollback: (e: ArgoCdHistoryEntry) => void;
    onresource: (action: string, target: ArgoTarget) => void;
  }
  let p: Props = $props();

  const a = $derived(p.detail ?? p.app);
  const rows = $derived(p.tree ? treeRows(p.tree.nodes, p.closed) : []);
  const sync = $derived(syncOf(p.detail?.resources ?? []));
  const issues = $derived(p.detail ? failures(p.detail, p.tree?.nodes ?? []) : []);
  const pods = $derived((p.tree?.nodes ?? []).filter((n) => n.kind === 'Pod'));
  const phone = $derived(viewport.navDrawer);
  const rowH = $derived(phone ? 48 : 34);
  const blocked = $derived(p.detail ? rollbackBlocked(p.detail) : 'Loading');
  const lastAt = $derived(p.detail?.history[0]?.deployed_at ?? a.operation?.finished_at);
  const running = $derived(a.operation?.phase === 'Running' || a.operation?.phase === 'Terminating');
  const failedOp = $derived(p.detail?.last_operation && /^(Failed|Error)$/.test(p.detail.last_operation.phase) ? p.detail.last_operation : null);

  const tabs = $derived<TabItem<ArgoTab>[]>([
    { id: 'resources', label: 'Resources', count: p.tree ? p.tree.nodes.length : undefined },
    { id: 'history', label: 'History', count: p.detail?.history.length },
    { id: 'diff', label: 'Diff' },
    { id: 'events', label: 'Events' },
    { id: 'logs', label: 'Logs' },
    { id: 'manifest', label: 'Manifest' },
  ]);

  const ti = $derived(tabs.findIndex((t) => t.id === p.tab));
  const podId = (n: ArgoCdNode) => `${n.namespace ?? ''}/${n.name}`;
  const targetOf = (n: ArgoCdNode): ArgoTarget => ({ kind: n.kind, name: n.name, namespace: n.namespace, group: n.group, version: n.version });

  /** A node's own menu: restart for a workload, a Rollout's verbs, logs for a pod. */
  function nodeMenu(n: ArgoCdNode): MenuItem[] {
    const items: MenuItem[] = [];
    const edit = p.canEdit ? undefined : 'Needs CI Edit';
    if (n.kind === 'Pod') items.push({ label: 'Show logs', icon: 'listBullet', action: () => { p.onlogpod(podId(n)); p.ontab('logs'); } });
    const ro = n.kind === 'Rollout' ? p.rollouts.find((r) => r.name === n.name && r.namespace === n.namespace) : undefined;
    const verbs = ro ? ro.actions : RESTARTABLE.has(n.kind) ? [{ name: 'restart', disabled: false }] : [];
    for (const v of verbs) {
      items.push({
        label: `${resourceActionLabel(v.name)}…`,
        icon: RESOURCE_ACTIONS[v.name]?.icon ?? 'zap',
        danger: RESOURCE_ACTIONS[v.name]?.danger,
        disabled: !!edit || v.disabled,
        title: edit ?? (v.disabled ? 'Not available in this state' : undefined),
        action: () => p.onresource(v.name, targetOf(n)),
      });
    }
    return items;
  }
  const hasMenu = (n: ArgoCdNode) => n.kind === 'Pod' || RESTARTABLE.has(n.kind);
  const openMenu = (e: MouseEvent, n: ArgoCdNode) => ctxMenu.show(e, nodeMenu(n));
</script>

<section class="argo-app" class:phone data-testid="argo-app">
  <header class="status">
    {#if !phone}<h2 class="title mono" dir="ltr">{a.name}</h2>{/if}
    <StatusBadge tone={syncTone(a.sync)} label={a.sync} />
    {#if p.verification && (p.verification.state !== 'healthy' || p.error)}
      <StatusBadge tone="warning" label={p.verification.state === 'blocked' ? 'Blocked' : 'Unverified'} />
    {:else}
      <StatusBadge tone={healthTone(a.health)} label={a.health} title={a.health_message} />
    {/if}
    {#if appVersion(a)}<span class="ver mono" dir="ltr" title={a.images.join('\n')}>{appVersion(a)}</span>{/if}
    {#if a.revision && shortRev(a.revision) !== appVersion(a)}<span class="dim mono" dir="ltr" title={a.revision}><Icon name="commit" size={12} /> {shortRev(a.revision)}</span>{/if}
    {#if lastAt}<span class="dim"><Icon name="clock" size={12} /> synced <RelTime iso={lastAt} /></span>{/if}
    {#if a.destination.namespace}<span class="dim mono" dir="ltr" title={a.destination.server ?? a.destination.name}>→ {a.destination.name ?? ''}{a.destination.name ? '/' : ''}{a.destination.namespace}</span>{/if}
    {#if a.auto_sync}<span class="dim">auto-sync</span>{/if}
  </header>
  {#if p.verification}
    <div class="line" class:warning={p.verification.state !== 'healthy' || !!p.error} use:announceShown={p.verification.message}>
      {p.error ? 'Verification unavailable · retry the read' : p.verification.message}
      <button type="button" class="btn small" onclick={p.ondismiss}>Dismiss</button>
    </div>
  {/if}
  {#if running}
    <p class="line info"><span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span> {a.operation?.phase === 'Terminating' ? 'Stopping the sync…' : 'Sync running'}{a.operation?.message ? ` — ${a.operation.message}` : ''}</p>
  {:else if failedOp}
    <p class="line danger"><Icon name="warning" size={12} /> Last sync {failedOp.phase.toLowerCase()}{failedOp.message ? `: ${failedOp.message}` : ''}</p>
  {/if}
  {#each p.detail?.conditions ?? [] as c (c.type + c.message)}
    <p class="line warning"><Icon name="warning" size={12} /> {c.type}: {c.message}</p>
  {/each}
  {#if p.error}
    <div class="line"><LoadState variant="compact" what={a.name} error={p.error} empty={!p.detail} onretry={p.onretry} /></div>
  {/if}

  <Tabs tabs={tabs} value={p.tab} onchange={p.ontab} label="Application" idBase="argo-tab" testid="argo-tabs" />

  <div class="panel" role="tabpanel" id="argo-tab-panel-{ti}" aria-labelledby="argo-tab-tab-{ti}">
    {#if p.tab === 'resources'}
      {#if !p.tree}
        <LoadState what="the resource tree" loading={!p.error} error={p.error} empty onretry={p.onretry} />
      {:else}
        <div class="diagnostics">
        {#if issues.length}
          <details class="issues">
            <summary>{issues[0].wave !== undefined ? 'First failing wave ' + issues[0].wave : 'Blocked'} · {issues[0].path} · {issues.length} affected</summary>
            {#each issues as issue}
              <p>Wave {issue.wave ?? 'unknown'} · {issue.path} · {issue.why}</p>
            {/each}
          </details>
        {/if}
        {#each p.rollouts as r (r.namespace + '/' + r.name)}
          <div class="rollout" data-testid="argo-rollout">
            <span class="kind">Rollout</span>
            <span class="mono rname" dir="ltr">{r.name}</span>
            {#if r.health}<StatusBadge tone={healthTone(r.health)} label={r.health} dot={false} title={r.health_message} />{/if}
            <span class="dim">{r.strategy === 'blue_green' ? 'blue-green' : r.strategy} · {rolloutProgress(r) || '—'}</span>
            {#if r.steps}
              <span class="steps" aria-hidden="true">
                {#each Array.from({ length: r.steps }, (_, i) => i) as i (i)}
                  <span class="step" class:done={i < (r.step ?? 0)} class:cur={i === (r.step ?? -1)}></span>
                {/each}
              </span>
            {/if}
            {#if r.replicas !== undefined}<span class="dim">{r.ready ?? 0}/{r.replicas} ready</span>{/if}
            {#if r.strategy === 'canary'}<span>{traffic(r)}</span>{/if}
            <span class="dim msg">{compareHealth(r, p.tree?.nodes ?? [])}</span>
            {#if r.message}<span class="dim msg">{r.message}</span>{/if}
          </div>
        {/each}
        <DeploymentEvidence r={p.ref} revision={a.revision} rollouts={p.rollouts} />
        </div>
        {#if rows.length === 0}
          <p class="none">No resources.</p>
        {:else}
          <div class="tree" role="tree" aria-label="Resources" use:keepScroll={{ top: p.tabScroll.resources ?? 0, ready: rows.length > 0, onscroll: (t) => p.onscroll('resources', t), inner: '.vlist' }}>
            <VirtualList items={rows} estimateHeight={rowH} class="argo-vlist" key={(r: TreeRow) => r.node.uid}>
              {#snippet row(r: TreeRow)}
                {@const n = r.node}
                {@const s = r.depth === 0 ? sync(n) : undefined}
                <div
                  class="node"
                  role="treeitem"
                  tabindex="-1"
                  aria-level={r.depth + 1}
                  aria-expanded={r.kids ? r.open : undefined}
                  aria-selected="false"
                  style:block-size="{rowH}px"
                  style:padding-inline-start="{8 + r.depth * 16}px"
                  oncontextmenu={(e) => { if (hasMenu(n)) { e.preventDefault(); openMenu(e, n); } }}
                  data-testid="argo-node"
                >
                  {#if r.kids}
                    <button type="button" class="fold" aria-label="{r.open ? 'Fold' : 'Unfold'} {n.kind} {n.name}" title={r.open ? 'Fold' : 'Unfold'} onclick={() => p.ontoggle(n.uid)}>
                      <Icon name={r.open ? 'chevronDown' : 'chevronRight'} size={12} />
                    </button>
                  {:else}<span class="fold-gap"></span>{/if}
                  <span class="kind">{n.kind}</span>
                  <span class="mono nname" dir="ltr" title={n.name}>{n.name}</span>
                  {#if !phone && nodeFacts(n)}<span class="dim facts" title={n.info.map((i) => `${i.name}: ${i.value}`).join('\n')}>{nodeFacts(n)}</span>{/if}
                  <span class="grow"></span>
                  {#if s}<StatusBadge tone={syncTone(s)} label={s} variant="text" dot={false} />{/if}
                  {#if n.health}<StatusBadge tone={healthTone(n.health.status)} label={n.health.status} variant="text" title={n.health.message} />{/if}
                  {#if hasMenu(n)}
                    <button type="button" class="icon-btn node-menu" aria-label="Actions for {n.kind} {n.name}" title="Actions" aria-haspopup="menu" onclick={(e) => openMenu(e, n)}><Icon name="more" size={14} /></button>
                  {/if}
                </div>
              {/snippet}
            </VirtualList>
          </div>
        {/if}
      {/if}
    {:else if p.tab === 'history'}
      {#if !p.detail}
        <LoadState what="the history" loading={!p.error} error={p.error} empty onretry={p.onretry} />
      {:else if p.detail.history.length === 0}
        <p class="none">No sync yet.</p>
      {:else}
        <div class="line"><button type="button" class="btn small" onclick={() => void copyWithToast(chronology(p.detail?.history ?? []), 'Redacted chronology')}>Copy redacted chronology</button></div>
        <ol class="history" use:keepScroll={{ top: p.tabScroll.history ?? 0, ready: true, onscroll: (t) => p.onscroll('history', t) }} data-testid="argo-history">
          {#each p.detail.history as h, i (h.id)}
            {@const who = h.initiated_by?.automated ? 'auto-sync' : (h.initiated_by?.username ?? '')}
            <li class="hrow">
              <div class="hmain">
                <span class="hrev"><b>#{h.id}</b> <span class="mono" dir="ltr" title={h.revision}>{shortRev(h.revision)}</span></span>
                {#if h.source?.target_revision || h.source?.path}<span class="dim mono" dir="ltr">{[h.source.target_revision, h.source.path ?? h.source.chart].filter(Boolean).join(' · ')}</span>{/if}
                <span class="dim">{who}{#if who && h.deployed_at}{' · '}{/if}{#if h.deployed_at}<RelTime iso={h.deployed_at} />{/if}</span>
              </div>
              {#if i === 0}
                <span class="chip">current</span>
              {:else if p.canEdit}
                <button type="button" class="btn small rb-btn" disabled={!!blocked} title={blocked ?? `Roll back to #${h.id}`} onclick={() => p.onrollback(h)}>Roll back…</button>
              {/if}
            </li>
          {/each}
        </ol>
      {/if}
    {:else if Reads.component}
      {#key p.tab}
        <Reads.component kind={p.tab} r={p.ref} {pods} pod={p.logPod} onpod={p.onlogpod} scroll={p.tabScroll[p.tab] ?? 0} onscroll={(t: number) => p.onscroll(p.tab, t)} />
      {/key}
    {:else}
      <LoadState what="the {p.tab} view" loading={!Reads.error} error={Reads.error ?? ''} empty onretry={Reads.retry} />
    {/if}
  </div>

  {#if phone}
    <footer class="bar">
      {#if p.canEdit}<button type="button" class="btn primary bar-btn grow-btn" disabled={!p.detail} onclick={p.onsync} data-testid="argo-sync-phone">Sync…</button>{/if}
      <button type="button" class="btn bar-btn icon-44" aria-label="Refresh" title="Refresh" disabled={!p.canEdit} onclick={p.onrefresh}><Icon name="refresh" size={16} /></button>
      <button type="button" class="btn bar-btn" disabled={!p.detail} onclick={p.onactions} data-testid="argo-actions-phone">Actions…</button>
    </footer>
  {/if}
</section>

<style>
  .argo-app {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
  }
  .status {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 10px 16px 8px;
    font-size: var(--fs-s);
  }
  .title {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .ver {
    padding: 1px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    padding: 4px 16px;
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .line.info {
    color: var(--info);
  }
  .line.warning {
    color: var(--warning);
  }
  .line.danger {
    color: var(--danger);
  }
  .panel {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .none {
    margin: 0;
    padding: 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .diagnostics { max-block-size:42%; overflow:auto; }
  .issues { margin:8px 16px; font-size:var(--fs-s); overflow-wrap:anywhere; }
  .issues summary { cursor:pointer; color:var(--warning); }
  .rollout {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    margin: 8px 16px 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .rname {
    font-weight: 500;
  }
  .msg {
    flex-basis: 100%;
    overflow-wrap: anywhere;
  }
  .steps {
    display: inline-flex;
    gap: 4px;
  }
  .step {
    inline-size: 14px;
    block-size: 6px;
    border-radius: 999px;
    background: var(--surface-2);
    border: 1px solid var(--border);
  }
  .step.done {
    background: var(--success);
    border-color: var(--success);
  }
  .step.cur {
    background: var(--info);
    border-color: var(--info);
  }
  .tree {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    margin-block-start: 6px;
  }
  .tree :global(.argo-vlist) {
    flex: 1;
    min-block-size: 0;
  }
  .node {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-inline-end: 12px;
    box-sizing: border-box;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
    min-inline-size: 0;
  }
  .fold,
  .fold-gap {
    flex: none;
    inline-size: 20px;
    block-size: 20px;
  }
  .fold {
    display: grid;
    place-items: center;
    border: 0;
    background: transparent;
    color: var(--text-dim);
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .kind {
    flex: none;
    min-inline-size: 64px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .nname {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .facts {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .grow {
    flex: 1;
  }
  .history {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    flex: 1;
    min-block-size: 0;
  }
  .hrow {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
  }
  .hmain {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px 12px;
  }
  .phone .hmain {
    flex-direction: column;
  }
  .bar {
    display: flex;
    gap: 8px;
    padding: 8px 12px;
    border-block-start: 1px solid var(--separator);
  }
  .bar-btn {
    min-block-size: 44px;
  }
  .grow-btn {
    flex: 1;
  }
  .icon-44 {
    inline-size: 44px;
    display: grid;
    place-items: center;
    padding: 0;
  }
  .phone :is(.fold, .node-menu) {
    inline-size: 44px;
    block-size: 44px;
  }
  .phone .rb-btn {
    min-block-size: 44px;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
