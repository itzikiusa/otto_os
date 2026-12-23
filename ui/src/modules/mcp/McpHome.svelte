<script lang="ts">
  // Requests with nothing waiting: how things stand in four sentences, one link
  // each (mcpHome.ts). It reads the servers the page loads; the tool catalog,
  // the auto-approve rules and the denied requests are its own three. One
  // notice line for an outage, one Retry.
  import { untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import type { McpApproval, McpOttoServerStatus, McpServerDetail } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import { summarySentences } from './mcpHome';
  import { EVENT_COMPLETE_SAFETY_MS } from '../../lib/live';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { cueMatches } from '../../lib/resourceSync';

  interface Props {
    wsId: string | null;
    refreshKey?: number;
    servers: McpServerDetail[];
    serversLoaded: boolean;
    serversError: string | null;
    /** Reload what the page owns (approvals, servers). */
    onretry: () => void;
  }
  let { wsId, refreshKey = 0, servers, serversLoaded, serversError, onretry }: Props = $props();

  let status = $state<McpOttoServerStatus | null>(null);
  let rules = $state<number | null>(null);
  /** Denied requests (newest 200) — "N calls denied in the last 7 days". */
  let denied = $state.raw<McpApproval[] | null>(null);
  let ownError = $state<string | null>(null);
  let loadGeneration = 0;
  /** `quiet`: something changed elsewhere. The sentences stay as they are until
   *  a complete newer answer replaces all of them; a failed read changes nothing. */
  async function load(quiet = false): Promise<boolean> {
    const generation = ++loadGeneration;
    if (!quiet) ownError = null;
    const [s, r, d] = await Promise.allSettled([mcpCpApi.cpOttoServer(), mcpCpExtraApi.autoApproveRules(), mcpCpApi.cpApprovals('denied')]);
    if (generation !== loadGeneration) return true;
    const failed = [s, r, d].find((x) => x.status === 'rejected') as PromiseRejectedResult | undefined;
    if (quiet && failed && status) return false;
    // Never combine rules from this read with a stale approval switch.
    status = s.status === 'fulfilled' ? s.value : null;
    rules = r.status === 'fulfilled' ? r.value.rules.filter((x) => x.enabled).length : null;
    denied = d.status === 'fulfilled' ? d.value : null;
    ownError = failed ? loadErrorText(failed.reason) : null;
    return !failed;
  }
  $effect(() => { void refreshKey; untrack(() => void load()); });
  // The rules, the server's own switches and every decision move these
  // sentences, whoever made the change.
  const pageShowing = usePageActive();
  $effect(() => {
    const p = pageLiveQuery({
      run: () => load(true),
      on: ['resource_changed', 'mcp_approval_changed'],
      match: (ev) => ev.type !== 'resource_changed' || cueMatches(ev, ['mcp_auto_approve', 'mcp_otto_server']),
      fallbackMs: 60_000,
      safetyMs: EVENT_COMPLETE_SAFETY_MS,
      immediate: false,
    }, pageShowing);
    return () => p.stop();
  });

  /** One outage, one line (the first failure says why). */
  const outage = $derived(serversError ?? ownError);
  function retry(): void {
    onretry();
    void load();
  }

  const labels: Record<string, string> = {
    'mcp-sum-servers': 'External servers', 'mcp-sum-tools': 'Otto’s tools',
    'mcp-sum-rules': 'Approval rules', 'mcp-sum-denials': 'Denied calls',
  };
  const sentences = $derived(
    summarySentences({
      servers: wsId && serversLoaded && !serversError ? servers : null,
      tools: status?.tools ?? null,
      rules,
      approvalsOn: status?.require_approval_dangerous ?? null,
      approvals: denied,
      now: Date.now(),
    }),
  );
</script>

<div class="home" data-testid="mcp-home">
  {#if outage}
    <div data-testid="mcp-outage"><LoadState what="the MCP control plane" variant="compact" error={outage} empty onretry={retry} /></div>
  {/if}
  <section class="calm" aria-label="Summary" data-testid="mcp-summary">
    <p class="lead"><Icon name="check" size={16} /> Nothing waits on you.</p>
    {#each sentences as s (s.testid)}
      <div data-testid={s.testid}>
        <button class="destination" aria-label={s.link} onclick={() => router.go(s.to)}>
          <strong>{labels[s.testid]}</strong>
          <span>{s.text}</span>
          <span class="next">{s.link} <Icon name="chevronRight" size={12} /></span>
        </button>
      </div>
    {/each}
  </section>
</div>

<style>
  .home {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    padding: var(--sp-6) var(--sp-7);
    font-variant-numeric: tabular-nums;
  }
  .next { color: var(--accent-text); }
  .calm { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 264px), 1fr)); gap: 12px; }
  .destination {
    display: flex; flex-direction: column; gap: 8px; align-items: start;
    inline-size: 100%; block-size: 100%; padding: 16px; text-align: start; cursor: pointer;
    border-radius: var(--radius-m); background: var(--surface); border: 1px solid var(--border);
    color: inherit; font: inherit;
  }
  .destination:hover { background: var(--hover); }
  .destination strong { font-size: var(--fs-l); }
  .destination span { line-height: 1.5; }
  .destination .next { display: flex; align-items: center; gap: 4px; margin-block-start: auto; font-weight: 500; }
  .calm p {
    grid-column: 1 / -1;
    margin: 0;
    padding-block: var(--sp-4);
    border-block-end: 1px solid var(--separator);
  }
  .lead {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    font-weight: 600;
  }
  .lead > :global(svg) {
    color: var(--success);
  }
</style>
