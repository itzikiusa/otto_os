<script lang="ts">
  // Where in a cluster a request goes: cluster, namespace, target and port, each
  // from a live, searchable list. What the URL names (orders.shop.svc…) is
  // filled in once the cluster turns out to have it. Reports a route only when
  // it is complete, and null as soon as it no longer is.
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { k8sApi } from '../../lib/api/k8s';
  import {
    defaultPort, listOf, manifestPorts, ROUTE_KINDS, routeFromUrl, sameRoute, servicePorts, validPort,
  } from '../../lib/api/k8sRoute';
  import type { K8sCluster, K8sRoute, K8sRow } from '../../lib/api/types';

  interface Props {
    value: K8sRoute | null;
    /** The request's URL with its variables filled in, for the suggestion. */
    url?: string;
    disabled?: boolean;
    onchange: (route: K8sRoute | null) => void;
  }
  let { value, url = '', disabled = false, onchange }: Props = $props();

  const uid = $props.id();

  type Part = 'cluster' | 'namespace' | 'target' | 'port';
  /** Longest list drawn at once; typing narrows the rest. */
  const SHOWN = 200;

  // svelte-ignore state_referenced_locally
  let route = $state<Partial<K8sRoute>>({ ...value });
  let clusters = $state.raw<K8sCluster[] | null>(null);
  /** The list that names the clusters failed. */
  let unnamed = $state(false);
  let loading = $state<Part | null>(null);
  /** `unread`: a list couldn't be read, so trying again may help. */
  let problem = $state<{ part: Part; text: string; unread?: true } | null>(null);
  let ports: number[] = [];
  // svelte-ignore state_referenced_locally
  let reported: K8sRoute | null = value;
  let buttons = $state<Partial<Record<Part, HTMLButtonElement>>>({});
  /** The latest load; an answer to an older one is dropped. */
  let turn = 0;

  // Another version of the request arrived in this tab: show its route.
  $effect(() => {
    const next = value;
    untrack(() => {
      if (sameRoute(next, reported)) return;
      reported = next;
      route = { ...next };
      ports = [];
      turn++;
      loading = null;
    });
  });
  // Read beside the picks, so none of them cuts it short.
  $effect(() => {
    let alive = true;
    k8sApi.listClusters().then(
      (list) => { if (alive) clusters ??= list; },
      (e: unknown) => { if (alive && !clusters) { unnamed = true; problem ??= { part: 'cluster', text: loadErrorText(e), unread: true }; } },
    );
    return () => { alive = false; turn++; };
  });

  const cluster = $derived(clusters?.find((c) => c.id === route.cluster_id));
  const clusterGone = $derived(!!route.cluster_id && !!clusters && !cluster);

  function complete(r: Partial<K8sRoute>): K8sRoute | null {
    const { cluster_id, namespace, kind, name, port } = r;
    return cluster_id && namespace && kind && name && validPort(port) ? { cluster_id, namespace, kind, name, port } : null;
  }
  function take(next: Partial<K8sRoute>): void {
    route = next;
    const whole = complete(next);
    if (sameRoute(whole, reported)) return;
    reported = whole;
    onchange(whole);
  }

  /** Run one list read; null when it failed (said inline) or was overtaken. */
  async function read<T>(part: Part, load: () => Promise<T>): Promise<T | null> {
    const mine = ++turn;
    loading = part;
    problem = null;
    try {
      const out = await load();
      return mine === turn ? out : null;
    } catch (e) {
      if (mine === turn) problem = { part, text: loadErrorText(e), unread: true };
      return null;
    } finally {
      if (mine === turn) loading = null;
    }
  }

  async function loadClusters(): Promise<K8sCluster[] | null> {
    const list = await read('cluster', () => k8sApi.listClusters());
    if (list) clusters = list;
    return list;
  }
  async function pickCluster(el: HTMLElement): Promise<void> {
    const list = await loadClusters();
    if (!list) return;
    ctxMenu.showAt(el, list.map((c): MenuItem => ({
      label: c.name, icon: 'helm', hint: c.environment, checked: c.id === route.cluster_id,
      action: () => void useCluster(c),
    })), { filter: list.length > 8, filterPlaceholder: 'Find a cluster', maxVisible: SHOWN });
  }
  async function useCluster(c: K8sCluster): Promise<void> {
    if (c.id === route.cluster_id) return;
    ports = [];
    take({ cluster_id: c.id });
    const hint = routeFromUrl(url);
    if (!hint) return;
    const services = await read('target', () => k8sApi.resources(c.id, 'services', { ns: hint.namespace }));
    const service = services?.items.find((s) => s.name === hint.name);
    // Not in this cluster, or not readable: nothing to fill in, no error to show.
    if (!service) { problem = null; return; }
    useTarget('service', service, hint.namespace);
  }

  async function pickNamespace(el: HTMLElement): Promise<void> {
    const id = route.cluster_id;
    if (!id) return;
    const known = clusters?.find((c) => c.id === id)?.known_namespaces ?? [];
    const res = await read('namespace', () => k8sApi.namespaces(id));
    const names = [...new Set([...(res?.namespaces.map((n) => n.name) ?? []), ...known])];
    const items: MenuItem[] = names.map((ns) => ({ label: ns, checked: ns === route.namespace, action: () => useNamespace(ns) }));
    // The list can be cut short by the cluster's own permissions.
    if (!res || res.partial) items.unshift({ label: 'Other namespace…', icon: 'edit', pinned: true, action: () => void typeNamespace() });
    if (!res && !problem) return;
    ctxMenu.showAt(el, items, { filter: names.length > 8, filterPlaceholder: 'Find a namespace', maxVisible: SHOWN });
  }
  async function typeNamespace(): Promise<void> {
    const typed = await confirmer.promptText('Namespace', { title: 'Use a namespace', confirmLabel: 'Use', initial: route.namespace ?? '', danger: false });
    if (typed?.trim()) useNamespace(typed.trim().toLowerCase());
  }
  function useNamespace(ns: string): void {
    problem = null;
    if (ns === route.namespace) return;
    ports = [];
    take({ cluster_id: route.cluster_id, namespace: ns });
  }

  async function pickTarget(el: HTMLElement): Promise<void> {
    const { cluster_id: id, namespace: ns } = route;
    if (!id || !ns) return;
    const lists = await read('target', async () => {
      const got = await Promise.allSettled(ROUTE_KINDS.map((k) => k8sApi.resources(id, k.list, { ns })));
      // One kind may be off limits; only when all are is there nothing to pick.
      const failed = got.find((g) => g.status === 'rejected');
      if (failed && got.every((g) => g.status === 'rejected')) throw failed.reason;
      return got.map((g) => (g.status === 'fulfilled' ? g.value.items : []));
    });
    if (!lists) return;
    const items = ROUTE_KINDS.flatMap(({ kind, label }, i) => lists[i].map((row): MenuItem => {
      const open = kind === 'service' ? servicePorts(row.extra.ports) : [];
      const at = open.length > 2 ? `${open.slice(0, 2).join(', ')} +${open.length - 2}` : open.join(', ');
      return {
        label: row.name, hint: at ? `${label} · ${at}` : label, searchText: label, title: open.length > 2 ? `Ports ${open.join(', ')}` : undefined,
        checked: kind === route.kind && row.name === route.name,
        action: () => useTarget(kind, row, ns),
      };
    }));
    if (!items.length) { problem = { part: 'target', text: `Nothing to send to in ${ns}: it has no services, workloads or pods.` }; return; }
    ctxMenu.showAt(el, items, { filter: items.length > 8, filterPlaceholder: 'Find a service, workload or pod', maxVisible: SHOWN, wide: true });
  }
  function useTarget(kind: K8sRoute['kind'], row: K8sRow, namespace: string): void {
    const next = { cluster_id: route.cluster_id, namespace, kind, name: row.name };
    if (kind === 'service') {
      ports = servicePorts(row.extra.ports);
      take({ ...next, port: defaultPort(ports, routeFromUrl(url)?.port) ?? undefined });
      return;
    }
    ports = [];
    take(next);
    void loadPorts().then((found) => {
      const only = found && route.name === row.name && !route.port ? defaultPort(found, routeFromUrl(url)?.port) : null;
      if (only) take({ ...route, port: only });
    });
  }

  async function loadPorts(): Promise<number[] | null> {
    const { cluster_id: id, namespace: ns, kind, name } = route;
    if (!id || !ns || !kind || !name) return null;
    if (kind === 'service') {
      const res = await read('port', () => k8sApi.resources(id, 'services', { ns }));
      if (res) ports = servicePorts(res.items.find((s) => s.name === name)?.extra.ports);
      return res ? ports : null;
    }
    const res = await read('port', () => k8sApi.resource(id, listOf(kind), ns, name));
    if (res) ports = manifestPorts(res.manifest);
    return res ? ports : null;
  }
  async function pickPort(el: HTMLElement): Promise<void> {
    if (!ports.length) await loadPorts();
    if (!ports.length && !problem && loading) return;
    ctxMenu.showAt(el, [
      ...ports.map((p): MenuItem => ({ label: String(p), checked: p === route.port, action: () => take({ ...route, port: p }) })),
      ...(ports.length ? [{ separator: true }] : []),
      { label: 'Other port…', icon: 'edit', pinned: true, action: () => void typePort() },
    ]);
  }
  async function typePort(): Promise<void> {
    const typed = await confirmer.promptText('Port, from 1 to 65535', { title: 'Use a port', confirmLabel: 'Use', initial: route.port ? String(route.port) : '', danger: false });
    if (typed === null) return;
    const port = Number(typed.trim());
    if (!validPort(port)) { problem = { part: 'port', text: `“${typed}” isn’t a port. Use a number from 1 to 65535.` }; return; }
    problem = null;
    take({ ...route, port });
  }

  const PICK: Record<Part, (el: HTMLElement) => Promise<void>> = {
    cluster: pickCluster, namespace: pickNamespace, target: pickTarget, port: pickPort,
  };
  async function retry(part: Part): Promise<void> {
    problem = null;
    await tick();
    const el = buttons[part];
    // The button pressed for this is gone; the list opens from its own.
    el?.focus();
    if (el) await PICK[part](el);
  }

  const GONE = 'This cluster was removed, or you can’t use it. Choose another one.';
  /** What each list holds, for "Loading …" and "Couldn’t load …". */
  const LISTS: Record<Part, string> = { cluster: 'clusters', namespace: 'namespaces', target: 'targets', port: 'ports' };
  const kindLabel = $derived(ROUTE_KINDS.find((k) => k.kind === route.kind)?.label);
  const fields = $derived<{ part: Part; label: string; text: string; empty: string; blocked: string }[]>([
    { part: 'cluster', label: 'Cluster', text: cluster?.name ?? (clusterGone ? 'No longer available' : !route.cluster_id ? '' : unnamed ? 'Name unknown' : 'Loading its name…'), empty: 'Choose a cluster', blocked: '' },
    { part: 'namespace', label: 'Namespace', text: route.namespace ?? '', empty: 'Choose a namespace', blocked: route.cluster_id ? '' : 'Choose a cluster first' },
    { part: 'target', label: 'Target', text: route.name ? `${route.name} (${kindLabel})` : '', empty: 'Choose a target', blocked: route.namespace ? '' : 'Choose a namespace first' },
    { part: 'port', label: 'Port', text: route.port ? String(route.port) : '', empty: 'Choose a port', blocked: route.name ? '' : 'Choose a target first' },
  ]);
</script>

<div class="route" role="group" aria-label="Kubernetes target" data-testid="k8s-route-picker">
  {#each fields as f (f.part)}
    <div class="part">
      <span class="label" id="{uid}-{f.part}">{f.label}</span>
      <button
        type="button"
        class="input pick"
        class:unset={!f.text}
        aria-haspopup="menu"
        aria-busy={loading === f.part}
        aria-describedby={problem?.part === f.part ? `${uid}-problem` : undefined}
        aria-labelledby="{uid}-{f.part} {uid}-{f.part}-value"
        title={f.blocked || f.text || f.empty}
        disabled={disabled || !!f.blocked}
        data-testid="k8s-route-{f.part}"
        bind:this={buttons[f.part]}
        onclick={(e) => void PICK[f.part](e.currentTarget)}
      >
        <span class="value" id="{uid}-{f.part}-value" dir="auto">{loading === f.part ? `Loading ${LISTS[f.part]}…` : f.text || f.empty}</span>
        <Icon name="chevronDown" size={12} />
      </button>
      {#if f.part === 'cluster' && cluster}<EnvBadge env={cluster.environment} />{/if}
    </div>
  {/each}
  {#if problem?.unread}
    {@const part = problem.part}
    <div id="{uid}-problem">
      <LoadState variant="compact" what={LISTS[part]} error={problem.text} empty onretry={() => void retry(part)} />
    </div>
  {:else if problem}
    <p class="problem" id="{uid}-problem" dir="auto" use:announceShown={problem.text}>{problem.text}</p>
  {:else if clusterGone}
    <p class="problem" use:announceShown={GONE}>{GONE}</p>
  {:else if clusters?.length === 0}
    <p class="hint">Add a cluster on the Kubernetes page first.</p>
  {/if}
</div>

<style>
  /* One grid for the four rows: the fields share one width, and the badge
     beside the cluster narrows all of them, not only its own. */
  .route { display: grid; grid-template-columns: 84px minmax(0, 260px) auto; align-items: center; gap: 6px 8px; min-inline-size: 0; }
  .route > :not(.part) { grid-column: 1 / -1; }
  .part { display: contents; }
  .label { grid-column: 1; font-size: var(--fs-s); color: var(--text-dim); }
  .pick { grid-column: 2; display: flex; align-items: center; justify-content: space-between; gap: 6px; inline-size: 100%; min-inline-size: 0; text-align: start; cursor: pointer; }
  .pick:disabled { cursor: default; }
  .pick.unset .value { color: var(--text-dim); }
  .value { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .problem, .hint { margin: 0; font-size: var(--fs-s); line-height: 1.45; overflow-wrap: anywhere; }
  .problem { color: var(--danger); }
  .hint { color: var(--text-dim); }
  @media (max-width: 640px), (pointer: coarse) {
    .route { grid-template-columns: 84px minmax(0, 1fr) auto; }
    .pick { min-block-size: 44px; }
  }
</style>
