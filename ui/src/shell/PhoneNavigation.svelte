<script lang="ts">
  import { auth } from '../lib/stores/auth.svelte';
  import { isDesktopApp } from '../lib/stores/ui.svelte';
  import { isEmbedded, isPopout } from '../lib/desktop';
  import { baseUrl } from '../lib/api/client';
  import LightModeVisit from './LightModeVisit.svelte';

  $effect(() => {
    const owner = auth.me?.id;
    if (!owner || auth.isImpersonating || !isDesktopApp || isEmbedded || isPopout) return;
    let stopped = false;
    let stop: (() => void) | undefined;
    const timer = setTimeout(() => {
      void import('./desktopOpen').then(({ listenForPhoneOpens }) => {
        if (!stopped) stop = listenForPhoneOpens(owner, baseUrl());
      }).catch(() => { /* The phone can retry after the client reconnects. */ });
    }, 2500);
    return () => { stopped = true; clearTimeout(timer); stop?.(); };
  });
</script>

<LightModeVisit />
