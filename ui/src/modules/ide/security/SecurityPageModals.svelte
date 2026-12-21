<script lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import type { SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../../../lib/api/types';
  import { linkReview } from './reviewLink';

  interface FollowUpTarget {
    projectId: string;
    finding: SecurityFinding;
    scan: SecurityScanSummary;
  }

  let {
    base,
    projectId,
    detail,
    completed,
    alive,
    comparing = $bindable(),
    continuityOpen = $bindable(),
    followUp = $bindable(),
    onRefresh,
  }: {
    base: string;
    projectId: string;
    detail: SecurityScanDetail | null;
    completed: SecurityScanSummary[];
    alive: () => boolean;
    comparing: string;
    continuityOpen: boolean;
    followUp: FollowUpTarget | null;
    onRefresh: () => Promise<void>;
  } = $props();

  const Compare = lazyComponent(() => import('./SecurityCompare.svelte'));
  const Continuity = lazyComponent(() => import('./ReviewContinuity.svelte'));
  const Handoff = lazyComponent(() => import('./SecurityHandoff.svelte'));

  async function linkPullRequest(repo_id: string, number: number, reconcile: boolean) {
    const target = followUp;
    if (!target) throw new Error('Reopen the report to finish linking.');
    await linkReview(
      base, target.scan.id, target.finding.fingerprint, repo_id, number, reconcile,
      () => alive() && followUp === target && projectId === target.projectId && detail?.scan.id === target.scan.id,
      onRefresh,
    );
  }
</script>

{#if comparing}
  <LazyMount lazy={Compare} what="report comparison" quiet onerror={() => { comparing = ''; }} props={{ base, scanId: comparing, onclose: () => { comparing = ''; } }} />
{:else if continuityOpen && detail?.scan.status === 'completed'}
  <LazyMount lazy={Continuity} what="review continuity" quiet onerror={() => { continuityOpen = false; }} props={{ base, detail, completed, onchanged: onRefresh, onclose: () => { continuityOpen = false; } }} />
{:else if followUp && followUp.projectId === projectId && followUp.scan.id === detail?.scan.id}
  <LazyMount lazy={Handoff} what="the follow-up draft" quiet onerror={() => { followUp = null; }} props={{ ...followUp, onlink: linkPullRequest, onclose: () => { followUp = null; } }} />
{/if}
