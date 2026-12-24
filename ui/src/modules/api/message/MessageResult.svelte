<script lang="ts">
  // What the broker said about each copy. A copy nobody answered for is
  // "unknown", never a failure: it may have arrived.
  import { announceShown } from '../../../lib/announce.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { answerTitle, deliveryFacts, messageAnswer, OUTCOME, tookText } from '../../../lib/api/messageModel';
  import { BROKER_LABEL } from '../../../lib/api/messageShape';
  import { getDateTimeFormat } from '../../../lib/intlCache';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { copyApiText } from '../copyApiText';

  let { compact = false }: { compact?: boolean } = $props();
  const resp = $derived(apiClient.lastResponse);
  const failure = $derived(apiClient.lastError);
  const answer = $derived(resp ? messageAnswer(resp) : null);
  const title = $derived(answer ? answerTitle(answer) : null);
  const history = $derived(apiClient.responseFromHistory);
  const WHEN = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const when = (at: string): string => { const d = new Date(at); return Number.isNaN(d.getTime()) ? at : WHEN.format(d); };
</script>

<div class="result" data-testid="message-result">
  {#if history}
    <p class="from" role="note"><Icon name="clock" size={12} /><span><strong>From history</strong> · {when(history.at)} · Send delivers it again</span></p>
  {/if}
  {#if apiClient.sending}
    <p class="wait" use:announceShown={'Sending…'}>Sending… waiting for the broker to confirm.</p>
  {:else if failure}
    <div class="failure" use:announceShown={{ text: `The message has no result. ${failure}`, assertive: true }}>
      <Icon name="warning" size={16} /><p>{failure}</p>
    </div>
  {:else if answer && title}
    <div class="head" use:announceShown={{ text: title.text, assertive: !answer.ok }}>
      <Icon name={title.tone === 'ok' ? 'check' : 'warning'} size={16} />
      <h3 class={title.tone}>{title.text}</h3>
      <span class="time" title="Total time">{tookText(answer.duration_ms)}</span>
      <button type="button" class="btn small ghost copy" aria-label="Copy the result as JSON" title="Copy the result as JSON" onclick={() => void copyApiText(resp?.body ?? '', 'the result')}><Icon name="copy" size={12} />Copy</button>
    </div>
    <p class="to"><span class="mono" dir="ltr">{answer.destination}</span> · {BROKER_LABEL[answer.kind]} connection “{answer.connection}” <EnvBadge env={answer.environment} /></p>
    {#if answer.problem}<p class="problem">{answer.problem}</p>{/if}
    {#if answer.deliveries.length > 0}
      <table aria-label="Copies">
        <thead><tr><th scope="col">Copy</th><th scope="col">Outcome</th><th scope="col">From the broker</th><th scope="col" class="num">Time</th></tr></thead>
        <tbody>
          {#each answer.deliveries as d (d.index)}
            <tr>
              <td class="num">{d.index}</td>
              <td><Badge tone={OUTCOME[d.outcome].tone} label={OUTCOME[d.outcome].label} status={d.outcome} /></td>
              <td class="facts">{deliveryFacts(d)}</td>
              <td class="num">{tookText(d.duration_ms)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  {:else if resp}
    <p class="wait">Only a part of this result was stored.</p>
  {:else}
    <EmptyState variant="panel" icon="send" title="Not sent yet" body={compact ? undefined : 'Send delivers the message. You’ll see what the broker confirmed for each copy.'} />
  {/if}
</div>

<style>
  .result { display: flex; flex-direction: column; gap: 10px; min-block-size: 0; overflow: auto; block-size: 100%; }
  p { margin: 0; font-size: var(--fs-m); line-height: 1.45; }
  .from { display: flex; align-items: center; gap: 6px; font-size: var(--fs-s); color: var(--text-dim); }
  .wait { color: var(--text-dim); }
  .failure { display: flex; gap: 8px; align-items: flex-start; color: var(--danger); }
  .failure p { color: var(--text); overflow-wrap: anywhere; user-select: text; }
  /* As the first line of a response: the outcome, its time, Copy at the end. */
  .head { display: flex; align-items: center; gap: 8px; }
  .head > :global(svg) { flex: none; }
  h3 { margin: 0; min-inline-size: 0; font-size: var(--fs-s); font-weight: 600; }
  .head .time { white-space: nowrap; }
  .copy { flex: none; margin-inline-start: auto; }
  .ok { color: var(--success); }
  .warn { color: var(--warning); }
  .bad { color: var(--danger); }
  .time, .num { font-variant-numeric: tabular-nums; color: var(--text-dim); font-size: var(--fs-s); }
  .to { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .to .mono { color: var(--text); }
  .problem { overflow-wrap: anywhere; user-select: text; }
  table { inline-size: 100%; border-collapse: collapse; font-size: var(--fs-s); }
  th { text-align: start; font-weight: 500; color: var(--text-dim); }
  th, td { padding: 6px 8px; border-block-end: 1px solid var(--separator); vertical-align: top; }
  .facts { overflow-wrap: anywhere; user-select: text; }
  @media (max-width: 640px), (pointer: coarse) { .copy { min-block-size: 44px; } }
</style>
