<script lang="ts">
  // What an update would do, line by line, before it does it. Only generated
  // parts follow the code; the person's edits stay and no request is deleted.
  import type { RepoChange, RepoReview } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import RepoChecks from './RepoChecks.svelte';
  import RepoLooks from './RepoLooks.svelte';
  import RepoPlace from './RepoPlace.svelte';
  import { changeKind, changeWords, lookLines, readNotes, shortCommit } from './repoModel';

  interface Props { review: RepoReview; changes: readonly RepoChange[]; root: string; picked: ReadonlySet<string> }
  let { review, changes, root, picked = $bindable() }: Props = $props();

  const notes = $derived(readNotes(review.report, review.dirty));
  const all = $derived(changes.length > 0 && picked.size === changes.length);
  function toggle(key: string): void {
    const next = new Set(picked);
    if (!next.delete(key)) next.add(key);
    picked = next;
  }
</script>

<p class="sum">
  {changes.length ? plural(changes.length, 'change') : 'Nothing changed'}{#if review.commit}{' '}up to <code>{shortCommit(review.commit)}</code>{/if}{#if review.branch}{' '}on <strong>{review.branch}</strong>{/if}.
  {#if changes.length}What you edited yourself stays as it is, and no request is deleted.{/if}
</p>
{#each notes as note (note)}<p class="note">{note}</p>{/each}

{#if changes.length}
  <label class="checkbox-row"><input type="checkbox" checked={all} indeterminate={picked.size > 0 && !all} onchange={() => (picked = new Set(all ? [] : changes.map((c) => c.key)))} /> All changes</label>
  <ul class="lines">
    {#each changes as change (change.key)}
      <li>
        <label>
          <input type="checkbox" checked={picked.has(change.key)} onchange={() => toggle(change.key)} />
          <span class="what">
            <span class="mono ellipsis" dir="ltr" title={change.name}>{change.key}</span>
            <span class="dim">{changeWords(change)}</span>
          </span>
        </label>
        <span class="chip" class:warn={change.kind === 'removed'} class:ok={change.kind === 'added'}>{changeKind(change.kind)}</span>
        {#if change.file}<RepoPlace {root} file={change.file} line={change.line} />{/if}
      </li>
    {/each}
  </ul>
{/if}
{#if review.report.needs_look.length}
  <RepoChecks lines={lookLines(review.report.needs_look)} />
  <RepoLooks looks={review.report.needs_look} {root} />
{/if}

<style>
  .sum { margin: 0 0 8px; font-size: var(--fs-m); line-height: 1.5; }
  .note { margin: 0 0 4px; font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  code { font-family: var(--font-mono); font-size: var(--fs-s); }
  .lines { list-style: none; margin: 8px 0; padding: 0; max-block-size: min(420px, 50vh); overflow-y: auto; border: 1px solid var(--border); border-radius: var(--radius-m); font-size: var(--fs-s); }
  .lines li { display: flex; align-items: center; gap: 10px; padding: 8px 10px; }
  .lines li + li { border-block-start: 1px solid var(--separator); }
  .lines label { flex: 1; min-inline-size: 0; display: flex; align-items: center; gap: 10px; cursor: pointer; }
  .what { display: flex; flex-direction: column; min-inline-size: 0; gap: 2px; }
  .dim { color: var(--text-dim); }
  @media (max-width: 640px) { .lines li { flex-wrap: wrap; } .lines label { flex-basis: 100%; } }
</style>
