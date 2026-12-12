<script lang="ts">
  // The same single disclosure over a provider conversation, a workflow
  // step and a flow. Each owner supplies its own status and actions.
  import Icon from './Icon.svelte';

  let { name, status, objective, progress, detail, waiting, action, onaction }: {
    name: string;
    status?: string;
    objective: string;
    progress?: string | null;
    detail?: string | null;
    waiting?: string | null;
    action?: string;
    onaction?: () => void;
  } = $props();

  const bodyId = $props.id();
  let expanded = $state(false);
  let toggle: HTMLButtonElement;
  function navigate(e: KeyboardEvent): void {
    if (!expanded || e.isComposing || e.ctrlKey || e.altKey || e.shiftKey || e.metaKey) return;
    if (e.key === 'PageDown' || e.key === 'PageUp') {
      const body = document.getElementById(bodyId);
      if (!body || body.scrollHeight <= body.clientHeight) return;
      e.preventDefault();
      e.stopPropagation();
      body.scrollTop += (e.key === 'PageDown' ? 1 : -1) * body.clientHeight * 0.85;
      return;
    }
    if (e.key !== 'Escape') return;
    e.stopPropagation();
    expanded = false;
    toggle.focus({ preventScroll: true });
  }
</script>

<section class="goal" aria-label={name} data-testid="goal-summary">
  <div class="line">
    <button type="button" class="toggle" aria-expanded={expanded} aria-controls={bodyId}
      title={objective} bind:this={toggle} onkeydown={navigate} aria-keyshortcuts={expanded ? 'PageUp PageDown Escape' : undefined}
      onclick={() => (expanded = !expanded)}>
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
      <span class="owner">{name}</span>
      <span class="ellipsis subject" dir="auto">{objective}</span>
      {#if progress}<span class="ellipsis progress" dir="auto">{progress}</span>{/if}
      <span class="state" class:waiting={!!waiting} role="status">{waiting || status || ''}</span>
    </button>
    {#if action && onaction}
      <button type="button" class="btn small ghost" onkeydown={navigate} onclick={onaction}>{action}</button>
    {/if}
  </div>
  <div id={bodyId} class="body" hidden={!expanded}>
    <p dir="auto">{objective}</p>
    {#if status && waiting}<p>{status}</p>{/if}
    {#if progress}<p dir="auto">{progress}</p>{/if}
    {#if detail}<p dir="auto">{detail}</p>{/if}
  </div>
</section>

<style>
  .goal { container: goal / inline-size; flex: none; min-inline-size: 0; color: var(--text); font-size: var(--fs-s); }
  .line, .toggle { display: flex; align-items: center; min-inline-size: 0; gap: var(--sp-3); }
  .line { padding-inline: var(--sp-4); border-block-end: 1px solid var(--separator); }
  .toggle { flex: 1; background: transparent; border: 0; text-align: start; color: inherit; font: inherit; padding: 0 var(--sp-2); min-block-size: 32px; border-radius: var(--radius-s); cursor: pointer; }
  .toggle:hover { background: var(--hover); }
  .toggle:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .owner, .state, .toggle :global(svg) { flex: none; }
  .owner { font-weight: 600; }
  .subject { flex: 1; min-inline-size: 0; }
  .progress { max-inline-size: 40%; color: var(--text-dim); }
  .state { color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .waiting { color: var(--warning); }
  .body { padding: var(--sp-4) var(--sp-6); max-block-size: 22dvh; overflow: auto; overscroll-behavior: contain; border-block-end: 1px solid var(--separator); }
  .body p { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; line-height: 1.5; }
  .body p + p { margin-block-start: var(--sp-2); color: var(--text-dim); }
  @container goal (max-width: 640px) {
    .line { padding-inline: var(--sp-2); }
    .progress { display: none; }
    .state { flex: 0 1 auto; min-inline-size: 0; max-inline-size: 42%; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
    .owner { max-inline-size: 40%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  }
  @media (pointer: coarse) { .line > button { min-block-size: var(--hit-min); } }
</style>
