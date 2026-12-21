<script lang="ts">
  import { untrack, type ComponentProps } from 'svelte';
  import EmptyState from '../lib/components/EmptyState.svelte';
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { router } from '../lib/router.svelte';
  import { LIGHT_HOME, lightMode } from '../lib/lightMode.svelte';
  import { currentRoute } from './lightOrigin';
  import { ws } from '../lib/stores/workspace.svelte';
  import { phoneDevice } from '../lib/stores/phoneDevice.svelte';
  import { investigationFromRoute } from '../lib/phoneInvestigation';
  import { explainMissingLightDestination } from '../lib/phone/lightModeFlow';
  import { selectLightWorkspace, visitHidden } from './lightVisit';

  const OpenOnMac = lazyComponent(() => import('./OpenOnMac.svelte'));
  let { mod, label, raw, params, fullLink, lightHidden }: {
    mod: string; label: string; raw: string; params: URLSearchParams; fullLink: boolean; lightHidden: boolean;
  } = $props();
  const workspaceId = $derived(router.phoneHandoff?.workspaceId ?? params.get('ws') ?? ws.currentId);
  const target = $derived(investigationFromRoute(raw));
  const href = $derived.by(() => {
    // Only copy location fields. A collaboration token or a pairing secret
    // must never enter a shareable full-mode link.
    const info = explainMissingLightDestination(raw, workspaceId, location.origin);
    const detail = new URLSearchParams();
    for (const key of ['file', 'line', 'anchor', 'root', 'project', 'view']) {
      const v = params.get(key);
      if (v) detail.set(key, v);
    }
    return info.fullModeDeepLink + (detail.size ? '&' + detail : '');
  });
  let linkError = $state(false);
  let retry = $state(0);
  $effect(() => {
    if (lightHidden && target) void phoneDevice.ensure();
  });
  $effect(() => {
    if (!fullLink || !ws.listSettled || router.pendingTarget) return;
    const landing = raw;
    const id = workspaceId;
    void retry;
    linkError = false;
    let stale = false;
    // Resolve only IDs in the signed-in workspace list. A cold link cannot
    // open a file against whichever workspace happened to load first.
    void untrack(() => selectLightWorkspace(id)).then(ok => {
      if (stale || currentRoute() !== landing) return;
      if (!ok) { linkError = true; return; }
      const query = new URLSearchParams(params);
      query.delete('mode');
      query.delete('ws');
      const path = landing.split('?')[0];
      if (lightMode.chosen && lightMode.available) visitHidden(path);
      router.replace(path + (query.size ? '?' + query : ''));
    }).catch(() => { if (!stale) linkError = true; });
    return () => { stale = true; };
  });
  const notice = $derived.by((): ComponentProps<typeof EmptyState> => {
    // A terminal link from "Continue on phone" can switch modes for one visit.
    if (mod === 'agents' && router.parts[1]) return {
      icon: 'terminal', title: 'This session runs in a terminal',
      body: 'Open it once in the full app. The next page uses the light version.',
      actionLabel: 'Open this session', onaction: () => visitHidden(raw),
    };
    return {
      icon: 'phone', title: `${label} isn’t in the light version`,
      body: 'The light version shows Threads, Workflows, Connections, Git, API and Usage.',
      actionLabel: 'Visit once (keep light mode)', onaction: () => visitHidden(raw),
    };
  });
</script>

{#if fullLink}
  {#if linkError}
    <EmptyState variant="page" tone="error" title="Workspace unavailable" body="Check your workspace access or choose another page."
      actionLabel="Retry" onaction={() => retry++} />
  {:else}
    <EmptyState variant="page" title="Opening {label}…" />
  {/if}
{:else if lightHidden && !router.pendingTarget}
  <EmptyState variant="page" {...notice}>
    <div class="light-options">
      <a class="btn ghost" {href}>Full-mode link to {label}</a>
      {#if target && phoneDevice.device && workspaceId && workspaceId === ws.currentId}
        {#key JSON.stringify([raw, workspaceId, phoneDevice.device.id])}
          <LazyMount lazy={OpenOnMac} what="Open on Mac" variant="compact" props={{ target, workspaceId, raw }} />
        {/key}
      {/if}
      <button type="button" class="btn ghost" onclick={() => void lightMode.set(false)}>Open the full app</button>
      <button type="button" class="btn ghost" onclick={() => router.go(LIGHT_HOME)}>Go to Threads</button>
    </div>
  </EmptyState>
{/if}

<style>
  .light-options { display: flex; flex-direction: column; max-inline-size: 100%; }
  .light-options :is(a, button) { min-block-size: 44px; white-space: normal; overflow-wrap: anywhere; }
</style>
