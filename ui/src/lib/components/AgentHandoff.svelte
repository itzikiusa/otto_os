<script lang="ts">
  import { formatNumber } from '../intlCache';
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../api/client';
  import type { Session } from '../api/types';
  import { sameTarget, type HandoffSource } from '../agentHandoff';
  import { announceShown } from '../announce.svelte';
  import { cleanPasteText, planPaste, removedNote } from '../pasteSafety';
  import { ws, visibleOnThisDevice, SCRATCH_WORKSPACE_ID } from '../stores/workspace.svelte';
  import { toasts } from '../toast.svelte';
  import Modal from './Modal.svelte';

  interface Props {
    source: HandoffSource;
    targets: Session[];
    sessionId: string;
    workspaceName: string;
    capturedAt: string;
    inScope: () => boolean;
    onclose: () => void;
  }
  let { source, targets, sessionId, workspaceName, capturedAt, inScope, onclose }: Props = $props();
  const initial = untrack(() => cleanPasteText(source.text));
  let draft = $state(initial.text);
  let selected = $state(untrack(() => sessionId));
  const recipient = $derived(targets.find(s => s.id === selected));
  const size = $derived(new TextEncoder().encode(draft).byteLength);
  let issue = $state('');
  let checking = $state(false);
  let pasting = $state(false);
  const lifetime = new AbortController();
  onDestroy(() => lifetime.abort());

  function cancel() {
    if (pasting) return;
    lifetime.abort();
    onclose();
  }

  // A sign-out or workspace switch must not leave a local draft behind.
  $effect(() => {
    if (!inScope() && !pasting) cancel();
  });

  function stillListed(target: Session) {
    const list = target.workspace_id === SCRATCH_WORKSPACE_ID ? ws.scratchSessions : ws.plainAgentSessions;
    const row = list.find(s => s.id === target.id);
    return row && ws.canEditSession(row) && sameTarget(target, {
      ...row, status: ws.statusMap[row.id] ?? row.status, live: row.live ?? true,
    });
  }

  async function paste() {
    const target = recipient;
    if (!target || checking || pasting) return;
    const plan = planPaste(draft, target);
    if (!plan.ok) return;
    if (plan.removed) {
      draft = cleanPasteText(draft).text;
      issue = removedNote(plan.removed) + ' Review the updated text before pasting.';
      return;
    }
    issue = '';
    checking = true;
    const { signal } = lifetime;
    const staleSource = 'The source changed or is no longer available. Close this draft and select it again.';
    const staleTarget = 'This agent has changed or is unavailable. Pick another agent or reopen the draft.';
    try {
      if (!inScope() || !source.current()) { issue = staleSource; return; }
      if (!stillListed(target)) { issue = staleTarget; return; }
      // A remote source can take seconds to answer. A session read that
      // finished first could describe a conversation that has since closed.
      const fresh = source.verify ? await source.verify(signal).catch(() => false) : true;
      if (signal.aborted) return;
      if (!fresh || !inScope() || !source.current()) { issue = staleSource; return; }
      if (!stillListed(target)) { issue = staleTarget; return; }
      const session = await api.get<Session>(`/sessions/${encodeURIComponent(target.id)}`, signal, { noDedupe: true }).catch(() => null);
      if (signal.aborted) return;
      if (!inScope() || !source.current()) { issue = staleSource; return; }
      if (!session || !sameTarget(target, session) || !visibleOnThisDevice(session) || !stillListed(target)) { issue = staleTarget; return; }
      pasting = true;
      await ws.sendInput(target.id, plan.payload, false);
      toasts.success(`Pasted into ${target.title || target.provider} · ${target.id.slice(-8)}`, 'Review the text in the session before pressing Enter.');
      onclose();
    } catch {
      issue = pasting
        ? 'Couldn’t confirm delivery. Check the session before trying again to avoid pasting twice.'
        : 'Couldn’t verify the handoff. Reopen the draft and try again.';
    } finally {
      checking = pasting = false;
    }
  }
</script>

<Modal title="Prepare agent handoff" width={610} dismissable={!pasting} onclose={cancel}>
  {#snippet children()}
    <div class="handoff">
      <div><strong dir="auto">{source.title}</strong> · Captured {capturedAt}</div>
      <div class="muted">{source.scope}{removedNote(initial.removed)}</div>
      {#if targets.length}
        <label>Target agent · {workspaceName}
          <select disabled={checking} bind:value={selected} onchange={() => issue = ''}>
            <option value="">Choose a session</option>
            {#each targets as s (s.id)}
              <option value={s.id}>{s.title || s.provider} · {s.provider} · {s.id.slice(-8)}</option>
            {/each}
          </select>
        </label>
      {:else}
        <div class="warning">No available agents in {workspaceName}. Open a live session before pasting.</div>
      {/if}
      <label>Context to paste
        <textarea dir="ltr" spellcheck="false" bind:value={draft} readonly={checking}></textarea>
      </label>
      <div class="muted">{formatNumber(size)} bytes · Cost unavailable before submission</div>
      {#if recipient?.provider === 'shell'}
        <div class="warning">A program running inside this shell may execute pasted lines immediately.</div>
      {:else}
        <div>The draft stays here until you paste. Otto won’t press Enter.</div>
      {/if}
      {#if issue}<div class="warning" use:announceShown={{ text: issue }}>{issue}</div>{/if}
    </div>
  {/snippet}
  {#snippet footer()}
    <button class="btn" onclick={cancel} disabled={pasting}>Cancel</button>
    <button class="btn primary" onclick={paste} disabled={checking || !recipient || !draft.trim()}>
      {pasting ? 'Pasting…' : checking ? 'Checking…' : 'Paste into agent'}
    </button>
  {/snippet}
</Modal>

<style>
  .handoff, label { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; overflow-wrap: anywhere; }
  .handoff { font-size: var(--fs-m); }
  label { gap: 4px; font-weight: 500; margin-block-start: 4px; }
  .muted { color: var(--text-dim); font-size: var(--fs-s); }
  .warning { color: var(--warning); }
  select, textarea { inline-size: 100%; min-inline-size: 0; padding: 8px; border-radius: var(--radius-m); border: 1px solid var(--border); background: var(--surface); color: var(--text); }
  textarea { font-family: var(--font-mono); font-size: var(--fs-s); resize: vertical; block-size: clamp(115px, 26vh, 230px); }
</style>
