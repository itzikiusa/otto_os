<script lang="ts">
  import type { RepoRule } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import { plural } from '../../../lib/plural';
  import type { AnchoredFindingRecord } from '../reviewFindingsModel';
  import {
    detectContradictoryRules,
    previewRepoRuleAdoption,
    type BranchTrackedFinding,
    type RepoRuleDirective,
    type RepoRuleSpec,
    type RiskExpiryReport,
  } from '../reviewGovernance';
  import { mapApiRepoRuleToSpec } from '../reviewAnalytics';
  import type { WorkbenchMeta } from './evidence';

  export interface BranchUnavailableNotice {
    source_branch: string | null;
    detail?: string | null;
  }

  interface Props {
    active: boolean;
    anchoredFindings: readonly AnchoredFindingRecord[];
    diffPaths: readonly string[];
    repoRules: readonly RepoRule[];
    orphanedFindings: readonly BranchTrackedFinding[];
    branchStateUnavailable: BranchUnavailableNotice | null;
    riskEligibleFindings: readonly AnchoredFindingRecord[];
    riskExpiryReport: RiskExpiryReport;
    applyingExpiries: boolean;
    checkDate: string;
    upcomingPathsText: string;
    meta: WorkbenchMeta;
    persistMeta: (next: WorkbenchMeta) => void;
    setRiskDate: (findingId: string, date: string) => void;
    applyExpiredRisks: () => Promise<void>;
    readOnly: boolean;
  }

  let {
    active,
    anchoredFindings,
    diffPaths,
    repoRules,
    orphanedFindings,
    branchStateUnavailable,
    riskEligibleFindings,
    riskExpiryReport,
    applyingExpiries,
    checkDate = $bindable(),
    upcomingPathsText = $bindable(),
    meta,
    persistMeta,
    setRiskDate,
    applyExpiredRisks,
    readOnly,
  }: Props = $props();

  let ruleGlob = $state('**/*');
  let ruleKeyword = $state('');
  let ruleDirective: RepoRuleDirective = $state('flag');

  const effectiveUpcomingPaths = $derived.by((): string[] => {
    const manual = upcomingPathsText
      .split(/[\n,]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (manual.length > 0) return manual;
    if (diffPaths.length > 0) return [...diffPaths];
    return [];
  });

  const candidateRule = $derived<RepoRuleSpec>({
    rule_id: 'preview-candidate',
    name: 'Candidate review rule',
    path_globs: ruleGlob.trim() ? [ruleGlob.trim()] : [],
    keywords: ruleKeyword.trim() ? [ruleKeyword.trim()] : [],
    directive: ruleDirective,
    description: 'Preview rule before adoption',
  });

  const rulePreview = $derived(
    previewRepoRuleAdoption(candidateRule, anchoredFindings, effectiveUpcomingPaths),
  );

  // Compare ONLY against real enabled repository rules (OT-15.14).
  const existingRuleSpecs = $derived(
    repoRules.filter((r) => r.enabled).map(mapApiRepoRuleToSpec),
  );

  const ruleContradictions = $derived.by(() => {
    if (existingRuleSpecs.length === 0) return [];
    const samples = anchoredFindings.slice(0, 10).map((f) => ({
      path: f.path,
      category: f.lens,
      snippet: `${f.trigger_condition} ${f.title} ${f.body.slice(0, 160)}`,
    }));
    return detectContradictoryRules([candidateRule, ...existingRuleSpecs], samples);
  });
</script>

{#if active}
  <div class="wb-body" role="tabpanel" id="finding-wb-panel-governance" aria-labelledby="finding-wb-tab-governance">
    <!-- OT-15.11: Orphaned source branch findings (distinct from unavailable remote state) -->
    {#if orphanedFindings.length > 0}
      <div class="wb-row wb-warn-box" data-testid="wb-orphaned-branches">
        <div class="wb-row-head">
          <strong class="wb-title">Orphaned branch findings ({orphanedFindings.length})</strong>
          <Badge tone="warn" label="Source branch deleted" />
        </div>
        {#each orphanedFindings as item (item.finding.id)}
          <div class="wb-meta">
            <span class="mono">{item.finding.path}:{item.finding.line}</span>
            <span>Branch <code>{item.source_branch}</code> disappeared · rev <code>{item.preserved_revision.slice(0, 8)}</code></span>
            <Badge label={item.finding.decision} />
          </div>
        {/each}
      </div>
    {:else if branchStateUnavailable}
      <div class="wb-row" data-testid="wb-branch-unavailable">
        <div class="wb-row-head">
          <strong class="wb-title">Remote source branch status unavailable</strong>
          <Badge tone="neutral" label="Remote unreachable" />
        </div>
        <div class="wb-meta">
          <span>Couldn’t confirm whether <code>{branchStateUnavailable.source_branch}</code> still exists on the PR source repository.</span>
        </div>
      </div>
    {/if}

    <!-- OT-15.13 & OT-15.14: Rule adoption preview (future paths) & real repo-rule contradictions -->
    <div class="wb-row">
      <div class="wb-row-head">
        <strong class="wb-title">Repository rule preview & contradiction check</strong>
        <span class="wb-dim">{existingRuleSpecs.length} active repo rules loaded</span>
      </div>
      <div class="wb-form">
        <input
          class="input wb-field"
          type="text"
          dir="ltr"
          aria-label="Candidate rule path glob"
          placeholder="Path glob (e.g. src/auth/**)"
          bind:value={ruleGlob}
        />
        <input
          class="input wb-field"
          type="text"
          dir="auto"
          aria-label="Candidate rule keyword"
          placeholder="Keyword (e.g. unwrap)"
          bind:value={ruleKeyword}
        />
        <select class="input wb-select" aria-label="Candidate rule directive" bind:value={ruleDirective}>
          <option value="flag">Flag</option>
          <option value="block">Block</option>
          <option value="downgrade">Downgrade</option>
          <option value="suppress">Suppress</option>
        </select>
      </div>
      <div class="wb-form">
        <input
          class="input wb-field"
          type="text"
          dir="ltr"
          aria-label="Upcoming future review paths"
          placeholder="Upcoming paths to preview (comma-separated, e.g. src/pay/charge.ts, src/auth/jwt.rs)"
          bind:value={upcomingPathsText}
          onblur={() => persistMeta({ ...meta, upcomingPathsInput: upcomingPathsText })}
        />
      </div>
      <div class="wb-meta">
        <Badge
          tone={rulePreview.noise_risk === 'high' ? 'bad' : 'info'}
          label={`History: ${rulePreview.matched_findings.length} matched (${rulePreview.match_rate_pct}%)`}
        />
        <Badge
          tone="info"
          label={`Future scope: ${plural(rulePreview.affected_future_paths.length, 'path')}`}
        />
        {#if ruleContradictions.length > 0}
          <Badge tone="bad" label={plural(ruleContradictions.length, 'rule contradiction')} />
        {:else}
          <Badge tone="ok" label="No rule contradictions" />
        {/if}
      </div>
      {#if rulePreview.affected_future_paths.length > 0}
        <div class="wb-meta">
          <span>Affected upcoming paths:</span>
          {#each rulePreview.affected_future_paths.slice(0, 8) as p (p)}
            <code class="wb-chip">{p}</code>
          {/each}
        </div>
      {/if}
      {#if rulePreview.matched_findings.length > 0}
        <div class="wb-list-compact">
          {#each rulePreview.matched_findings.slice(0, 5) as mf (mf.finding_id)}
            <div class="wb-meta">
              <span class="mono">{mf.path}:{mf.line}</span>
              <span>{mf.projected_effect}</span>
            </div>
          {/each}
        </div>
      {/if}
      {#if ruleContradictions.length > 0}
        <div class="wb-list-compact">
          {#each ruleContradictions as con (`${con.rule_a_id}:${con.rule_b_id}`)}
            <div class="wb-warn-line">
              <strong>{con.reason}</strong>
              {#each con.examples.slice(0, 2) as ex (ex.path + ex.snippet)}
                <div class="wb-meta">
                  <span class="mono">{ex.path}</span>
                  <span>“{ex.snippet}” → {ex.rule_a_effect} vs {ex.rule_b_effect}</span>
                </div>
              {/each}
            </div>
          {/each}
        </div>
      {/if}
    </div>

    <!-- OT-15.12: Accepted risk expiry dates & due transition application -->
    <div class="wb-row">
      <div class="wb-row-head">
        <strong class="wb-title">Accepted risk review dates</strong>
        <input
          class="input wb-date"
          type="date"
          aria-label="Accepted risk check date"
          bind:value={checkDate}
        />
        <Badge
          tone={riskExpiryReport.expired_count > 0 ? 'warn' : 'ok'}
          label={`${riskExpiryReport.expired_count} due`}
        />
        {#if riskExpiryReport.expired_count > 0 && !readOnly}
          <button
            class="btn small"
            disabled={applyingExpiries}
            onclick={() => void applyExpiredRisks()}
          >
            {applyingExpiries ? 'Reopening…' : `Reopen ${riskExpiryReport.expired_count} due`}
          </button>
        {/if}
      </div>
      {#if riskEligibleFindings.length === 0}
        <p class="wb-dim">No waived or accepted findings to schedule risk review dates for.</p>
      {:else}
        {#each riskEligibleFindings as f (f.id)}
          {@const savedDate = meta.riskDates?.[f.id] ?? ''}
          {@const dueRec = riskExpiryReport.records.find((r) => r.finding.id === f.id)}
          <div class="wb-meta">
            <span class="wb-title">{f.title}</span>
            <Badge label={f.decision} />
            <input
              class="input wb-date"
              type="date"
              aria-label={`Risk review date for ${f.title}`}
              value={savedDate}
              disabled={readOnly}
              onchange={(e) => setRiskDate(f.id, (e.currentTarget as HTMLInputElement).value)}
            />
            {#if dueRec?.expired}
              <Badge tone="warn" label="Due — reopen" />
            {:else if savedDate}
              <Badge tone="ok" label={`Review ${savedDate}`} />
            {:else}
              <span class="wb-dim">No review date</span>
            {/if}
          </div>
        {/each}
      {/if}
    </div>
  </div>
{/if}
