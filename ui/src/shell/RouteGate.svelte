<script lang="ts">
  // A saved URL stays intact until its plugin is available. The phone's
  // light mode takes precedence over both device preferences and role checks.
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { currentRoute } from './lightOrigin';
  import PageHeader from '../lib/components/PageHeader.svelte';
  import PageBody from '../lib/components/PageBody.svelte';
  import { router } from '../lib/router.svelte';
  import { knownRoute } from '../lib/routeKeys';
  import { moduleLabel } from '../lib/sidebar';
  import { plugins } from '../lib/stores/plugins.svelte';
  import { LIGHT_HOME, lightMode, lightRouteAllowed } from '../lib/lightMode.svelte';

  const mod = $derived(router.module.split('?')[0]);
  const known = $derived(knownRoute(mod));
  const label = $derived.by(() => {
    const slug = mod === 'plugin' && router.parts[1]?.split('?')[0];
    return slug ? (plugins.get(slug)?.name ?? slug) + ' plugin' : moduleLabel(mod);
  });
  const lightHidden = $derived(lightMode.active && known && !lightRouteAllowed(mod));
  const home = $derived(lightMode.active ? LIGHT_HOME : 'agents');
  const raw = $derived.by(() => { void router.parts; return currentRoute(); });
  const params = $derived(new URLSearchParams(raw.slice(raw.indexOf('?') + 1)));
  const fullLink = $derived(known && !lightRouteAllowed(mod) && params.get('mode') === 'full');
  const LightGate = lazyComponent(() => import('./LightRouteGate.svelte'));
  const Unavailable = lazyComponent(() => import('./UnavailableRoute.svelte'));
</script>

<PageHeader title={known ? label : 'Page not found'} />
<PageBody>
  {#if lightHidden || fullLink}
    <LazyMount lazy={LightGate} what="the light version" props={{ mod, label, raw, params, fullLink, lightHidden }} />
  {:else}
    <LazyMount lazy={Unavailable} what="page options" props={{ mod, known, label, home }} />
  {/if}
</PageBody>
