<script lang="ts">
  // A saved URL stays intact until its plugin is available. The phone's
  // light mode takes precedence over both device preferences and role checks.
  import type { ComponentProps } from 'svelte';
  import PageHeader from '../lib/components/PageHeader.svelte';
  import PageBody from '../lib/components/PageBody.svelte';
  import EmptyState from '../lib/components/EmptyState.svelte';
  import { router } from '../lib/router.svelte';
  import { knownRoute } from '../lib/routeKeys';
  import { BUILTIN_PAGES, builtinEnabled, builtinPermitted, moduleLabel } from '../lib/sidebar';
  import { setBuiltinEnabled } from '../lib/stores/builtinPlugins.svelte';
  import { plugins } from '../lib/stores/plugins.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { LIGHT_HOME, lightMode, lightRouteAllowed } from '../lib/lightMode.svelte';

  const mod = $derived(router.module.split('?')[0]);
  const known = $derived(knownRoute(mod));
  const label = $derived.by(() => {
    const slug = mod === 'plugin' && router.parts[1]?.split('?')[0];
    return slug ? (plugins.get(slug)?.name ?? slug) + ' plugin' : moduleLabel(mod);
  });
  const lightHidden = $derived(lightMode.active && known && !lightRouteAllowed(mod));
  const home = $derived(lightMode.active ? LIGHT_HOME : 'agents');
  const notice = $derived.by((): ComponentProps<typeof EmptyState> => {
    if (lightHidden) {
      // A terminal link from "Continue on phone" can switch modes for one visit.
      if (mod === 'agents' && router.parts[1]) return {
        icon: 'terminal', title: 'This session runs in a terminal',
        body: 'Open it once in the full app. The next page uses the light version.',
        actionLabel: 'Open this session', onaction: () => lightMode.openFullOnce(router.parts.join('/')),
      };
      return {
        icon: 'phone', title: `${label} isn’t in the light version`,
        body: 'The light version shows Threads, Workflows, Connections, Git, API and Usage.',
        actionLabel: 'Open the full app', onaction: () => void lightMode.set(false),
      };
    }
    const plugin = BUILTIN_PAGES.get(mod)?.owner;
    if (plugin?.optional && !builtinEnabled(mod) && builtinPermitted(mod, (f) => auth.can(f, 'view'))) return {
      icon: plugin.icon, title: `${plugin.label} is turned off`,
      body: `${plugin.optional.description} Change this in Settings → Appearance.`,
      actionLabel: `Enable ${plugin.label}`,
      onaction: () => {
        if (!setBuiltinEnabled(plugin.id, true)) toasts.info('Enabled for this window only');
      },
    };
    return {
      icon: known ? 'lock' : 'compass',
      title: known ? `You don’t have access to ${label}` : 'Page not found',
      body: known ? 'Ask an admin for access.' : `Check the link “#/${router.parts.join('/')}”.`,
      actionLabel: `Go to ${moduleLabel(home)}`, onaction: () => router.go(home),
    };
  });
</script>

<PageHeader title={known ? label : 'Page not found'} />
<PageBody>
  {#if !lightHidden || !router.pendingTarget}
    <EmptyState variant="page" {...notice}>
      {#if lightHidden}
        <button class="btn ghost" onclick={() => router.go(LIGHT_HOME)}>Go to Threads</button>
      {:else if router.canBack}
        <button class="btn ghost" onclick={() => router.back()}>Go back</button>
      {/if}
    </EmptyState>
  {/if}
</PageBody>
