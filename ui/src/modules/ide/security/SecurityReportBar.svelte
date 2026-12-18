<script lang="ts">
  import { getDateTimeFormat } from '../../../lib/intlCache';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import type { Snippet } from 'svelte';
  import type { ProjectScans, SecurityScanSummary } from '../../../lib/api/types';

  let { overview, selected, when, active, multiRoot, nextCount, onSelect, children }: {
    overview: ProjectScans | null;
    selected: string;
    when: (date: string) => string;
    active: boolean;
    multiRoot: boolean;
    nextCount: number | null;
    onSelect: (id: string) => void;
    children: Snippet;
  } = $props();

  const current = $derived(overview?.scans.find(scan => scan.id === selected));
  const date = getDateTimeFormat(undefined, { month: 'short', day: 'numeric', year: '2-digit', hour: 'numeric', minute: '2-digit' });
  let optionsOpen = $state(false);
  let lastEmpty: boolean | null = null;
  $effect(() => {
    const empty = !overview?.scans.length;
    if (empty !== lastEmpty) {
      lastEmpty = empty;
      optionsOpen = empty;
    }
  });

  function reportDate(value: string, compact = false) {
    const ms = Date.parse(value);
    if (!Number.isFinite(ms)) return 'Date unavailable';
    return compact ? date.format(ms) : when(value);
  }

  function reportLabel(scan: SecurityScanSummary) {
    const mode = scan.engines.some(run => run.name === 'nuclei') ? 'active'
      : scan.engines.some(run => run.name === 'owasp-zap') ? 'OWASP ZAP' : '';
    const count = scan.status === 'completed' ? `${scan.count} ${scan.count === 1 ? 'finding' : 'findings'}` : scan.status;
    const trigger = scan.trigger === 'manual' ? '' : scan.trigger === 'scheduled' ? 'scheduled' : 'Trigger unavailable';
    return [reportDate(scan.created_at), trigger, mode, count].filter(Boolean).join(' · ');
  }

  const installedEngines = $derived.by(() => {
    if (!overview) return [] as Array<{ name: string; version: string; updated_at: string }>;
    const raw: Array<[string, ProjectScans['engine'] | undefined]> = [['Trivy', overview.engine], ['Opengrep', overview.opengrep], ['gosec', overview.gosec], ['Gitleaks', overview.gitleaks], ['govulncheck', overview.govulncheck], ['Nuclei', overview.nuclei], ['OWASP ZAP', overview.zap]];
    return raw.filter((e): e is [string, NonNullable<ProjectScans['engine']>] => typeof e[1] === 'object' && e[1] !== null).map(([name, meta]) => ({ name, version: meta.version, updated_at: meta.updated_at }));
  });
</script>

<div class="report-bar">
  {#if overview?.scans.length}
    <label>
      <span class="report-label">Report</span>
      {#if current}<span class="compact">{reportDate(current.created_at, true)} <Icon name="chevronDown" size={12} /></span>{/if}
      <select aria-label="Report" title={current ? reportLabel(current) : 'Report'} value={selected} onchange={(event) => onSelect(event.currentTarget.value)}>
        {#each overview.scans as scan (scan.id)}
          <option value={scan.id}>{reportLabel(scan)}</option>
        {/each}
      </select>
    </label>
  {/if}
  {#if installedEngines.length || (!active && multiRoot)}
    <details bind:open={optionsOpen}>
      <summary>
        {active ? 'Scanners' : 'Scan options'}{!active && nextCount != null ? ` · ${plural(nextCount, 'repo')} selected` : ''}
      </summary>
      <div class="options">
        {@render children()}
        {#if installedEngines.length}
          <strong>Installed scanners</strong>
          <div class="engines">
            {#each installedEngines as eng (eng.name)}
              <span>{eng.name} {eng.version?.trim() || 'Version unavailable'} · {Number.isFinite(Date.parse(eng.updated_at)) ? `updated ${when(eng.updated_at)}` : 'Update time unavailable'}</span>
            {/each}
          </div>
        {/if}
      </div>
    </details>
  {/if}
</div>

<style>
  .report-bar { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-4); font-size: var(--fs-s); }
  label { display: flex; align-items: center; gap: var(--sp-4); color: var(--text-dim); flex: 1 1 160px; min-inline-size: 0; }
  select { min-inline-size: 0; max-inline-size: 100%; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); padding: var(--sp-3) var(--sp-4); font-size: var(--fs-s); }
  details { min-inline-size: 0; }
  details[open] { flex-basis: 100%; }
  summary { cursor: pointer; padding-block: var(--sp-3); }
  .options { display: grid; gap: var(--sp-4); padding-block: var(--sp-4); }
  .engines { display: flex; flex-wrap: wrap; gap: var(--sp-4) var(--sp-6); color: var(--text-dim); overflow-wrap: anywhere; }
  .compact { display: none; }
  @container security (max-width: 520px) {
    .report-label { display: none; }
    label { position: relative; }
    .compact { display: inline-flex; align-items: center; gap: var(--sp-3); color: var(--text); padding: var(--sp-4); pointer-events: none; overflow-wrap: anywhere; }
    select { min-block-size: 36px; flex: 1; }
    .compact + select { position: absolute; inset: 0; inline-size: 100%; block-size: 100%; appearance: none; color: transparent; background: transparent; }
    option { color: var(--text); background: var(--surface); }
    summary { padding-block: var(--sp-5); }
  }
</style>
