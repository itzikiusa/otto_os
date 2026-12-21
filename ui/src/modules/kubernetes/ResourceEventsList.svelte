<script lang="ts">
  import { groupEvents, skew } from './investigation';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import type { K8sEvent } from '../../lib/api/types';
  import { now } from '../../lib/stores/now.svelte';
  import { formatEventTime, sortResourceEvents, type PodContainerDiag } from './podDiagnostics';

  interface Props {
    events: K8sEvent[];
    /** True when the object is a workload with a Pods tab (controller events only). */
    isWorkload?: boolean;
    /** Pod's primary crash/termination summary (shown even if K8s events already expired). */
    podIssue?: PodContainerDiag | null;
    canLogs?: boolean;
    onopenprevlogs?: (container: string) => void;
    onopenpods?: () => void;
    oncopy: (text: string, what: string) => void;
  }
  let { events, isWorkload = false, podIssue = null, canLogs = false, onopenprevlogs, onopenpods, oncopy }: Props = $props();

  const sorted = $derived(sortResourceEvents(groupEvents(events)));
  const warningCount = $derived(sorted.filter((e) => e.type !== 'Normal').length);
  // Default to Warnings only when warnings exist, until the user explicitly toggles.
  let userFilter = $state<'auto' | 'all' | 'warnings'>('auto');
  const warnOnly = $derived(userFilter === 'warnings' || (userFilter === 'auto' && warningCount > 0));
  const visible = $derived(warnOnly ? sorted.filter((e) => e.type !== 'Normal') : sorted);
  const occurrences = $derived(visible.reduce((total, e) => total + e.count, 0));
  const evLw = new ListWindow('li.ev-item', { min: 40, overscan: 10, rowH: 72 });
  const evWin = $derived(evLw.range(visible.length));

  const issueTerm = $derived(podIssue ? (podIssue.lastTerminated ?? podIssue.terminated) : null);
  const issueHasPrevious = $derived(!!podIssue && (podIssue.restarts > 0 || !!podIssue.lastTerminated));
</script>

{#if podIssue && (issueTerm || podIssue.waiting)}
  <div class="ev-crash-bar" data-testid="k8s-events-crash-hint">
    <Icon name="warning" size={13} />
    <span class="ev-crash-text">
      <b class="mono">{podIssue.name}</b>
      {#if podIssue.waiting}· {podIssue.waiting.reason}{/if}
      {#if issueTerm && (issueTerm.exitCode !== 0 || issueTerm.reason)}· {issueTerm.reason || 'Terminated'} (exit {issueTerm.exitCode}){/if}
    </span>
    {#if canLogs && onopenprevlogs && issueHasPrevious}
      <button type="button" class="btn small primary" onclick={() => onopenprevlogs(podIssue.name)}>Previous logs</button>
    {/if}
  </div>
{/if}

{#if isWorkload && onopenpods}
  <div class="ev-scope-hint">
    <span>Controller events only — container crashes appear on each pod.</span>
    <button type="button" class="link-btn" onclick={onopenpods}>Open Pods tab</button>
  </div>
{/if}

{#if !events.length}
  <div class="dim pad">No events for this object.</div>
{:else}
<div class="ev-bar">
  <span class="dim">{visible.length === sorted.length ? sorted.length : `${visible.length} of ${sorted.length}`} {sorted.length === 1 ? 'group' : 'groups'} · {occurrences} {occurrences === 1 ? 'occurrence' : 'occurrences'}</span>
  <button
    type="button"
    class="pill-toggle"
    class:on={warnOnly}
    aria-pressed={warnOnly}
    onclick={() => (userFilter = warnOnly ? 'all' : 'warnings')}
    data-testid="k8s-events-warn-toggle"
  >
    Warnings only{#if warningCount} ({warningCount}){/if}
  </button>
</div>

{#if !visible.length}
  <div class="dim pad">
    No warning events for this object.
    <button type="button" class="link-btn" onclick={() => (userFilter = 'all')}>Show all {sorted.length} {sorted.length === 1 ? 'group' : 'groups'}</button>
  </div>
{:else}
  <ol class="ev-list" data-testid="k8s-events-list" {@attach evLw.attach}>
    {#if evWin.top}<li class="ev-spacer" style:height="{evWin.top}px" aria-hidden="true"></li>{/if}
    {#each visible.slice(evWin.start, evWin.end) as ev, j (`${ev.type}:${ev.reason}:${ev.last_seen}:${evWin.start + j}`)}
      {@const isWarn = ev.type !== 'Normal'}
      {@const t = formatEventTime(ev.last_seen, now())}
      <li class="ev-item" class:warn={isWarn}>
        <div class="ev-head">
          <Badge tone={isWarn ? 'bad' : 'neutral'} label={ev.type} dot />
          <span class="ev-reason mono">{ev.reason || 'Event'}</span>
          {#if ev.count > 1}<span class="ev-count mono" title="Occurred {ev.count} times">×{ev.count}</span>{/if}
          <span class="ev-time mono" title={t.full || ev.last_seen}>{t.rel}</span>
          <button
            type="button"
            class="icon-btn ev-copy"
            onclick={() => oncopy(`${ev.type} ${ev.reason}: ${ev.message}`, 'event')}
            aria-label="Copy event message"
            title="Copy event"
          >
            <Icon name="copy" size={12} />
          </button>
        </div>
        {#if ev.count > 1}<div class="dim">First {ev.first_seen || 'unknown'} · Last {ev.last_seen || 'unknown'}</div>{/if}
        {#if skew(ev.first_seen, ev.last_seen, now())}<div class="dim">{skew(ev.first_seen, ev.last_seen, now())}</div>{/if}
        <div class="ev-msg">{ev.message || '—'}</div>
      </li>
    {/each}
    {#if evWin.bottom}<li class="ev-spacer" style:height="{evWin.bottom}px" aria-hidden="true"></li>{/if}
  </ol>
{/if}
{/if}

<style>
  .ev-crash-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    background: var(--danger-soft);
    border-bottom: 1px solid color-mix(in srgb, var(--danger) 35%, var(--border));
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .ev-crash-text {
    flex: 1;
    min-width: 0;
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .ev-scope-hint {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 12px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ev-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    padding: 6px 12px;
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-s);
  }
  .ev-list {
    list-style: none;
    margin: 0;
    padding: 8px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .ev-item {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .ev-item.warn {
    border-color: color-mix(in srgb, var(--danger) 38%, var(--border));
    background: color-mix(in srgb, var(--danger-soft) 55%, var(--surface));
  }
  .ev-spacer {
    list-style: none;
    padding: 0;
    margin: 0;
    border: 0;
  }
  .ev-head {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .ev-reason {
    font-weight: 600;
    font-size: var(--fs-s);
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .ev-count {
    font-size: var(--fs-xs);
    padding: 2px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--text-dim);
  }
  .ev-time {
    margin-inline-start: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .ev-copy {
    opacity: 0.6;
  }
  .ev-item:hover .ev-copy,
  .ev-item:focus-within .ev-copy {
    opacity: 1;
  }
  .ev-msg {
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }
  .link-btn {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .pad {
    padding: 12px 14px;
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
