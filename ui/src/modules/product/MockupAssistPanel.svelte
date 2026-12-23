<script lang="ts">
  // The Design "Assistant": a specialized agent that builds a design artifact IN
  // PLACE — its live shell (the same Terminal as Agents, reused) embedded right
  // here on the Product page (never in the Agents section). Two layouts:
  //   • full (default) — CREATING a new artifact: a live preview of the source
  //     as the agent writes it, beside the shell + composer.
  //   • embedded — REFINING the artifact open in the arena: the arena's viewport
  //     already IS the live preview (edits arrive over mockup_updated), so this
  //     is just the shell + composer, docked in the inspector column.
  // The format chips cover every DesignFormat (§2.2); they lock once the
  // artifact exists (a refine resumes the existing session and format).
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LiveWorkingDot from '../../lib/components/LiveWorkingDot.svelte';
  import { toastError } from '../../lib/toastError';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import MockupLivePreview from './MockupLivePreview.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import { mockupAssist } from '../../lib/stores/mockup-assist.svelte';
  import type { DesignFormat, ProductAttachment } from './types';
  import { DESIGN_FORMATS } from './types';
  import { FORMATS } from '../../lib/design/format';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';

  interface Props {
    /** Called after a turn commits, with the committed attachment. */
    oncommit?: (att: ProductAttachment) => void;
    onclose: () => void;
    /** Docked (shell + composer only) — see the header comment. */
    embedded?: boolean;
  }
  const { oncommit, onclose, embedded = false }: Props = $props();

  let draft = $state('');
  $effect(() => product.keepText(() => !!draft.trim()));

  // Provider for the agent session — honored only when a NEW artifact is
  // created (a refine resumes the existing session). Sourced from the live
  // registry so custom providers (e.g. grok) work.
  let provider = $state(defaultAgentProvider());

  // The format (and provider) can only be chosen before the artifact exists; once
  // it does (or we're refining), it's locked.
  const locked = $derived(mockupAssist.attachmentId !== null);

  /** Format-aware starters (design §4.1: "format-aware placeholder"). */
  const STARTERS: Record<DesignFormat, string[]> = {
    html: [
      'A dashboard with KPI cards and a recent-activity table',
      'A settings page with tabs for profile, security, and billing',
      'A sign-up form with validation states',
    ],
    mermaid: [
      'A sequence diagram of the checkout flow',
      'A state diagram for a withdrawal: queued → sent → settled',
      'An ER diagram of players, wallets and payouts',
    ],
    excalidraw: [
      'Wireframe two mobile screens as frames: onboarding and home',
      'A user-journey board with sticky notes grouped by stage',
      'A system context diagram with boxes and labeled arrows',
    ],
    scene3d: [
      'A greybox level: ground, three platforms, cover crates and a goal marker',
      'A product shot: a plinth, a hero box and three-point lighting',
      'A kiosk in a lobby with a floor, two walls and a screen',
    ],
  };
  const HINT: Record<DesignFormat, string> = {
    html: 'a self-contained HTML screen',
    mermaid: 'a Mermaid diagram',
    excalidraw: 'an Excalidraw board (frames as artboards, 8-pt grid)',
    scene3d: 'a scene3d document (metres, y-up, origin at the floor)',
  };

  function setFormat(f: DesignFormat): void {
    if (!locked) mockupAssist.format = f;
  }

  async function send(): Promise<void> {
    const p = draft.trim();
    if (!p || mockupAssist.busy) return;
    try {
      const att = await mockupAssist.ask(p, provider);
      if (draft.trim() === p) draft = '';
      oncommit?.(att);
    } catch (e) {
      toastError('Couldn’t run the design agent', e);
    }
  }
  function onKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void send();
    }
  }
  function useStarter(s: string): void {
    draft = s;
  }
</script>

<section class="mockup-assist" class:embedded>
  <header class="ma-head">
    <span class="ma-title"><Icon name="zap" size={14} /> {embedded ? 'Assistant' : 'Design agent'}</span>
    <div class="ma-format" role="group" aria-label="Design format">
      {#each DESIGN_FORMATS as f (f)}
        <button
          class:on={mockupAssist.format === f}
          aria-pressed={mockupAssist.format === f}
          disabled={locked}
          onclick={() => setFormat(f)}
          title={FORMATS[f].hint}
        >{f === 'html' ? 'HTML' : FORMATS[f].label}</button>
      {/each}
    </div>
    <label class="ma-provider" title="Agent provider (locked once the artifact exists)">
      <select bind:value={provider} aria-label="Design provider" disabled={locked || mockupAssist.busy}>
        {#each agentProviders() as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
      </select>
    </label>
    {#if mockupAssist.busy}<span class="ma-working"><LiveWorkingDot label="Working…" /></span>{/if}
    <button class="ma-close" onclick={onclose} aria-label="Close design agent" title="Close design agent">
      <Icon name="x" size={14} />
    </button>
  </header>

  <div class="ma-body">
    {#if !embedded}
      <!-- Live preview of the artifact as the agent writes it. -->
      <div class="ma-preview">
        <MockupLivePreview format={mockupAssist.format} content={mockupAssist.liveContent} />
      </div>
    {/if}

    <!-- The agent's live shell + the request composer. -->
    <aside class="ma-side">
      <div class="ma-shell">
        {#if mockupAssist.sessionId}
          {#key mockupAssist.sessionId}
            <LazyTerminal sessionId={mockupAssist.sessionId} readOnly={false} forceDark preferDom />
          {/key}
        {:else}
          <div class="ma-empty">
            <EmptyState
              icon="zap"
              title={embedded ? 'Ask for a change and the agent edits this artifact in place' : 'Describe the mockup and the agent builds it here'}
              body={`It writes ${HINT[mockupAssist.format]} and the preview updates live. Keep chatting to refine it. The agent’s shell appears here once it starts.`}
            >
              <div class="ma-starters">
                {#each STARTERS[mockupAssist.format] as s (s)}
                  <button class="ma-starter" onclick={() => useStarter(s)}>{s}</button>
                {/each}
              </div>
            </EmptyState>
          </div>
        {/if}
      </div>

      <div class="ma-composer">
        <textarea class="grow" dir="auto" aria-label="Message to the mockup assistant"
          bind:value={draft}
          onkeydown={onKey}
          placeholder={locked ? 'Ask for a change…' : `Describe the ${FORMATS[mockupAssist.format].label.toLowerCase()} to create…`}
          style:--min-rows={2}
          disabled={mockupAssist.busy}
        ></textarea>
        <button
          class="ma-send"
          onclick={send}
          disabled={mockupAssist.busy || !draft.trim()}
          aria-label="Send" title="Send"
        >
          <Icon name="arrowUp" size={16} />
        </button>
      </div>
    </aside>
  </div>
</section>

<style>
  .mockup-assist {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
    background: var(--surface);
  }
  .mockup-assist.embedded {
    border: none;
    border-radius: 0;
  }
  .ma-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    flex: none;
    flex-wrap: wrap;
  }
  .embedded .ma-head {
    padding: 6px 10px;
    gap: 6px;
  }
  .ma-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .ma-format {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 999px;
    overflow: hidden;
  }
  .ma-format button {
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 2px 10px;
    cursor: pointer;
  }
  .embedded .ma-format button {
    padding: 2px 6px;
    font-size: var(--fs-xs);
  }
  .ma-format button.on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .ma-format button:disabled {
    cursor: default;
    opacity: var(--disabled-opacity);
  }
  /* Locked chips: only the active one matters — hide the rest in the narrow dock. */
  .embedded .ma-format button:disabled:not(.on) {
    display: none;
  }
  .ma-provider {
    display: inline-flex;
    align-items: center;
  }
  .ma-provider select {
    font-size: var(--fs-xs);
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text);
    cursor: pointer;
  }
  .ma-provider select:disabled {
    cursor: default;
    opacity: var(--disabled-opacity);
  }
  .ma-working {
    display: inline-flex;
    font-size: var(--fs-xs);
  }
  .ma-close {
    margin-inline-start: auto;
    display: inline-flex;
    border: none;
    background: none;
    color: var(--text-dim);
    cursor: pointer;
    padding: 4px;
    border-radius: var(--radius-s);
  }
  .ma-close:hover {
    background: var(--hover);
  }
  .ma-body {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 0;
  }
  .ma-preview {
    flex: 1.6;
    min-width: 0;
    min-height: 0;
    display: flex;
    padding: 12px;
    background: color-mix(in srgb, var(--text-dim) 5%, transparent);
  }
  .ma-side {
    flex: 1;
    min-width: 300px;
    max-width: 460px;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border-inline-start: 1px solid var(--border);
  }
  .embedded .ma-side {
    min-width: 0;
    max-width: none;
    border-inline-start: none;
  }
  .ma-shell {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
    position: relative;
    /* A short dock (the Design inspector) can't fit the empty state's
       starters: scroll them here instead of letting them spill over the
       composer, which left Send unclickable. */
    overflow-y: auto;
    /* The Terminal paints its own (forced-dark) background; the empty state
       sits on the normal surface so its text uses the scheme's tokens. */
    background: var(--surface-2);
  }
  .embedded .ma-shell {
    min-height: 180px;
  }
  .ma-shell > :global(*) {
    flex: 1 1 auto;
    min-height: 0;
  }
  .ma-empty {
    margin: auto;
    max-width: 360px;
  }
  .ma-starters {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .ma-starter {
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text);
    border-radius: var(--radius-m);
    font-size: var(--fs-xs);
    padding: 6px 8px;
    cursor: pointer;
    text-align: start;
    line-height: 1.4;
  }
  .ma-starter:hover {
    border-color: var(--accent);
    background: var(--hover);
  }
  .ma-composer {
    flex: none;
    display: flex;
    align-items: flex-end;
    gap: 8px;
    padding: 10px 12px;
    border-top: 1px solid var(--border);
  }
  .embedded .ma-composer {
    padding: 8px;
  }
  .ma-composer textarea {
    flex: 1;
    min-width: 0;
    resize: none;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    padding: 8px 10px;
    outline: none;
  }
  .ma-composer textarea:focus {
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .ma-send {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 34px;
    height: 34px;
    flex: none;
    border: none;
    border-radius: 50%;
    background: var(--accent-solid);
    color: var(--accent-contrast);
    cursor: pointer;
  }
  .ma-send:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }

  @media (max-width: 640px) {
    .ma-body {
      flex-direction: column;
    }
    .ma-side {
      max-width: none;
      border-inline-start: none;
      border-top: 1px solid var(--border);
    }
    .embedded .ma-side {
      border-top: none;
    }
  }
</style>
