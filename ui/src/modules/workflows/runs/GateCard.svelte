<script lang="ts">
  // One card of the run page's "Needs you" stack (and of its one state card):
  // a toned frame with a glyph, a title and its body. Generic — plain props
  // and a body snippet — so the shared run components can adopt it later.
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';

  interface Props {
    /** `data-kind` for tests and styles ("approval", "question", "failure"…). */
    kind: string;
    tone?: 'warning' | 'danger' | 'neutral';
    icon: IconName;
    title: string;
    /** A short dim word after the title ("Step 4", "waiting 3m"). */
    aside?: string;
    testid?: string;
    children?: Snippet;
  }
  let { kind, tone = 'warning', icon, title, aside = '', testid = 'wf-run-card', children }: Props = $props();
</script>

<section class="gate {tone}" data-testid={testid} data-kind={kind} aria-label={title}>
  <h3 class="title"><Icon name={icon} size={13} /><span class="tt" dir="auto">{title}</span>{#if aside}<span class="aside">{aside}</span>{/if}</h3>
  {@render children?.()}
</section>

<style>
  .gate {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    overflow-wrap: anywhere;
  }
  .gate.warning {
    border-color: color-mix(in srgb, var(--warning) 55%, var(--border));
    background: var(--warning-soft);
  }
  .gate.danger {
    border-color: color-mix(in srgb, var(--danger) 32%, var(--border));
    background: color-mix(in srgb, var(--danger-soft) 32%, var(--surface));
  }
  .title {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .title :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .danger .title {
    color: var(--danger);
  }
  .tt {
    flex: 1;
    min-inline-size: 0;
  }
  .aside {
    flex: none;
    font-size: var(--fs-s);
    font-weight: 400;
    color: var(--text-dim);
  }
  /* Shared body pieces the stack's cards put inside. */
  .gate :global(.g-body) {
    margin: 0;
    font-size: var(--fs-m);
  }
  .gate :global(.g-meta) {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .gate :global(.g-actions) {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--sp-3);
  }
  .gate :global(.g-link) {
    align-self: flex-start;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  @media (max-width: 640px) {
    .gate :global(.g-actions > *) {
      flex: 1;
      min-block-size: 44px;
    }
  }
</style>
