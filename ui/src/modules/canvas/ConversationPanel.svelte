<script lang="ts">
  // The canvas "Assistant": the agent's live SHELL (the same Terminal as Agents,
  // reused) embedded right here in Canvas — no navigating away — plus an input to
  // send a request. You type what you want; the agent edits the scene's file and
  // the board re-renders. The Terminal attaches to /ws/term/{id} directly, so it
  // shows live output regardless of whether the session is in the workspace store.
  import { rel } from '../../lib/stores/now.svelte';
  import { onDestroy, onMount } from 'svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import LiveWorkingDot from '../../lib/components/LiveWorkingDot.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { canvas } from '../../lib/stores/canvas.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { agentProviders } from '../../lib/providers';
  import { toasts } from '../../lib/toast.svelte';
  import { interruptSession } from '../../lib/api/interrupt';
  import type { CanvasSceneVersion } from '../../lib/canvas/types';

  // The body of the Canvas Detail pane (CanvasPage: DetailPane "Assistant",
  // which owns the title and Close): the agent row, the shell, the composer.
  interface Props {
    editor: { generate: (p: string) => Promise<boolean>; isGenerating: () => boolean } | undefined;
  }
  let { editor }: Props = $props();

  let draft = $state('');
  let busy = $state(false);

  // Which agent drives this canvas's Ask-AI (single choice; 'shell' isn't an
  // agent so it's excluded). Changing it persists on the scene; rejected
  // switches revert the select and show an inline Retry so Ask never fires on
  // an unintended provider.
  const providers = $derived(agentProviders());
  let providerSelect = $state<HTMLSelectElement | null>(null);
  let savingProvider = $state(false);
  let providerError = $state('');
  let failedProvider = $state<string | null>(null);
  let providerReqSeq = 0;
  let historySeq = 0;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    ++providerReqSeq;
    ++historySeq;
  });

  async function setProvider(p: string): Promise<void> {
    const id = canvas.currentId;
    if (!id || p === canvas.provider) {
      providerError = '';
      failedProvider = null;
      return;
    }
    const seq = ++providerReqSeq;
    savingProvider = true;
    providerError = '';
    failedProvider = p;
    try {
      await canvas.updateMeta(id, { provider: p });
      if (seq === providerReqSeq) {
        failedProvider = null;
        providerError = '';
      }
    } catch (e) {
      if (seq === providerReqSeq) {
        providerError = loadErrorText(e);
        if (providerSelect) providerSelect.value = canvas.provider;
      }
    } finally {
      if (seq === providerReqSeq) savingProvider = false;
    }
  }
  function dismissProviderError(): void {
    providerError = '';
    failedProvider = null;
    if (providerSelect) providerSelect.value = canvas.provider;
  }

  // Make sure the workspace store knows about the canvas session (best-effort —
  // the Terminal works without it, this just enriches the header/status).
  onMount(() => {
    // By id: the main list only carries sidebar sessions, so a full refresh
    // would not bring this background (`canvas_assist`) row in anyway.
    if (canvas.sessionId && !ws.getSession(canvas.sessionId)) void ws.ensureSession(canvas.sessionId);
  });

  async function send(): Promise<void> {
    const p = draft.trim();
    if (!p || busy || !editor) return;
    const submitted = draft, owner = editor;
    const scene = canvas.currentId, context = canvas.saveContext;
    busy = true;
    try {
      const accepted = await owner.generate(p);
      if (accepted && editor === owner && canvas.currentId === scene && canvas.saveContext === context && draft === submitted) draft = '';
    } catch (e) {
      toastError('Couldn’t ask Otto', e);
    } finally {
      busy = false;
    }
  }
  function askSend(): void {
    if (savingProvider || providerError) return;
    void send();
  }
  function onKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      askSend();
    }
  }

  const working = $derived(busy || editor?.isGenerating());
  // The working dot is inserted with its label, which VoiceOver doesn't
  // speak: announce the edge instead.
  let wasWorking = false;
  $effect(() => {
    const now = !!working;
    if (now && !wasWorking) announce('Otto is working on the canvas…');
    else if (!now && wasWorking) announce('Otto finished.');
    wasWorking = now;
  });

  // Stop: flag the turn server-side. It commits nothing of its own and
  // broadcasts the document currently stored, so a save made during the turn
  // stays. Then interrupt the agent (Esc into its PTY).
  let stopping = $state(false);
  async function stop(): Promise<void> {
    const sid = canvas.sessionId;
    if (!sid || stopping) return;
    stopping = true;
    try {
      await canvas.stopAssist();
      await interruptSession(sid);
      toasts.info('Stopping Ask Otto', 'Saved changes stay on the board. A drawing that was only previewed is dropped.');
    } catch (e) {
      toastError('Couldn’t stop the agent', e);
    } finally {
      stopping = false;
    }
  }

  // Version history (C5): scrollable modal showing ALL stored versions so
  // older snapshots (past #6) remain reachable.
  const ORIGIN_LABEL: Record<string, string> = {
    agent: 'Before Ask Otto',
    user: 'Manual edit',
    restore: 'Before restore',
  };
  const ago = (iso: string): string => rel(iso);
  let historyOpen = $state(false);
  let historyLoading = $state(false);
  let historyError = $state('');
  let historyVersions = $state.raw<CanvasSceneVersion[]>([]);
  let restoringId = $state<string | null>(null);

  async function loadHistory(): Promise<void> {
    const id = canvas.currentId;
    if (!id) return;
    const seq = ++historySeq;
    historyLoading = true;
    historyError = '';
    try {
      const versions = await canvas.listVersions(id);
      if (!destroyed && seq === historySeq && canvas.currentId === id) historyVersions = versions;
    } catch (e) {
      if (!destroyed && seq === historySeq && canvas.currentId === id) historyError = loadErrorText(e);
    } finally {
      if (!destroyed && seq === historySeq) historyLoading = false;
    }
  }

  function openRestoreModal(): void {
    if (!canvas.currentId || working) return;
    historyOpen = true;
    void loadHistory();
  }

  let replacedDraftBackup = $state<{ sceneId: string; source: string; title: string } | null>(null);
  const currentHasLocalDraft = $derived(
    !!canvas.currentId && (canvas.dirty || !!canvas.docSaveErrors[canvas.currentId]),
  );

  function saveDraftBackupFile(): void {
    const src = replacedDraftBackup?.source ?? canvas.source;
    if (!src) return;
    const title = (replacedDraftBackup?.title ?? canvas.scene?.title ?? 'canvas').replace(/[^\w.-]+/g, '-');
    const blob = new Blob([src], { type: 'text/plain;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${title}-draft-backup.txt`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  async function applyRestore(vid: string): Promise<void> {
    const id = canvas.currentId;
    if (!id || restoringId) return;
    const unsavedSource = (canvas.dirty || canvas.docSaveErrors[id]) ? canvas.source : null;
    const sceneTitle = canvas.scene?.title ?? 'canvas';
    if (unsavedSource) {
      try {
        sessionStorage.setItem(`otto.canvas.draftBackup:${id}`, unsavedSource);
      } catch {
        /* ignore quota */
      }
      replacedDraftBackup = { sceneId: id, source: unsavedSource, title: sceneTitle };
    }
    restoringId = vid;
    try {
      await canvas.restoreVersion(id, vid);
      if (!destroyed && canvas.currentId === id) {
        historyOpen = false;
        toasts.success(
          'Canvas restored',
          unsavedSource ? 'Your unsaved local draft was kept as a recoverable backup.' : undefined,
        );
      }
    } catch (e) {
      if (!destroyed) toastError('Couldn’t restore the canvas', e);
    } finally {
      if (!destroyed && restoringId === vid) restoringId = null;
    }
  }
</script>

<div class="assistant">
  <div class="head">
    {#if providers.length > 1}
      <select
        class="provider"
        bind:this={providerSelect}
        value={canvas.provider}
        disabled={savingProvider || working}
        onchange={(e) => void setProvider(e.currentTarget.value)}
        aria-label="Canvas agent"
        title="Which agent draws this canvas"
      >
        {#each providers as p (p)}
          <option value={p}>{p}</option>
        {/each}
      </select>
    {/if}
    {#if working}
      <span class="working"><LiveWorkingDot label="Working…" /></span>
      {#if canvas.sessionId}
        <button class="hist-btn stop" onclick={() => void stop()} disabled={stopping} aria-busy={stopping} aria-label="Stop Ask Otto" title="Stop Ask Otto"><Icon name="stop" size={14} /></button>
      {/if}
    {/if}
    <button
      class="hist-btn history"
      onclick={openRestoreModal}
      disabled={!!restoringId || working || !canvas.currentId}
      aria-label="Restore previous version"
      title="Restore previous version…"
    >
      <Icon name="undo" size={14} />
    </button>
  </div>

  {#if providerError}
    <div class="provider-err" use:announceShown={{ text: `Couldn’t switch agent to ${failedProvider}: ${providerError}`, assertive: true }}>
      <span>Couldn’t switch agent to {failedProvider}: {providerError}</span>
      <button type="button" class="btn small" disabled={savingProvider} onclick={() => failedProvider && void setProvider(failedProvider)}>Retry</button><!-- ui-guards: allow — retries failed provider switch -->
      <button type="button" class="btn small" onclick={dismissProviderError}>Keep {canvas.provider}</button>
    </div>
  {/if}

  <div class="shell">
    {#if canvas.sessionId}
      {#key canvas.sessionId}
        <LazyTerminal sessionId={canvas.sessionId} readOnly={false} forceDark preferDom />
      {/key}
    {:else}
      <div class="empty">
        <p class="lead">Describe a diagram and the agent draws it here.</p>
        <p class="hint">It edits this canvas’s file and the board updates — keep chatting to
          refine it. The agent’s live shell appears here once it starts.</p>
      </div>
    {/if}
  </div>

  <div class="composer">
    {#if replacedDraftBackup && replacedDraftBackup.sceneId === canvas.currentId}
      <div class="draft-backup" use:announceShown={'Replaced draft kept locally.'} data-testid="canvas-draft-backup">
        <span>Replaced draft kept locally.</span>
        <button type="button" class="btn small" onclick={saveDraftBackupFile}>Download draft</button>
        <button type="button" class="btn small ghost" onclick={() => (replacedDraftBackup = null)}>Dismiss</button>
      </div>
    {/if}
    <textarea dir="auto"
      bind:value={draft}
      onkeydown={onKey}
      aria-label="Ask the canvas assistant"
      placeholder={providerError ? 'Resolve the agent switch above before asking…' : 'Ask for a diagram or a change…'}
      rows="2"
      disabled={busy || savingProvider || !!providerError}
    ></textarea>
    <button class="send" onclick={askSend} disabled={busy || savingProvider || !!providerError || !draft.trim()} aria-label="Send" title="Send" aria-keyshortcuts="Enter">
      <Icon name="arrowUp" size={16} />
    </button>
  </div>
</div>

{#if historyOpen}
  <Modal
    title="Restore previous version"
    width={480}
    dismissable={!restoringId}
    onclose={() => (historyOpen = false)}
  >
    <p class="hist-note">
      Pick an earlier snapshot to restore. The current board is kept as a version too, so you can undo the restore.
    </p>
    {#if currentHasLocalDraft}
      <div class="hist-draft-warn" use:announceShown={{ text: 'Unsaved local changes will be backed up before restoring.', assertive: true }} data-testid="canvas-restore-draft-warn">
        <span>You have unsaved or failed local changes. Restoring will back up your draft locally and replace the active board.</span>
        <button type="button" class="btn small" onclick={saveDraftBackupFile}>Download draft copy</button>
      </div>
    {/if}
    {#if historyError}
      <LoadState what="versions" variant="compact" error={historyError} empty={!historyVersions.length} onretry={() => void loadHistory()} />
    {:else if historyLoading && !historyVersions.length}
      <LoadState what="versions" variant="compact" loading empty />
    {:else if !historyVersions.length}
      <p class="hist-empty">No previous versions yet. A version is kept before each Ask Otto turn and every 10 minutes of editing.</p>
    {:else}
      <ul class="hist-list" aria-label="Canvas versions">
        {#each historyVersions as v, i (v.id)}
          <li class="hist-row">
            <div class="hist-meta">
              <span class="hist-origin">{ORIGIN_LABEL[v.origin] ?? v.origin}</span>
              <span class="hist-time">{ago(v.created_at)}</span>
            </div>
            <button
              type="button"
              class="btn small"
              class:primary={i === 0}
              disabled={!!restoringId}
              aria-busy={restoringId === v.id}
              onclick={() => void applyRestore(v.id)}
            >
              {restoringId === v.id ? 'Restoring…' : 'Restore'}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </Modal>
{/if}

<style>
  .assistant {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
    color: var(--text);
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 16px 12px;
    border-block-end: 1px solid var(--separator);
    flex: none;
  }
  .provider {
    min-width: 0;
    max-width: 100%;
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--text);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    padding: 2px 4px;
    cursor: pointer;
    text-transform: capitalize;
  }
  .working {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .hist-btn {
    display: inline-flex;
    border: none;
    background: none;
    color: var(--text-dim);
    cursor: pointer;
    padding: 4px;
    border-radius: var(--radius-s);
  }
  .hist-btn.history {
    margin-inline-start: auto;
  }
  .hist-btn:hover:not(:disabled) {
    background: var(--hover);
  }
  .hist-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .shell {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
    position: relative;
    background: var(--surface);
  }
  .shell > :global(*) {
    flex: 1 1 auto;
    min-height: 0;
  }
  .empty {
    margin: auto;
    text-align: center;
    color: var(--text-dim);
    padding: 20px;
  }
  .empty .lead {
    margin: 0 0 6px;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .empty .hint {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    max-width: 320px;
  }
  .composer {
    flex: none;
    display: flex;
    align-items: flex-end;
    gap: 8px;
    padding: 10px 12px;
    border-top: 1px solid var(--border);
  }
  .composer textarea {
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
  .composer textarea:focus {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .send {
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
  .send:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .hist-btn, .send { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
  .provider-err {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    padding: 6px 12px;
    border-block-end: 1px solid var(--danger);
    background: var(--danger-soft);
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .provider-err span {
    flex: 1 1 160px;
    min-width: 0;
  }
  .hist-note {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .hist-draft-warn,
  .draft-backup {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    margin: 0 0 10px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .hist-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .hist-list {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: min(360px, 55vh);
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hist-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .hist-meta {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: 2px;
  }
  .hist-origin {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .hist-time {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
