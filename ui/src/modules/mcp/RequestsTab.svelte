<script lang="ts">
  // The Requests tab: what is asking you, and under it what was decided and
  // called before. One queue (ApprovalsTab), the summary when nothing waits
  // (McpHome) and the history (AuditTab). A link from a server's page shows
  // only that server's requests; #/mcp/audit and "Show its calls" only the
  // history, with a way back.
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { McpApproval, McpApprovalCursor, McpServerDetail } from '../../lib/api/types';
  import { router } from '../../lib/router.svelte';
  import ApprovalsTab from './ApprovalsTab.svelte';
  import type { InspectionSource } from './mcpRoutes';

  interface Props {
    wsId: string | null;
    refreshKey?: number;
    /** Which part: everything, the queue of one server, or the history. */
    part: 'all' | 'queue' | 'history';
    inspection: InspectionSource | null;
    /** Back to where an inspection started. */
    onreturn: () => void;
    approvals: McpApproval[] | null;
    approvalsError: string | null;
    pendingTotal: number;
    hasMore: boolean;
    nextOffset: number;
    nextCursor: McpApprovalCursor | null;
    servers: McpServerDetail[];
    serversLoaded: boolean;
    serversError: string | null;
    onretry: () => void;
    ondecided: () => void;
  }
  let {
    wsId, refreshKey = 0, part, inspection, onreturn, approvals, approvalsError, pendingTotal, hasMore, nextOffset, nextCursor,
    servers, serversLoaded, serversError, onretry, ondecided,
  }: Props = $props();

  const AuditTab = lazyComponent(() => import('./AuditTab.svelte'));
  const McpHome = lazyComponent(() => import('./McpHome.svelte'));

  const server = $derived(inspection && 'server' in inspection ? inspection.server : undefined);
  const tool = $derived(inspection && 'tool' in inspection ? inspection : undefined);
</script>

{#snippet calm()}
  <LazyMount lazy={McpHome} what="the summary" variant="panel" props={{ wsId, refreshKey, servers, serversLoaded, serversError, onretry }} />
{/snippet}

<div class="requests" data-testid="mcp-requests">
  {#if part !== 'history'}
    <ApprovalsTab
      {server}
      {servers}
      onback={onreturn}
      pendingApprovals={approvals}
      pendingApprovalsError={approvalsError}
      pendingTotalCount={pendingTotal}
      pendingHasMore={hasMore}
      pendingNextOffset={nextOffset}
      pendingNextCursor={nextCursor}
      {ondecided}
      {refreshKey}
      {calm}
    />
  {/if}
  <!-- One daemon, one outage, one Retry: no history under a queue that can't be read. -->
  {#if part === 'history' || (part === 'all' && !approvalsError)}
    <LazyMount lazy={AuditTab} what="the history" variant="panel" props={{
      servers, refreshKey,
      initialServer: server, initialTool: tool?.tool, initialRule: tool?.rule, initialRuleName: tool?.name,
      onback: part === 'all' ? undefined : inspection ? onreturn : () => router.backTo('mcp/requests'),
      backLabel: server ? 'Back to servers' : tool ? 'Back to tools' : 'Back to requests',
    }} />
  {/if}
</div>

<style>
  .requests {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
  }
</style>
