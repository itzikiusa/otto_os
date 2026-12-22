<script module lang="ts">
  import { getCollator, getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  const ALERT_COLLATOR = getCollator();
  const ALERT_INT_FMT = getNumberFormat();
  const ALERT_TIME_FMT = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' });
  const fmtAlertTime = (d: Date): string => (Number.isNaN(d.getTime()) ? '' : ALERT_TIME_FMT.format(d));
</script>

<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  // Lag alert configuration UI. Lists configured alerts for a cluster with
  // their breach status — the daemon describes each alerted group when the
  // list is fetched (there is no background evaluator or notifier yet), so
  // the open panel fetches it every minute, and when another window adds or
  // deletes an alert. Allows creating and deleting alerts.

  import { api } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { keepRows } from '../../lib/quietRead';
  import type { BrokerCluster, GroupSummary, TopicSummary } from '../../lib/api/types';
  import type { LagAlert } from './types';

  interface Props {
    cluster: BrokerCluster;
  }
  let { cluster }: Props = $props();

  let alerts = $state.raw<LagAlert[]>([]);
  let loading = $state(true);
  /** Failed load — inline with Retry, never "No alerts configured.". */
  let loadError = $state<string | null>(null);
  /** When the shown lag was read (the list fetch evaluates it). */
  let evaluatedAt = $state.raw<Date | null>(null);
  let topicNames = $state.raw<string[]>([]);
  /** The suggestion lists that failed to load, e.g. “topic”: the fields still take a typed name. */
  let noNames = $state.raw<string[]>([]);
  let groupNames = $state.raw<string[]>([]);

  // New alert form fields.
  let newTopic = $state('');
  let newGroup = $state('');
  let newThreshold = $state(1000);
  let creating = $state(false);
  // Why "Add" is disabled, in words (a disabled button must say why).
  const addBlock = $derived(
    !newTopic.trim() || !newGroup.trim()
      ? 'Enter a topic and a consumer group first'
      : !(Number(newThreshold) > 0)
        ? 'Threshold must be greater than 0'
        : null,
  );

  let alertsSeq = 0;
  let alertsAbort: AbortController | null = null;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    ++alertsSeq;
    alertsAbort?.abort();
    alertsAbort = null;
  });

  $effect(() => {
    const cid = cluster.id;
    let alive = true;
    alerts = [];
    topicNames = [];
    noNames = [];
    groupNames = [];
    evaluatedAt = null;
    loadAlerts();
    const encCid = encodeURIComponent(cid);
    void api
      .get<TopicSummary[]>(`/brokers/clusters/${encCid}/topics`)
      .then((list) => {
        if (alive && !destroyed && cluster.id === cid) {
          topicNames = list.filter((t) => !t.internal).map((t) => t.name).sort((a, b) => ALERT_COLLATOR.compare(a, b));
        }
      })
      .catch(() => { if (alive && !destroyed) noNames = [...noNames, 'topic']; });
    void api
      .get<GroupSummary[]>(`/brokers/clusters/${encCid}/groups`)
      .then((list) => {
        if (alive && !destroyed && cluster.id === cid) {
          groupNames = list.map((g) => g.group_id).sort((a, b) => ALERT_COLLATOR.compare(a, b));
        }
      })
      .catch(() => { if (alive && !destroyed) noNames = [...noNames, 'consumer group']; });
    return () => {
      alive = false;
      ++alertsSeq;
      alertsAbort?.abort();
      alertsAbort = null;
      loading = false;
    };
  });

  const isPageActive = usePageActive();
  useResourceSync({ kinds: ['broker_lag_alert'], refetch: () => loadAlerts(true), ignoreOwn: true });
  $effect(() => {
    void cluster.id;
    const p = untrack(() => pagePollWhileVisible(() => loadAlerts(true), { ms: 60_000, immediate: false }, isPageActive));
    return () => p.stop();
  });

  /** `quiet`: a background check — no "Checking…", a failure keeps the rows. False when it failed. */
  function loadAlerts(quiet = false): Promise<boolean> | void {
    if (quiet && loading) return;
    const cid = cluster.id;
    const seq = ++alertsSeq;
    alertsAbort?.abort();
    const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    alertsAbort = ctrl;
    if (!quiet) {
      loading = true;
      loadError = null;
    }
    return api
      .get<LagAlert[]>(`/brokers/clusters/${encodeURIComponent(cid)}/lag-alerts`, ctrl?.signal)
      .then((a) => {
        if (destroyed || seq !== alertsSeq || cluster.id !== cid) return true;
        alerts = quiet ? keepRows(alerts, a, (x) => x.id) : a;
        loadError = null;
        evaluatedAt = new Date();
        return true;
      })
      .catch((e) => {
        if (destroyed || seq !== alertsSeq || cluster.id !== cid) return true;
        if (!quiet) loadError = loadErrorText(e);
        return false;
      })
      .finally(() => {
        if (alertsAbort === ctrl) alertsAbort = null;
        if (!destroyed && seq === alertsSeq) loading = false;
      });
  }

  async function createAlert() {
    if (addBlock || creating) return;
    const cid = cluster.id;
    creating = true;
    try {
      const a = await api.post<LagAlert>(`/brokers/clusters/${encodeURIComponent(cid)}/lag-alerts`, {
        topic: newTopic.trim(),
        group_name: newGroup.trim(),
        threshold: newThreshold,
      });
      if (destroyed || cluster.id !== cid) return;
      ++alertsSeq;
      alertsAbort?.abort();
      alertsAbort = null;
      loading = false;
      alerts = [...alerts, a];
      newTopic = '';
      newGroup = '';
      newThreshold = 1000;
      toasts.success('Alert created');
    } catch (e) {
      if (!destroyed) toastError('Couldn’t create the alert', e);
    } finally {
      if (!destroyed) creating = false;
    }
  }

  const deletingAlertIds = new Set<string>();
  async function deleteAlert(alert: LagAlert) {
    const active = typeof deletingAlertIds !== 'undefined' ? deletingAlertIds : null;
    if (active?.has(alert.id)) return;
    active?.add(alert.id);
    const cid = cluster.id;
    try {
      const ok = await confirmer.ask(
        `Delete the lag alert for "${alert.topic}" / "${alert.group_name}"? It stops being evaluated.`,
        { title: 'Delete alert', confirmLabel: 'Delete', danger: true },
      );
      if (!ok || destroyed || cluster.id !== cid) return;
      await api.del(`/brokers/clusters/${encodeURIComponent(cid)}/lag-alerts/${encodeURIComponent(alert.id)}`);
      if (destroyed || cluster.id !== cid) return;
      ++alertsSeq;
      alertsAbort?.abort();
      alertsAbort = null;
      loading = false;
      alerts = alerts.filter((a) => a.id !== alert.id);
      toasts.success('Alert deleted');
    } catch (e) {
      if (!destroyed) toastError('Couldn’t delete the alert', e);
    } finally {
      active?.delete(alert.id);
    }
  }
</script>

<div class="lag-alerts">
  <h5>Lag Alerts</h5>
  <div class="intro">
    <p class="muted small">
      An alert is breached when the group’s lag on the topic reaches the threshold.
      Lag is checked every minute while this panel is open. Nothing watches it
      after you leave or notifies you yet.
      {#if evaluatedAt && !loading}Checked {fmtAlertTime(evaluatedAt)}.{/if}
    </p>
    <button class="btn small" onclick={() => void loadAlerts()} disabled={loading} title="Check the current lag of every alerted group">
      {loading ? 'Checking…' : 'Refresh'}
    </button>
  </div>

  <!-- First load: skeleton; failed load: inline error (or a stale bar over the
       last good list); a reload after add/delete keeps the rows on screen. -->
  <LoadState what="lag alerts" variant="compact" {loading} error={loadError} empty={alerts.length === 0} onretry={() => void loadAlerts()}>
    {#snippet emptyView()}<p class="muted pad">No lag alerts yet.</p>{/snippet}
      <table>
        <thead>
          <tr>
            <th>Topic</th><th>Group</th><th>Threshold</th>
            <th>Status</th><th></th>
          </tr>
        </thead>
        <tbody>
          {#each alerts as a (a.id)}
            <tr>
              <td class="mono">{a.topic}</td>
              <td class="mono">{a.group_name}</td>
              <td>{ALERT_INT_FMT.format(a.threshold)}</td>
              <td>
                {#if a.breach_lag !== undefined}
                  <Badge tone="bad" label={`Breached (${ALERT_INT_FMT.format(a.breach_lag)})`} />
                {:else if !a.enabled}
                  <Badge label="Disabled" />
                {:else if a.current_lag !== undefined}
                  <Badge tone="ok" label={`OK (lag ${ALERT_INT_FMT.format(a.current_lag)})`} />
                {:else}
                  <span title="The group has no committed offsets on this topic, or it couldn’t be described in time"><Badge label="Not checked" /></span>
                {/if}
              </td>
              <td>
                <button
                  class="btn small danger"
                  onclick={() => deleteAlert(a)}
                  title="Delete alert"
                >Delete</button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
  </LoadState>

  {#if alerts.length > 0 || (!loading && !loadError)}
    <h5 class="create-head">Add alert</h5>
    {#if noNames.length > 0}
      <p class="muted">Couldn’t load the {noNames.join(' and ')} suggestions. Type the exact name.</p>
    {/if}
    <datalist id="lag-alert-topics-{cluster.id}">
      {#each topicNames as t (t)}<option value={t}></option>{/each}
    </datalist>
    <datalist id="lag-alert-groups-{cluster.id}">
      {#each groupNames as g (g)}<option value={g}></option>{/each}
    </datalist>
    <form
      class="create-row"
      onsubmit={(e) => {
        e.preventDefault();
        void createAlert();
      }}
    >
      <label class="thresh-label wide">
        Topic
        <input
          dir="ltr"
          type="text"
          list="lag-alert-topics-{cluster.id}"
          bind:value={newTopic}
          placeholder="orders.events"
          class="field"
        />
      </label>
      <label class="thresh-label wide">
        Consumer group
        <input
          dir="auto"
          type="text"
          list="lag-alert-groups-{cluster.id}"
          bind:value={newGroup}
          placeholder="billing-service"
          class="field"
        />
      </label>
      <label class="thresh-label" title="The alert is breached when the group is this many messages behind, or more">
        Threshold (messages)
        <input type="number" bind:value={newThreshold} min="1" class="narrow" />
      </label>
      <button
        type="submit"
        class="btn small primary"
        disabled={creating || addBlock !== null}
        title={addBlock ?? 'Add lag alert'}
      >
        {creating ? 'Creating…' : 'Add'}
      </button>
    </form>
  {/if}
</div>

<style>
  .lag-alerts {
    padding: 14px;
    overflow: auto;
    height: 100%;
  }
  h5 {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .intro {
    display: flex;
    align-items: flex-start;
    gap: 8px;
  }
  .intro p {
    flex: 1;
    margin: 0;
  }
  h5.create-head {
    margin-top: 20px;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-m);
    margin-top: 8px;
  }
  th {
    text-align: start;
    font-weight: 500;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 4px 8px;
    border-bottom: 1px solid var(--border);
  }
  td {
    padding: 4px 8px;
    border-top: 1px solid var(--border);
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .create-row {
    display: flex;
    gap: 8px;
    align-items: flex-end;
    flex-wrap: wrap;
    margin-top: 6px;
  }
  .field {
    margin: 0;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    height: 28px;
    padding: 4px 6px;
    color: var(--text);
    font-size: var(--fs-m);
    min-width: 120px;
  }
  .thresh-label.wide {
    flex: 1 1 220px;
    max-width: 380px;
  }
  .narrow {
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    height: 28px;
    padding: 4px 6px;
    color: var(--text);
    font-size: var(--fs-m);
    width: 130px;
  }
  .thresh-label {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-xs);
  }
  .pad {
    padding: 8px 0;
  }
</style>
