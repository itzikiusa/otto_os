<script lang="ts" module>
  import { getDateTimeFormat } from '../../../lib/intlCache';
  const MONITOR_TS_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
</script>

<script lang="ts">
  import { plural } from '../../../lib/plural';
  import { ListWindow } from '../../../lib/listWindow.svelte';
  import { now } from '../../../lib/stores/now.svelte';
  import type { K8sMonitorEvent } from '../../../lib/api/types';
  import type { K8sDrawerTab } from '../../../lib/stores/k8s.svelte';
  import { formatEventTime } from '../podDiagnostics';
  import { classColor, classLabel } from './monitor-util';

  interface Props {
    events: K8sMonitorEvent[];
    onopenworkload: (ns: string, workload: string) => void;
    onopenpod: (
      ns: string,
      pod: string,
      tab: K8sDrawerTab,
      logs?: { container?: string; previous?: boolean; expectedPodUid?: string; expectedFinishedAt?: string },
    ) => void;
  }
  let { events, onopenworkload, onopenpod }: Props = $props();

  const evLw = new ListWindow('li:not(.lw-spacer)', { min: 40, overscan: 12, rowH: 34 });
  const evWin = $derived(evLw.range(events.length));

  function fmtTs(ts: string): string {
    const d = new Date(ts.replace(' ', 'T') + (ts.endsWith('Z') ? '' : 'Z'));
    return Number.isNaN(d.getTime()) ? ts : MONITOR_TS_FMT.format(d);
  }
  function plannedBy(e: K8sMonitorEvent): string {
    const by = (e.detail?.planned_by as string | undefined) ?? '';
    return by ? ` · ${by}` : '';
  }
  function eventMsg(e: K8sMonitorEvent): string {
    if (e.kind === 'k8s_event') return (e.detail?.message as string | undefined) ?? '';
    if (e.kind === 'version') {
      const pods = e.detail?.next_restarts as number | undefined;
      return `new version ${e.reason}${pods ? ` · ${plural(pods, 'pod')} on it` : ''}`;
    }
    if (e.kind === 'restart') {
      const p = e.detail?.prev_restarts as number | undefined;
      const n = e.detail?.next_restarts as number | undefined;
      const sig = e.detail?.signal as number | undefined;
      return `${e.container ? e.container + ' ' : ''}restart ${p ?? '?'}→${n ?? '?'}${e.reason ? ` · ${e.reason}` : ''}${e.exit_code ? ` · exit ${e.exit_code}` : ''}${sig ? ` · sig ${sig}` : ''}`;
    }
    const action = (e.detail?.churn_action as string | undefined) ?? 'replaced';
    return `pod ${action}${plannedBy(e)}${e.reason ? ` · ${e.reason}` : ''}`;
  }
  function eventDetailNote(e: K8sMonitorEvent): string {
    const term = (e.detail?.termination_message as string | undefined)?.trim();
    if (term) return term;
    return (e.detail?.waiting_message as string | undefined)?.trim() || '';
  }
</script>

<ol class="timeline" data-testid="k8s-monitor-events" {@attach evLw.attach}>
  {#if evWin.top}<li class="lw-spacer" style:height="{evWin.top}px" aria-hidden="true"></li>{/if}
  {#each events.slice(evWin.start, evWin.end) as e, j (`${e.ts}:${e.namespace}:${e.pod}:${e.kind}:${evWin.start + j}`)}
    {@const t = formatEventTime(e.ts, now())}
    {@const note = eventDetailNote(e)}
    {@const isRestart = e.kind === 'restart'}
    <li>
      <span class="tdot" style="background: {classColor(e.class)}"></span>
      <span class="tts mono" title={t.full || fmtTs(e.ts)}>{t.rel}</span>
      <span class="tclass" style="color: {e.kind === 'version' ? 'var(--status-working)' : classColor(e.class)}">{e.kind === 'k8s_event' ? e.reason : e.kind === 'version' ? 'New version' : classLabel(e.class)}</span>
      <span class="twl">
        <span class="dim">{e.namespace}/</span>{#if e.workload}<button class="linkish wl-link" onclick={() => onopenworkload(e.namespace, e.workload)} title="Open {e.workload} pods in Resources">{e.workload}</button>{:else}<b>{e.pod}</b>{/if}{#if e.pod}<span class="dim">{' · '}</span><button class="linkish mono" onclick={() => onopenpod(e.namespace, e.pod, isRestart ? 'overview' : 'events')} title={isRestart ? 'Open pod crash overview in Resources' : 'Open pod events in Resources'}>{e.pod}</button>{/if}
      </span>
      <span class="tmsg">
        <span class="dim">{eventMsg(e)}</span>
        {#if note}<span class="tnote mono">{note}</span>{/if}
      </span>
      <span class="tacts">
        {#if e.pod && isRestart}
          <button
            class="btn small ghost"
            onclick={() => onopenpod(e.namespace, e.pod, 'logs', {
              container: e.container || undefined,
              previous: true,
              expectedPodUid: (e.detail?.pod_uid as string | undefined) || undefined,
              expectedFinishedAt: e.ts || undefined,
            })}
            title="Open previous (crashed) container logs"
            data-testid="k8s-monitor-prev-logs"
          >Prev logs</button>
        {/if}
        {#if e.pod}
          <button class="btn small ghost" onclick={() => onopenpod(e.namespace, e.pod, 'events')} title="Open pod events">Events</button>
        {/if}
      </span>
    </li>
  {/each}
  {#if evWin.bottom}<li class="lw-spacer" style:height="{evWin.bottom}px" aria-hidden="true"></li>{/if}
</ol>

<style>
  .timeline {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .timeline li {
    display: grid;
    grid-template-columns: 10px 72px 84px minmax(140px, 1.1fr) minmax(160px, 1.6fr) auto;
    gap: 8px;
    align-items: baseline;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .timeline li:hover {
    background: var(--hover);
  }
  .timeline li.lw-spacer {
    display: block;
    padding: 0;
    margin: 0;
    border: 0;
    background: transparent;
  }
  .tdot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    align-self: center;
  }
  .tts {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .tclass {
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .twl,
  .tmsg {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .tmsg {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tnote {
    font-size: var(--fs-xs);
    color: var(--text);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .tacts {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
  }
  .linkish {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    cursor: pointer;
    font: inherit;
    text-align: start;
  }
  .linkish:hover {
    text-decoration: underline;
  }
  .wl-link {
    font-weight: 600;
    color: var(--text);
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  @container (max-width: 640px) {
    .timeline li {
      grid-template-columns: 10px minmax(0, 1fr);
    }
    .tts,
    .tclass,
    .twl,
    .tmsg,
    .tacts {
      grid-column: 2;
    }
  }
</style>
