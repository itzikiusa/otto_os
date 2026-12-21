<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { pollWhileVisible } from '../../lib/poll';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { untrack } from 'svelte';
  import { followLogs, k8sApi } from '../../lib/api/k8s';
  import type { K8sResourceKind, K8sResourceDetail } from '../../lib/api/types';
  import { fetchResourceSections } from '../../lib/k8s/extApi';
  import { loadErrorText } from '../../lib/loadError';
  import { inBookmark, previousRestartSummary, diagnostics, groupEvents, instance, mergeEvidence, pressure, replicaSummary, revision, skew, states, type Entry, type Manifest } from './investigation';
  import { STREAM_ERROR_PREFIX } from './logRing';

  interface Props {
    clusterId: string;
    name: string;
    ns: string;
    kind: K8sResourceKind;
    selector: string;
    canLogs: boolean;
    manifest: unknown;
    onopenresource?: (kind: K8sResourceKind, ns: string, name: string) => void;
  }
  let {clusterId, ns, name, kind, selector, manifest, canLogs, onopenresource}: Props = $props();
  const target = $derived((manifest ?? {}) as Manifest);
  const facts = $derived(diagnostics(target));
  const app = $derived(target.metadata?.labels?.['argocd.argoproj.io/instance'] ?? target.metadata?.labels?.['app.kubernetes.io/instance']);
  const gitRevision = $derived(target.metadata?.labels?.['argocd.argoproj.io/revision'] ?? target.metadata?.labels?.['app.kubernetes.io/version']);
  let appNamespace = $state('argocd');
  let appError = $state('');
  let revisionLookup = 0;
  let revisionView = $state.raw<{ app:string; space:string; revision:string; deployments:{ id:number; deployedAt?:string }[] } | null>(null);
  $effect(() => {
    void appNamespace;
    void app;
    void gitRevision;
    void manifest;
    untrack(() => { revisionLookup++; revisionView = null; appError = ''; });
  });
  let busy = $state(false);
  let captured = $state('');
  let entries = $state.raw<Entry[]>([]);
  let gaps = $state.raw<string[]>([]);
  let summary = $state.raw<string[]>([]);
  let dropped = $state(0);
  let previousRestarts = new Map<string, number>();
  let watched = $state(false);
  let bookmark = $state<number | null>(null);
  let filter = $state(false);
  const visible = $derived(entries.filter(e => (!e.log || canLogs) && (!filter || inBookmark(e, bookmark))));
  const controller = new AbortController();
  const signal = controller.signal;
  $effect(() => () => controller.abort());
  $effect(() => {
    if (!canLogs) untrack(() => { entries = entries.filter(e => !e.log); });
  });

  async function openRevision() {
    if (!app || !gitRevision || !appNamespace.trim()) return;
    const request = ++revisionLookup;
    const space = appNamespace.trim();
    const revision = gitRevision;
    const application = app;
    const current = () => !signal.aborted && request === revisionLookup && space === appNamespace.trim() && revision === gitRevision && application === app;
    appError = '';
    revisionView = null;
    if (!target.metadata?.uid || target.metadata?.name !== name || target.metadata.namespace !== ns) {
      appError = 'Refresh the workload to verify its identity.';
      return;
    }
    try {
      const d = await fetchResourceSections(clusterId, 'applications', space, application, ['manifest'], undefined, signal);
      if (!current()) return;
      type Revision = { revision?: string; revisions?: string[] };
      type Deployment = Revision & {id:number; deployedAt?:string};
      const m = d.manifest as {metadata?:Manifest['metadata']; status?: {sync?: Revision; history?:Deployment[]}; spec?: {destination?: {namespace?:string;server?:string;name?:string}}};
      const dest = m?.spec?.destination;
      const local = !!dest && (dest.name === 'in-cluster' || dest.server === 'https://kubernetes.default.svc')
        && (!dest.name || dest.name === 'in-cluster') && (!dest.server || dest.server === 'https://kubernetes.default.svc');
      const matches = (value?:Revision) => value?.revision === revision || (Array.isArray(value?.revisions) && value.revisions.includes(revision));
      if (!m?.metadata?.uid || m.metadata.name !== application || m.metadata.namespace !== space) {
        appError = 'Couldn’t verify the application identity.';
      } else if (!local || dest?.namespace !== ns) {
        appError = 'Couldn’t verify the application’s destination cluster and namespace.';
      } else if (matches(m.status?.sync)) {
        onopenresource?.('applications', space, application);
      } else {
        const deployments = (m.status?.history ?? []).filter(h => Number.isSafeInteger(h.id) && h.id >= 0 && matches(h))
          .map(({id, deployedAt}) => ({id, deployedAt})).sort((a,b) => b.id - a.id);
        if (deployments.length) revisionView = {app:application, space, revision, deployments};
        else appError = 'No exact match for this revision on the application.';
      }
    } catch (e) { if (current()) appError = loadErrorText(e); }
  }

  async function capture() {
    if (busy || signal.aborted) return;
    busy = true;
    const incoming: Entry[] = [];
    const restarts = new Map<string, number>();
    const notes: string[] = [];
    const overview: string[] = [];
    const at = new Date().toISOString();
    const add = (uid: string, source: string, message: string, time = at, log = false) =>
      incoming.push({ uid, source, message: message.slice(0, 1500), at: time, log });

    function events(source: string, uid: string, d: K8sResourceDetail) {
      if (d.events_error || !d.events.length) notes.push(`${source} · ${d.events_error || 'No retained events'}`);
      for (const e of groupEvents(d.events)) {
        const span = e.count > 1 ? ` ×${e.count} since ${e.first_seen ?? 'unknown'}` : '';
        add(uid, source, `${e.reason}${span} · ${e.message}`, e.last_seen || '');
      }
    }

    async function inspect(pod: string, listedUid?: string) {
      try {
        const detail = await fetchResourceSections(clusterId, 'pods', ns, pod, ['manifest', 'events'], undefined, signal);
        const m = detail.manifest as Manifest;
        const uid = m.metadata?.uid;
        if (!uid || m.metadata?.namespace !== ns || m.metadata.name !== pod || (listedUid && uid !== listedUid)) {
          notes.push(`${pod} · Identity changed or missing. Refresh the list.`);
          return;
        }
        events(pod, uid, detail);
        const rev = revision(m.metadata?.labels);
        for (const c of m.status?.conditions ?? []) {
          if (c.lastTransitionTime) add(uid, pod, `${c.type} ${c.status} · ${c.message ?? c.reason ?? ''}`, c.lastTransitionTime);
        }
        if (m.status?.reason === 'Evicted') {
          const nodes = await k8sApi.nodes(clusterId, signal).catch(() => ({nodes: []}));
          overview.push(pressure(m, nodes.nodes));
        }
        const podStates = states(m);
        if (!podStates.length) notes.push(`${pod} · No container states recorded`);
        if (!m.status?.conditions?.length) notes.push(`${pod} · No condition transitions recorded`);
        for (const st of podStates) {
          const label = `${pod}/${st.name}`;
          const group = `${st.name} · ${rev || 'revision unknown'}`;
          restarts.set(group, (restarts.get(group) ?? 0) + st.restartCount);
          add(uid, label, `${st.restartCount} lifetime restarts · ${rev || 'revision unknown'}`);
          const t = st.lastState?.terminated;
          if (!t && !st.restartCount) continue;
          if (t) add(uid, label, `${t.reason} · exit ${t.exitCode}`, t.finishedAt);
          const before = instance(m, st.name);
          if (!canLogs || !before) {
            notes.push(`${label} · Previous logs ${canLogs ? 'lack a verified termination time' : 'not authorized'}`);
            continue;
          }
          try {
            let text = '';
            let truncated = false;
            await followLogs(clusterId, ns, pod, { previous: true, container: st.name, timestamps: true, tail: 8 }, chunk => {
              truncated ||= text.length + chunk.length > 12000;
              text = (text + chunk).slice(-12000);
            }, signal);
            if (signal.aborted || !canLogs) return;
            const after = await fetchResourceSections(clusterId, 'pods', ns, pod, ['manifest'], undefined, signal);
            if (instance(after.manifest as Manifest, st.name) !== before) {
              notes.push(`${label} · Pod or termination changed. Discarded unverified logs.`);
              continue;
            }
            if (truncated || text.split('\n').some(line => line.length > 1500)) notes.push(`${label} · Long log output shortened`);
            if (!text.trim() || text.includes(STREAM_ERROR_PREFIX)) notes.push(`${label} · Previous logs missing or rotated`);
            else for (const line of text.trimEnd().split('\n')) {
              const ts = line.split(' ', 1)[0];
              if (Number.isFinite(Date.parse(ts))) add(uid, label, `Previous · ${line.slice(ts.length)}`, ts, true);
              else notes.push(`${label} · Untimed log line omitted`);
            }
          } catch { notes.push(`${label} · Previous logs unavailable`); }
        }
      } catch (e) { notes.push(`${pod} · ${loadErrorText(e)}`); }
    }

    try {
      if (kind === 'pods') await inspect(name);
      else {
        const root = await fetchResourceSections(clusterId, kind, ns, name, ['manifest','events'], undefined, signal);
        const m = root.manifest as Manifest;
        if (m.metadata?.uid) events(name, m.metadata.uid, root);
        else notes.push('Controller UID unavailable.');
        if (target.metadata?.uid && target.metadata.uid !== m.metadata?.uid) {
          notes.push('The controller was replaced. Refresh details to verify the new selector.');
        } else if (selector) {
          const list = await k8sApi.resources(clusterId, 'pods', { ns, label: selector }, signal);
          const pods = list.items.filter(p => p.namespace === ns);
          overview.push(...replicaSummary(pods, ns));
          if (pods.length > 8) notes.push(`Showing evidence for 8 of ${pods.length} pods, prioritizing unhealthy replicas.`);
          pods.sort((a,b) => Number(a.health === 'ok') - Number(b.health === 'ok'));
          for (let i = 0; i < Math.min(pods.length, 8) && !signal.aborted; i += 2) {
            await Promise.all(pods.slice(i,i+2).map(p => inspect(p.name, p.extra.uid)));
          }
        } else notes.push('No pod selector available.');
      }
    } catch (e) { notes.push(loadErrorText(e)); }
    finally {
      if (!signal.aborted) {
        const next = mergeEvidence(entries, incoming, canLogs);
        entries = next.entries;
        dropped += next.dropped;
        summary = [...overview, ...previousRestartSummary(previousRestarts, restarts)];
        if (restarts.size) previousRestarts = restarts;
        gaps = notes;
        captured = at;
        busy = false;
      }
    }
  }
  const active = usePageActive();
  $effect(() => {
    if (!watched || !active()) return;
    const poll = untrack(() => pollWhileVisible(capture, { ms: 30000, jitter: 0 }));
    return () => poll.stop();
  });
</script>

{#if facts.length}
  <details class="findings" open={kind !== 'deployments'}>
    <summary>{kind === 'hpas' ? 'Autoscaler decision' : kind === 'pods' ? 'Container checks' : 'Scheduling constraints'}</summary>
    {#each facts as fact, i (i)}<div>{fact}</div>{/each}
  </details>
{/if}
{#if app && gitRevision && onopenresource}
  <details class="findings">
    <summary>Argo · {app} · {gitRevision}</summary>
    <label>Application namespace <input dir="ltr" class="input" bind:value={appNamespace} /></label>
    <button class="btn small" onclick={openRevision}>Verify and open revision</button>
    {#if revisionView}
      <section aria-label="Argo revision history">
        <strong>{revisionView.space}/{revisionView.app} · {revisionView.revision}</strong>
        {#each revisionView.deployments as deployment, i (i)}
          <div>Deployment #{deployment.id} · {deployment.deployedAt || 'Time unavailable'}</div>
        {/each}
        <button class="btn small" onclick={() => revisionView && onopenresource?.('applications', revisionView.space, revisionView.app)}>Open current application</button>
      </section>
    {/if}
    {#if appError}<div use:announceShown={appError}>{appError}</div>{/if}
  </details>
{/if}
{#if kind !== 'hpas'}
  <section aria-label="Investigation" class="findings">
    <div class="tools">
      <button class="btn small" disabled={busy} onclick={capture}>{busy ? 'Checking…' : captured ? 'Refresh evidence' : kind === 'services' ? 'Check ready pods' : 'Build timeline'}</button>
      <label><input type="checkbox" bind:checked={watched} /> Watch every 30s</label>
    </div>
    {#if captured}
      <div class="muted">{clusterId} / {ns} / {name} · {captured}</div>
      {#each summary as line, i (i)}<div>{line}</div>{/each}
      {#if gaps.length || dropped}
        <details open><summary>Gaps in evidence</summary>
          {#if dropped}<div>{dropped} older entries omitted.</div>{/if}
          {#each gaps as gap, i (i)}<div>{gap}</div>{/each}
        </details>
      {/if}
      <div class="muted">Retained while this overview is open · up to 8 previous log lines per restart. Compare lifetime restarts by revision and UID.</div>
      {#if bookmark != null}
        <button class="btn small" aria-pressed={filter} onclick={() => filter = !filter}>{filter ? 'Show all' : 'Show bookmark'} · ±1 min from {new Date(bookmark).toISOString()}</button>
      {/if}
      {#each visible as e, i (i)}
        <div class="entry">
          {#if Number.isFinite(Date.parse(e.at))}
            <button class="btn small ghost" title="Bookmark two minutes across all pods" onclick={() => { bookmark = Date.parse(e.at); filter = true; }}>{e.at}</button>
          {:else}Time unknown{/if}
          <b>{e.source}</b> · {e.message}
          <div class="muted">UID {e.uid} {skew(null, e.at, Date.now())}</div>
        </div>
      {/each}
    {/if}
  </section>
{/if}

<style>
  .findings { display: grid; gap: 6px; min-inline-size: 0; font-size: var(--fs-s); overflow-wrap: anywhere; }
  summary { cursor: pointer; font-weight: 600; }
  .tools { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .entry { border-block-start: 1px solid var(--separator); padding-block-start: 4px; }
  .muted { color: var(--text-dim); }
</style>
