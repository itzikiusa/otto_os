<script lang="ts">
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  // SFTP file browser for an SSH connection — a "MobaXterm-lite" pane that
  // browses, transfers, and edits files over the connection's existing SSH
  // auth (the daemon drives the system `sftp` binary). Opened from the
  // Connections page; no terminal session required.
  import type { Connection, SftpEntry, SftpTransfer } from '../../lib/api/types';
  import { toastError } from '../../lib/toastError';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { sftp } from '../../lib/stores/sftp.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmProd, isProdEnv } from '../../lib/confirmProd';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { tick, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';

  interface Props {
    conn: Connection;
    onclose: () => void;
  }
  let { conn, onclose }: Props = $props();

  const canWrite = $derived(resourceAccess.can('connection',conn.id,'sftp_write','connections','edit'));
  $effect(()=>{void resourceAccess.load('connection',conn.id);});
  const view = $derived(sftp.state(conn.id));
  // A production host: every write confirms against PRODUCTION (confirmProd).
  const isProd = $derived(isProdEnv(conn.environment));
  const hostLabel = (): string => `${conn.name}${view.cwd ? ` · ${view.cwd}` : ''}`;

  // Picker overlays: download-dir picker (per remote file with frozen path) and upload-file picker.
  let downloadFor: { entry: SftpEntry; path: string } | null = $state(null);
  let uploadOpen = $state(false);
  let busy: Record<string, boolean> = $state({});

  // Text-viewer modal state (stores full remote path so Download never rebuilds from current cwd).
  let viewing: { name: string; path: string; entry: SftpEntry; text: string; truncated: boolean; binary?: boolean } | null = $state(null);
  let viewerWrap = $state(false);

  // Path bar (Go to folder: ⌘L / ⇧⌘G), dotfiles filter, sorting, keyboard selection, and failed-path retry.
  let pathEditOpen = $state(false);
  let pathDraft = $state('');
  let pathInputEl = $state<HTMLInputElement | null>(null);
  let lastRequestedPath = $state<string | null>(null);
  let showDotfiles = $state(true);
  type SortCol = 'name' | 'size' | 'mtime' | 'perms';
  let sortCol = $state<SortCol>('name');
  let sortDir = $state<'asc' | 'desc'>('asc');
  let selectedName = $state<string | null>(null);
  const dismissedTransfers = new SvelteSet<string>();

  const visibleTransfers = $derived(view.transfers.filter((t) => !dismissedTransfers.has(t.id)));
  const hasFinishedTransfers = $derived(
    visibleTransfers.some((t) => t.status !== 'running' && t.status !== 'finalizing'),
  );
  function clearFinishedTransfers(): void {
    for (const t of view.transfers) {
      if (t.status !== 'running' && t.status !== 'finalizing') dismissedTransfers.add(t.id);
    }
  }

  function toggleSort(col: SortCol): void {
    if (sortCol === col) sortDir = sortDir === 'asc' ? 'desc' : 'asc';
    else { sortCol = col; sortDir = 'asc'; }
  }
  function ariaSort(col: SortCol): 'ascending' | 'descending' | 'none' {
    if (sortCol !== col) return 'none';
    return sortDir === 'asc' ? 'ascending' : 'descending';
  }

  // Search box — filters the current directory's listing by name (case-insensitive).
  let query = $state('');
  const shownEntries = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const list = view.entries.filter((e) => {
      if (!showDotfiles && e.name.startsWith('.')) return false;
      if (q && !e.name.toLowerCase().includes(q)) return false;
      return true;
    });
    const dirMul = sortDir === 'asc' ? 1 : -1;
    return [...list].sort((a, b) => {
      // Keep directories grouped first when sorting by name.
      if (sortCol === 'name') {
        const aDir = a.kind === 'dir' ? 0 : 1;
        const bDir = b.kind === 'dir' ? 0 : 1;
        if (aDir !== bDir) return aDir - bDir;
        return a.name.localeCompare(b.name) * dirMul;
      }
      if (sortCol === 'size') return ((a.size ?? 0) - (b.size ?? 0)) * dirMul || a.name.localeCompare(b.name);
      if (sortCol === 'mtime') return (a.mtime ?? '').localeCompare(b.mtime ?? '') * dirMul || a.name.localeCompare(b.name);
      return (a.perms ?? '').localeCompare(b.perms ?? '') * dirMul || a.name.localeCompare(b.name);
    });
  });

  function navigateTo(path: string): void {
    lastRequestedPath = path;
    selectedName = null;
    void sftp.navigate(conn.id, path);
  }
  function goUp(): void {
    if (!view.cwd || view.cwd === '/') return;
    const trimmed = view.cwd.replace(/\/+$/, '');
    const idx = trimmed.lastIndexOf('/');
    const parent = idx <= 0 ? '/' : trimmed.slice(0, idx);
    navigateTo(parent);
  }
  function retryFolder(): void {
    if (lastRequestedPath) void sftp.navigate(conn.id, lastRequestedPath);
    else void sftp.refresh(conn.id);
  }
  async function openPathEdit(): Promise<void> {
    pathDraft = view.cwd || '/';
    pathEditOpen = true;
    await tick();
    pathInputEl?.focus();
    pathInputEl?.select();
  }
  function submitPathEdit(): void {
    const next = pathDraft.trim();
    pathEditOpen = false;
    if (next) navigateTo(next);
  }
  async function revealRow(idx: number, name: string): Promise<void> {
    if (listEl) {
      const headH = listEl.querySelector<HTMLElement>('.head')?.getBoundingClientRect().height ?? 30;
      const bodyH = Math.max(tw.rowH, (tw.viewH || listEl.clientHeight || 400) - headH);
      const rowTop = idx * tw.rowH;
      const rowBottom = rowTop + tw.rowH;
      const viewTop = listEl.scrollTop;
      const viewBottom = viewTop + bodyH;
      if (rowTop < viewTop) {
        listEl.scrollTop = rowTop;
        tw.rel = rowTop;
      } else if (rowBottom > viewBottom) {
        const nextTop = Math.max(0, rowBottom - bodyH);
        listEl.scrollTop = nextTop;
        tw.rel = nextTop;
      }
    }
    await tick();
    const escaped =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(name)
        : name.replace(/["\\]/g, '\\$&');
    const rowEl = listEl?.querySelector<HTMLElement>(`.sftp-row.entry[data-entry-name="${escaped}"]`);
    if (rowEl) {
      rowEl.scrollIntoView?.({ block: 'nearest' });
      rowEl.focus({ preventScroll: true });
    }
  }
  function onSftpKeydown(e: KeyboardEvent): void {
    if ((e.metaKey || e.ctrlKey) && (e.key.toLowerCase() === 'l' || (e.shiftKey && e.key.toLowerCase() === 'g'))) {
      e.preventDefault();
      if (pathEditOpen) pathEditOpen = false;
      else void openPathEdit();
      return;
    }
    const target = e.target as HTMLElement | null;
    if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) return;
    if (viewing || downloadFor || uploadOpen) return;
    if (e.key === 'ArrowDown' && shownEntries.length > 0) {
      e.preventDefault();
      const idx = selectedName ? shownEntries.findIndex((x) => x.name === selectedName) : -1;
      const nextIdx = Math.min(shownEntries.length - 1, idx + 1);
      const next = shownEntries[nextIdx];
      if (next) {
        selectedName = next.name;
        void revealRow(nextIdx, next.name);
      }
    } else if (e.key === 'ArrowUp' && shownEntries.length > 0) {
      e.preventDefault();
      const idx = selectedName ? shownEntries.findIndex((x) => x.name === selectedName) : shownEntries.length;
      const prevIdx = Math.max(0, idx - 1);
      const prev = shownEntries[prevIdx];
      if (prev) {
        selectedName = prev.name;
        void revealRow(prevIdx, prev.name);
      }
    } else if (e.key === 'Enter' && selectedName) {
      // Scope Enter activation strictly to the file list (never hijack toolbar,
      // breadcrumb, sort, or row-action buttons).
      if (!target || !listEl?.contains(target)) return;
      if (target.closest('button, a, select, summary, [role="menuitem"]')) return;
      const entry = shownEntries.find((x) => x.name === selectedName);
      if (entry) { e.preventDefault(); onRowActivate(entry); }
    } else if (e.key === 'Backspace' && view.cwd && view.cwd !== '/') {
      if (target?.closest('button, a, select')) return;
      e.preventDefault();
      goUp();
    }
  }

  function scpSnippet(remotePath: string): string {
    const p = (conn.params ?? {}) as Record<string, unknown>;
    const host = String(p.host ?? conn.name).trim();
    const user = String(p.user ?? '').trim();
    const port = p.port != null && String(p.port) !== '' ? String(p.port) : '';
    const quoted = `'${remotePath.replace(/'/g, "'\\''")}'`;
    return `scp${port ? ` -P ${port}` : ''} ${user ? `${user}@` : ''}${host}:${quoted} .`;
  }

  function rowMenu(event: MouseEvent, e: SftpEntry): void {
    event.preventDefault();
    selectedName = e.name;
    const remotePath = sftp.childPath(conn.id, e.name);
    ctxMenu.show(event, [
      { label: 'Copy remote path', icon: 'copy', action: () => void copyWithToast(remotePath, 'Remote path') },
      { label: 'Copy scp command', icon: 'terminal', action: () => void copyWithToast(scpSnippet(remotePath), 'scp command') },
      { separator: true },
      ...(isTextLike(e) ? [{ label: 'View', icon: 'eye' as const, disabled: !!busy[e.name], action: () => void openViewer(e) }] : []),
      ...(e.kind !== 'dir' ? [{ label: 'Download', icon: 'fetch' as const, disabled: !!busy[e.name] || !auth.isRoot, title: auth.isRoot ? undefined : HOST_PATH_DENIED, action: () => (downloadFor = { entry: e, path: remotePath }) }] : []),
      { label: 'Rename', icon: 'edit', disabled: !canWrite, title: canWrite ? undefined : WRITE_DENIED, action: () => void renameEntry(e) },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, disabled: !canWrite, title: canWrite ? undefined : WRITE_DENIED, action: () => void deleteEntry(e) },
    ]);
  }

  // Window the listing: a 50k-entry directory (/var/log, a spool, /tmp) took
  // ~6 s of layout and 1M nodes rendered whole. Only the visible rows (plus
  // overscan) are mounted, between two spacers.
  const tw = new TableWindow(300);
  let listEl = $state<HTMLDivElement | null>(null);
  const win = $derived(tw.range(shownEntries.length));
  const rowsWindow = $derived(shownEntries.slice(win.start, win.end));
  $effect(() => {
    void rowsWindow;
    tw.measure(listEl, '.sftp-row.entry');
  });
  // ⌘F over every (filtered) entry, not just the mounted slice.
  $effect(() =>
    tw.findRows(
      () => listEl,
      () => shownEntries,
      (e) =>
        [e.name, e.symlink_target ? `→ ${e.symlink_target}` : '', e.kind === 'dir' ? '' : humanSize(e.size), e.mtime ?? '', e.perms].join('\n'),
      '.sftp-row.entry',
    ),
  );
  // A new directory (or filter) starts at the top.
  $effect(() => {
    void view.entries;
    void query;
    tw.reset(listEl);
  });

  // Initial load: resolve the remote home/working dir then list it.
  $effect(() => {
    if (!view.attempted && !view.loading) void sftp.list(conn.id);
  });

  // Share the store's ONE transfer poller per connection instead of stacking
  // per-view + per-transfer polling loops.
  $effect(() => {
    const id = conn.id;
    if (!canWrite) return;
    return untrack(() =>
      sftp.retainTransferPoller(id, (error) => {
        toastError('Couldn’t refresh transfers', error);
      }),
    );
  });

  // Reset the filter whenever we navigate to a different directory.
  $effect(() => {
    view.cwd;
    query = '';
  });

  function isTextLike(e: SftpEntry): boolean {
    // Offer the viewer for small-ish files and symlinks not explicitly targeting a dir; backend caps at 1 MiB.
    if (e.kind === 'file') return e.size <= 1024 * 1024;
    if (e.kind === 'symlink') return !e.symlink_target?.endsWith('/');
    return false;
  }

  // Transfer status enum → words (the raw value read "timed_out").
  const TRANSFER_STATUS: Record<SftpTransfer['status'], string> = {
    running: 'Running', finalizing: 'Finalizing', completed: 'Completed', cancelled: 'Canceled',
    failed: 'Failed', timed_out: 'Timed out', outcome_unknown: 'Outcome unknown',
  };
  const WRITE_DENIED = "You don’t have write access to this connection’s files";
  // Downloads/uploads read or write a file on the Otto host computer (S6-302).
  const HOST_PATH_DENIED = "Only the root user can transfer files to or from the Otto host computer";

  function humanSize(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`;
    const units = ['KB', 'MB', 'GB', 'TB'];
    let v = bytes / 1024;
    let i = 0;
    while (v >= 1024 && i < units.length - 1) {
      v /= 1024;
      i++;
    }
    return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
  }

  // Breadcrumb segments of the current absolute path.
  const crumbs = $derived(buildCrumbs(view.cwd));
  function buildCrumbs(cwd: string): { label: string; path: string }[] {
    if (!cwd) return [];
    const parts = cwd.split('/').filter(Boolean);
    const out: { label: string; path: string }[] = [{ label: '/', path: '/' }];
    let acc = '';
    for (const part of parts) {
      acc += `/${part}`;
      out.push({ label: part, path: acc });
    }
    return out;
  }

  function onRowActivate(e: SftpEntry): void {
    selectedName = e.name;
    const path = sftp.childPath(conn.id, e.name);
    if (e.kind === 'dir' || (e.kind === 'symlink' && e.symlink_target?.endsWith('/'))) {
      navigateTo(path);
    } else if (e.kind === 'symlink') {
      void openViewer(e, { fallbackToNav: true, path });
    } else if (isTextLike(e)) {
      void openViewer(e, { path });
    }
  }

  async function openViewer(e: SftpEntry, opts?: { fallbackToNav?: boolean; path?: string }): Promise<void> {
    const path = opts?.path ?? sftp.childPath(conn.id, e.name);
    busy = { ...busy, [e.name]: true };
    try {
      const resp = await sftp.readText(conn.id, path);
      viewing = { name: e.name, path, entry: e, ...resp };
    } catch (err) {
      if (opts?.fallbackToNav) navigateTo(path);
      else toastError('Couldn’t read the file', err);
    } finally {
      busy = { ...busy, [e.name]: false };
    }
  }

  async function doDownload(localDir: string): Promise<void> {
    const target = downloadFor;
    downloadFor = null;
    if (!target) return;
    const { entry: e, path } = target;
    busy = { ...busy, [e.name]: true };
    try {
      const r = await sftp.download(conn.id, path, localDir);
      toasts.success('Downloaded', `${e.name} → ${r.local_path} (${humanSize(r.bytes)})`);
    } catch (err) {
      toastError('Couldn’t download the file', err);
    } finally {
      busy = { ...busy, [e.name]: false };
    }
  }

  async function doUpload(localPath: string): Promise<void> {
    uploadOpen = false;
    // Freeze the confirmed remote target BEFORE any confirmation dialog so a
    // directory change while the modal is open can never redirect the upload.
    const frozenDir = view.cwd || '/';
    const base = localPath.split(/[\\/]/).pop() ?? '';
    const frozenRemotePath = frozenDir.endsWith('/') ? `${frozenDir}${base}` : `${frozenDir}/${base}`;
    const targetHostLabel = `${conn.name}${frozenDir ? ` · ${frozenDir}` : ''}`;
    if (!isProd && base && view.entries.some((e) => e.name === base)) {
      const ok = await confirmer.ask(`“${base}” already exists in ${frozenDir} on ${targetHostLabel}. Uploading replaces it.`, {
        title: 'Replace the existing file?',
        confirmLabel: 'Replace',
        danger: true,
      });
      if (!ok) return;
    }
    if (isProd) {
      const ok = await confirmProd({
        env: conn.environment,
        verb: 'Upload',
        where: `SFTP ${targetHostLabel}`,
        what: `${localPath} → ${frozenRemotePath} (an existing file with the same name is overwritten)`,
      });
      if (!ok) return;
    }
    try {
      if ((sftp.state(conn.id).cwd || '/') === frozenDir) {
        await sftp.upload(conn.id, localPath);
      } else {
        // Upload directly to the exact confirmed path without relying on current cwd.
        await sftp.uploadTo(conn.id, localPath, frozenRemotePath);
      }
      toasts.success('Uploaded', `${localPath} → ${frozenRemotePath}`);
      await sftp.refresh(conn.id);
    } catch (err) {
      toastError('Couldn’t upload the file', err);
    }
  }

  async function newFolder(): Promise<void> {
    const name = await confirmer.promptText('New folder name', {
      title: 'New folder',
      confirmLabel: 'Create',
    });
    if (!name) return;
    if (isProd) {
      const ok = await confirmProd({
        env: conn.environment,
        verb: 'Create folder',
        where: `SFTP ${hostLabel()}`,
        what: `Create folder “${name}” in ${view.cwd || '/'}`,
      });
      if (!ok) return;
    }
    try {
      await sftp.mkdir(conn.id, name);
      await sftp.refresh(conn.id);
    } catch (err) {
      toastError('Couldn’t create the item', err);
    }
  }

  async function renameEntry(e: SftpEntry): Promise<void> {
    const next = await confirmer.promptText(`Rename “${e.name}” to`, {
      title: 'Rename',
      confirmLabel: 'Rename',
      initial: e.name,
    });
    if (!next || next === e.name) return;
    if (isProd) {
      const ok = await confirmProd({
        env: conn.environment,
        verb: 'Rename',
        where: `SFTP ${hostLabel()}`,
        what: `“${e.name}” → “${next}”`,
      });
      if (!ok) return;
    }
    const path = sftp.childPath(conn.id, e.name);
    try {
      await sftp.rename(conn.id, path, next);
      await sftp.refresh(conn.id);
    } catch (err) {
      toastError('Couldn’t rename the item', err);
    }
  }

  async function deleteEntry(e: SftpEntry): Promise<void> {
    const isDir = e.kind === 'dir';
    const ok = await confirmProd({
      env: conn.environment,
      verb: 'Delete',
      title: isDir ? 'Delete directory?' : 'Delete file?',
      where: `SFTP ${hostLabel()}`,
      what: `${isDir ? 'Directory' : 'File'} “${e.name}”${isDir ? ' (must be empty)' : ''}. This can’t be undone.`,
      typed: isProd ? e.name : undefined,
      danger: true,
    });
    if (!ok) return;
    const path = sftp.childPath(conn.id, e.name);
    try {
      await sftp.remove(conn.id, path, isDir);
      await sftp.refresh(conn.id);
    } catch (err) {
      toastError('Couldn’t delete the item', err);
    }
  }

  function iconFor(e: SftpEntry): IconName {
    if (e.kind === 'dir') return 'folder';
    if (e.kind === 'symlink') return 'link';
    return 'file';
  }

  function close(): void {
    onclose();
  }
</script>

<svelte:window onkeydown={onSftpKeydown} />

<Modal title={`Files — ${conn.name}`} width={860} onclose={close}>
  <div class="sftp" role="region" aria-label="SFTP file browser">
    {#if isProd}
      <div class="prod-banner" role="note">
        <EnvBadge env={conn.environment} />
        <span>Production host — uploads, new folders, renames and deletes ask you to confirm first.</span>
      </div>
    {/if}
    <!-- Toolbar: up / refresh / new folder / upload / dotfiles -->
    <div class="toolbar">
      <button
        class="btn small"
        title="Up one folder (Backspace)"
        aria-label="Up one folder"
        disabled={!view.cwd || view.cwd === '/'}
        onclick={goUp}
      >
        <Icon name="arrowUp" size={13} />
      </button>
      <button
        class="btn small"
        title="Refresh"
        aria-label="Refresh"
        onclick={() => sftp.refresh(conn.id)}
      >
        <Icon name="refresh" size={13} />
      </button>
      <button class="btn small" disabled={!canWrite} title={canWrite ? undefined : WRITE_DENIED} onclick={newFolder}>
        <Icon name="plus" size={12} /> New folder
      </button>
      <button class="btn small primary" disabled={!canWrite || !auth.isRoot} title={!auth.isRoot ? HOST_PATH_DENIED : canWrite ? undefined : WRITE_DENIED} onclick={() => (uploadOpen = true)}>
        <Icon name="arrowUp" size={12} /> Upload
      </button>
      <button
        class="btn small"
        class:active-toggle={showDotfiles}
        aria-pressed={showDotfiles}
        onclick={() => (showDotfiles = !showDotfiles)}
        title={showDotfiles ? 'Hide hidden dotfiles' : 'Show hidden dotfiles'}
      >
        <Icon name={showDotfiles ? 'eye' : 'eyeOff'} size={12} /> Dotfiles
      </button>
      <span class="grow"></span>
      <input dir="ltr"
        class="sftp-search"
        type="text"
        placeholder="Filter this folder…"
        aria-label="Filter files in this directory"
        bind:value={query}
      />
    </div>

    {#if visibleTransfers.length > 0}
      <div class="transfers" aria-label="File transfers">
        <div class="transfers-head">
          <span>Transfers ({visibleTransfers.length})</span>
          {#if hasFinishedTransfers}
            <button type="button" class="btn small ghost" onclick={clearFinishedTransfers}>Clear finished</button>
          {/if}
        </div>
        {#each visibleTransfers as transfer (transfer.id)}
          <div class="transfer">
            <span class="ellipsis" dir="ltr" title={transfer.remote_path}>{transfer.direction === 'upload' ? 'Upload' : 'Download'} {transfer.remote_path}</span>
            <span>{TRANSFER_STATUS[transfer.status] ?? transfer.status} · {humanSize(transfer.bytes)}{transfer.total_bytes !== null ? ` / ${humanSize(transfer.total_bytes)}` : ''} · {transfer.elapsed_secs}s</span>
            {#if transfer.status === 'running'}
              <progress max={transfer.total_bytes ?? undefined} value={transfer.total_bytes ? transfer.bytes : undefined} aria-label="Transferred bytes"></progress>
              <button class="btn small" onclick={() => void sftp.cancelTransfer(conn.id, transfer.id).catch(e => toastError('Couldn’t cancel', e))}>Cancel</button>
            {/if}
            {#if transfer.error}<span class="err">{transfer.error}</span>{/if}
          </div>
        {/each}
      </div>
    {/if}

    <!-- Breadcrumb / Go to folder (⌘L / ⇧⌘G) + Copy current path -->
    <div class="crumbs-bar">
      {#if pathEditOpen}
        <form class="path-form" onsubmit={(e) => { e.preventDefault(); submitPathEdit(); }}>
          <input
            dir="ltr"
            bind:this={pathInputEl}
            class="path-input mono"
            bind:value={pathDraft}
            placeholder="/path/to/folder"
            aria-label="Go to remote folder path"
            spellcheck="false"
            onkeydown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); pathEditOpen = false; } }}
          />
          <button type="submit" class="btn small primary">Go</button>
          <button type="button" class="btn small" onclick={() => (pathEditOpen = false)}>Cancel</button>
        </form>
      {:else}
        <div class="crumbs mono" dir="ltr">
          {#each crumbs as c, i (c.path)}
            {#if i > 0}<span class="sep">/</span>{/if}
            <button class="crumb" onclick={() => navigateTo(c.path)}>{c.label}</button>
          {/each}
        </div>
        <button
          type="button"
          class="icon-btn"
          onclick={() => void openPathEdit()}
          aria-label="Go to folder (⌘L)"
          title="Go to folder (⌘L / ⇧⌘G)"
        >
          <Icon name="edit" size={12} />
        </button>
        <button
          type="button"
          class="icon-btn"
          disabled={!view.cwd}
          onclick={() => view.cwd && void copyWithToast(view.cwd, 'Current path')}
          aria-label="Copy current path"
          title="Copy current path"
        >
          <Icon name="copy" size={12} />
        </button>
      {/if}
    </div>

    {#if view.truncated && !view.loading}
      <p class="list-trunc">Showing the first 20,000 entries — this directory has more. The filter searches the loaded entries only.</p>
    {/if}

    <!-- Listing -->
    <div class="list" bind:this={listEl} bind:clientHeight={tw.viewH} onscroll={tw.onscroll}>
      {#if view.loading}
        <div class="pad"><Skeleton rows={8} height={24} label="files" /></div>
      {:else if view.error}
        <div class="pad"><LoadState what={lastRequestedPath ? `folder ${lastRequestedPath}` : 'the folder'} variant="compact" error={view.error} empty onretry={retryFolder} /></div>
      {:else if view.entries.length === 0}
        <div class="dim pad">Empty directory.</div>
      {:else if shownEntries.length === 0}
        <div class="dim pad">{query.trim() ? `No files match “${query.trim()}”.` : 'Only hidden dotfiles in this directory.'}</div>
      {:else}
        <div class="head sftp-row" role="row">
          <span class="cell name" role="columnheader" aria-sort={ariaSort('name')}>
            <button type="button" class="sort-btn" onclick={() => toggleSort('name')}>
              Name {#if sortCol === 'name'}<Icon name={sortDir === 'asc' ? 'chevronUp' : 'chevronDown'} size={12} />{/if}
            </button>
          </span>
          <span class="cell size" role="columnheader" aria-sort={ariaSort('size')}>
            <button type="button" class="sort-btn" onclick={() => toggleSort('size')}>
              Size {#if sortCol === 'size'}<Icon name={sortDir === 'asc' ? 'chevronUp' : 'chevronDown'} size={12} />{/if}
            </button>
          </span>
          <span class="cell mtime" role="columnheader" aria-sort={ariaSort('mtime')}>
            <button type="button" class="sort-btn" onclick={() => toggleSort('mtime')}>
              Modified {#if sortCol === 'mtime'}<Icon name={sortDir === 'asc' ? 'chevronUp' : 'chevronDown'} size={12} />{/if}
            </button>
          </span>
          <span class="cell perms mono" role="columnheader" aria-sort={ariaSort('perms')}>
            <button type="button" class="sort-btn" onclick={() => toggleSort('perms')}>
              Perms {#if sortCol === 'perms'}<Icon name={sortDir === 'asc' ? 'chevronUp' : 'chevronDown'} size={12} />{/if}
            </button>
          </span>
          <span class="cell actions"></span>
        </div>
        {#if win.top}<div class="tw-spacer" aria-hidden="true" style="height:{win.top}px"></div>{/if}
        {#each rowsWindow as e (e.name)}
          <div
            role="row"
            tabindex="-1"
            class="sftp-row entry"
            class:selected={selectedName === e.name}
            data-entry-name={e.name}
            oncontextmenu={(ev) => rowMenu(ev, e)}
          >
            <button
              class="cell name nav"
              onclick={() => onRowActivate(e)}
            >
              <Icon name={iconFor(e)} size={13} />
              <span class="ellipsis" dir="ltr" title={e.name}>{e.name}</span>
              {#if e.symlink_target}<span class="link-to dim ellipsis" dir="ltr" title={e.symlink_target}>→ {e.symlink_target}</span>{/if}
            </button>
            <span class="cell size mono" dir="ltr">{e.kind === 'dir' ? '' : humanSize(e.size)}</span>
            <span class="cell mtime dim" dir="ltr">{e.mtime ?? ''}</span>
            <span class="cell perms mono dim" dir="ltr">{e.perms}</span>
            <span class="cell actions">
              {#if isTextLike(e)}
                <button
                  class="icon-btn"
                  title="View"
                  aria-label="View"
                  disabled={busy[e.name]}
                  onclick={() => openViewer(e)}
                >
                  <Icon name="eye" size={13} />
                </button>
              {/if}
              {#if e.kind !== 'dir'}
                <button
                  class="icon-btn"
                  title={auth.isRoot ? 'Download' : HOST_PATH_DENIED}
                  aria-label="Download"
                  disabled={busy[e.name] || !auth.isRoot}
                  onclick={() => (downloadFor = { entry: e, path: sftp.childPath(conn.id, e.name) })}
                >
                  <Icon name="fetch" size={13} />
                </button>
              {/if}
              <button
                class="icon-btn"
                title={canWrite ? 'Rename' : WRITE_DENIED}
                aria-label="Rename"
                disabled={!canWrite} onclick={() => renameEntry(e)}
              >
                <Icon name="edit" size={13} />
              </button>
              <button
                class="icon-btn"
                title={canWrite ? 'Delete' : WRITE_DENIED}
                aria-label="Delete"
                disabled={!canWrite} onclick={() => deleteEntry(e)}
              >
                <Icon name="trash" size={13} />
              </button>
              <button
                class="icon-btn"
                title="More actions"
                aria-label="More actions for {e.name}"
                aria-haspopup="menu"
                onclick={(ev) => rowMenu(ev, e)}
              >
                <Icon name="more" size={13} />
              </button>
            </span>
          </div>
        {/each}
        {#if win.bottom}<div class="tw-spacer" aria-hidden="true" style="height:{win.bottom}px"></div>{/if}
      {/if}
    </div>
  </div>
</Modal>

<!-- Download destination picker (a local dir on the daemon host). -->
{#if downloadFor}
  <FolderPicker
    title={`Download “${downloadFor.entry.name}” to…`}
    start={sftp.localDir}
    onpick={(dir) => void doDownload(dir)}
    onclose={() => (downloadFor = null)}
  />
{/if}

<!-- Upload source picker (a local file on the daemon host). -->
{#if uploadOpen}
  <FolderPicker
    title="Choose a local file to upload"
    start={sftp.localDir}
    files={true}
    onpick={(p) => void doUpload(p)}
    onclose={() => (uploadOpen = false)}
  />
{/if}

<!-- Read-only text viewer. -->
{#if viewing}
  {@const currentView = viewing}
  <Modal title={`View — ${currentView.name}`} width={820} onclose={() => (viewing = null)}>
    <div class="viewer-bar">
      {#if !currentView.binary}
        <button type="button" class="btn small" onclick={() => void copyWithToast(currentView.text, 'File contents')}>
          <Icon name="copy" size={12} /> Copy
        </button>
        <button
          type="button"
          class="btn small"
          class:active-toggle={viewerWrap}
          aria-pressed={viewerWrap}
          onclick={() => (viewerWrap = !viewerWrap)}
        >
          <Icon name="wrap" size={12} /> Wrap
        </button>
      {/if}
      <button
        type="button"
        class="btn small"
        disabled={!auth.isRoot}
        title={auth.isRoot ? 'Download file' : HOST_PATH_DENIED}
        onclick={() => { downloadFor = { entry: currentView.entry, path: currentView.path }; viewing = null; }}
      >
        <Icon name="download" size={12} /> Download
      </button>
    </div>
    {#if currentView.binary}
      <div class="trunc">This is a binary file, so it isn’t shown. Download it to open it.</div>
    {:else}
      {#if currentView.truncated}
        <div class="trunc">Showing the first 1 MiB — file is larger.</div>
      {/if}
      <pre class="viewer mono" class:wrapped={viewerWrap} dir="ltr">{currentView.text}</pre>
    {/if}
  </Modal>
{/if}

<style>
  .transfers { max-height: 180px; overflow: auto; padding: 8px 12px; border-bottom: 1px solid var(--border); }
  .transfers-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); margin-block-end: var(--sp-1); font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .transfer { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding: 4px 0; font-size: var(--fs-s); }
  .active-toggle { background: var(--accent-soft); border-color: var(--accent-line); color: var(--accent-text); }
  .crumbs-bar { display: flex; align-items: center; gap: var(--sp-1); min-width: 0; }
  .crumbs-bar .crumbs { flex: 1; min-width: 0; }
  .path-form { display: flex; align-items: center; gap: var(--sp-2); flex: 1; min-width: 0; }
  .path-input { flex: 1; min-width: 0; background: var(--surface-2); border: 1px solid var(--accent-line); border-radius: var(--radius-s); color: var(--text); font-size: var(--fs-s); padding: 4px 8px; }
  .sort-btn { display: inline-flex; align-items: center; gap: var(--sp-1); border: 0; padding: 0; background: transparent; color: inherit; font: inherit; text-transform: inherit; letter-spacing: inherit; cursor: pointer; }
  .sort-btn:hover { color: var(--text); }
  .sftp-row.entry.selected { background: var(--sel-fill); }
  .viewer-bar { display: flex; align-items: center; gap: var(--sp-2); margin-block-end: var(--sp-2); }
  .viewer.wrapped { white-space: pre-wrap; overflow-wrap: anywhere; }
  .transfer > .ellipsis { max-width: 45%; }
  .transfer progress { width: 100px; }
  .sftp {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 420px;
  }
  .prod-banner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    border-radius: var(--radius-m);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .grow {
    flex: 1;
  }
  .sftp-search {
    width: 180px;
    min-width: 0;
    max-width: 100%;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px;
  }
  .sftp-search:focus {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .sftp-search::placeholder {
    color: var(--text-dim);
  }
  .crumbs {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 2px 0;
  }
  .crumb {
    border: none;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 1px 2px;
    border-radius: var(--radius-s);
    font: inherit;
  }
  .crumb:hover {
    color: var(--accent-text);
    background: var(--surface);
  }
  .sep {
    color: var(--text-dim);
    opacity: 0.5;
  }
  .list {
    flex: 1;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    max-height: 52vh;
  }
  .sftp-row {
    display: grid;
    grid-template-columns: 1fr 84px 130px 110px auto;
    align-items: center;
    gap: 8px;
    padding: 4px 8px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 50%, transparent);
  }
  .sftp-row:last-child {
    border-bottom: none;
  }
  .sftp-row.head {
    position: sticky;
    top: 0;
    background: var(--surface);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    z-index: 1;
  }
  .cell {
    font-size: var(--fs-m);
    min-width: 0;
    overflow: hidden;
  }
  .cell.size,
  .cell.mtime,
  .cell.perms {
    white-space: nowrap;
  }
  .cell.name.nav {
    display: flex;
    align-items: center;
    gap: 6px;
    border: none;
    background: transparent;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    padding: 1px 0;
    font: inherit;
  }
  .cell.name.nav:hover { color: var(--accent-text); }
  .link-to { font-size: var(--fs-xs); max-width: 45%; }
  .ellipsis { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .cell.actions { display: flex; align-items: center; gap: 2px; justify-content: flex-end; }
  .pad { padding: 16px; font-size: var(--fs-m); }
  .err { color: var(--danger); }
  .viewer { max-height: 60vh; overflow: auto; margin: 0; padding: 10px 12px; font-size: var(--fs-s); line-height: 1.5; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-m); white-space: pre; }
  .list-trunc { margin: 0; padding: 4px 12px; font-size: var(--fs-s); color: var(--warning); border-bottom: 1px solid var(--border); }
  .trunc { font-size: var(--fs-s); color: var(--text-dim); padding: 0 2px 8px; }
  @media (max-width: 640px) {
    .transfer > .ellipsis { flex-basis: 100%; max-width: none; white-space: normal; overflow-wrap: anywhere; }
    .toolbar .grow { display: none; }
    .sftp-search { flex: 1 0 100%; width: 100%; }
    .sftp-row { grid-template-columns: minmax(0, 1fr) auto; }
    .sftp-row.head { display: none; }
    .cell.name { grid-column: 1 / -1; min-height: 36px; }
    .cell.mtime { grid-column: 1; grid-row: 3; white-space: normal; }
    .cell.perms { grid-column: 1; grid-row: 4; }
    .cell.actions { grid-column: 2; grid-row: 2 / 5; }
    .cell.actions :global(.icon-btn) { width: 36px; height: 36px; }
  }
</style>
