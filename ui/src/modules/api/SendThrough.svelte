<script lang="ts">
  // How a request leaves this Mac: directly, through an SSH tunnel, or into a
  // Kubernetes cluster. The request's own choice wins over the environment's.
  import KubernetesRoutePicker, { preloadRoutePicker } from './LazyRoutePicker.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { routeLabel } from '../../lib/api/k8sRoute';
  import { defaultSettings, type ApiDraft } from '../../lib/stores/apiClient.svelte';
  import type { ApiEnvironment, Connection } from '../../lib/api/types';
  import { resolveTemplateUrl } from './prodGuard';

  interface Props {
    draft: ApiDraft;
    env: ApiEnvironment | null;
    vars: Record<string, string>;
    sshConnections: Connection[];
    onchange: (patch: Partial<ApiDraft>) => void;
  }
  let { draft, env, vars, sshConnections, onchange }: Props = $props();

  const uid = $props.id();
  /** Kubernetes was chosen and its target is not complete yet. */
  let choosing = $state(false);

  const envRoute = $derived(env?.k8s_route ?? null);
  const direct = $derived(!!draft.settings?.send_direct);
  const ssh = $derived(draft.ssh_connection_id ?? null);
  const sshMissing = $derived(!!ssh && !sshConnections.some((c) => c.id === ssh));
  /** The relay and the gRPC client have no SSH tunnel. */
  const noSsh = $derived(draft.kind === 'websocket' || draft.kind === 'grpc');
  const protocol = $derived(draft.kind === 'grpc' ? 'gRPC calls' : 'WebSocket connections');
  const canUseClusters = $derived(auth.can('kubernetes', 'view'));

  const choice = $derived(
    choosing || draft.k8s_route ? 'k8s' : ssh ? `ssh:${ssh}` : envRoute && direct ? 'direct' : '');

  function choose(to: string): void {
    choosing = to === 'k8s';
    const settings = { ...(draft.settings ?? defaultSettings()), send_direct: to === 'direct' };
    onchange({
      ssh_connection_id: to.startsWith('ssh:') ? to.slice(4) : null,
      k8s_route: to === 'k8s' ? (draft.k8s_route ?? null) : null,
      settings,
    });
  }

  /** Where a send goes right now, when that isn't what the menu alone says. */
  const instead = $derived(envRoute ? `through ${routeLabel(envRoute)}` : 'directly from this Mac');
</script>

<div class="send-through" data-testid="api-send-through">
  <label class="name" for="{uid}-choice">Send through</label>
  <div class="control">
    <select id="{uid}-choice" class="input" value={choice} aria-describedby="{uid}-hint"
      onpointerenter={preloadRoutePicker} onfocus={preloadRoutePicker}
      onchange={(e) => choose(e.currentTarget.value)}>
      {#if envRoute}
        <option value="">Like the environment: Kubernetes</option>
        <option value="direct">Directly from this Mac</option>
      {:else}
        <option value="">Directly from this Mac</option>
      {/if}
      {#each sshConnections as c (c.id)}<option value="ssh:{c.id}" disabled={noSsh && c.id !== ssh}>SSH tunnel: {c.name}</option>{/each}
      {#if sshMissing}<option value="ssh:{ssh}">SSH tunnel: no longer available</option>{/if}
      <option value="k8s" disabled={!canUseClusters && choice !== 'k8s'}>Kubernetes: port-forward</option>
    </select>
    {#if choice === 'k8s'}
      <KubernetesRoutePicker
        value={draft.k8s_route ?? null}
        url={resolveTemplateUrl(draft.url, vars)}
        onchange={(route) => { choosing = !route; onchange({ k8s_route: route }); }}
      />
    {/if}
    <p id="{uid}-hint" class="hint" class:warn={(noSsh && !!ssh) || (choice === 'k8s' && !draft.k8s_route)}>
      {#if choice === 'k8s'}
        {#if draft.k8s_route}
          The URL and its Host header stay as typed; only the connection goes to the forwarded port. Redirects to another host aren’t followed.
        {:else}
          Not in use yet: choose all four. Until then this request goes {instead}.
        {/if}
      {:else if noSsh && ssh}
        {protocol} can’t use an SSH tunnel, so this one goes directly from this Mac. Choose Kubernetes, or send directly.
      {:else if sshMissing}
        This request’s SSH connection was deleted, or you can’t see it. Choose another one, or send directly.
      {:else if choice === '' && envRoute}
        “{env?.name}” sends {instead.replace('through', 'requests through')}.
      {:else if noSsh}
        {protocol} can go directly or through Kubernetes. SSH tunnels aren’t available for them.
      {:else if sshConnections.length === 0}
        Add an SSH connection on the Connections page to call IP-restricted APIs from a bastion, or choose Kubernetes to reach a service inside a cluster.
      {:else}
        An SSH tunnel is for APIs that only accept calls from a whitelisted IP; Kubernetes reaches a service inside a cluster.
      {/if}
      {#if !canUseClusters}You don’t have access to Kubernetes.{/if}
    </p>
  </div>
</div>

<style>
  .send-through { display: flex; align-items: baseline; gap: 10px; font-size: var(--fs-m); color: var(--text); flex-wrap: wrap; }
  .name { min-inline-size: 150px; }
  .control { display: grid; justify-items: start; gap: 8px; flex: 1 1 260px; min-inline-size: 0; }
  select { min-inline-size: 0; max-inline-size: min(300px, 100%); }
  .hint { margin: 0; font-size: var(--fs-xs); line-height: 1.45; color: var(--text-dim); overflow-wrap: anywhere; }
  .hint.warn { color: var(--warning); }
  @media (max-width: 640px), (pointer: coarse) {
    .control { justify-items: stretch; }
    select { min-block-size: 44px; max-inline-size: none; }
  }
</style>
