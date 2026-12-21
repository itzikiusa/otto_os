<script lang="ts">
  // Commit over the thread (Thread details' git row): Git's commit card
  // (CommitCard) in a sheet, paired with an ownership & staging disclosure
  // (OT-13.26) so staged human hunks, unstaged edits, and agent-owned edits
  // are never silently conflated.
  import type { Repo } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { plural } from '../../lib/plural';
  import { router } from '../../lib/router.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import CommitCard from '../git/CommitCard.svelte'; // ui-guards: allow — commits go through Git's one commit card
  import { analyzeChangesOwnership } from './changesOwnership';
  import { collectAgentEditSources } from './threadAgentEdits';
  import ThreadPrScopeModal from './ThreadPrScopeModal.svelte';

  interface Props {
    repo: Repo;
    threadId?: string | null;
    onclose: () => void;
  }
  let { repo, threadId = null, onclose }: Props = $props();

  const status = $derived(git.statusById[repo.id] ?? null);
  const branch = $derived(status?.branch ?? null);
  const title = $derived(branch ? `Commit to ${branch}` : 'Commit');

  const agentSources = $derived(collectAgentEditSources(repo, threadId));
  const analysis = $derived(
    status
      ? analyzeChangesOwnership({
          changes: status.changes,
          repoPath: repo.path,
          agentSources,
        })
      : null,
  );
  const counts = $derived(analysis?.counts ?? null);
  const primaryWarn = $derived(analysis?.alerts.find((a) => a.tone === 'warn') ?? null);
  let scopeOpen = $state(false);
</script>

<Modal {title} width={viewport.isPhone ? undefined : 880} height={640} {onclose}>
  <div class="cs-body" data-testid="thread-commit-sheet">
    <p class="cs-where" dir="auto">{repo.name} · {repo.path}</p>
    {#if analysis?.needsDisclosure && counts}
      <div class="cs-scope" class:warn={counts.ambiguous > 0} data-testid="commit-sheet-scope-disclosure">
        <div class="cs-scope-head">
          <span class="cs-scope-icon" aria-hidden="true">
            <Icon name={counts.ambiguous > 0 ? 'warning' : 'info'} size={13} />
          </span>
          <div class="cs-scope-badges">
            {#if counts.stagedOnly > 0}<Badge tone="ok" label={`Staged ${counts.stagedOnly}`} />{/if}
            {#if counts.mixed > 0}<Badge tone="warn" label={`Mixed ${counts.mixed}`} />{/if}
            {#if counts.unstagedOnly > 0}<Badge tone="neutral" label={`Unstaged ${counts.unstagedOnly}`} />{/if}
            {#if counts.thisAgent > 0}<Badge tone="info" label={`This thread ${counts.thisAgent}`} />{/if}
            {#if counts.localOnly > 0}<Badge tone="neutral" label={`Local ${counts.localOnly}`} />{/if}
            {#if counts.ambiguous > 0}<Badge tone="warn" label={`Ambiguous ${counts.ambiguous}`} />{/if}
          </div>
          <button
            type="button"
            class="btn small ghost"
            data-testid="commit-sheet-preview-bytes"
            onclick={() => (scopeOpen = true)}
          >
            Preview exact bytes
          </button>
        </div>
        <p class="cs-scope-note">
          {#if counts.stagedAny > 0}
            Only staged hunks ({plural(counts.stagedAny, 'file')}) enter this commit. Unstaged edits ({plural(counts.unstagedAny, 'file')}) stay untouched in the working tree.
          {:else}
            Nothing is staged yet — Commit includes all unstaged files by default unless you uncheck unrelated local or other-agent edits below.
          {/if}
          {#if primaryWarn}
            {' '}{primaryWarn.title}.
          {/if}
        </p>
      </div>
    {/if}
    <div class="cs-card">
      <CommitCard {repo} layout="sheet" oncommitted={onclose} onopenpr={(n) => router.go(`git/${encodeURIComponent(repo.id)}/pr/${n}`)} />
    </div>
  </div>
</Modal>

{#if scopeOpen && status && analysis}
  <ThreadPrScopeModal
    {repo}
    {status}
    {analysis}
    intent="inspect"
    onclose={() => (scopeOpen = false)}
  />
{/if}

<style>
  .cs-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    block-size: 100%;
    min-block-size: 0;
  }
  .cs-where {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .cs-scope {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--info-soft);
    flex-shrink: 0;
  }
  .cs-scope.warn {
    background: var(--warning-soft);
  }
  .cs-scope-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .cs-scope-icon {
    display: inline-flex;
    color: var(--info);
    flex-shrink: 0;
  }
  .cs-scope.warn .cs-scope-icon {
    color: var(--warning);
  }
  .cs-scope-badges {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .cs-scope-note {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .cs-card {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .cs-card > :global(*) {
    flex: 1;
    min-block-size: 0;
  }
</style>
