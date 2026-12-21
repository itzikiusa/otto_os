<script lang="ts">
  // OT-14.09 + OT-14.24: Preview reviewer notification recipients (including
  // team alias expansion) and clearly mark when review requests are unavailable
  // on the selected forge.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import {
    getForgeReviewCapabilities,
    previewReviewerNotificationRecipients,
  } from './prForgeGovernance';

  interface Props {
    requestedReviewers: readonly string[];
    prAuthor?: string | null;
    provider?: string | null;
    forge?: string | null;
    remoteUrl?: string | null;
    gitlabApiBaseUrl?: string | null;
    headSha?: string | null;
    teamRosters?: Readonly<Record<string, readonly string[]>>;
    readOnlyToken?: boolean;
    archivedRepo?: boolean;
  }
  let {
    requestedReviewers,
    prAuthor = null,
    provider = null,
    forge = null,
    remoteUrl = null,
    gitlabApiBaseUrl = null,
    headSha = null,
    teamRosters,
    readOnlyToken = false,
    archivedRepo = false,
  }: Props = $props();

  const caps = $derived(
    getForgeReviewCapabilities({
      provider,
      forge,
      remoteUrl,
      gitlabApiBaseUrl,
      headSha,
      readOnlyToken,
      archivedRepo,
    }),
  );

  const preview = $derived(
    previewReviewerNotificationRecipients({
      requestedReviewers,
      prAuthor,
      teamRosters,
      headSha,
    }),
  );
</script>

{#if !caps.reviewRequestsAvailable}
  <div class="rrp-unavail" data-testid="pr-review-requests-unavailable">
    <Icon name="warning" size={14} />
    <div class="rrp-body">
      <div class="rrp-title">Review requests unavailable on this forge</div>
      <p class="rrp-text">{caps.unavailableReason}</p>
      {#if caps.fallbackGuidance}<p class="rrp-sub">{caps.fallbackGuidance}</p>{/if}
    </div>
  </div>
{:else if requestedReviewers.length > 0}
  <div class="rrp-box" data-testid="pr-reviewer-recipients-preview">
    <div class="rrp-head">
      <span class="rrp-label"><Icon name="bell" size={12} /> Notification preview</span>
      <span class="rrp-summary">{preview.summary}</span>
    </div>

    {#if preview.teamAliases.length > 0}
      <div class="rrp-teams">
        {#each preview.teamAliases as team (team.alias)}
          <div class="rrp-team-row">
            <span class="mono rrp-alias">{team.alias}</span>
            {#if !caps.teamReviewRequestsAvailable}
              <Badge tone="warn" label="Team aliases unsupported on {caps.provider}" />
            {:else if team.rosterUnknown}
              <Badge tone="info" label="Expands on forge" />
            {:else}
              <span class="rrp-members">→ {team.expandedMembers.length > 0 ? team.expandedMembers.join(', ') : 'No other members'}</span>
            {/if}
          </div>
        {/each}
      </div>
    {/if}

    {#if preview.uniqueIndividualRecipients.length > 0}
      <p class="rrp-list">
        Will notify {plural(preview.uniqueIndividualRecipients.length, 'recipient')}:
        <span class="mono">{preview.uniqueIndividualRecipients.join(', ')}</span>
      </p>
    {/if}
    {#if preview.excludedAuthorHandle}
      <p class="rrp-sub">PR author ({preview.excludedAuthorHandle}) is excluded from self-notifications.</p>
    {/if}
  </div>
{/if}

<style>
  .rrp-unavail,
  .rrp-box {
    display: flex;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .rrp-unavail {
    align-items: flex-start;
    border-color: var(--warning);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .rrp-box {
    flex-direction: column;
    gap: 6px;
  }
  .rrp-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .rrp-title {
    font-weight: 600;
    color: var(--text);
  }
  .rrp-text,
  .rrp-sub,
  .rrp-list {
    margin: 0;
    line-height: 1.4;
    color: var(--text-dim);
  }
  .rrp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 6px;
  }
  .rrp-label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-weight: 600;
    color: var(--text);
  }
  .rrp-summary {
    color: var(--text-dim);
  }
  .rrp-teams {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .rrp-team-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .rrp-alias {
    color: var(--text);
    font-weight: 500;
  }
  .rrp-members {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
