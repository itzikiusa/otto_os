<script lang="ts">
  import { joinTail, keepIfSame, stableKeys } from '../../../lib/quietRead';
  import { safeJsonParseObject, safeJsonParseResult } from '../../../lib/safeJson';
  // The Argo CD application tabs read on demand (DESIGN §8 "Reads", §11 "Nothing
  // runs for a tab that is not shown"): Diff (live against desired, per
  // resource), Events, Logs (one pod's last lines) and Manifest (the desired
  // manifests). Each reads when its tab opens and on Reload, and quietly again
  // while it shows: the cluster and git change without Otto.
  import { tick, untrack } from 'svelte';
  import type { ArgoCdDiffItem, ArgoCdEvent, ArgoCdLogs, ArgoCdManifests, ArgoCdNode } from '../../../lib/api/types';
  import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
  import { keepScroll } from './keepScroll';

  const DiffView = lazyComponent(() => import('../../../lib/components/DiffView.svelte'));

  interface Props {
    kind: 'diff' | 'events' | 'logs' | 'manifest';
    r: ArgoAppRef;
    pods: readonly ArgoCdNode[];
    /** The kept pod (`namespace/name`). */
    pod: string | null;
    onpod: (pod: string) => void;
    scroll: number;
    onscroll: (top: number) => void;
  }
  let { kind, r, pods, pod, onpod, scroll, onscroll }: Props = $props();

  let loading = $state(false);
  let error = $state('');
  let diff = $state.raw<ArgoCdDiffItem[] | null>(null);
  let events = $state.raw<ArgoCdEvent[] | null>(null);
  let logs = $state.raw<ArgoCdLogs | null>(null);
  let manifests = $state.raw<ArgoCdManifests | null>(null);
  /** Opened rows by resource, so a row added above opens nothing else. */
  let open = $state<Set<string>>(new Set());
  const keys = $derived(
    stableKeys(
      kind === 'diff' ? (diff ?? []).map((d) => `${d.group ?? ''}/${d.kind}/${d.namespace}/${d.name}`)
        : kind === 'events' ? (events ?? []).map((e) => `${e.object.kind}/${e.object.name}/${e.reason}/${e.first_seen ?? ''}`)
          : kind === 'manifest' ? (manifests?.manifests ?? []).map(title)
            : [],
    ),
  );

  const podId = (n: ArgoCdNode) => `${n.namespace ?? ''}/${n.name}`;
  const logPod = $derived(pods.find((n) => podId(n) === pod) ?? pods[0] ?? null);
  // A string: the tree is read again every poll (new node objects), and only
  // another pod may read the logs again.
  const logPodKey = $derived(logPod ? podId(logPod) : null);
  const loaded = $derived(kind === 'diff' ? diff : kind === 'events' ? events : kind === 'logs' ? logs : manifests);

  let loadSeq = 0;

  async function load(): Promise<void> {
    const seq = ++loadSeq;
    const curKind = kind;
    const curPod = logPod;
    loading = true;
    error = '';
    try {
      if (curKind === 'diff') {
        const res = await argocdApi.diff(r);
        if (seq === loadSeq) diff = res;
      } else if (curKind === 'events') {
        const res = await argocdApi.events(r);
        if (seq === loadSeq) events = res;
      } else if (curKind === 'manifest') {
        const res = await argocdApi.manifests(r);
        if (seq === loadSeq) manifests = res;
      } else if (curPod) {
        const res = await argocdApi.logs(r, curPod.name, curPod.namespace);
        if (seq === loadSeq) logs = res;
      }
    } catch (e) {
      if (seq === loadSeq) error = loadErrorText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }
  /** The background re-read: no loading state, a failure keeps what is shown. */
  async function refresh(): Promise<boolean> {
    if (loading) return true;
    const seq = loadSeq;
    const curPod = logPod;
    const current = () => seq === loadSeq;
    try {
      if (kind === 'diff') {
        const res = await argocdApi.diff(r);
        if (current()) diff = keepIfSame(diff, res);
      } else if (kind === 'events') {
        const res = await argocdApi.events(r);
        if (current()) events = keepIfSame(events, res);
      } else if (kind === 'manifest') {
        const res = await argocdApi.manifests(r);
        if (current()) manifests = keepIfSame(manifests, res);
      } else if (curPod) {
        const res = await argocdApi.logs(r, curPod.name, curPod.namespace);
        if (current()) await showTail(res);
      }
      if (current()) error = '';
      return true;
    } catch {
      return false;
    }
  }
  /** New log lines go below the ones shown; a view at the end follows them. */
  let logBody = $state<HTMLElement | null>(null);
  async function showTail(next: ArgoCdLogs): Promise<void> {
    const lines = joinTail(logs?.lines ?? [], next.lines);
    if (lines === logs?.lines) return;
    const list = logBody?.querySelector<HTMLElement>('.vlist');
    const atEnd = !!list && list.scrollTop > 0 && list.scrollHeight - list.scrollTop - list.clientHeight < 36;
    logs = { ...next, lines };
    if (!atEnd || !list) return;
    await tick();
    list.scrollTop = list.scrollHeight;
  }
  const isPageActive = usePageActive();
  $effect(() => {
    const ms = kind === 'events' || kind === 'logs' ? 30_000 : 60_000;
    const p = untrack(() => pagePollWhileVisible(refresh, { ms, immediate: false }, isPageActive));
    return () => p.stop();
  });

  // Once when the tab opens, again when the Logs tab's pod changes.
  $effect(() => {
    if (kind === 'logs') void logPodKey;
    untrack(() => void load());
    return () => { loadSeq++; };
  });

  function pretty(s: string | undefined): string {
    if (!s) return '';
    try {
      const parsed = safeJsonParseResult(s);
      return parsed.ok ? JSON.stringify(parsed.value, null, 2) : s;
    } catch {
      return s;
    }
  }
  function title(s: string): string {
    const o = safeJsonParseObject<{ kind?: string; metadata?: { name?: string; namespace?: string } } | Record<string, unknown>>(s, {});
    if (!('kind' in o) && !('metadata' in o)) return 'Manifest';
    const meta = o.metadata as { name?: string; namespace?: string } | undefined;
    return `${String(o.kind ?? '?')} ${meta?.namespace ? `${meta.namespace}/` : ''}${meta?.name ?? ''}`;
  }
  const toggle = (k: string) => {
    const next = new Set(open);
    if (!next.delete(k)) next.add(k);
    open = next;
  };
  const empty = $derived(
    !loaded ||
      (kind === 'diff' && diff?.length === 0) ||
      (kind === 'events' && events?.length === 0) ||
      (kind === 'logs' && !logs?.lines.length) ||
      (kind === 'manifest' && manifests?.manifests.length === 0),
  );
  const NOUN = { diff: 'the diff', events: 'the events', logs: 'the logs', manifest: 'the manifests' } as const;
  const NONE = { diff: 'Nothing to compare.', events: 'No events.', logs: 'No log lines.', manifest: 'No manifests.' } as const;
</script>

<div class="reads">
  <div class="tools">
    {#if kind === 'logs' && pods.length > 0}
      <label class="pod">
        <span class="sr-only">Pod</span>
        <select class="input" value={logPod ? podId(logPod) : ''} onchange={(e) => onpod(e.currentTarget.value)} aria-label="Pod">
          {#each pods as n (n.uid)}<option value={podId(n)}>{n.name}</option>{/each}
        </select>
      </label>
    {/if}
    {#if kind === 'diff' && diff}<span class="dim">{diff.filter((d) => d.modified).length} of {diff.length} differ</span>{/if}
    {#if kind === 'logs' && logs?.truncated}<span class="dim">Last {logs.lines.length} lines</span>{/if}
    <span class="grow"></span>
    <button type="button" class="btn small ghost" disabled={loading} onclick={() => void load()}><Icon name="refresh" size={12} /> {loading ? 'Reading…' : 'Reload'}</button>
  </div>
  {#if kind === 'logs' && pods.length === 0}
    <p class="none">This application has no pods.</p>
  {:else}
    <LoadState what={NOUN[kind]} loading={loading && !loaded} {error} {empty} onretry={() => void load()}>
      {#snippet emptyView()}<p class="none">{NONE[kind]}</p>{/snippet}
      {#if kind === 'logs' && logs}
        <div class="body" bind:this={logBody} use:keepScroll={{ top: scroll, ready: true, onscroll, inner: '.vlist' }}>
          <VirtualList items={logs.lines} estimateHeight={18} class="argo-log" findText={(l) => l.text}>
            {#snippet row(l)}<div class="logline mono" dir="ltr">{#if l.time}<span class="dim">{l.time}{' '}</span>{/if}{l.text}</div>{/snippet}
          </VirtualList>
        </div>
      {:else}
        <div class="body scroll" use:keepScroll={{ top: scroll, ready: !!loaded, onscroll }}>
          {#if kind === 'events' && events}
            <ul class="list">
              {#each events as ev, i (keys[i])}
                <li class="ev-row">
                  <Icon name={ev.type === 'Warning' ? 'warning' : 'info'} size={12} />
                  <div class="col">
                    <span><b class:warn={ev.type === 'Warning'}>{ev.reason}</b> <span class="dim">{ev.object.kind} {ev.object.name}{ev.count > 1 ? ` · ×${ev.count}` : ''} · <RelTime iso={ev.last_seen ?? ev.first_seen} /></span></span>
                    <span class="msg">{ev.message}</span>
                  </div>
                </li>
              {/each}
            </ul>
          {:else if kind === 'diff' && diff}
            <ul class="list">
              {#each diff as d, i (keys[i])}
                {@const k = keys[i]}
                <li class="item">
                  <button type="button" class="ihead" aria-expanded={open.has(k)} onclick={() => toggle(k)}>
                    <Icon name={open.has(k) ? 'chevronDown' : 'chevronRight'} size={12} />
                    <span class="kind">{d.kind}</span>
                    <span class="mono name" dir="ltr">{d.namespace ? `${d.namespace}/` : ''}{d.name}</span>
                    <span class="grow"></span>
                    {#if !d.live}<span class="chip">only in git</span>{:else if !d.desired}<span class="chip">only in the cluster</span>{:else if d.modified}<span class="chip differs">differs</span>{:else}<span class="dim">same</span>{/if}
                  </button>
                  {#if open.has(k)}
                    {#if DiffView.component}
                      <div class="ibody"><DiffView.component before={pretty(d.live)} after={pretty(d.desired)} contextLines={3} /></div>
                    {:else}
                      <LoadState variant="compact" what="the diff view" loading={!DiffView.error} error={DiffView.error ?? ''} empty onretry={DiffView.retry} />
                    {/if}
                  {/if}
                </li>
              {/each}
            </ul>
          {:else if kind === 'manifest' && manifests}
            <ul class="list">
              {#each manifests.manifests as m, i (keys[i])}
                {@const k = keys[i]}
                <li class="item">
                  <button type="button" class="ihead" aria-expanded={open.has(k)} onclick={() => toggle(k)}>
                    <Icon name={open.has(k) ? 'chevronDown' : 'chevronRight'} size={12} />
                    <span class="mono name" dir="ltr">{title(m)}</span>
                  </button>
                  {#if open.has(k)}<pre class="ibody mono" dir="ltr">{pretty(m)}</pre>{/if}
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    </LoadState>
  {/if}
</div>

<style>
  .reads {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 16px;
    border-block-end: 1px solid var(--separator);
  }
  .pod {
    min-inline-size: 0;
    flex: 0 1 320px;
  }
  .pod select {
    inline-size: 100%;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .none {
    margin: 0;
    padding: 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .body {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .body.scroll {
    overflow: auto;
    display: block;
  }
  .body :global(.argo-log) {
    flex: 1;
    min-block-size: 0;
  }
  .logline {
    block-size: 18px;
    line-height: 18px;
    padding: 0 16px;
    font-size: var(--fs-xs);
    white-space: pre;
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .ev-row {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    padding: 8px 16px;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
  }
  .col {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .msg {
    overflow-wrap: anywhere;
  }
  .warn {
    color: var(--warning);
  }
  .item {
    border-block-end: 1px solid var(--separator);
  }
  .ihead {
    display: flex;
    align-items: center;
    gap: 8px;
    inline-size: 100%;
    min-block-size: 36px;
    padding: 0 16px;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .kind {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .name {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .differs {
    color: var(--warning);
  }
  .ibody {
    margin: 0;
    padding: 8px 16px 12px;
    font-size: var(--fs-xs);
    overflow-x: auto;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (pointer: coarse) {
    .ihead {
      min-block-size: 44px;
    }
  }
</style>
