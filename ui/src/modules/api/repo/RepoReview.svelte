<script lang="ts">
  // What was found, before anything is saved: the routes with the place each
  // was read, what needs a look, and where the address and logins will live.
  import Tabs from '../../../lib/components/Tabs.svelte';
  import type { RepoReview } from '../../../lib/api/types';
  import { plural } from '../../../lib/plural';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { environmentLabel } from '../environmentLabels.svelte';
  import RepoChecks from './RepoChecks.svelte';
  import RepoLooks from './RepoLooks.svelte';
  import RepoTable from './RepoTable.svelte';
  import { checkLines, countsLine, limitsText, needsLook, readNotes, shortCommit } from './repoModel';

  interface Props { review: RepoReview; root: string; name: string; envId: string; envName: string; address: string }
  let { review, root, name = $bindable(), envId = $bindable(), envName = $bindable(), address = $bindable() }: Props = $props();
  const uid = $props.id();

  const looks = $derived(review.operations.filter(needsLook));
  const lookCount = $derived(looks.length + review.report.needs_look.length);
  const notes = $derived(readNotes(review.report, review.dirty));
  const secrets = $derived(review.variables.filter((v) => v.secret).map((v) => v.name));
  type Tab = 'look' | 'all';
  // svelte-ignore state_referenced_locally
  let tab = $state<Tab>(lookCount ? 'look' : 'all');
</script>

<p class="sum">
  <strong>{plural(review.operations.length, 'route')}</strong>{#if review.branch}{' '}on <strong>{review.branch}</strong>{/if}{#if review.commit}{' '}at <code>{shortCommit(review.commit)}</code>{/if}. {countsLine(review.counts)}
</p>
<p class="note">{limitsText(lookCount)}</p>
{#each notes as note (note)}<p class="note">{note}</p>{/each}
<RepoChecks lines={checkLines(review.report, review.operations)} />

<div class="switch">
  <Tabs label="Routes" value={tab} onchange={(id) => (tab = id)} idBase={uid}
    tabs={[{ id: 'look', label: 'Needs a look', count: lookCount }, { id: 'all', label: 'All', count: review.operations.length }]} />
</div>
<div class="found" role="tabpanel" id="{uid}-panel-{tab}" aria-labelledby="{uid}-tab-{tab}">
  {#if tab === 'look' && !lookCount}
    <p class="note">Nothing needs a look.</p>
  {:else if tab === 'all' && !review.operations.length}
    <p class="note">No route was found in this folder.</p>
  {:else}
    {#if tab === 'look'}<RepoLooks looks={review.report.needs_look} {root} />{/if}
    {#if tab === 'all' || looks.length}<RepoTable rows={tab === 'look' ? looks : review.operations} {root} />{/if}
  {/if}
</div>

<div class="form">
  <div class="field">
    <label for="{uid}-name">Collection name</label>
    <input id="{uid}-name" class="input" dir="auto" bind:value={name} />
  </div>
  <div class="field">
    <label for="{uid}-env">Environment</label>
    <select id="{uid}-env" class="input" bind:value={envId}>
      <option value="">New environment</option>
      {#each apiClient.environments as env (env.id)}<option value={env.id}>{environmentLabel(env)}</option>{/each}
    </select>
    <span class="hint">{envId ? 'Only variables it does not have yet are added.' : 'Holds the address and the logins.'}</span>
  </div>
  {#if !envId}
    <div class="field">
      <label for="{uid}-envname">Environment name</label>
      <input id="{uid}-envname" class="input" dir="auto" bind:value={envName} />
    </div>
  {/if}
  <div class="field whole">
    <label for="{uid}-url">Address</label>
    <input id="{uid}-url" class="input mono" dir="ltr" bind:value={address} placeholder="https://staging.example.com" spellcheck="false" autocomplete="off" />
  </div>
</div>
{#if secrets.length}
  <p class="note">You fill in {secrets.join(', ')} in the environment afterwards. Otto never writes a secret into a request or the document.</p>
{/if}

<style>
  .sum { margin: 0 0 6px; font-size: var(--fs-m); line-height: 1.5; }
  .note { margin: 0 0 4px; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; overflow-wrap: anywhere; }
  code { font-family: var(--font-mono); font-size: var(--fs-s); }
  .switch :global(.otabs) { padding-inline: 0; }
  .found { max-block-size: min(320px, 40vh); overflow-y: auto; margin-block: 8px 12px; border: 1px solid var(--border); border-radius: var(--radius-m); }
  .found > .note { padding: 12px; }
  .form { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 10px 12px; margin-block-end: 8px; }
  /* An address is long: it has the row for itself. */
  .whole { grid-column: 1 / -1; }
  @media (max-width: 640px), (pointer: coarse) { .form :is(input, select) { min-block-size: 44px; } }
</style>
