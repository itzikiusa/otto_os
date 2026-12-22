<script lang="ts">
  // A decision a run waits on (shared run monitoring). `full`: the card on the
  // gate's own stage — who asks, what and when, the gate's own actions, and
  // under them what each click costs (`effect`), so nobody approves blind; an
  // action that `needs_answer` opens an inline answer field first. `strip`:
  // the one-line sticky reminder on every other stage, with a jump to the
  // gate's stage. Nothing is auto-approved: every action is a person's click.
  import StatusGlyph from '../StatusGlyph.svelte';
  import RelTime from '../RelTime.svelte';
  import type { RunGate, RunGateAction } from './runFormat';

  interface Props {
    gate: RunGate;
    variant?: 'full' | 'strip';
    /** Who asks ("Otto", the lead agent…), shown on the full card. */
    asker?: string;
    /** An action is in flight: every button waits. */
    busy?: boolean;
    /** Why this person cannot decide; shown instead of the actions. */
    readonly?: string | null;
    onaction?: (action: RunGateAction, answer?: string) => void;
    /** Strip: "Go to <jumpLabel>". */
    jumpLabel?: string;
    /** "1 of 2", when more than one decision waits. */
    count?: string | null;
    onjump?: () => void;
    testid?: string;
  }
  let { gate, variant = 'full', asker = 'Otto', busy = false, readonly = null, count = null, onaction, jumpLabel, onjump, testid }: Props = $props();
  const uid = $props.id();

  /** The action whose answer field is open. */
  let answering = $state<RunGateAction | null>(null);
  let answer = $state('');
  let field = $state<HTMLTextAreaElement | null>(null);
  const effects = $derived(gate.actions.filter((a) => a.effect));

  function pick(a: RunGateAction): void {
    if (a.needs_answer) {
      answering = a;
      queueMicrotask(() => field?.focus());
      return;
    }
    onaction?.(a);
  }
  function send(e: SubmitEvent): void {
    e.preventDefault();
    if (!answering || !answer.trim()) return;
    onaction?.(answering, answer.trim());
  }
  const cls = (a: RunGateAction): string =>
    a.style === 'primary' ? 'btn small primary' : a.style === 'danger' ? 'btn small danger' : a.style === 'ghost' ? 'btn small ghost' : 'btn small';
</script>

{#if variant === 'strip'}
  <div class="gate-strip" data-testid={testid ?? 'gate-strip'}>
    <StatusGlyph status="needs" size={16} />
    <span class="gs-text ellipsis" dir="auto"><span class="gs-lead">Needs you:</span> {gate.title}</span>
    {#if onjump && jumpLabel}
      <button type="button" class="btn small" onclick={onjump}>Go to {jumpLabel}</button>
    {/if}
  </div>
{:else}
  <section class="gate-card" aria-labelledby="{uid}-t" data-testid={testid ?? 'gate-card'}>
    <header class="gc-head">
      <StatusGlyph status="needs" size={16} />
      <div class="gc-titles">
        <h3 id="{uid}-t" class="gc-title" dir="auto">{gate.title}</h3>
        <span class="gc-meta">{asker} asks{count ? ` · decision ${count}` : ''} · <RelTime iso={gate.created_at} /></span>
      </div>
    </header>
    {#if gate.body}<p class="gc-body" dir="auto">{gate.body}</p>{/if}
    {#if readonly}
      <p class="gc-body" data-testid="gate-read-only">{readonly}</p>
    {:else if answering}
      <form class="gc-answer" onsubmit={send}>
        <label class="field-label" for="{uid}-a">{answering.label}</label>
        <textarea id="{uid}-a" class="input" rows="3" dir="auto" bind:this={field} bind:value={answer} placeholder="Type your answer" disabled={busy}></textarea>
        <div class="gc-actions">
          <button type="submit" class="btn small primary" disabled={busy || !answer.trim()}>Send answer</button>
          <button type="button" class="btn small ghost" disabled={busy} onclick={() => { answering = null; answer = ''; }}>Cancel</button>
        </div>
      </form>
    {:else}
      <div class="gc-actions">
        {#each gate.actions as a (a.id)}
          <button type="button" class={cls(a)} disabled={busy} data-testid="gate-action-{a.id}" onclick={() => pick(a)}>{a.label}{a.needs_answer ? '…' : ''}</button>
        {/each}
      </div>
    {/if}
    {#if effects.length && !readonly}
      <dl class="gc-effects">
        {#each effects as a (a.id)}
          <div class="gc-effect"><dt>{a.label.replace(/…$/, '')}</dt><dd dir="auto">{a.effect}</dd></div>
        {/each}
      </dl>
    {/if}
  </section>
{/if}

<style>
  .gate-strip {
    position: sticky;
    inset-block-start: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding: var(--sp-3) var(--sp-5);
    background: var(--warning-soft);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    font-size: var(--fs-m);
    min-inline-size: 0;
  }
  .gs-text {
    flex: 1;
    min-inline-size: 0;
  }
  .gs-lead {
    font-weight: 600;
  }
  .gate-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
    padding: var(--sp-6);
    border: 1px solid var(--border);
    border-inline-start: 3px solid var(--warning);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .gc-head {
    display: flex;
    gap: var(--sp-4);
    align-items: flex-start;
  }
  .gc-titles {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
  }
  .gc-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .gc-meta {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .gc-body {
    margin: 0;
    font-size: var(--fs-m);
    line-height: 1.5;
    white-space: pre-wrap;
  }
  .gc-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-4);
  }
  .gc-answer {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .field-label {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .gc-effects {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .gc-effect {
    display: flex;
    gap: var(--sp-3);
  }
  .gc-effect dt {
    font-weight: 500;
    color: var(--text);
    flex: none;
  }
  .gc-effect dt::after {
    content: ':';
  }
  .gc-effect dd {
    margin: 0;
  }
</style>
