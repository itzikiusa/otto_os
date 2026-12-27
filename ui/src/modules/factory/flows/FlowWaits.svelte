<script lang="ts">
  // What the run waits for: each command Otto runs and each agent's turn or
  // tool that takes longer than expected, with how long it runs, how long it
  // should take, its last line and who decided what. Nothing here has a time
  // limit; a person can decide at any moment, asked or not.
  import type { FlowWait } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { toastError } from '../../../lib/toastError';
  import Icon from '../../../lib/components/Icon.svelte';
  import { answerLine, asksYou, longWaits, pastWaits, waitChoices, waitReq, waitTime, waitWhat, type WaitChoice } from './flowWaits';
  import { threadFlows } from './threadFlowsStore.svelte';

  interface Props {
    runId: string;
    waits: readonly FlowWait[] | null | undefined;
    canEdit: boolean;
    /** Only what asks for a decision (the Questions tab). */
    asking?: boolean;
    /** The page shows the question itself, as the item's gate does. */
    gated?: boolean;
    level?: 2 | 4;
  }
  let { runId, waits, canEdit, asking = false, gated = false, level = 4 }: Props = $props();
  const pageActive = usePageActive();
  let now = $state(Date.now());
  const open = $derived(longWaits(waits, now).filter((w) => !asking || asksYou(w)));
  const past = $derived(asking ? [] : pastWaits(waits));
  const running = $derived((waits ?? []).some((w) => !w.ended_at));
  $effect(() => {
    if (!running) return;
    now = Date.now();
    const ticker = pagePollWhileVisible(() => { now = Date.now(); }, { ms: 5_000 }, pageActive);
    return () => ticker.stop();
  });

  let busy = $state<string | null>(null);
  const name = (id: string): string | null => (id === auth.me?.id ? 'You' : null);
  async function decide(w: FlowWait, id: WaitChoice): Promise<void> {
    if (busy) return;
    let how: string | undefined;
    if (id === 'again_how') {
      const said = await confirmer.promptText('It stops, and the agent reads this in the same conversation.', {
        title: 'What should the agent do instead?', confirmLabel: 'Stop and send', validate: (v) => (v.trim() ? null : 'Say what to do.'),
      });
      if (!said?.trim()) return;
      how = said.trim();
    }
    busy = w.id;
    try {
      await threadFlows.decideWait(runId, w.id, waitReq(id, how));
    } catch (e) {
      toastError('Couldn’t send your decision', e);
    } finally {
      busy = null;
    }
  }
  function menu(e: MouseEvent, w: FlowWait): void {
    const items: MenuItem[] = waitChoices(w).map((c) => ({ label: c.label, title: c.effect, action: () => void decide(w, c.id) }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

{#if open.length || past.length}
  <section class="fw" data-testid="flow-waits">
    {#if open.length}
      <svelte:element this={`h${level}`} class="fw-h">{asking ? 'Runs long: your decision' : 'Running now'}</svelte:element>
      {#each open as w (w.id)}
        {@const asks = asksYou(w)}
        <article class="fw-row" class:asks data-testid="flow-wait-{w.id}">
          <div class="fw-head">
            <span class="fw-what" class:mono={w.kind !== 'turn' && !!w.what} dir="auto">{waitWhat(w)}</span>
            {#if canEdit && !asks}
              <button type="button" class="btn small ghost" disabled={busy === w.id} aria-haspopup="menu" aria-label="Decide about {waitWhat(w)}" onclick={(e) => menu(e, w)}>Decide<Icon name="chevronDown" size={12} /></button>
            {/if}
          </div>
          <p title={w.expected_from ? `Expected time: ${w.expected_from}` : undefined}>{waitTime(w, now)}</p>
          {#if w.last_line}<p class="mono ellipsis" dir="ltr" title={w.last_line}>{w.last_line}</p>{/if}
          {#if w.answers.length}<p dir="auto">{answerLine(w.answers.at(-1)!, name)}</p>{/if}
          {#if asks}
            <p class="fw-asks">Waits for a decision: keep waiting?</p>
            {#if !gated}
              {#if w.facts}<details><summary>What is known</summary><p class="fw-facts" dir="auto">{w.facts}</p></details>{/if}
              {#if canEdit}
                <div class="fw-actions">
                  {#each waitChoices(w) as c, i (c.id)}
                    <button type="button" class="btn small" class:primary={i === 0} disabled={busy === w.id} title={c.effect} data-testid="flow-wait-{c.id}" onclick={() => void decide(w, c.id)}>{c.label}</button>
                  {/each}
                </div>
              {/if}
            {/if}
          {/if}
        </article>
      {/each}
    {/if}
    {#if past.length}
      <details data-testid="flow-waits-past">
        <summary>Ran long before · {past.length}</summary>
        {#each past as w (w.id)}
          <div class="fw-past">
            <p class:mono={w.kind !== 'turn' && !!w.what} dir="auto">{waitWhat(w)}</p>
            <p>{waitTime(w, now)}</p>
            {#each w.answers as a (a.at)}<p dir="auto">{answerLine(a, name)}</p>{/each}
          </div>
        {/each}
      </details>
    {/if}
  </section>
{/if}

<style>
  .fw { display: flex; flex-direction: column; gap: var(--sp-4); min-inline-size: 0; font-size: var(--fs-s); }
  .fw-h { margin: 0; font-size: var(--fs-s); font-weight: 600; }
  .fw-row { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-4) var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); min-inline-size: 0; }
  .fw-row.asks { border-color: var(--warning); }
  .fw-head { display: flex; align-items: flex-start; gap: var(--sp-3); }
  .fw-head button { flex: none; }
  .fw-what { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; max-block-size: 6em; overflow-y: auto; }
  .fw p { margin: 0; color: var(--text-dim); overflow-wrap: anywhere; min-inline-size: 0; }
  .fw p.fw-asks { color: var(--warning); }
  .fw p.fw-facts { white-space: pre-wrap; max-block-size: 40dvh; overflow-y: auto; }
  .fw-actions { display: flex; flex-wrap: wrap; gap: var(--sp-3); padding-block-start: var(--sp-2); }
  .fw-past { padding-block: var(--sp-3); border-block-end: 1px solid var(--separator); }
  summary { cursor: pointer; color: var(--text-dim); }
</style>
