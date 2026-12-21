<script lang="ts">
  // Actions for a docs run a daemon restart PARKED as `interrupted` (LJ-01):
  // its writers' drafts stay in `_drafts/docs-run-<id8>/`. Resume re-runs only
  // the writers that had not finished, then consolidates; Keep / Discard are
  // the person's explicit call on the drafts (Discard soft-moves to .trash/).
  import type { VaultDocsRun } from '../../lib/api/types';
  import { discardDocsRunDrafts, resumeDocsRun } from '../../lib/api/vault';
  import { plural } from '../../lib/plural';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { confirmer } from '../../lib/confirm.svelte';
  import { vault } from './vault.svelte';

  let { run, onresumed }: { run: VaultDocsRun; onresumed: () => void } = $props();
  let busy = $state(false);

  const draftsDir = $derived(`_drafts/docs-run-${run.id.slice(0, 8)}/`);
  const parked = $derived(run.kind === 'docs' && run.state === 'interrupted');
  const hasDrafts = $derived(
    parked && run.agents.length > 1 && !(run.error ?? '').includes('drafts discarded'),
  );

  async function resume(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const resumed = await resumeDocsRun(run.id);
      if (vault.docsRun?.id === resumed.id) vault.docsRun = resumed;
      void vault.refreshDocsRuns();
      onresumed();
      const rerun = resumed.agents.filter((a) => a.state !== 'done').length;
      toasts.success('Run resumed', `${plural(rerun, 'writer')} re-running; finished drafts are reused`);
    } catch (e) {
      toastError('Couldn’t resume the run', e);
    } finally {
      busy = false;
    }
  }

  function keep(): void {
    toasts.info('Drafts kept', `They stay in ${draftsDir} in this vault`);
  }

  async function discard(): Promise<void> {
    if (busy) return;
    const ok = await confirmer.ask(
      `Move this run’s drafts (${draftsDir}) to the vault’s .trash folder? Resume would then start every writer again.`,
      { title: 'Discard the drafts?', confirmLabel: 'Discard', danger: true },
    );
    if (!ok) return;
    busy = true;
    try {
      const next = await discardDocsRunDrafts(run.id);
      if (vault.docsRun?.id === next.id) vault.docsRun = next;
      void vault.refreshTree();
      void vault.refreshDocsRuns();
      toasts.success('Drafts discarded', 'Moved to the vault’s .trash folder');
    } catch (e) {
      toastError('Couldn’t discard the drafts', e);
    } finally {
      busy = false;
    }
  }
</script>

{#if parked}
  <button
    class="ghost"
    disabled={busy}
    title="Re-run only the writers that had not finished, then consolidate"
    onclick={() => void resume()}>{busy ? 'Working…' : 'Resume'}</button
  >
  {#if hasDrafts}
    <button class="ghost" disabled={busy} title={`Leave the drafts in ${draftsDir}`} onclick={keep}>Keep drafts</button>
    <button class="ghost" disabled={busy} title="Move the drafts to the vault’s .trash folder" onclick={() => void discard()}>Discard</button>
  {/if}
{/if}
