<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  // Selective deleted-folder recovery with live disk + dirty-tab collision checks (OT-16.12).
  // Calls daemon `POST /ide/history/recover-folder` (`dry_run: true` preview -> confirm -> `dry_run: false`).
  import { api } from '../../../lib/api/client';
  import Badge from '../../../lib/components/Badge.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { ide } from '../ideStore.svelte';
  import { canonicalRootKey } from '../shell/ideProjectHelpers';

  interface DaemonFolderRecoveryItem {
    entry_id: string;
    path: string;
    rel_path: string;
    timestamp_ms: number;
    size_bytes: number;
    status: 'clean_restore' | 'collision_exists' | 'missing_blob';
    restored: boolean;
  }

  interface DaemonFolderRecoveryReport {
    folder_prefix: string;
    dry_run: boolean;
    items: DaemonFolderRecoveryItem[];
    restored_count: number;
    skipped_collision_count: number;
    missing_blob_count: number;
  }

  let {
    root,
    folderRelPrefix,
    availablePrefixes = [],
    onselectprefix,
    onrestored,
    oncancel,
  }: {
    root: string;
    folderRelPrefix: string;
    availablePrefixes?: readonly { prefix: string; fileCount: number }[];
    onselectprefix?: (prefix: string) => void;
    onrestored: (count: number) => void;
    oncancel: () => void;
  } = $props();

  let loading = $state(true);
  let restoring = $state(false);
  let daemonPreview = $state.raw<DaemonFolderRecoveryReport | null>(null);
  let selectedRelPaths = $state.raw<Set<string>>(new Set());
  let errorMsg = $state<string | null>(null);

  let previewSeq = 0;
  async function loadDryRunPreview(): Promise<void> {
    const seq = ++previewSeq;
    daemonPreview = null;
    selectedRelPaths = new Set();
    loading = true;
    errorMsg = null;
    try {
      if (ide.target.kind !== 'local' || !root || !folderRelPrefix || folderRelPrefix.split('/').includes('..')) {
        throw new Error('Select a local project folder to recover.');
      }
      const rep = await api.post<DaemonFolderRecoveryReport>('/ide/history/recover-folder', {
        root,
        folder_rel_prefix: folderRelPrefix,
        dry_run: true,
      });
      if (seq !== previewSeq) return;
      daemonPreview = rep;
      const initial = new Set<string>();
      for (const it of rep.items) {
        if (it.status === 'clean_restore') initial.add(it.rel_path);
      }
      selectedRelPaths = initial;
    } catch (e) {
      if (seq !== previewSeq) return;
      errorMsg = e instanceof Error ? e.message : 'Couldn’t preview deleted folder';
    } finally {
      if (seq === previewSeq) loading = false;
    }
  }

  $effect(() => {
    void folderRelPrefix;
    void loadDryRunPreview();
  });

  function recoveryStatus(item: DaemonFolderRecoveryItem) {
    if (item.status !== 'clean_restore') return item.status;
    const expected = canonicalRootKey(root + '/' + item.rel_path);
    if (!item.rel_path.startsWith(folderRelPrefix + '/') || item.rel_path.split('/').includes('..') ||
        canonicalRootKey(item.path) !== expected) return 'outside_folder';
    const tab = ide.tabs.find(t => canonicalRootKey(t.path) === expected);
    if (tab && (tab.dirty || tab.crashRecovery || ide.getBuffer(tab.path) !== tab.savedContent)) return 'unsaved_tab';
    return 'clean_restore';
  }

  const plan = $derived.by(() => {
    if (!daemonPreview) return null;
    const items = daemonPreview.items.map(item => ({ ...item, status: recoveryStatus(item) }));
    const available = items.filter(item => item.status === 'clean_restore');
    const selected = available.filter(item => selectedRelPaths.has(item.rel_path));
    return { items, selected, restorableCount: selected.length, blocked: items.length - available.length };
  });

  function toggleFile(relPath: string): void {
    const next = new Set(selectedRelPaths);
    if (next.has(relPath)) next.delete(relPath);
    else next.add(relPath);
    selectedRelPaths = next;
  }

  async function onConfirmRestore(): Promise<void> {
    if (!plan || restoring || plan.restorableCount === 0) return;
    const seq = previewSeq;
    const requested = new Map(plan.selected.map(item => [item.rel_path, item.entry_id]));
    restoring = true;
    try {
      // Recheck collisions live via daemon dry_run before writing any files.
      const recheck = await api.post<DaemonFolderRecoveryReport>('/ide/history/recover-folder', {
        root,
        folder_rel_prefix: folderRelPrefix,
        selected_rel_paths: [...requested.keys()],
        dry_run: true,
      });
      if (seq !== previewSeq || ide.target.kind !== 'local') return;
      const safeRelPaths = recheck.items
        .filter(i => requested.get(i.rel_path) === i.entry_id && recoveryStatus(i) === 'clean_restore')
        .map((i) => i.rel_path);
      if (safeRelPaths.length !== requested.size) {
        toasts.info('Selected files changed. Review the refreshed recovery preview.');
        await loadDryRunPreview();
        return;
      }
      const res = await api.post<DaemonFolderRecoveryReport>('/ide/history/recover-folder', {
        root,
        folder_rel_prefix: folderRelPrefix,
        selected_rel_paths: safeRelPaths,
        dry_run: false,
      });
      await ide.loadTree();
      toasts.success(`Restored ${plural(res.restored_count, 'file')}`, folderRelPrefix);
      onrestored(res.restored_count);
    } catch (e) {
      toastError('Couldn’t restore deleted folder', e);
    } finally {
      restoring = false;
    }
  }
</script>

<div class="dfr-box" data-testid="ide-deleted-folder-recovery">
  <div class="dfr-head">
    <span class="dfr-title" dir="ltr">Selective folder recovery: {folderRelPrefix}</span>
    {#if availablePrefixes.length > 0 && onselectprefix}
      <select
        class="dfr-select"
        aria-label="Deleted folder to recover"
        value={folderRelPrefix}
        disabled={restoring}
        onchange={(e) => onselectprefix((e.currentTarget as HTMLSelectElement).value)}
        data-testid="ide-folder-recovery-prefix-select"
      >
        {#each availablePrefixes as opt (opt.prefix)}
          <option value={opt.prefix}>{opt.prefix} ({plural(opt.fileCount, 'file')})</option>
        {/each}
      </select>
    {/if}
    {#if plan}
      <Badge tone={plan.blocked > 0 ? 'warn' : 'ok'} label={`${plan.restorableCount} ready · ${plan.blocked} blocked`} />
    {/if}
  </div>
  {#if loading || errorMsg}
    <LoadState empty what="deleted snapshots" {loading} error={errorMsg} onretry={loadDryRunPreview} />
  {:else if plan && plan.items.length > 0}
    <div class="dfr-list">
      {#each plan.items as item (item.rel_path)}
        <label class="dfr-row">
          <input
            type="checkbox"
            checked={item.status === 'clean_restore' && selectedRelPaths.has(item.rel_path)}
            disabled={restoring || item.status !== 'clean_restore'}
            onchange={() => toggleFile(item.rel_path)}
          />
          <span class="dfr-path" dir="ltr">{item.rel_path}</span>
          <Badge
            tone={item.status === 'clean_restore' ? 'ok' : 'warn'}
            label={item.status.replace(/_/g, ' ')}
          />
        </label>
      {/each}
    </div>
    <div class="dfr-actions">
      <button type="button" class="btn small ghost" disabled={restoring} onclick={oncancel}>Cancel</button>
      <button
        type="button"
        class="btn small primary"
        disabled={restoring || plan.restorableCount === 0}
        onclick={() => void onConfirmRestore()}
        data-testid="ide-folder-recovery-confirm"
      >
        {restoring ? 'Restoring…' : `Restore ${plural(plan.restorableCount, 'selected file')}`}
      </button>
    </div>
  {:else}
    <p class="dfr-note">No deleted snapshots found under {folderRelPrefix}.</p>
  {/if}
</div>

<style>
  .dfr-box { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-3); background: var(--surface-2); border-block-end: 1px solid var(--border); }
  .dfr-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); flex-wrap: wrap; }
  .dfr-title { font-size: var(--fs-xs); font-weight: 600; font-family: var(--font-mono); color: var(--text); }
  .dfr-select { padding: 2px var(--sp-2); font-size: var(--fs-xs); font-family: var(--font-mono); color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); }
  .dfr-note { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .dfr-list { display: flex; flex-direction: column; gap: var(--sp-1); max-block-size: 140px; overflow-y: auto; }
  .dfr-row { display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-1) var(--sp-2); background: var(--surface); border-radius: var(--radius-s); font-size: var(--fs-xs); }
  .dfr-path { flex: 1; font-family: var(--font-mono); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dfr-actions { display: flex; justify-content: flex-end; gap: var(--sp-2); }
</style>
