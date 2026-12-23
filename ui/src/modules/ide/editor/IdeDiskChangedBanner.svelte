<script lang="ts">
  // One line above the code when the file you are editing changed on disk under unsaved
  // edits: Compare (disk vs your buffer), Reload from disk (confirmed: it discards edits),
  // Keep mine (dismiss; the next save overwrites the disk copy knowingly). It also runs the
  // dirty-tab disk watcher (see store/ideDiskChange.svelte.ts) while the editor area is up.
  import { untrack } from 'svelte';
  import { toastError } from '../../../lib/toastError';
  import { idePreferences } from '../../../lib/idePreferences.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { appLive } from '../../../lib/live';
  import { confirmer } from '../../../lib/confirm.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { git } from '../../../lib/stores/git.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { ide, type IdeOpenTab } from '../ideStore.svelte';
  import { subscribeIdeDiskConflict, subscribeIdeFileSaved } from '../store/ideBufferPerf';
  import { IdeCleanTabWatch } from '../store/ideCleanTabWatch';
  import { ideDiskChange, type ConflictSet } from '../store/ideDiskChange.svelte';

  let { tab, watch = true }: { tab: IdeOpenTab; watch?: boolean } = $props();
  const isPageActive = usePageActive();

  // Autosave already waits on the buffer controller's conflict set; the banner joins it.
  // (The store keeps the controller private and is at its size cap, hence the cast.)
  const conflicts = (): ConflictSet | null =>
    (ide as unknown as { bufPerf?: { conflictedPaths?: Set<string> } }).bufPerf?.conflictedPaths ?? null;

  $effect(() => {
    if (!watch || !isPageActive()) return;
    const stop = ideDiskChange.start(ide, conflicts);
    const unsubSaved = subscribeIdeFileSaved((p) => ideDiskChange.forget(p, conflicts()));
    // The refused save is proof: read the file, whatever a (cached) folder listing says.
    const unsubConflict = subscribeIdeDiskConflict(() => void ideDiskChange.check(ide, conflicts(), undefined, { force: true }));
    return () => { stop(); unsubSaved(); unsubConflict(); };
  });

  // Unedited files on screen follow the disk. A tab brought to the front is checked at once.
  $effect(() => {
    if (!watch || !isPageActive()) return;
    const cleanTabs = new IdeCleanTabWatch();
    const poller = untrack(() => cleanTabs.start(ide, async (path) => {
      const { ideGit } = await import('../git/ideGitController.svelte');
      await ideGit.reloadIdeTabIfOpen(path, { onlyIfChangedOnDisk: true, onlyIfClean: true, quiet: true });
    }));
    const onFocus = (): void => poller.now({ background: true });
    const offChanged = appLive.on(['ide_fs_changed'], (ev) => { if (ev.client_id === cleanTabs.clientId) onFocus(); });
    const offResync = appLive.onResync(() => poller.resync());
    window.addEventListener('focus', onFocus);
    let was = '';
    $effect(() => { const now = cleanTabs.key(ide); if (now !== was) { was = now; onFocus(); } });
    return () => { poller.stop(); offChanged(); offResync(); window.removeEventListener('focus', onFocus); };
  });

  // A repo watcher bump (an agent or the CLI wrote files) re-checks dirty tabs soon after.
  let revTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    if (!watch || !isPageActive()) return;
    void JSON.stringify(git.liveRev);
    if (revTimer !== null) clearTimeout(revTimer);
    revTimer = setTimeout(() => { revTimer = null; void ideDiskChange.check(ide, conflicts()); }, 400);
    return () => { if (revTimer !== null) clearTimeout(revTimer); };
  });

  const notice = $derived(ideDiskChange.notices[tab.path] ?? null);
  const recovery = $derived(tab.crashRecovery ?? null);
  const rel = $derived(ide.relativePath(tab.path));
  let reloading = $state(false);
  let reloadError = $state<string | null>(null);

  $effect(() => {
    void tab.path;
    reloadError = null;
  });

  function compare(): void {
    if (!notice) return;
    window.dispatchEvent(new CustomEvent('otto:ide-open-compare', {
      detail: { mode: 'clipboard', path: tab.path, clipboardText: notice.diskContent, leftLabel: 'On disk' },
    }));
  }

  function compareRecovery(): void {
    if (!recovery) return;
    window.dispatchEvent(new CustomEvent('otto:ide-open-compare', {
      detail: { mode: 'clipboard', path: tab.path, clipboardText: recovery.draftContent, leftLabel: 'Recovered draft' },
    }));
  }

  async function resolveRecovery(restore: boolean): Promise<void> {
    const source = tab;
    const record = recovery;
    if (!record || source.readOnly || !ide.canEditCollab) return;
    const before = ide.getBuffer(source.path);
    const autosave = idePreferences.current.autoSave;
    const overwrite = before !== source.savedContent;
    if (!restore || autosave || overwrite) {
      const message = restore
        ? `Restore the recovered draft for ${rel}?${overwrite ? ' This replaces the edits currently in the editor.' : ''}${autosave ? ' Auto-save will write the restored draft to disk.' : ''}`
        : `Discard the recovered draft for ${rel}? The file on disk and any current edits stay as they are.`;
      const title = restore ? 'Restore draft' : 'Discard draft';
      if (!(await confirmer.ask(message, { title, confirmLabel: title, danger: true }))) return;
    }
    const history = restore ? null : await import('../../../lib/components/cm-ide-history').catch(error => {
      toastError('Couldn’t discard the draft', error);
      return null;
    });
    if ((!restore && !history) || tab !== source || source.crashRecovery !== record || !ide.tabs.includes(source) ||
        source.readOnly || !ide.canEditCollab || ide.getBuffer(source.path) !== before ||
        (restore && idePreferences.current.autoSave !== autosave)) return;
    source.crashRecovery = null;
    if (restore) {
      ide.replaceBufferContent(source.path, record.draftContent);
      ide.updateBuffer(source.path, record.draftContent);
    } else {
      history?.discardIdeRecovery(source.historyKey ?? source.path, record);
    }
  }

  async function reload(skipConfirm = false): Promise<void> {
    if (reloading) return;
    const source = tab;
    const before = ide.getBuffer(source.path);
    const disk = notice;
    if (!skipConfirm) {
      const ok = await confirmer.ask(`Discard your unsaved changes to ${rel} and load the version on disk?`, {
        title: 'Reload from disk', confirmLabel: 'Reload', danger: true,
      });
      if (!ok || tab !== source || notice !== disk || !ide.tabs.includes(source) || ide.getBuffer(source.path) !== before) return;
    }
    reloading = true;
    reloadError = null;
    try {
      await ide.openFile(source.path, { reload: true, background: true });
      if (tab !== source || !ide.tabs.includes(source)) return;
      if (source.error) {
        reloadError = source.error;
        return;
      }
      if (source.dirty) {
        reloadError = 'Reload did not replace unsaved edits.';
        return;
      }
      ide.replaceBufferContent(source.path, source.content);
      ideDiskChange.forget(tab.path, conflicts());
    } catch (e) {
      if (tab === source) reloadError = loadErrorText(e);
    } finally {
      reloading = false;
    }
  }
</script>

{#if recovery}
  <div class="ide-disk-banner" use:announceShown={`Recovered draft differs from disk for ${rel}`} data-testid="ide-crash-recovery-banner">
    <Icon name="warning" size={12} />
    <span class="msg recovery">Recovered draft for <span class="mono path" dir="ltr">{rel}</span> differs from the file on disk.</span>
    <span class="grow"></span>
    <button type="button" class="btn small ghost" onclick={compareRecovery} data-testid="ide-recovery-compare">Compare</button>
    <button type="button" class="btn small ghost" onclick={() => void resolveRecovery(true)} disabled={tab.readOnly || !ide.canEditCollab} data-testid="ide-recovery-restore">Restore draft</button>
    <button type="button" class="btn small" onclick={() => void resolveRecovery(false)} disabled={tab.readOnly || !ide.canEditCollab} data-testid="ide-recovery-discard">Discard draft</button>
  </div>
{/if}

{#if notice}
  <div class="ide-disk-banner" use:announceShown={`${rel} changed on disk`} data-testid="ide-disk-changed-banner">
    <Icon name="warning" size={12} />
    <span class="msg"><span class="mono path" dir="ltr">{rel}</span> changed on disk.</span>
    {#if reloadError}
      <span class="reload-err" use:announceShown={{ text: reloadError, assertive: true }}>{reloadError}</span>
    {/if}
    <span class="grow"></span>
    <button type="button" class="btn small ghost" onclick={compare} data-testid="ide-disk-compare">Compare</button>
    {#if reloadError}
      <button type="button" class="btn small ghost" disabled={reloading} onclick={() => void reload(true)} data-testid="ide-disk-retry">Reload again</button>
    {:else}
      <button type="button" class="btn small ghost" disabled={reloading} onclick={() => void reload(false)} data-testid="ide-disk-reload">{reloading ? 'Reloading…' : 'Reload from disk'}</button>
    {/if}
    <button type="button" class="btn small" onclick={() => { reloadError = null; ideDiskChange.keepMine(tab, conflicts()); }} data-testid="ide-disk-keep">Keep mine</button>
  </div>
{/if}

<style>
  .ide-disk-banner {
    display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; flex-shrink: 0;
    min-block-size: 30px; padding-block: 2px; padding-inline: var(--sp-4) var(--sp-3);
    background: var(--warning-soft); border-block-end: 1px solid var(--border);
    color: var(--text); font-size: var(--fs-xs);
  }
  .ide-disk-banner :global(svg) { color: var(--warning); flex-shrink: 0; }
  .msg { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .path { font-weight: 600; }
  .recovery { white-space: normal; overflow-wrap: anywhere; }
  .reload-err { color: var(--danger); font-weight: 500; }
  .grow { flex: 1; }
</style>
