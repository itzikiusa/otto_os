<script lang="ts" module>
  // In-memory only. A rejected or abandoned shell must not move the marker.
  const execNamespaces = new Map<string, string>();
</script>

<script lang="ts">
  import { auth } from '../../lib/stores/auth.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  // Drawer "Terminal" tab: opens a `kubectl exec -it` terminal session for the pod
  // (`POST …/exec`, Edit) and renders it inline with `<LazyTerminal preferDom>`
  // (agent-TUI renderer; shells in a pod redraw prompts constantly). The
  // session is killed when the view unmounts — it lives only in this drawer.
  import { untrack } from 'svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import { k8sApi } from '../../lib/api/k8s';
  import { loadErrorText } from '../../lib/loadError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import { confirmProd, isProdEnv } from '../../lib/confirmProd';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { clusterLabel } from './k8s-util';
  import type { K8sContainer, SessionStatus } from '../../lib/api/types';

  interface Props {
    clusterId: string;
    ns: string;
    pod: string;
    containers: Pick<K8sContainer, 'name' | 'init'>[];
    /** Open the shell immediately (the `s` shortcut). */
    autoOpen?: boolean;
    /** Called once `autoOpen` was acted on, so the owner can consume the flag —
     *  a later remount (switching back to the Terminal tab) must not open a
     *  second shell unasked. */
    onautoopened?: () => void;
  }
  let { clusterId, ns, pod, containers, autoOpen = false, onautoopened }: Props = $props();

  $effect(() => { void resourceAccess.load('k8s_cluster', clusterId, `namespace:${ns}`); });
  const canExec = $derived(resourceAccess.can('k8s_cluster', clusterId, 'exec', 'kubernetes', 'edit', `namespace:${ns}`));
  let container = $state('');
  let sessionId = $state<string | null>(null);
  let status = $state<SessionStatus | null>(null);
  let opening = $state(false);
  let openSeq = 0;
  /** False once the view unmounted: an exec POST that resolves after that
   *  must delete its session — nothing is left to show (or close) it, and a
   *  leaked `kubectl exec -it` PTY would run on the daemon until it exits. */
  let alive = true;
  let error = $state('');

  function shellScope(): string {
    return JSON.stringify([auth.me?.id, ws.currentId, clusterId]);
  }
  const execKey = $derived(shellScope());
  let attachedScope = $state<string | null>(null);
  function namespaceChange(): string | undefined {
    if (!canExec || shellScope() !== execKey) return;
    const previous = execNamespaces.get(execKey);
    return previous !== ns ? previous : undefined;
  }
  const previousNamespace = $derived(namespaceChange());
  function rememberNamespace(): void {
    if (sessionId && canExec && attachedScope === JSON.stringify([execKey, ns])) execNamespaces.set(execKey, ns);
  }
  $effect(rememberNamespace);
  const running = $derived(containers.filter((c) => !c.init));
  const cluster = $derived(k8s.clusters.find((c) => c.id === clusterId) ?? null);
  const isProd = $derived(isProdEnv(cluster?.environment));

  async function open(): Promise<void> {
    if (!canExec || opening) return;
    const wsId = ws.currentId;
    if (!wsId) {
      error = `${NO_WORKSPACE} — the exec session is attached to it.`;
      return;
    }
    const seq = typeof openSeq === 'number' ? ++openSeq : 0;
    const sameOpen = () => typeof openSeq !== 'number' || seq === openSeq;
    const sourceScope = execKey;
    const targetCluster = clusterId;
    const targetNs = ns;
    const targetPod = pod;
    const targetContainer = container;
    const targetProd = isProd;
    const sameTarget = () =>
      alive && sameOpen() && canExec && execKey === sourceScope && ws.currentId === wsId && clusterId === targetCluster && ns === targetNs && pod === targetPod;
    // A shell in a production pod can change anything in it — ask first.
    if (targetProd) {
      const ok = await confirmProd({
        env: cluster?.environment,
        where: `pod “${targetPod}” · namespace ${targetNs} · ${cluster ? clusterLabel(cluster) : 'this cluster'}`,
        verb: 'Open shell',
        what: 'An interactive shell. Anything you type runs inside the live container.',
        title: 'Open a production shell?',
        danger: true,
      });
      if (!ok || !sameTarget() || opening) return;
    }
    opening = true;
    error = '';
    try {
      const s = await k8sApi.exec(targetCluster, {
        workspace_id: wsId,
        ns: targetNs,
        pod: targetPod,
        container: targetContainer || null,
        // The daemon requires the pod name on prod (confirmed above).
        confirm_name: targetProd ? targetPod : null,
      });
      if (!sameTarget()) {
        void api.del(`/sessions/${encodeURIComponent(s.id)}`).catch(() => {});
        return;
      }
      attachedScope = JSON.stringify([sourceScope, targetNs]);
      sessionId = s.id;
    } catch (e) {
      if (sameTarget()) error = loadErrorText(e);
    } finally {
      if (sameOpen()) opening = false;
    }
  }

  async function close(): Promise<void> {
    const id = sessionId;
    attachedScope = null;
    sessionId = null;
    status = null;
    if (!id) return;
    try {
      await api.del(`/sessions/${encodeURIComponent(id)}`);
    } catch {
      /* best-effort — the terminal session is torn down when the daemon notices anyway */
    }
  }

  // Auto-open once when asked (read untracked: a later `autoOpen` flip must
  // not re-run this and close a live shell); kill the session on pod change or unmount.
  $effect(() => {
    void clusterId;
    void ns;
    void pod;
    alive = true;
    if (untrack(() => autoOpen)) {
      untrack(() => {
        onautoopened?.();
        void open();
      });
    }
    return () => {
      alive = false;
      openSeq++;
      opening = false;
      error = '';
      untrack(() => void close());
    };
  });
</script>

<div class="exec">
  {#if canExec && previousNamespace && previousNamespace !== ns}
    <div class="note" use:announceShown={`Shell namespace changed from ${previousNamespace} to ${ns}`}><Icon name="warning" size={13} /> Shell namespace changed from <b>{previousNamespace}</b> to <b>{ns}</b>.</div>
  {/if}
  {#if !canExec}
    <div class="note"><Icon name="lock" size={13} /> Opening a shell needs the Kubernetes <b>edit</b> grant.</div>
  {:else if sessionId}
    <div class="exec-bar">
      <span class="mono">{pod}{container ? ` · ${container}` : ''}</span>
      {#if cluster}<EnvBadge env={cluster.environment} />{/if}
      <span class="dim">{status ?? ''}</span>
      <span class="spacer"></span>
      <button class="btn small" onclick={() => void close()}>Close shell</button>
    </div>
    <div class="term">
      {#key sessionId}
        <LazyTerminal {sessionId} preferDom autoFocus restartable onrestart={() => { void close().then(open); }} onstatus={(s) => (status = s)} />
      {/key}
    </div>
  {:else}
    <div class="launch">
      <p class="dim">Runs <span class="mono">kubectl exec -it {pod} -- sh</span> (bash when the image has it) as a terminal session inside Otto.{#if cluster} Cluster: <EnvBadge env={cluster.environment} />{/if}</p>
      {#if running.length > 1}
        <label class="field">
          <span class="lbl">Container</span>
          <select class="input" bind:value={container}>
            <option value="">default ({running[0]?.name})</option>
            {#each running as c (c.name)}<option value={c.name}>{c.name}</option>{/each}
          </select>
        </label>
      {/if}
      <button class="btn primary" onclick={() => void open()} disabled={opening}>
        <Icon name="terminal" size={13} /> {opening ? 'Opening…' : 'Open shell'}
      </button>
      {#if error}<div class="err">{error}</div>{/if}
    </div>
  {/if}
</div>

<style>
  .exec {
    display: flex;
    flex-direction: column;
    flex: 1;
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }
  .exec-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 10px;
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-s);
    flex-shrink: 0;
  }
  .spacer {
    flex: 1;
  }
  .term {
    flex: 1;
    min-height: 260px;
    background: var(--term-bg);
  }
  .launch {
    padding: 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    align-items: flex-start;
  }
  .launch p {
    margin: 0;
    font-size: var(--fs-m);
    line-height: 1.5;
  }
  .lbl {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 16px;
    color: var(--text-dim);
    font-size: var(--fs-m);
  }
  .err {
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
