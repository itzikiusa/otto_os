<script lang="ts">
  import { sampleReply, type DeviceModel } from './personaSample';
  import { api } from '../../lib/api/client';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import type { PersonalAgent, RuntimeReplay } from '../../lib/api/types';

  let { agent, onapply }: { agent: PersonalAgent; onapply: (text: string) => void } = $props();
  let open = $state(false);
  let initial = $state('');
  let draft = $state('');
  let questions = $state.raw<{ id: string; text: string; reply: string }[]>([]);
  let choice = $state('');
  let loading = $state(false);
  let error = $state<string | null>(null);
  let retry = $state(0);
  const selected = $derived(questions.find(q => q.id === choice));
  const model = (globalThis as typeof globalThis & {LanguageModel?: DeviceModel}).LanguageModel;
  let sample = $state('');
  let sampleError = $state(false);
  let sampling = $state(false);
  let request: AbortController | undefined;
  $effect(() => {
    void draft;
    void selected;
    void open;
    sample = '';
    sampling = sampleError = false;
    return () => { request?.abort(); };
  });

  async function compare() {
    if (!selected || !model || sampling || !draft.trim()) return;
    const ticket = request = new AbortController();
    sampling = true;
    sampleError = false;
    try {
      const text = await sampleReply(model, draft.trim(), selected.text, ticket.signal);
      if (!ticket.signal.aborted) sample = text;
    } catch {
      if (!ticket.signal.aborted) sampleError = true;
    } finally {
      if (!ticket.signal.aborted) sampling = false;
    }
  }

  $effect(() => {
    const chat = agent.chat_session_id;
    const id = agent.id;
    const workspace = agent.workspace_id;
    void retry;
    if (!open || !chat) return;
    let stale = false;
    loading = true;
    error = null;
    questions = [];
    void (async () => {
      try {
        const thread = await personalAgentsApi.thread(chat);
        if (stale) return;
        if (thread.workspace_id !== workspace || thread.meta?.personal_agent !== id) {
          error = 'This conversation no longer belongs to this agent.';
          return;
        }
        const data = await api.get<RuntimeReplay>(`/runtime-sessions/${encodeURIComponent(chat)}/events?after_sequence=0&tail_turns=12&max_lines=240&compact=true`);
        if (stale || data.kind !== 'snapshot') return;
        const items = data.snapshot.turn_items.filter(i => !i.parent_item_id && i.turn_id);
        questions = items.flatMap(q => {
          if (q.type !== 'user_message') return [];
          const reply = items.flatMap(a => a.type === 'assistant_message' && !a.streaming && a.turn_id === q.turn_id ? [a.text] : []).join('\n');
          return reply ? [{ id: q.id, text: q.text, reply }] : [];
        }).reverse();
        choice = questions[0]?.id ?? '';
      } catch (e) {
        if (!stale) error = loadErrorText(e);
      } finally {
        if (!stale) loading = false;
      }
    })();
    return () => { stale = true; };
  });
</script>

<details ontoggle={(e) => {
  open = e.currentTarget.open;
  if (open && !draft) draft = initial = agent.soul_md;
}}>
  <summary>Try new instructions with a saved question</summary>
  <LoadState variant="compact" what="saved conversation" {loading} {error} empty={!questions.length} onretry={() => retry++}>
    {#snippet emptyView()}<p>No completed exchanges in this chat’s recent history.</p>{/snippet}
    <label>Saved question
      <select class="input" bind:value={choice}>
        {#each questions as q (q.id)}<option value={q.id}>{q.text.slice(0, 100)}</option>{/each}
      </select>
    </label>
    {#if selected}
      <p dir="auto">{selected.text}</p>
      <label>Draft instructions
        <textarea class="input" dir="auto" rows="4" bind:value={draft}></textarea>
      </label>
      <strong>Prompt preview · {agent.name}</strong>
      <pre dir="auto">{draft.trim()}{"\n\n"}{selected.text}</pre>
      <strong>Original answer · {agent.name}</strong>
      <pre dir="auto">{selected.reply}</pre>
      {#if model}
        <p>Generate a sample with the installed device model. It sees only your draft and this question. It cannot use agent tools or send a reply.</p>
        <button type="button" class="btn small ghost" disabled={sampling || !draft.trim()} onclick={compare}>{sampling ? 'Generating…' : 'Try on this device'}</button>
        {#if sampleError}<p>Local generation unavailable. Check the installed model and try again.</p>{/if}
        {#if sample}<p><strong>Sample answer · device model</strong></p><pre dir="auto">{sample}</pre>{/if}
      {:else}
        <p>Prompt preview only. This browser has no on-device model for a sample answer.</p>
      {/if}
      {#if initial !== agent.soul_md}
        <p>Saved instructions changed. Review them before applying a draft.</p>
        <button type="button" class="btn small" onclick={() => (draft = initial = agent.soul_md)}>Reload instructions</button>
      {:else}
        <button type="button" class="btn small" disabled={draft === initial || !draft.trim()} onclick={() => onapply(draft)}>Apply instructions</button>
      {/if}
    {/if}
  </LoadState>
</details>

<style>
  details { margin-block-start: 8px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  summary { cursor: pointer; }
  label { display: grid; gap: 4px; margin-block: 8px; }
  select, textarea { inline-size: 100%; min-inline-size: 0; }
  pre { font: inherit; background: var(--surface-2); padding: 8px; white-space: pre-wrap; max-block-size: 180px; overflow: auto; }
</style>
