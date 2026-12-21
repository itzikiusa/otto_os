<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import StatusDot from '../../lib/components/StatusDot.svelte';
  import { events } from '../../lib/events.svelte';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { sessionState } from '../../lib/status';
  import { layout } from '../../lib/stores/splitLayout.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Session } from '../../lib/api/types';
  import { classifySplitPickerChoices, pickerChoiceTitle } from './splitPickerChoices';

  interface Props {
    paneKey: string;
    sourceId: string | null;
    focused: boolean;
    onfocus: () => void;
    onclose: () => void;
  }
  let { paneKey, sourceId, focused, onfocus, onclose }: Props = $props();

  const sourceSession = $derived(sourceId ? (ws.getAnySession(sourceId) ?? null) : null);
  const choices = $derived(classifySplitPickerChoices(ws.mainSessions, layout.leaves, paneKey, sourceId));
  const readOnly = $derived(ws.myRole === 'viewer');

  function openNewIndependent(): void {
    onfocus();
    layout.focusKey(paneKey);
    ui.newSessionOpen = true;
  }

  function openExisting(session: Session): void {
    ws.resolveSplitLeaf(paneKey, session.id);
  }

  function openMirror(): void {
    if (!sourceId) return;
    ws.resolveSplitLeaf(paneKey, sourceId);
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onclose();
    }
  }
</script>

<div
  class="split-picker"
  class:focused
  role="dialog"
  tabindex="-1"
  aria-label="Choose session for split pane"
  data-testid="split-picker-pane"
  onpointerdown={onfocus}
  onkeydown={onKeydown}
>
  <header class="picker-head">
    <span class="picker-title">New split pane</span>
    <span class="picker-grow"></span>
    <button
      type="button"
      class="icon-btn"
      title="Close empty split pane"
      aria-label="Close empty split pane"
      onclick={onclose}
    ><Icon name="x" size={12} /></button>
  </header>

  <div class="picker-body">
    <div class="picker-card">
      <div class="picker-section">
        <div class="picker-heading">
          <span>Independent session</span>
          <Badge tone="accent" label="Separate ID" />
        </div>
        <p class="picker-hint">Open a fresh session with its own PTY and history, or pick another existing session.</p>
        {#if !readOnly}
          <button
            type="button"
            class="btn primary"
            use:focusOnMount
            onclick={openNewIndependent}
          ><Icon name="plus" size={13} />Start new session…</button>
        {/if}
      </div>

      {#if choices.independent.length > 0}
        <div class="picker-section" data-testid="split-picker-independent">
          <div class="picker-heading"><span>Open existing session</span></div>
          <div class="picker-list" role="list">
            {#each choices.independent.slice(0, 8) as s (s.id)}
              {@const st = sessionState(s, ws.statusMap[s.id] ?? s.status, ws.needsYou[s.id] === true, { stale: events.state !== 'connected' })}
              <button
                type="button"
                class="picker-row"
                data-choice-kind="independent"
                onclick={() => openExisting(s)}
                title={pickerChoiceTitle(s.title, 'independent')}
              >
                <StatusDot state={st} />
                <span class="picker-row-title" dir="auto">{s.title}</span>
                <span class="picker-row-meta">{s.provider}</span>
              </button>
            {/each}
          </div>
        </div>
      {/if}

      {#if choices.otherMirrors.length > 0}
        <div class="picker-section mirror-box" data-testid="split-picker-other-mirrors">
          <div class="picker-heading">
            <span>Mirror another visible pane</span>
            <Badge tone="info" label="Same PTY" />
          </div>
          <div class="picker-list" role="list">
            {#each choices.otherMirrors.slice(0, 8) as s (s.id)}
              {@const st = sessionState(s, ws.statusMap[s.id] ?? s.status, ws.needsYou[s.id] === true, { stale: events.state !== 'connected' })}
              <button
                type="button"
                class="picker-row"
                data-choice-kind="mirror"
                onclick={() => openExisting(s)}
                title={pickerChoiceTitle(s.title, 'mirror')}
              >
                <StatusDot state={st} />
                <span class="picker-row-title" dir="auto">Mirror “{s.title}”</span>
                <span class="picker-row-meta">Same PTY</span>
              </button>
            {/each}
          </div>
        </div>
      {/if}

      {#if sourceSession}
        <div class="picker-section mirror-box">
          <div class="picker-heading">
            <span>Mirror current view</span>
            <Badge tone="info" label="Same PTY" />
          </div>
          <p class="picker-hint">
            Show <strong dir="auto">{sourceSession.title}</strong> in both panes. Both views share one live session ID; closing one mirrored pane keeps the session running.
          </p>
          <button
            type="button"
            class="btn"
            onclick={openMirror}
          ><Icon name="split" size={13} />Mirror “{sourceSession.title}”</button>
        </div>
      {/if}
    </div>
  </div>
</div>

<style>
  .split-picker {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    min-block-size: 0;
    inline-size: 100%;
    block-size: 100%;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    overflow: hidden;
  }
  .split-picker.focused {
    border-color: var(--border-strong);
  }
  .picker-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    block-size: var(--chrome-row-h);
    padding-inline: var(--sp-3) var(--sp-1);
    background: var(--bg-sidebar);
    border-block-end: 1px solid var(--separator);
    flex-shrink: 0;
  }
  .picker-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .picker-grow {
    flex: 1;
  }
  .picker-body {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: var(--sp-4);
  }
  .picker-card {
    inline-size: min(100%, 420px);
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .picker-section {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-2);
  }
  .picker-heading {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .picker-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .picker-list {
    inline-size: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .picker-row {
    inline-size: 100%;
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .picker-row:hover {
    background: var(--hover);
    border-color: var(--border-strong);
  }
  .picker-row-title {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .picker-row-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .mirror-box {
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--separator);
  }
</style>
