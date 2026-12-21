<script lang="ts">
  import { api } from '../../lib/api/client';
  import type { ApiHistoryEntry, ApiHistorySummary } from '../../lib/api/types';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { formatDateTime } from '../../lib/intlCache';
  import { loadErrorText } from '../../lib/loadError';
  import { formatBytes, formatSeconds } from '../../lib/metric-format';
  import { apiClient, historyResponse } from '../../lib/stores/apiClient.svelte';
  import { previousSuccessfulRequest, snapshotFromResponse, type ResponseSnapshot } from './responseDiff';
  import ResponseDiffView from './ResponseDiffView.svelte';

  interface Props {
    current: ResponseSnapshot | null;
    failure: string | null;
    recordedAt?: string;
    requestLine?: string;
    onclose: () => void;
  }
  let { current, failure, recordedAt, requestLine, onclose }: Props = $props();
  let loading = $state(true);
  let error = $state<string | null>(null);
  let success = $state.raw<ResponseSnapshot | null>(null);
  let retry = $state(0);

  $effect(() => {
    void retry;
    const base = apiClient.base();
    const draft = apiClient.draft;
    const line = requestLine?.match(/^(\S+) (.+)$/);
    const identity = {
      method: line?.[1] ?? draft.method,
      url: line?.[2] ?? draft.url,
      requestId: draft.requestId ?? draft.historyReplay?.requestId,
      recordedAt,
      workspaceId: apiClient.wsId() ?? undefined,
      before: current?.capturedAt ?? Date.now(),
    };
    const ctl = new AbortController();
    loading = true;
    error = null;
    success = null;
    async function load(): Promise<void> {
      if (!base) return;
      // Keep request URLs and credentials out of search parameters. Resolve the
      // identity locally from summaries before reading just the matching body.
      const rows = await api.get<ApiHistorySummary[]>(`${base}/history/summaries?limit=500`, ctl.signal);
      const row = previousSuccessfulRequest(rows, identity);
      if (!row || ctl.signal.aborted) return;
      const entry = await api.get<ApiHistoryEntry>(`${base}/history/${encodeURIComponent(row.id)}`, ctl.signal);
      if (ctl.signal.aborted || row.id !== entry.id || row.workspace_id !== entry.workspace_id) return;
      const { resp } = historyResponse(entry);
      if (!resp || resp.status !== row.status) return;
      success = snapshotFromResponse(resp, 'Last success in history', Date.parse(entry.executed_at));
    }
    void load().catch(e => {
      if (!ctl.signal.aborted) error = loadErrorText(e);
    }).finally(() => {
      if (!ctl.signal.aborted) loading = false;
    });
    return () => ctl.abort();
  });
</script>

<Modal title="Compare with last success" width={900} {onclose}>
  <LoadState what="the last successful response" {loading} {error} empty={!success} onretry={() => retry++}>
    {#snippet emptyView()}
      <EmptyState title="No matching success in recent history" body="Otto checked the last 500 entries for an earlier 2xx response to this request." />
    {/snippet}
    {#if success}
      <p>From history · {formatDateTime(success.capturedAt)} · HTTP {success.status} · {formatSeconds(success.duration_ms / 1000)} · {formatBytes(success.size_bytes)}</p>
      {#if current}
        <div class="history-diff"><ResponseDiffView {current} previous={success} pinned={null} success={null} /></div>
      {:else if failure}
        <p class="failure">{failure}</p>
        {#if success.truncated || success.too_large}<p>Only a partial response was stored.</p>{/if}
        <pre dir="ltr">{success.body}</pre>
      {/if}
    {/if}
  </LoadState>
</Modal>

<style>
  p { margin: 0 0 8px; font-size: var(--fs-s); }
  .history-diff { block-size: 60dvh; overflow: auto; }
  .failure { color: var(--danger); overflow-wrap: anywhere; }
  pre { overflow: auto; max-block-size: 48dvh; user-select: text; }
</style>
