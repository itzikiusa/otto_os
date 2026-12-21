<script lang="ts">
  import { untrack } from 'svelte';
  import type { Connection } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { lsGet, lsSet, lsRemove } from '../../lib/storage';

  interface Props {
    conn: Connection;
    cwd: string;
    sending: boolean;
    canWrite: boolean;
    bandwidth: 'auto' | 'always' | 'off';
    oncompare: () => void;
    navigateTo: (path: string) => void;
    targetCurrent: () => boolean;
  }
  let { conn, cwd, sending, canWrite, oncompare, targetCurrent, navigateTo, bandwidth = $bindable() }: Props = $props();
  const bookmarkKey = $derived(`otto_sftp_mark:${auth.me?.id}:${conn.id}:${conn.environment}:${String(conn.params.host)}:${String(conn.params.port)}:${String(conn.params.user)}`);
  let bookmark = $state<string | null>(untrack(() => lsGet(bookmarkKey)));
  function transferMenu(e: MouseEvent) {
    const marked = bookmark;
    ctxMenu.show(e, [
      { label: 'Compare and upload folder…', disabled: !auth.isRoot || !canWrite || !cwd || sending, action: () => { oncompare(); } },
      { label: marked === cwd ? 'Remove bookmark' : 'Bookmark this folder', disabled: !cwd, action: () => {
        if (!targetCurrent()) return;
        if (marked === cwd) { lsRemove(bookmarkKey); bookmark = null; }
        else { lsSet(bookmarkKey, cwd); bookmark = cwd; }
      } },
      ...(marked ? [{ label: `Go to ${marked}`, action: () => { if (targetCurrent()) navigateTo(marked); } }] : []),
      { separator: true },
      { label: '1 MiB/s when SSH tabs are live', checked: bandwidth === 'auto', action: () => bandwidth = 'auto' },
      { label: 'Always limit to 1 MiB/s', checked: bandwidth === 'always', action: () => bandwidth = 'always' },
      { label: 'Unlimited speed', checked: bandwidth === 'off', action: () => bandwidth = 'off' },
    ], { wide: true });
  }
</script>
      <button class="icon-btn" title="Folder comparison, bookmark and speed" aria-label="Folder comparison, bookmark and speed" aria-haspopup="menu" onclick={transferMenu}>
        <Icon name="more" size={13} />
      </button>
