<script lang="ts">
  import type { ComponentProps } from 'svelte';
  import EmptyState from '../lib/components/EmptyState.svelte';
  import { router } from '../lib/router.svelte';
  import { BUILTIN_PAGES, builtinEnabled, builtinPermitted, moduleLabel } from '../lib/sidebar';
  import { setBuiltinEnabled } from '../lib/stores/builtinPlugins.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { toasts } from '../lib/toast.svelte';

  let { mod, known, label, home }: { mod: string; known: boolean; label: string; home: string } = $props();
  const notice = $derived.by((): ComponentProps<typeof EmptyState> => {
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

<EmptyState variant="page" {...notice}>
  {#if router.canBack}
    <button class="btn ghost" onclick={() => router.back()}>Go back</button>
  {/if}
</EmptyState>
