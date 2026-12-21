<script lang="ts">
  // One line above the code when the file you are editing changed on disk under unsaved
  // edits: Compare (disk vs your buffer), Reload from disk (confirmed: it discards edits),
  // Keep mine (dismiss; the next save overwrites the disk copy knowingly). It also runs the
  // dirty-tab disk watcher (see store/ideDiskChange.svelte.ts) while the editor area is up.
  import { toastError } from '../../../lib/toastError';
  import { idePreferences } from '../../../lib/idePreferences.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { git } from '../../../lib/stores/git.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { ide, type IdeOpenTab } from '../ideStore.svelte';
  import { subscribeIdeDiskConflict, subscribeIdeFileSaved } from '../store/ideBufferPerf';
  import { conflictLeftLabel, threeWayMergeLines } from '../store/ideConflictMerge';
  import { ideDiskChange, type ConflictSet } from '../store/ideDiskChange.svelte';
  import { ideRemoteRecovery } from '../store/ideRemoteRecoveryState.svelte';

  const IdeRemoteRecoveryModalLazy = lazyComponent(() => import('./IdeRemoteRecoveryModal.svelte'));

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
    const unsubConflict = subscribeIdeDiskConflict(() => void ideDiskChange.check(ide, conflicts()));
    return () => { stop(); unsubSaved(); unsubConflict(); };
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
  const sshConnId = $derived(ide.target.kind === 'ssh' ? (ide.target.connection_id ?? null) : null);
  const sshDisconnected = $derived(ideRemoteRecovery.isConnectionDisconnected(sshConnId));
  const sshHostBlock = $derived(ideRemoteRecovery.blockedVerificationFor(sshConnId));
  const remotePlanForTab = $derived(
    sshConnId
      ? (ideRemoteRecovery.plans.find((p) => p.draft.connectionId === sshConnId && p.draft.remotePath === tab.path) ?? null)
      : null,
  );

  // Continuously journal dirty remote SSH drafts locally so disconnects never drop edits.
  $effect(() => {
    if (!watch || ide.target.kind !== 'ssh' || !ide.target.connection_id) return;
    const live = tab.content;
    if (!tab.loading && !tab.error && !tab.readOnly && !tab.truncated && live !== tab.savedContent) {
      ideRemoteRecovery.journalRemoteTab(ide.target, tab, live);
    }
  });
  const diskOrigin = $derived(ide.describeConflictOrigin(tab.path, notice?.diskSha ?? null));
  const diskMerge = $derived(
    notice
      ? threeWayMergeLines(notice.baseContent ?? tab.savedContent, ide.getBuffer(tab.path), notice.diskContent, conflictLeftLabel(diskOrigin))
      : null,
  );
  let reloading = $state(false);
  let reloadError = $state<string | null>(null);

  $effect(() => {
    void tab.path;
    reloadError = null;
  });

  function compare(): void {
    if (!notice) return;
    window.dispatchEvent(new CustomEvent('otto:ide-open-compare', {
      detail: {
        mode: 'clipboard',
        path: tab.path,
        clipboardText: notice.diskContent,
        leftLabel: conflictLeftLabel(diskOrigin),
        baseText: notice.baseContent ?? tab.savedContent,
        baseLabel: 'Last shared revision (base)',
      },
    }));
  }

  function mergeBoth(): void {
    const source = tab;
    const disk = notice;
    if (!disk || source.readOnly || !ide.canEditCollab) return;
    const base = disk.baseContent ?? source.savedContent;
    const live = ide.getBuffer(source.path);
    const merged = threeWayMergeLines(base, live, disk.diskContent, conflictLeftLabel(diskOrigin));
    if (merged.kind !== 'clean') {
      compare();
      return;
    }
    ideDiskChange.keepMine(source, conflicts());
    ide.replaceBufferContent(source.path, merged.mergedText);
    ide.updateBuffer(source.path, merged.mergedText);
    toasts.info(`Merged ${diskOrigin.label.toLowerCase()} with your edits`, source.name);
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

{#if sshHostBlock}
  <div class="ide-disk-banner is-danger" use:announceShown={{ text: sshHostBlock.reason, assertive: true }} data-testid="ide-ssh-host-mismatch-banner">
    <Icon name="shieldOff" size={12} />
    <span class="msg recovery">SSH host identity mismatch — remote writes are blocked to prevent overwriting an untrusted host.</span>
    <span class="grow"></span>
    <button type="button" class="btn small" onclick={() => ideRemoteRecovery.openModalForPlan(tab.path)} data-testid="ide-ssh-inspect-mismatch">Inspect host &amp; draft</button>
  </div>
{:else if remotePlanForTab}
  <div class="ide-disk-banner" use:announceShown={`Recovered remote draft ready to review for ${rel}`} data-testid="ide-ssh-recovery-banner">
    <Icon name="merge" size={12} />
    <span class="msg recovery">Remote SSH file <span class="mono path" dir="ltr">{rel}</span> changed while disconnected — review all 3 versions before saving.</span>
    <span class="grow"></span>
    <button type="button" class="btn small primary" onclick={() => ideRemoteRecovery.openModalForPlan(tab.path)} data-testid="ide-ssh-open-recovery">Review &amp; merge</button>
  </div>
{:else if sshDisconnected}
  <div class="ide-disk-banner" use:announceShown={`SSH disconnected — local edits to ${rel} are preserved safely`} data-testid="ide-ssh-disconnected-banner">
    <Icon name="warning" size={12} />
    <span class="msg recovery">SSH disconnected — unsaved edits to <span class="mono path" dir="ltr">{rel}</span> are safely journaled locally until reconnect.</span>
  </div>
{/if}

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
    <span class="msg">
      <span class="mono path" dir="ltr">{rel}</span>
      {#if diskMerge?.kind === 'clean'}
        changed on disk ({diskOrigin.label}) — edits don’t overlap.
      {:else if diskMerge?.kind === 'conflict'}
        conflicts with {diskOrigin.label} ({plural(diskMerge.conflicts.length, 'overlapping change')}).
      {:else}
        changed on disk ({diskOrigin.label}).
      {/if}
    </span>
    {#if reloadError}
      <span class="reload-err" use:announceShown={{ text: reloadError, assertive: true }}>{reloadError}</span>
    {/if}
    <span class="grow"></span>
    {#if diskMerge?.kind === 'clean' && !tab.readOnly && ide.canEditCollab}
      <button type="button" class="btn small primary" onclick={mergeBoth} data-testid="ide-disk-merge">Merge both</button>
    {/if}
    <button type="button" class="btn small ghost" onclick={compare} data-testid="ide-disk-compare">
      {diskMerge?.kind === 'conflict' ? 'Compare with base' : 'Compare'}
    </button>
    {#if reloadError}
      <button type="button" class="btn small ghost" disabled={reloading} onclick={() => void reload(true)} data-testid="ide-disk-retry">Reload again</button>
    {:else}
      <button type="button" class="btn small ghost" disabled={reloading} onclick={() => void reload(false)} data-testid="ide-disk-reload">{reloading ? 'Reloading…' : 'Reload from disk'}</button>
    {/if}
    <button type="button" class="btn small" onclick={() => { reloadError = null; ideDiskChange.keepMine(tab, conflicts()); }} data-testid="ide-disk-keep">Keep mine</button>
  </div>
{/if}

{#if watch && ideRemoteRecovery.modalOpen}
  <LazyMount
    lazy={IdeRemoteRecoveryModalLazy}
    what="remote SSH recovery"
    quiet
    props={{ open: true, onclose: () => ideRemoteRecovery.closeModal() }}
    onerror={() => ideRemoteRecovery.closeModal()}
  />
{/if}

<style>
  .ide-disk-banner {
    display: flex; align-items: center; gap: var(--sp-2); flex-wrap: wrap; flex-shrink: 0;
    min-block-size: 30px; padding-block: 2px; padding-inline: var(--sp-4) var(--sp-3);
    background: var(--warning-soft); border-block-end: 1px solid var(--border);
    color: var(--text); font-size: var(--fs-xs);
  }
  .ide-disk-banner.is-danger {
    background: var(--danger-soft);
    border-block-end-color: var(--danger);
  }
  .ide-disk-banner :global(svg) { color: var(--warning); flex-shrink: 0; }
  .ide-disk-banner.is-danger :global(svg) { color: var(--danger); }
  .msg { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .path { font-weight: 600; }
  .recovery { white-space: normal; overflow-wrap: anywhere; }
  .reload-err { color: var(--danger); font-weight: 500; }
  .grow { flex: 1; }
</style>
