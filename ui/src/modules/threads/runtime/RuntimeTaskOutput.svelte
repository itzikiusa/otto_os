<script lang="ts">
  // A background command's output (Agents & tasks' drill-in): Claude writes
  // it to a file and sends nothing while it runs, so the daemon reads the
  // tail (GET /runtime-sessions/{id}/tasks/{task}/output), polled while it
  // runs. Follows the bottom unless you scrolled up (T3 Code's
  // CommandOutputPanel, MIT, Copyright (c) 2026 T3 Tools Inc.).
  import { tick } from 'svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import type { RuntimeTaskOutput } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { pollWhileVisible, type Poller } from '../../../lib/poll';
  import { syncPollerWithPageActive, usePageActive } from '../../../lib/pageActive.svelte';
  const isPageActive = usePageActive();

  interface Props {
    sessionId: string;
    taskId: string;
    live: boolean;
  }
  let { sessionId, taskId, live }: Props = $props();

  const POLL_MS = 2000;
  let out = $state.raw<RuntimeTaskOutput | null>(null);
  let missing = $state(false);
  let error = $state<string | null>(null);
  let el = $state<HTMLPreElement | null>(null);
  let poller: Poller | null = null;
  let loadSeq = 0;
  let loadAbort: AbortController | null = null;
  let lastTarget = '';

  async function load(pollSignal?: AbortSignal): Promise<boolean> {
    const sid = sessionId;
    const tid = taskId;
    const seq = ++loadSeq;
    loadAbort?.abort();
    const ac = new AbortController();
    loadAbort = ac;
    const onPollAbort = () => ac.abort();
    if (pollSignal?.aborted) ac.abort();
    pollSignal?.addEventListener('abort', onPollAbort, { once: true });
    const follow = !el || el.scrollTop + el.clientHeight >= el.scrollHeight - 8;
    try {
      const next = await api.get<RuntimeTaskOutput>(
        `/runtime-sessions/${encodeURIComponent(sid)}/tasks/${encodeURIComponent(tid)}/output`,
        ac.signal,
      );
      if (seq !== loadSeq || ac.signal.aborted || sessionId !== sid || taskId !== tid) return false;
      out = next;
      missing = false;
      error = null;
      if (follow) {
        void tick().then(() => {
          if (seq === loadSeq && el) el.scrollTop = el.scrollHeight;
        });
      }
      return true;
    } catch (e) {
      if (seq !== loadSeq || ac.signal.aborted || sessionId !== sid || taskId !== tid) return false;
      missing = e instanceof ApiError && e.status === 404;
      error = missing ? null : loadErrorText(e);
      return false;
    } finally {
      pollSignal?.removeEventListener('abort', onPollAbort);
      if (loadAbort === ac) loadAbort = null;
    }
  }
  $effect(() => {
    const target = `${sessionId}\0${taskId}`;
    if (target !== lastTarget) {
      lastTarget = target;
      loadSeq++;
      loadAbort?.abort();
      loadAbort = null;
      out = null;
      missing = false;
      error = null;
    }
    if (!live) {
      void load();
      return () => {
        loadSeq++;
        loadAbort?.abort();
        loadAbort = null;
      };
    }
    const p = pollWhileVisible((sig) => load(sig), { ms: POLL_MS });
    const stopPauseSync = syncPollerWithPageActive(p, isPageActive);
    poller = p;
    return () => {
      stopPauseSync();
      p.stop();
      poller = null;
      loadSeq++;
      loadAbort?.abort();
      loadAbort = null;
    };
  });
</script>

<div class="to" data-testid="runtime-task-output">
  <p class="to-label">Output{#if out?.truncated} (latest){/if}</p>
  {#if out && out.text}
    <pre class="to-out mono" dir="ltr" bind:this={el}>{out.text}</pre>
  {:else if out}
    <p class="to-meta">{live ? 'No output yet…' : 'It printed nothing.'}</p>
  {:else if missing}
    <p class="to-meta">The output isn’t available (the agent no longer keeps it).</p>
  {:else if error}
    <LoadState what="its output" {error} empty variant="compact" onretry={() => (poller ? poller.now() : void load())} />
  {:else}
    <p class="to-meta">Reading its output…</p>
  {/if}
</div>

<style>
  .to {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
  }
  .to-label {
    margin: 4px 0 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .to-out {
    margin: 0;
    max-block-size: 50vh;
    overflow: auto;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .to-meta {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
</style>
