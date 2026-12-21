<script lang="ts">
  // Cross-provider artifact provenance & substitution alert card (OT-25.03).
  // Shared by GitHub Actions (`github/GhaReads.svelte`) and Jenkins
  // (`jenkins/BuildPage.svelte`) inside their Artifacts tabs.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import {
    integrityMeta,
    type ArtifactProvenanceChain,
    type ProvenanceProvider,
  } from './ciAnalysisModel';

  interface Props {
    chain: ArtifactProvenanceChain;
  }

  let { chain }: Props = $props();

  const meta = $derived(integrityMeta(chain.integrity_status));
  const origin = $derived(chain.origin);

  function providerText(p: ProvenanceProvider): string {
    return p === 'github_actions' ? 'GitHub Actions' : 'Jenkins';
  }

  function hopLabel(rel: string): string {
    if (rel === 'origin') return 'Origin build';
    if (rel === 'promoted_match') return 'Promoted (digest match)';
    return 'Republished (digest match)';
  }
</script>

<div class="prov" data-testid="ci-artifact-provenance" data-integrity={chain.integrity_status}>
  <div class="prov-head">
    <Badge tone={meta.tone} label={meta.label} testid="ci-provenance-status" />
    {#if chain.canonical_digest}
      <button
        type="button"
        class="btn link small mono"
        onclick={() => void copyWithToast(chain.canonical_digest!, 'artifact digest')}
        title="Copy full digest {chain.canonical_digest}"
        data-testid="ci-provenance-digest"
      >
        {chain.canonical_digest.slice(0, 19)}…
      </button>
    {:else}
      <span class="prov-dim">No cryptographic digest recorded</span>
    {/if}
    {#if chain.providers_crossed.length > 1}
      <Badge
        tone="info"
        variant="outline"
        label={chain.providers_crossed.map(providerText).join(' → ')}
      />
    {/if}
  </div>

  {#if chain.substitutions.length > 0}
    <ul class="alerts" aria-label="Artifact integrity alerts" data-testid="ci-substitution-alerts">
      {#each chain.substitutions as alert, i (`${alert.provider}-${alert.repo_or_job}-${alert.run_number}-${i}`)}
        <li class="sub-alert" class:critical={alert.severity === 'critical'}>
          <Icon name={alert.severity === 'critical' ? 'x' : 'warning'} size={14} />
          <div class="sub-body">
            <strong dir="auto">{alert.kind === 'digest_mismatch' ? 'Substituted artifact detected' : 'Unverified same-name artifact'}</strong>
            <p dir="auto">{alert.summary}</p>
            {#if alert.expected_digest || alert.actual_digest}
              <div class="sub-digests mono">
                {#if alert.expected_digest}<span>Expected: {alert.expected_digest.slice(0, 23)}…</span>{/if}
                {#if alert.actual_digest}<span>Observed: {alert.actual_digest.slice(0, 23)}…</span>{/if}
              </div>
            {/if}
          </div>
        </li>
      {/each}
    </ul>
  {/if}

  <dl class="facts">
    <div class="fact">
      <dt>Origin</dt>
      <dd>
        <span>{providerText(origin.provider)}</span> ·
        <span class="mono" dir="ltr">{origin.repo_or_job} #{origin.run_number}</span>
      </dd>
    </div>
    <div class="fact">
      <dt>Source revision</dt>
      <dd>
        {#if origin.source_commit_sha}
          <button
            type="button"
            class="btn link small mono"
            onclick={() => void copyWithToast(origin.source_commit_sha!, 'commit SHA')}
            title="Copy source commit SHA {origin.source_commit_sha}"
          >
            {origin.source_commit_sha.slice(0, 10)}
          </button>
          {#if origin.source_branch}<span class="prov-dim">({origin.source_branch})</span>{/if}
        {:else}
          <span class="prov-dim">Unavailable</span>
        {/if}
      </dd>
    </div>
    <div class="fact">
      <dt>Test results</dt>
      <dd>
        {#if origin.test_results}
          <span class:ok={origin.test_results.failed === 0 && origin.test_results.total > 0} class:bad={origin.test_results.failed > 0}>
            {origin.test_results.passed} passed · {origin.test_results.failed} failed{origin.test_results.skipped ? ` · ${origin.test_results.skipped} skipped` : ''}
          </span>
        {:else}
          <span class="prov-dim">No test summary recorded</span>
        {/if}
      </dd>
    </div>
    {#if origin.build_inputs.length > 0}
      <div class="fact">
        <dt>Build inputs</dt>
        <dd class="inputs">
          {#each origin.build_inputs as inp (inp.name)}
            <span class="inp-item mono">{inp.name}={inp.redacted ? '••• (redacted)' : inp.value}</span>
          {/each}
        </dd>
      </div>
    {/if}
  </dl>

  {#if chain.hops.length > 1}
    <div class="chain" data-testid="ci-provenance-hops">
      <span class="chain-label">Promotion chain ({chain.hops.length} pipelines):</span>
      <ol class="hop-list">
        {#each chain.hops as hop, i (`${hop.provenance.provider}-${hop.provenance.repo_or_job}-${hop.provenance.run_id}-${i}`)}
          <li>
            <Badge tone={hop.relation === 'origin' ? 'info' : 'ok'} variant="outline" label={hopLabel(hop.relation)} />
            <span>{providerText(hop.provenance.provider)}</span>
            <span class="mono" dir="ltr">{hop.provenance.repo_or_job} #{hop.provenance.run_number}</span>
            {#if hop.provenance.source_commit_sha}
              <span class="prov-dim mono">@ {hop.provenance.source_commit_sha.slice(0, 8)}</span>
            {/if}
          </li>
        {/each}
      </ol>
    </div>
  {/if}
</div>

<style>
  .prov {
    margin-block: 4px 8px;
    margin-inline: 16px;
    padding-block: 8px;
    padding-inline: 12px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .prov-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .prov-dim {
    color: var(--text-dim);
  }
  .alerts {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .sub-alert {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    border: 1px solid var(--warning);
    background: var(--warning-soft);
    color: var(--text);
  }
  .sub-alert.critical {
    border-color: var(--danger);
    background: var(--danger-soft);
  }
  .sub-alert :global(svg) {
    flex: none;
    margin-block-start: 2px;
    color: var(--warning);
  }
  .sub-alert.critical :global(svg) {
    color: var(--danger);
  }
  .sub-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .sub-body strong {
    font-weight: 600;
  }
  .sub-body p {
    margin: 0;
    line-height: 1.4;
  }
  .sub-digests {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    color: var(--text-dim);
  }
  .facts {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 6px 12px;
  }
  .fact {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .fact dt {
    color: var(--text-dim);
    font-weight: 500;
  }
  .fact dd {
    margin: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    color: var(--text);
  }
  .ok {
    color: var(--success);
  }
  .bad {
    color: var(--danger);
  }
  .inputs {
    gap: 4px 8px;
  }
  .inp-item {
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .chain {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block-start: 6px;
    border-block-start: 1px solid var(--separator);
  }
  .chain-label {
    font-weight: 600;
    color: var(--text);
  }
  .hop-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .hop-list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
