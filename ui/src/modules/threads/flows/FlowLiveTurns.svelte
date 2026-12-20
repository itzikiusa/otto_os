<script lang="ts">
  import { untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { FlowRunSnapshot } from '../../../lib/api/types';
  import { getDateTimeFormat } from '../../../lib/intlCache';
  import { agentMeta, agentRole, compactNumber, durationLabel } from './flowModel';
  import { assignSlots, turnSubject, turnTask, type inventory } from './factoryModel';
  import { harnessLabel, modelLabel } from './flowProviders';
  import FlowBadge from './FlowBadge.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';

  let { snap, info, ongraph }: { snap: FlowRunSnapshot; info: ReturnType<typeof inventory>; ongraph: (task: string) => void } = $props();
  const clock = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' });
  const heartbeat = (value: string) => Number.isFinite(Date.parse(value)) ? clock.format(new Date(value)) : '—';
  // Reading a turn pins its details until the person closes it. A late
  // completion must not displace the reader or reuse their open row.
  const expanded = new SvelteSet<string>();
  const uid = $props.id();
  const live = $derived(new Set(info.active.map((a) => a.id)));
  const visible = $derived([...info.active, ...snap.agents.filter((a) => !live.has(a.id) && expanded.has(a.id))]);
  const turns = $derived(new Map(visible.map((a) => [a.id, a])));
  let slots = $state.raw<(string | null)[]>([]);
  $effect.pre(() => {
    slots = assignSlots(untrack(() => slots), visible);
  });
</script>

<ol aria-label="Live turns" data-testid="factory-turns">
  {#each slots as id, i (id ?? i)}
    {@const a = id ? turns.get(id) : null}
    <li data-testid={a ? 'factory-turn-' + a.id : undefined}>
      {#if a}
        {@const title = turnSubject(a, snap.tasks)}
        {@const task = turnTask(a, snap.tasks)}
        <button type="button" class="live-turn" aria-expanded={expanded.has(a.id)} aria-controls="{uid}-{a.id}" onclick={() => {
          if (!expanded.delete(a.id)) expanded.add(a.id);
        }}>
          <span class="disclosure"><Icon name="chevronRight" size={12} /></span>
          <span class="copy">
            <strong class="ellipsis" dir="auto" title={title}>{title}</strong>
            <span class="ellipsis" title={a.activity}>{agentRole(a)}{a.activity ? ' · ' + a.activity : ''}</span>
          </span>
          <FlowBadge meta={agentMeta(a.status)} />
          <span class="time">{durationLabel(a.status === 'waiting_lock' ? a.lock_wait_secs : a.active_secs)}</span>
        </button>
        <div id="{uid}-{a.id}" hidden={!expanded.has(a.id)}>
          {#if expanded.has(a.id)}
            <div class="detail">
              <strong dir="auto">{title}</strong>
              {#if a.activity}<div dir="auto">{a.activity}</div>{/if}
              {#if task?.owned_files?.length}<div>Owns <code dir="ltr">{task.owned_files.join(', ')}</code></div>{/if}
              <div>{harnessLabel(a.provider)}{a.model ? ' · ' + modelLabel(a.provider, a.model) : ''} · {compactNumber(a.tokens_in + a.tokens_out)} tokens</div>
              <div>{durationLabel(a.active_secs)} active · {durationLabel(a.lock_wait_secs)} shared wait · Updated {heartbeat(a.last_heartbeat_at)}</div>
              <div class="actions">
                <FlowThreadLink sessionId={a.session_id} testid={'factory-thread-' + a.id} />
                {#if task}<button type="button" class="btn small" onclick={() => ongraph(task.id)}>Task graph</button>{/if}
              </div>
            </div>
          {/if}
        </div>
      {:else}
        <div class="vacant"><span class="ordinal">{String(i + 1).padStart(2, '0')}</span>Available</div>
      {/if}
    </li>
  {/each}
</ol>

<style>
  ol { list-style: none; margin: 0; padding: 0; font-size: var(--fs-s); }
  li { border-block-end: 1px solid var(--separator); min-inline-size: 0; }
  .live-turn, .vacant { min-block-size: 52px; display: flex; align-items: center; gap: 8px; padding-inline: 4px; color: var(--text-dim); }
  .live-turn { cursor: pointer; background: transparent; border: 0; border-radius: var(--radius-s); inline-size: 100%; font: inherit; text-align: start; }
  .live-turn:hover, .live-turn[aria-expanded=true] { background: var(--hover); }
  .ordinal, .time { font-size: var(--fs-xs); }
  .disclosure { display: flex; }
  .disclosure:dir(rtl) { transform: rotate(180deg); }
  .live-turn[aria-expanded=true] .disclosure { transform: rotate(90deg); }
  .ordinal { font-family: var(--font-mono); }
  .time { min-inline-size: 6ch; text-align: end; }
  .actions { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .copy { flex: 1; min-inline-size: 0; display: grid; gap: 2px; }
  .copy span { font-size: var(--fs-xs); }
  strong { color: var(--text); font-weight: 500; }
  .detail { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; padding: 12px 8px; overflow-wrap: anywhere; font-size: var(--fs-xs); }
  .detail > * { min-inline-size: 0; max-inline-size: 100%; }
  @container factory (max-width: 430px) {
    .ordinal { display: none; }
    .live-turn, .vacant { min-block-size: 48px; padding-inline: 0; gap: 6px; }
  }
</style>
