<script lang="ts" module>
  let seq = 0;
</script>

<script lang="ts">
  import type { SecurityFinding } from '../../../lib/api/types';
  import { suggestionModel } from './suggestionModel';

  // Presentation only. Keeps the producer's recorded guidance, an upgrade the
  // report names and the (unsent) agent draft apart, and says what is unknown.
  // Collapsed it is one line, like the old "Fix" line; it changes nothing and
  // "Ask an agent to fix" still prepares the draft.
  // With neither guidance nor an upgrade it renders nothing: the row already says "No fix listed".
  let { finding, showGuidance = true }: { finding: SecurityFinding; showGuidance?: boolean } = $props();
  const model = $derived(suggestionModel(finding));
  const guidance = $derived(showGuidance ? model.guidance : null);
  const id = 'suggestion-' + ++seq;
  let open = $state(false);
</script>

{#snippet more()}
  <button type="button" class="more" aria-expanded={open} aria-controls={id} onclick={() => open = !open}>Before acting</button>
{/snippet}

{#if guidance || model.upgrade}
  <section class="suggestion" dir="auto" aria-label="Suggested fix">
    {#if guidance}
      <p><strong>Guidance</strong> <bdi>{guidance.text}</bdi>{#if !model.upgrade}{' · '}{@render more()}{/if}</p>
    {/if}
    {#if model.upgrade}
      <p><strong>Upgrade</strong> <bdi>{model.upgrade.pkg}</bdi> {model.upgrade.from ?? 'installed version unknown'} → {model.upgrade.to}{' · '}{@render more()}</p>
    {/if}
    {#if open}
      <div {id} class="detail">
        {#if model.guidance}<p class="note">Guidance is the producer’s text (<bdi>{model.guidance.source}</bdi>). Otto has not checked or applied it.</p>{/if}
        {#if model.upgrade}<p class="note">The upgrade is named by the report. Nothing is installed or changed.</p>{/if}
        <p class="note">Agent draft: not sent. “Ask an agent to fix” places a draft in the agent composer. Nothing is sent until you press Send, and the agent’s changes are shown for review.</p>
        <p class="note">Unknown:</p>
        <ul>{#each model.unknowns as item (item)}<li>{item}</li>{/each}</ul>
      </div>
    {/if}
  </section>
{/if}

<style>
  .suggestion { display: grid; gap: var(--sp-2); max-inline-size: 80ch; }
  p { margin: 0; font-size: var(--fs-s); line-height: 1.5; overflow-wrap: anywhere; }
  strong { font-weight: 600; }
  .note, ul { color: var(--text-dim); }
  .more { background: none; border: 0; padding: 0; font: inherit; color: var(--accent-text); cursor: pointer; text-decoration: underline; }
  .detail { display: grid; gap: var(--sp-1); }
  ul { margin: 0; padding-inline-start: var(--sp-5); font-size: var(--fs-s); }
</style>
