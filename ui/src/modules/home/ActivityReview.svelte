<script lang="ts">
  // Read provider records only on demand. Never store transcript content or
  // infer a worker slot from the status dot alone.
  import { untrack } from 'svelte';
  import type { AgentTask, MachineStatus, Session, SessionActivitySummary, Transcript } from '../../lib/api/types';
  import { api } from '../../lib/api/client';
  import { mapLimit } from '../../lib/poll';
  import { rel } from '../../lib/stores/now.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { visibleOnThisDevice, ws } from '../../lib/stores/workspace.svelte';
  import { idChunks, sessionRoute } from '../../lib/stores/sessionBuckets';
  import { router } from '../../lib/router.svelte';
  import { listedSession } from '../../lib/paletteSessions';
  import { plural } from '../../lib/plural';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { activityTime, slotHolders, workerState } from './activity';
  import { abandonedTasks, outputSummary } from './attention';

  let { paused }: { paused: boolean } = $props();
  type Item = { session: Session; tasks: AgentTask[]; held: boolean; idle: boolean; stopped: boolean; unavailable: boolean; summary: ReturnType<typeof outputSummary> };
  let rows = $state.raw<Item[]>([]);
  let request = $state(0);
  let loading = $state(true);
  let missing = $state(0);
  let limit = $state(20);
  let more = $state(false);
  const scope = $derived({ workspace: ws.currentId, user: auth.me?.id });
  async function scan(signal: AbortSignal, owner: typeof scope, cap: number) {
    let gaps = 0;
    const base = '/workspaces/' + encodeURIComponent(owner.workspace ?? '');
    const [machine, board] = await Promise.all([
      api.bg.get<MachineStatus>('/machine/status', signal).catch(() => { gaps++; return null; }),
      api.bg.get<SessionActivitySummary[]>(base + '/activity/summary', signal).catch(() => { gaps++; return []; }),
    ]);
    if (signal.aborted || owner !== scope) return;
    const holds = slotHolders(machine);
    // A background holder may be intentionally absent from the sidebar.
    const unseen = [...holds].filter(id => !ws.getSession(id));
    const additional = await mapLimit(idChunks(unseen), 2, async ids => {
      if (signal.aborted) return [];
      return api.bg.get<Session[]>('/sessions?ids=' + ids.map(encodeURIComponent).join(','), signal)
        .catch(() => { gaps++; return []; });
    });
    if (signal.aborted || owner !== scope) return;
    const outstanding = new Set(board.filter(b => b.total > b.done).map(b => b.session_id));
    const sessions = new Map([...additional.flat(), ...ws.activeSessions].map(s => [s.id, s]));
    const choices = [...sessions.values()].filter(s => {
      const status = ws.statusMap[s.id] ?? s.status;
      const worker = workerState(s, owner.workspace, status, holds);
      return worker && visibleOnThisDevice(s) && (worker.held ||
        listedSession(s) && (status === 'working' || worker.stopped && outstanding.has(s.id)));
    });
    const priority = (s: Session) => holds.has(s.id) ? 0 : (ws.statusMap[s.id] ?? s.status) === 'working' ? 1 : 2;
    choices.sort((a, b) => priority(a) - priority(b) || Date.parse(b.last_active_at) - Date.parse(a.last_active_at));
    const results = await mapLimit(choices.slice(0, cap), 2, async session => {
      if (signal.aborted) return;
      const status = ws.statusMap[session.id] ?? session.status;
      const worker = workerState(session, owner.workspace, status, holds);
      if (!worker) return;
      const path = '/sessions/' + encodeURIComponent(session.id);
      let tasks: AgentTask[] = [];
      if (outstanding.has(session.id) && worker.stopped) {
        const current = await api.bg.get<AgentTask[]>(base + path + '/tasks', signal).catch(() => { gaps++; return []; });
        tasks = abandonedTasks({ ...session, status }, current);
      }
      if (signal.aborted || !worker.held && status !== 'working' && !tasks.length) return;
      const page = !tasks.length && session.provider !== 'shell'
        ? await api.bg.get<Transcript>(path + '/transcript?limit=12', signal).catch(() => null) : null;
      if (signal.aborted) return;
      const unavailable = !tasks.length && (!page || !!page.unavailable_reason);
      if (unavailable) gaps++;
      const summary = outputSummary(page?.turns ?? []);
      return { session, tasks, ...worker, unavailable, summary };
    });
    if (signal.aborted || owner !== scope) return;
    const time = (r: Item) => activityTime(r.summary.latest?.at, r.unavailable || r.stopped);
    rows = results.filter((r): r is Item => !!r).sort((a, b) => time(a) - time(b));
    more = choices.length > cap;
    missing = gaps;
    loading = false;
  }
  $effect(() => {
    const owner = scope;
    void request;
    const cap = limit;
    rows = [];
    loading = true;
    if (paused || !owner.workspace || !auth.can('agents', 'view')) return;
    const abort = new AbortController();
    untrack(() => void scan(abort.signal, owner, cap).catch(() => {
      if (!abort.signal.aborted && scope === owner) { missing = 1; loading = false; }
    }));
    return () => abort.abort();
  });
</script>
<section class="review" aria-label="Session activity">
  <div class="review-head">
    <strong>Last output · oldest first</strong>
    <button class="btn small" disabled={loading} onclick={() => request++}>Refresh</button>
  </div>
  <p>Latest activity from 12 recent turns, worker slots at capacity and unfinished board tasks from stopped sessions.</p>
  {#if loading}
    <LoadState what="session activity" variant="compact" loading empty />
  {:else}
    {#if missing}
      <LoadState what="session activity" error={plural(missing, 'source') + ' unavailable. Some output or slot information is missing.'} empty={false} variant="compact" onretry={() => request++} />
    {:else if !rows.length}
      <p>No matching work in the sessions checked.</p>
    {/if}
    {#each rows as item (item.session.id)}
      {@const s = item.session}
      <button class="activity" onclick={() => router.go(sessionRoute(s, s.id, ws.sessionById))}>
        <strong dir="auto">{s.title}</strong>
        {#if item.held}<span class="slot">{item.idle ? 'Idle · ' : ''}Holding a worker slot</span>
        {:else if item.stopped && item.tasks.length}
          <span class="slot">{plural(item.tasks.length, 'unfinished task')} · No active worker</span>
        {/if}
        {#each item.tasks as task (task.id)}<span dir="auto">{task.title}</span>{/each}
        {#if item.unavailable}<span>Transcript unavailable</span>
        {:else if !item.tasks.length}<span dir="auto">{item.summary.latest?.text ?? 'No recent output'} · {item.summary.latest?.at ? rel(item.summary.latest.at) : 'Time unknown'}</span>{/if}
      </button>
    {/each}
    {#if more}<button class="btn small" onclick={() => limit += 20}>Check 20 more sessions</button>{/if}
  {/if}
</section>
<style>
  .review { background: var(--surface); padding: var(--sp-5); border-radius: var(--radius-l); }
  .review-head { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; justify-content: space-between; }
  p, span { color: var(--text-dim); font-size: var(--fs-s); }
  .slot { color: var(--warning); }
  .activity { border: none; padding: var(--sp-4); display: grid; gap: var(--sp-2); font: inherit; text-align: start; cursor: pointer; border-radius: var(--radius-s); background: transparent; color: var(--text); inline-size: 100%; overflow-wrap: anywhere; }
  .activity:hover { background: var(--hover); }
</style>
