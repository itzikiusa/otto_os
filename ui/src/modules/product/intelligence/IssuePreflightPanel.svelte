<script lang="ts">
  // Jira / issue preflight panel:
  // OT-32.07 (cross-team blockers), OT-32.09 (formatting loss),
  // OT-32.10 (local status <-> remote transition mapping),
  // OT-32.11 (required transition fields), OT-32.25 (admin-setup-only readiness).
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import {
    analyzeExternalTeamDependencies,
    checkTransitionRequiredFields,
    evaluateAdminSetupOnly,
    previewJiraFormattingLossLocal,
    previewStoryFormatLossRemote,
    resolveStatusTransitionMapping,
  } from './issuePreflight';
  import type {
    FormattingLossPreview,
    IssueLinkRef,
    QuestionSnapshot,
    TransitionDescriptor,
  } from './types';

  interface Props {
    storyId?: string;
    storyKey: string;
    localStage: string;
    remoteStatus?: string;
    localDraftMd: string;
    remoteFixtureMd?: string | null;
    links?: IssueLinkRef[];
    transitions?: TransitionDescriptor[];
    currentFields?: Record<string, unknown>;
    openQuestions?: QuestionSnapshot[];
  }

  let {
    storyId = '',
    storyKey,
    localStage,
    remoteStatus = '',
    localDraftMd,
    remoteFixtureMd = null,
    links = [],
    transitions = [],
    currentFields = {},
    openQuestions = [],
  }: Props = $props();

  let expanded = $state(false);
  let selectedTransitionId = $state('');
  let remoteFormatPreview = $state<FormattingLossPreview | null>(null);
  let formatSeq = 0;

  $effect(() => {
    const sid = storyId;
    const md = localDraftMd;
    const rem = remoteFixtureMd ?? undefined;
    remoteFormatPreview = null;
    if (!sid || !md.trim()) return;
    const seq = ++formatSeq;
    void previewStoryFormatLossRemote(sid, md, rem)
      .then((res) => {
        if (seq === formatSeq) remoteFormatPreview = res;
      })
      .catch(() => {});
  });

  const localFormatPreview = $derived(previewJiraFormattingLossLocal(localDraftMd, remoteFixtureMd));
  const formatPreview = $derived(remoteFormatPreview ?? localFormatPreview);
  const externalDeps = $derived(analyzeExternalTeamDependencies(storyKey, links, localDraftMd, remoteFixtureMd));
  const hasRemoteStatus = $derived(remoteStatus.trim().length > 0);
  const statusMap = $derived(
    hasRemoteStatus
      ? resolveStatusTransitionMapping(localStage, remoteStatus, transitions)
      : null,
  );
  const activeTransition = $derived(
    transitions.find((t) => t.id === (selectedTransitionId || statusMap?.suggested_transition_id)) ?? transitions[0] ?? null,
  );
  const transitionCheck = $derived(
    activeTransition ? checkTransitionRequiredFields(activeTransition, currentFields) : null,
  );
  const adminReadiness = $derived(
    evaluateAdminSetupOnly(localDraftMd, remoteFixtureMd, openQuestions, links),
  );
</script>

<section class="ip-panel" aria-label="Issue publish and transition preflight">
  <button
    type="button"
    class="ip-toggle"
    aria-expanded={expanded}
    onclick={() => (expanded = !expanded)}
  >
    <span class="ip-row">
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={14} />
      <span class="ip-title">Jira preflight &amp; dependencies</span>
    </span>
    <span class="ip-row">
      {#if !formatPreview.safe_to_publish_lossless}
        <Badge tone="warn" label={plural(formatPreview.loss_count, 'format change')} />
      {:else}
        <Badge tone="ok" label="Lossless ADF" />
      {/if}
      {#if externalDeps.has_unresolved_external_blockers}
        <Badge tone="bad" label={plural(externalDeps.unresolved_other_team_count, 'team blocker')} />
      {/if}
      {#if adminReadiness.waiting_only_on_admin_setup}
        <Badge tone="info" label="Admin setup only" />
      {/if}
    </span>
  </button>

  {#if expanded}
    <div class="ip-body">
      <div class="ip-block">
        <div class="ip-row">
          <span class="ip-label">Jira formatting loss preview</span>
          <Badge
            tone={formatPreview.safe_to_publish_lossless ? 'ok' : 'warn'}
            label={formatPreview.safe_to_publish_lossless ? 'No loss detected' : plural(formatPreview.loss_count, 'degradation')}
          />
        </div>
        {#each formatPreview.losses as loss (loss.id)}
          <div class="ip-item">
            <div class="ip-meta">{loss.construct} · {loss.location} · {loss.severity}</div>
            <p class="ip-copy">{loss.what_changes}</p>
          </div>
        {/each}
      </div>

      <div class="ip-block">
        <div class="ip-row">
          <span class="ip-label">Status ↔ transition mapping</span>
          {#if statusMap}
            <Badge tone={statusMap.in_sync ? 'ok' : 'warn'} label={statusMap.in_sync ? 'In sync' : 'Drift detected'} />
          {:else}
            <Badge tone="neutral" variant="outline" label="Remote status unavailable" />
          {/if}
        </div>
        {#if statusMap}
          <p class="ip-copy">
            Local stage <strong>{statusMap.local_stage}</strong> · Remote status <strong>{statusMap.remote_status}</strong>
            {#if statusMap.suggested_transition_name}
              · Suggested transition: <strong>{statusMap.suggested_transition_name}</strong>
              {#if statusMap.suggested_transition_id} (#{statusMap.suggested_transition_id}){/if} (read-only preview)
            {/if}
          </p>
        {:else}
          <p class="ip-copy">
            Local stage <strong>{localStage}</strong> · Remote issue status and workflow transitions have not been loaded yet.
          </p>
        {/if}
      </div>

      {#if transitionCheck}
        <div class="ip-block">
          <div class="ip-row">
            <span class="ip-label">Required transition fields ({transitionCheck.transition_name})</span>
            <Badge
              tone={transitionCheck.ready_to_submit ? 'ok' : 'bad'}
              label={transitionCheck.ready_to_submit ? 'Ready' : plural(transitionCheck.missing_fields.length + transitionCheck.invalid_fields.length, 'field issue')}
            />
          </div>
          {#if transitions.length > 1}
            <select
              class="input"
              aria-label="Choose remote transition to preflight"
              bind:value={selectedTransitionId}
            >
              {#each transitions as tr (tr.id)}
                <option value={tr.id}>{tr.name} → {tr.to_status}</option>
              {/each}
            </select>
          {/if}
          {#each [...transitionCheck.missing_fields, ...transitionCheck.invalid_fields] as f (f.key)}
            <div class="ip-item ip-warn">
              <div class="ip-meta">{f.name} ({f.schema_type})</div>
              <p class="ip-copy">{f.reason}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if externalDeps.dependencies.length > 0}
        <div class="ip-block">
          <div class="ip-row">
            <span class="ip-label">Other-team ticket dependencies</span>
            <Badge
              tone={externalDeps.has_unresolved_external_blockers ? 'bad' : 'ok'}
              label={`${externalDeps.unresolved_other_team_count} unresolved`}
            />
          </div>
          {#each externalDeps.dependencies as dep (dep.ticket_key)}
            <div class="ip-item" class:ip-warn={dep.blocking}>
              <div class="ip-meta">{dep.ticket_key} ({dep.team_prefix}) · {dep.relation} · {dep.status}</div>
              <p class="ip-copy">{dep.summary}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if adminReadiness.admin_setup_steps.length > 0}
        <div class="ip-block">
          <div class="ip-row">
            <span class="ip-label">Administrative setup readiness</span>
            <Badge
              tone={adminReadiness.waiting_only_on_admin_setup ? 'info' : 'neutral'}
              label={adminReadiness.waiting_only_on_admin_setup ? 'Waiting only on admin setup' : 'Has other blockers'}
            />
          </div>
          <p class="ip-copy">{adminReadiness.summary}</p>
          {#each adminReadiness.admin_setup_steps as step (`${step.source}:${step.description}`)}
            <div class="ip-item">
              <div class="ip-meta">{step.category} · {step.source}</div>
              <p class="ip-copy">{step.description}</p>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</section>

<style>
  .ip-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    margin-block: var(--sp-4);
  }
  .ip-toggle {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-5);
    background: transparent;
    border: 0;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
  }
  .ip-toggle:hover {
    background: var(--hover);
  }
  .ip-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .ip-title,
  .ip-label {
    font-weight: 500;
    font-size: var(--fs-s);
  }
  .ip-body {
    border-top: 1px solid var(--border);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-5);
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .ip-block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .ip-item {
    padding-inline-start: var(--sp-4);
    border-inline-start: 2px solid var(--border-strong);
  }
  .ip-warn {
    border-inline-start-color: var(--danger);
  }
  .ip-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ip-copy {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
</style>
