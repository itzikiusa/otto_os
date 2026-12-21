<script lang="ts">
  // A native child can survive a panel switch. Own the listeners, credentials
  // and overlay for the Browser view's lifetime once it needs a native child.
  import { untrack } from 'svelte';
  import type { BrowserTab } from '../../lib/api/types';
  import type { createReaderPageState } from './readerPageState.svelte';
  import { createNativeTabState } from './nativeTabState.svelte';
  import { useLiveCredentials } from './liveCredentials.svelte';

  interface Props {
    tab: BrowserTab | null;
    host: HTMLDivElement | null;
    reader: ReturnType<typeof createReaderPageState>;
    onaddress: (url: string) => void;
  }
  let { tab, host, reader, onaddress }: Props = $props();

  export const nativeTab = createNativeTabState(
    () => tab,
    () => host,
    (url) => onaddress(url),
    untrack(() => reader),
  );
  export const credentials = useLiveCredentials(() => tab);
</script>
