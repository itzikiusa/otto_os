<script lang="ts">
  // An environment's default way out: requests that chose none of their own go
  // through this cluster, so one collection works against several.
  import KubernetesRoutePicker, { preloadRoutePicker } from './LazyRoutePicker.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import type { K8sRoute } from '../../lib/api/types';

  interface Props {
    value: K8sRoute | null;
    /** A base URL from the environment's variables, for the suggestion. */
    url: string;
    disabled: boolean;
    onchange: (route: K8sRoute | null) => void;
  }
  let { value, url, disabled, onchange }: Props = $props();

  const uid = $props.id();
  let choosing = $state(false);
  const cluster = $derived(choosing || !!value);
  const allowed = $derived(auth.can('kubernetes', 'view'));

  function choose(to: string): void {
    choosing = to === 'k8s';
    if (to !== 'k8s') onchange(null);
  }
</script>

<section class="route-default" data-testid="env-send-through" aria-labelledby="{uid}-title">
  <h3 id="{uid}-title">Send requests through</h3>
  <select class="input" aria-labelledby="{uid}-title" value={cluster ? 'k8s' : ''} {disabled}
    onpointerenter={preloadRoutePicker} onfocus={preloadRoutePicker} onchange={(e) => choose(e.currentTarget.value)}>
    <option value="">Directly from this Mac</option>
    <option value="k8s" disabled={!allowed && !cluster}>Kubernetes: port-forward</option>
  </select>
  {#if cluster}
    <KubernetesRoutePicker {value} {url} {disabled} onchange={(route) => { choosing = !route; onchange(route); }} />
  {/if}
  <p class="hint" class:warn={cluster && !value}>
    {#if cluster && !value}
      Not in use yet: choose all four.
    {:else}
      Used by every request that has no “Send through” choice of its own in Settings.
    {/if}
    {#if !allowed}You don’t have access to Kubernetes.{/if}
  </p>
</section>

<style>
  .route-default { display: grid; justify-items: start; gap: 8px; min-inline-size: 0; }
  h3 { margin: 8px 0 0; font-size: var(--fs-m); font-weight: 600; }
  .hint { margin: 0; font-size: var(--fs-xs); line-height: 1.45; color: var(--text-dim); }
  .hint.warn { color: var(--warning); }
  @media (max-width: 640px), (pointer: coarse) {
    .route-default { justify-items: stretch; }
    select { min-block-size: 44px; }
  }
</style>
