<script lang="ts">
  // The commit card's one primary. It says how many files go in and, once the
  // person chose "Commit and push" from its arrow, that it pushes too
  // (commitChoice.ts keeps that per repository). WipPanel owns the commit.
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { commitLabel, commitPushes, rememberCommitPush } from './commitChoice';

  interface Props {
    repoId: string;
    amend: boolean;
    files: number;
    /** Where a push goes ("origin/feat/x"); null → there is nowhere to push. */
    pushTo: string | null;
    committing: boolean;
    disabled: boolean;
    /** A fetch, pull or push is running: committing can go on, pushing waits. */
    remoteBusy: boolean;
    /** Why it is off, and the element that says so. */
    hint: string;
    describedby?: string;
    oncommit: (push: boolean) => void;
  }
  let { repoId, amend, files, pushTo, committing, disabled, remoteBusy, hint, describedby, oncommit }: Props = $props();

  // The same repository can be open beside another page: read the choice again
  // when this one comes back, and after each pick.
  const active = usePageActive();
  let picks = $state(0);
  const remembered = $derived.by(() => {
    void picks;
    void active();
    return commitPushes(repoId);
  });
  const pushes = $derived(!!pushTo && remembered);
  const verb = $derived(amend ? 'Amend' : 'Commit');

  function pick(push: boolean): void {
    rememberCommitPush(repoId, push);
    picks++;
    oncommit(push);
  }
  function choose(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: `${verb} only`, title: 'Keep it on this computer. The button does this from now on in this repository.', action: () => pick(false) },
      {
        label: `${verb} and push`, hint: '⌘↵', disabled: remoteBusy,
        title: remoteBusy ? 'Wait for the running sync to finish' : `Push to ${pushTo}. The button does this from now on in this repository.`,
        action: () => pick(true),
      },
    ], { align: 'end' });
  }
</script>

<div class="wc-split" class:split={!!pushTo}>
  <button
    type="button"
    class="btn primary small wc-btn wc-commit"
    aria-keyshortcuts={pushes === !!pushTo ? 'Meta+Enter Control+Enter' : undefined}
    disabled={disabled || (pushes && remoteBusy)}
    onclick={() => oncommit(pushes)}
    title={hint || (pushes ? `${verb}, then push to ${pushTo} (⌘↵)` : pushTo ? `${verb} without pushing. ⌘↵ also pushes.` : `${verb} (⌘↵)`)}
    aria-describedby={describedby}
  >
    <Icon name={pushes ? 'arrowUp' : 'commit'} size={14} />
    {committing ? `${amend ? 'Amending' : 'Committing'}…` : commitLabel(verb, files, pushes)}
  </button>
  {#if pushTo}
    <button type="button" class="btn small wc-btn wc-arrow" data-testid="commit-choices" aria-haspopup="menu" aria-label="More ways to commit"
      {disabled} title={hint || `${verb} only, or ${verb.toLowerCase()} and push`} onclick={choose}
    ><Icon name="chevronDown" size={12} /></button>
  {/if}
</div>

<style>
  .wc-split { display: inline-flex; align-items: stretch; min-inline-size: 0; }
  .wc-commit { gap: 6px; }
  .split .wc-commit { border-start-end-radius: 0; border-end-end-radius: 0; }
  /* The other half of the primary, in its colours. The card still has one
     primary action: this one opens a menu. */
  .split .wc-arrow {
    margin-inline-start: 1px;
    padding-inline: 6px;
    border-start-start-radius: 0;
    border-end-start-radius: 0;
    border-color: color-mix(in srgb, var(--accent-solid) 88%, var(--on-scrim));
    background: var(--accent-solid);
    color: var(--accent-contrast);
  }
  @container wip (max-width: 490px) {
    .wc-commit { padding-inline: 8px; }
  }
  /* Beside a full-height diff the card is as narrow as the file list. */
  @container wip (min-width: 760px) {
    .wc-commit { padding-inline: 8px; }
  }
  @container wip (max-width: 380px) {
    .wc-commit :global(svg) { display: none; }
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .wc-btn { min-block-size: 44px; font-size: var(--fs-l); }
    .split .wc-arrow { min-inline-size: 44px; }
  }
</style>
