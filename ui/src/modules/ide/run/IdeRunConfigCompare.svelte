<script lang="ts">
  // Run configuration inspector & pre-launch checks (OT-17.04, OT-17.05, OT-17.06, OT-17.25):
  // - Inherited environment overrides with secret values always masked
  // - Field-by-field comparison between two run configurations
  // - Stale debug port warning with suggested free port
  // - Remote SSH target vs local-only runner incompatibility explanation
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import {
    compareRunConfigs,
    detectStalePortBeforeLaunch,
    explainRemoteLocalRunnerIncompatibility,
    resolveInheritedEnvOverrides,
    type EnvVarEntryLike,
    type PortOccupant,
    type RunConfigLike,
  } from '../ideRunDebugEnv';

  interface Props {
    primaryConfig: RunConfigLike;
    secondaryConfig?: RunConfigLike | null;
    projectEnvVars?: readonly EnvVarEntryLike[];
    shellEnv?: Readonly<Record<string, string>>;
    dotenvVars?: Readonly<Record<string, string>>;
    target?: { kind: 'local' | 'ssh'; root: string };
    launchPort?: number | null;
    portOccupants?: readonly PortOccupant[];
    onreassignport?: (port: number) => void;
  }

  let {
    primaryConfig,
    secondaryConfig = null,
    projectEnvVars = [],
    shellEnv = {},
    dotenvVars = {},
    target = { kind: 'local', root: '.' },
    launchPort = null,
    portOccupants = [],
    onreassignport,
  }: Props = $props();

  let onlyOverriddenEnv = $state(false);

  const envPreview = $derived(
    resolveInheritedEnvOverrides(primaryConfig, projectEnvVars, shellEnv, dotenvVars),
  );

  const visibleEnvRows = $derived(
    onlyOverriddenEnv
      ? envPreview.rows.filter((r) => r.overriddenLayers.length > 0)
      : envPreview.rows,
  );

  const secretKeySet = $derived(
    new Set(projectEnvVars.filter((v) => v.secret).map((v) => v.key)),
  );

  const comparison = $derived(
    secondaryConfig ? compareRunConfigs(primaryConfig, secondaryConfig, secretKeySet) : null,
  );

  const portDiagnosis = $derived(
    detectStalePortBeforeLaunch(
      primaryConfig.id,
      { attach_port: launchPort, args: primaryConfig.args ?? [] },
      portOccupants,
    ),
  );

  const remoteCheck = $derived(
    explainRemoteLocalRunnerIncompatibility(target, primaryConfig),
  );
</script>

<section class="rcc-root" aria-label="Run configuration diagnostics" data-testid="ide-run-config-compare">
  {#if remoteCheck.incompatible}
    <div class="rcc-banner rcc-warn" data-testid="ide-remote-runner-incompat">
      <div class="rcc-banner-head">
        <Icon name="server" size={14} />
        <span class="rcc-title">{remoteCheck.headline}</span>
        <Badge tone="warn" label="Local-only runner" />
      </div>
      <p class="rcc-copy">{remoteCheck.explanation}</p>
      {#if remoteCheck.alternatives.length > 0}
        <ul class="rcc-list">
          {#each remoteCheck.alternatives as alt (alt)}
            <li>{alt}</li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}

  {#if portDiagnosis?.blocksLaunch}
    <div class="rcc-banner rcc-danger" data-testid="ide-stale-port-warning">
      <div class="rcc-banner-head">
        <Icon name="plug" size={14} />
        <span class="rcc-title">Port {portDiagnosis.port} is already occupied</span>
        <Badge
          tone="bad"
          label={portDiagnosis.status === 'occupied_stale_session' ? 'Stale debug port' : 'Port in use'}
        />
      </div>
      <p class="rcc-copy">{portDiagnosis.remediation}</p>
      {#if portDiagnosis.suggestedFreePort != null && onreassignport}
        <div class="rcc-actions">
          <button
            type="button"
            class="btn small"
            onclick={() => onreassignport(portDiagnosis.suggestedFreePort!)}
            data-testid="ide-stale-port-reassign"
          >
            Use port {portDiagnosis.suggestedFreePort}
          </button>
        </div>
      {/if}
    </div>
  {/if}

  <div class="rcc-panel" data-testid="ide-inherited-env-section">
    <div class="rcc-head">
      <div class="rcc-head-title">
        <Icon name="key" size={14} />
        <span class="rcc-title">Inherited environment — {envPreview.configName}</span>
        <Badge tone="neutral" variant="outline" label={plural(envPreview.totalKeys, 'key')} />
        {#if envPreview.overriddenCount > 0}
          <Badge tone="info" variant="outline" label={`${envPreview.overriddenCount} overridden`} />
        {/if}
        {#if envPreview.secretCount > 0}
          <Badge tone="warn" variant="outline" label={`${envPreview.secretCount} masked`} />
        {/if}
      </div>
      <label class="rcc-toggle">
        <input type="checkbox" bind:checked={onlyOverriddenEnv} />
        <span>Overridden only</span>
      </label>
    </div>

    {#if visibleEnvRows.length === 0}
      <EmptyState
        headingLevel={3}
        icon="key"
        title="No environment entries"
        body="Add project or run-configuration environment overrides to inspect their precedence."
      />
    {:else}
      <div class="rcc-table" role="list">
        {#each visibleEnvRows as row (row.key)}
          <div class="rcc-row" role="listitem" data-testid="ide-env-override-row">
            <span class="rcc-key mono" dir="ltr">{row.key}</span>
            <span class="rcc-val mono" class:is-secret={row.isSecret} dir="ltr">{row.displayValue}</span>
            <div class="rcc-meta">
              <Badge tone={row.isSecret ? 'warn' : 'info'} variant="outline" label={row.effectiveLayer} />
              {#if row.overriddenLayers.length > 0}
                <span class="rcc-dim">overrides {row.overriddenLayers.join(' → ')}</span>
              {/if}
            </div>
          </div>
        {/each}
      </div>
    {/if}
  </div>

  {#if comparison}
    <div class="rcc-panel" data-testid="ide-config-diff-section">
      <div class="rcc-head">
        <div class="rcc-head-title">
          <Icon name="columns" size={14} />
          <span class="rcc-title">Compare {comparison.leftName} vs {comparison.rightName}</span>
          <Badge
            tone={comparison.identical ? 'ok' : 'info'}
            label={comparison.identical ? 'Identical' : plural(comparison.changedFields.length, 'field diff')}
          />
        </div>
      </div>

      {#if comparison.changedFields.length === 0 && comparison.envDiffs.every((d) => d.kind === 'unchanged')}
        <p class="rcc-copy rcc-dim">Both run configurations match field for field.</p>
      {:else}
        <div class="rcc-table" role="list">
          {#each comparison.changedFields as diff (diff.field)}
            <div class="rcc-diff-row" role="listitem" data-testid="ide-config-field-diff">
              <span class="rcc-key mono" dir="ltr">{diff.field}</span>
              <span class="rcc-side mono" dir="ltr">{diff.leftValue || '—'}</span>
              <span class="rcc-side mono rcc-right" dir="ltr">{diff.rightValue || '—'}</span>
            </div>
          {/each}
          {#each comparison.envDiffs.filter((d) => d.kind !== 'unchanged') as ed (ed.key)}
            <div class="rcc-diff-row" role="listitem" data-testid="ide-config-env-diff">
              <span class="rcc-key mono" dir="ltr">env.{ed.key}</span>
              <span class="rcc-side mono" dir="ltr">{ed.leftDisplay ?? '—'}</span>
              <span class="rcc-side mono rcc-right" dir="ltr">{ed.rightDisplay ?? '—'}</span>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
</section>

<style>
  .rcc-root { display: flex; flex-direction: column; gap: 10px; }
  .rcc-banner { display: flex; flex-direction: column; gap: 6px; padding: 10px 12px; border-radius: var(--radius-m); border: 1px solid var(--border); }
  .rcc-warn { background: var(--warning-soft); border-color: var(--warning); }
  .rcc-danger { background: var(--danger-soft); border-color: var(--danger); }
  .rcc-banner-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; color: var(--text); }
  .rcc-panel { display: flex; flex-direction: column; gap: 8px; padding: 10px 12px; border-radius: var(--radius-m); border: 1px solid var(--border); background: var(--surface-2); }
  .rcc-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
  .rcc-head-title { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .rcc-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .rcc-toggle { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .rcc-copy { margin: 0; font-size: var(--fs-xs); color: var(--text); }
  .rcc-dim { font-size: var(--fs-xs); color: var(--text-dim); }
  .rcc-list { margin: 0; padding-inline-start: 18px; font-size: var(--fs-xs); color: var(--text); display: flex; flex-direction: column; gap: 4px; }
  .rcc-actions { display: flex; gap: 6px; flex-wrap: wrap; }
  .rcc-table { display: flex; flex-direction: column; gap: 4px; }
  .rcc-row { display: grid; grid-template-columns: minmax(120px, 1fr) minmax(120px, 1.4fr) auto; align-items: center; gap: 8px; padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface); }
  .rcc-diff-row { display: grid; grid-template-columns: minmax(110px, 0.9fr) minmax(120px, 1fr) minmax(120px, 1fr); align-items: center; gap: 8px; padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface); }
  .rcc-key { font-size: var(--fs-xs); color: var(--accent-text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .rcc-val, .rcc-side { font-size: var(--fs-xs); color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .rcc-val.is-secret { color: var(--warning); font-style: italic; }
  .rcc-right { color: var(--accent-text); }
  .rcc-meta { display: flex; align-items: center; gap: 6px; justify-content: flex-end; }
</style>
