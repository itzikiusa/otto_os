<script lang="ts">
  // Browser follows tabs, marks, saved sign-ins and engine settings changed in
  // another window or by an agent, and catches up after a dropped socket.
  // Nothing on screen: BrowserView mounts one.
  import { browser } from '../../lib/stores/browser.svelte';
  import { browserLive } from '../../lib/stores/browserLive.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  /** The workspace's saved sign-ins changed (BrowserView's fill button). */
  let { oncredentials }: { oncredentials: () => void } = $props();
  const active = usePageActive();

  useResourceSync({
    kinds: ['browser_tab', 'browser_annotation'],
    ignoreOwn: true,
    active,
    refetch: () => browser.sync(),
  });
  useResourceSync({ kinds: ['browser_credential'], active, refetch: () => oncredentials() });
  useResourceSync({ kinds: ['browser_settings'], ignoreOwn: true, active, refetch: () => browserLive.sync() });
</script>
