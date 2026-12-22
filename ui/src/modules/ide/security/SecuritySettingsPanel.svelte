<script lang="ts">
  import { getNumberFormat } from '../../../lib/intlCache';
  import { plural } from '../../../lib/plural';
  import ReportControlsGuide from './ReportControlsGuide.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import SearchSelect from '../../../lib/pick/SearchSelect.svelte';
  import type {
    PassiveAuditCandidate,
    PassiveAuditTarget,
    ProjectPassiveAudit,
    ScanSettings,
    SecurityCheck,
    SecurityEngineVersion,
    SecuritySchedule,
    SecurityVerifierCatalog,
  } from '../../../lib/api/types';
  import { repoDisplayName } from './securityViewModel';
  import SecurityEdgePosturePanel from './SecurityEdgePosturePanel.svelte';

  interface RunConfigLite {
    id: string;
    name: string;
  }

  const CATALOG_NUM_FMT = getNumberFormat();

  const checkLabels: [SecurityCheck, string][] = [
    ['vulnerability', 'Dependencies'], ['secret', 'Secrets'], ['misconfiguration', 'Misconfiguration'],
    ['license', 'Licenses'], ['sast', 'Source analysis'],
  ];

  interface Props {
    base: string;
    settings: ScanSettings;
    roots: string[];
    excludes: string;
    cron: string;
    timezone: string;
    schedulePreview: SecuritySchedule | null;
    acting: boolean;
    active: boolean;
    passive: ProjectPassiveAudit | null;
    passiveConfig: string;
    passiveScheduled: boolean;
    passiveError: string;
    passiveLoading: boolean;
    passiveCandidate: PassiveAuditCandidate | undefined;
    confirmedHere: PassiveAuditTarget | null;
    scheduledActiveOn: boolean;
    scheduledActiveLine: string;
    editingUrl: boolean;
    auditTarget: RunConfigLite | undefined;
    runConfigs: readonly RunConfigLite[];
    auditUrl: string;
    auditError: string;
    zapVersion: SecurityEngineVersion | null;
    verifierCatalog?: SecurityVerifierCatalog | null;
    when: (date: string, timeZone?: string) => string;
    onChangeCheck: (check: SecurityCheck, checked: boolean) => void;
    onPreviewSchedule: () => void;
    onSaveSettings: (event: SubmitEvent) => void;
    onRefreshPassive: () => void;
    onEditAuditUrl: () => void;
    onCancelEditAuditUrl: () => void;
    onSaveAuditUrl: () => void;
    onAuditConfigChange: (id: string) => void;
    onConfirmPassive: () => void;
    onRunPassive: () => void;
    onRunActiveDast: () => void;
    onRunOwaspZap: () => void;
    onRevokePassive: () => void;
    onToggleScheduledActive: (input: HTMLInputElement) => void;
    onEdgeAuditDone: (scanId: string) => Promise<void>;
  }

  let {
    base,
    settings = $bindable(),
    roots,
    excludes = $bindable(),
    cron = $bindable(),
    timezone = $bindable(),
    schedulePreview,
    acting,
    active,
    passive,
    passiveConfig = $bindable(),
    passiveScheduled = $bindable(),
    passiveError,
    passiveLoading,
    passiveCandidate,
    confirmedHere,
    scheduledActiveOn,
    scheduledActiveLine,
    editingUrl,
    auditTarget,
    runConfigs,
    auditUrl = $bindable(),
    auditError,
    zapVersion,
    verifierCatalog = null,
    when,
    onChangeCheck,
    onPreviewSchedule,
    onSaveSettings,
    onRefreshPassive,
    onEditAuditUrl,
    onCancelEditAuditUrl,
    onSaveAuditUrl,
    onAuditConfigChange,
    onConfirmPassive,
    onRunPassive,
    onRunActiveDast,
    onRunOwaspZap,
    onRevokePassive,
    onToggleScheduledActive,
    onEdgeAuditDone,
  }: Props = $props();

  let selectedExcludeRoot = $state('');

  $effect(() => {
    if (roots.length > 0 && (!selectedExcludeRoot || !roots.includes(selectedExcludeRoot))) {
      selectedExcludeRoot = roots[0];
    }
  });

  const excludedSet = $derived(new Set(settings.excluded_roots ?? []));
  const includedCount = $derived(roots.filter((r) => !excludedSet.has(r)).length);
  const includeTests = $derived(settings.include_tests !== false);
  const currentRootExcludesText = $derived(
    selectedExcludeRoot ? (settings.root_excludes?.[selectedExcludeRoot] ?? []).join('\n') : '',
  );

  function toggleRootIncluded(root: string, included: boolean): void {
    const next = new Set(settings.excluded_roots ?? []);
    if (included) next.delete(root);
    else next.add(root);
    settings.excluded_roots = [...next];
  }

  function selectAllRoots(): void {
    settings.excluded_roots = [];
  }

  function clearAllRoots(): void {
    settings.excluded_roots = [...roots];
  }

  function updateRootExcludes(raw: string): void {
    if (!selectedExcludeRoot) return;
    const lines = raw.split('\n').map((line) => line.trim()).filter(Boolean);
    const next = { ...(settings.root_excludes ?? {}) };
    if (lines.length) next[selectedExcludeRoot] = lines;
    else delete next[selectedExcludeRoot];
    settings.root_excludes = next;
  }

  function rootExcludeRuleCount(root: string): number {
    return settings.root_excludes?.[root]?.length ?? 0;
  }
</script>

<div class="sec-settings-stack" data-testid="security-settings-panel" data-security-panel="settings">
  <form class="sec-settings-form" onsubmit={onSaveSettings}>
    <details class="sec-settings-card" open>
      <summary class="sec-settings-summary">
        <span><span class="sec-chevron"><Icon name="chevronRight" size={12} /></span>Scope &amp; exclusions</span>
        <span class="sec-muted">
          {settings.checks.length} checks{roots.length > 1 ? ` · ${includedCount}/${roots.length} repos` : ''}
        </span>
      </summary>
      <div class="sec-settings-body">
        <fieldset class="sec-fieldset">
          <legend>Checks</legend>
          <ReportControlsGuide />
          <div class="sec-checks">
            {#each checkLabels as [check, label] (check)}
              <label class="sec-check-item">
                <input
                  type="checkbox"
                  checked={settings.checks.includes(check)}
                  onchange={(event) => onChangeCheck(check, event.currentTarget.checked)}
                />
                <span>{label}</span>
              </label>
            {/each}
          </div>
        </fieldset>

        <label class="sec-toggle-row">
          <input
            type="checkbox"
            checked={includeTests}
            onchange={(event) => { settings.include_tests = event.currentTarget.checked; }}
          />
          <span>
            <span class="sec-toggle-title">Include test files</span>
            <span class="sec-muted sec-toggle-caption">
              *_test.go, *.test.*, *.spec.*, __tests__/, test/, tests/, testdata/, mocks/
            </span>
          </span>
        </label>

        {#if roots.length > 1}
          <fieldset class="sec-fieldset">
            <legend>Repositories to scan ({includedCount} of {roots.length} active)</legend>
            <div class="sec-repo-actions">
              <button type="button" class="btn small ghost" onclick={selectAllRoots} disabled={acting}>Select all</button>
              <button type="button" class="btn small ghost" onclick={clearAllRoots} disabled={acting}>None</button>
            </div>
            <div class="sec-repo-grid">
              {#each roots as root (root)}
                <label class="sec-check-item" title={root}>
                  <input
                    type="checkbox"
                    checked={!excludedSet.has(root)}
                    onchange={(event) => toggleRootIncluded(root, event.currentTarget.checked)}
                  />
                  <span class="sec-repo-label">{repoDisplayName(root)}</span>
                </label>
              {/each}
            </div>
          </fieldset>
        {/if}

        <label class="sec-field">
          <span>Excluded paths{roots.length > 1 ? ' in every repository' : ''}</span>
          <textarea
            class="grow mono"
            style:--min-rows={8}
            style:--max-rows={20}
            dir="ltr"
            spellcheck="false"
            aria-describedby="sec-excludes-hint"
            data-testid="security-excludes"
            placeholder={'vendor/**\n**/generated/**\n**/*.pb.go'}
            bind:value={excludes}
          ></textarea>
          <span class="sec-muted" id="sec-excludes-hint">One glob per line, relative to the repository root. Matching files are skipped by every check.</span>
        </label>

        {#if roots.length > 1}
          <div class="sec-per-repo-box">
            <div class="sec-field">
              <label for="sec-exclude-repo">Also exclude in one repository</label>
              <SearchSelect
                id="sec-exclude-repo"
                noun="repositories"
                missing="not in this project"
                value={selectedExcludeRoot}
                options={roots.map((root) => {
                  const n = rootExcludeRuleCount(root);
                  return { value: root, label: `${repoDisplayName(root)}${n ? ` (${plural(n, 'rule')})` : ''}` };
                })}
                onchange={(root) => (selectedExcludeRoot = root)}
              />
            </div>
            <label class="sec-field">
              <span>Excluded paths in {repoDisplayName(selectedExcludeRoot)}, one glob per line</span>
              <textarea
                class="grow mono"
                style:--min-rows={8}
                style:--max-rows={20}
                dir="ltr"
                spellcheck="false"
                data-testid="security-repo-excludes"
                placeholder={'testdata/**\nweb/dist/**'}
                value={currentRootExcludesText}
                oninput={(event) => updateRootExcludes(event.currentTarget.value)}
              ></textarea>
            </label>
          </div>
        {/if}
      </div>
    </details>

    <details class="sec-settings-card" open>
      <summary class="sec-settings-summary">
        <span><span class="sec-chevron"><Icon name="chevronRight" size={12} /></span>Performance &amp; schedule</span>
        <span class="sec-muted">
          {settings.parallelism} {settings.parallelism === 1 ? 'worker' : 'workers'} · {settings.memory_mib} MiB{cron.trim() ? ` · ${cron.trim()}` : ''}
        </span>
      </summary>
      <div class="sec-settings-body">
        <div class="sec-settings-grid">
          <label class="sec-field">
            <span>Workers</span>
            <input type="number" min="1" max="2" required bind:value={settings.parallelism} />
            <span class="sec-muted">Scanners at the same time, 1 or 2. Default 1.</span>
          </label>
          <label class="sec-field">
            <span>Memory limit (MiB)</span>
            <input type="number" min="256" max="4096" required bind:value={settings.memory_mib} />
            <span class="sec-muted">256–4096. Default 1024.</span>
          </label>
          <label class="sec-field">
            <span>Time limit (seconds)</span>
            <input type="number" min="10" max="900" required bind:value={settings.timeout_secs} />
            <span class="sec-muted">10–900. Default 600.</span>
          </label>
        </div>
        <div class="sec-settings-grid">
          <label class="sec-field">
            <span>Cron schedule</span>
            <input dir="ltr" placeholder="0 9 * * 1-5" bind:value={cron} />
            <span class="sec-muted">Minute, hour, day, month, weekday. Leave empty for no schedule.</span>
          </label>
          <label class="sec-field">
            <span>Timezone</span>
            <input dir="ltr" placeholder="UTC" bind:value={timezone} />
            <span class="sec-muted">A name such as Europe/London or UTC.</span>
          </label>
        </div>
        <div class="sec-actions">
          <button type="button" class="btn small" onclick={onPreviewSchedule} disabled={acting || !cron.trim()}
            title={cron.trim() ? undefined : 'Enter a cron schedule first'}>
            Preview next runs
          </button>
        </div>
        {#if schedulePreview?.next_runs.length}
          <ul class="sec-moments" aria-label="Next scheduled runs">
            {#each schedulePreview.next_runs as run (run)}<li>{when(run, schedulePreview.timezone)}</li>{/each}
          </ul>
        {/if}
      </div>
    </details>
    <!-- Saves both cards above, so it sits under both (either can be closed). -->
    <div class="sec-actions">
      <button type="submit" class="btn" disabled={acting}>Save settings</button>
      <span class="sec-muted">Applies to the next scan.</span>
    </div>
  </form>

  <details class="sec-settings-card" open>
    <summary class="sec-settings-summary">
      <span><span class="sec-chevron"><Icon name="chevronRight" size={12} /></span>HTTP audit &amp; DAST</span>
      <span class="sec-muted">{confirmedHere ? confirmedHere.url : 'Optional live app checks'}</span>
    </summary>
    <section class="sec-settings-body" aria-label="HTTP audit and DAST">
      <p class="sec-muted">Audits a running service against your confirmed URL and statically discovered API routes. Code and dependency scans don’t need this.</p>
      <ul class="sec-dast-engines" aria-label="Available DAST engines">
        <li><strong>Passive HTTP &amp; API audit</strong> — OWASP headers, CORS, cookies, version banners, and unauthenticated protected-route checks over discovered routes.</li>
        <li><strong>Nuclei</strong> — Auto-downloaded safe exposure &amp; misconfiguration templates (DoS, fuzzing, intrusive, and brute-force excluded).</li>
        <li>
          <strong>OWASP ZAP Baseline / Safe API</strong> — Non-destructive passive &amp; OpenAPI baseline audit
          ({zapVersion ? `ready via ${zapVersion.version}` : 'start Docker or install ZAP.app to enable'}).
        </li>
      </ul>
      {#if !passiveLoading && passiveError}
        <LoadState what="audit targets" variant="compact" error={passiveError} empty onretry={onRefreshPassive} />
      {:else if passiveLoading || !passive}
        <LoadState what="audit targets" variant="compact" loading empty />
      {:else if passive.candidates.length && !editingUrl}
        <label class="sec-field">
          <span>Saved run configuration</span>
          <select bind:value={passiveConfig}>
            {#each passive.candidates as candidate (candidate.run_config_id)}
              <option value={candidate.run_config_id}>{candidate.run_config_name}</option>
            {/each}
          </select>
        </label>
        {#if passiveCandidate}
          <div class="sec-actions">
            <span class="sec-audit-url" dir="ltr">{passiveCandidate.url}</span>
            <button type="button" class="btn small ghost" onclick={onEditAuditUrl} disabled={acting}>Edit</button>
          </div>
        {/if}
        <label class="sec-check-item">
          <input type="checkbox" bind:checked={passiveScheduled} />
          <span>Include passive audit in scheduled scans</span>
        </label>
        {#if confirmedHere}
          <label class="sec-check-item">
            <input
              type="checkbox"
              role="switch"
              checked={scheduledActiveOn}
              disabled={acting || (!scheduledActiveOn && !passive.active_schedule.offer)}
              onchange={(event) => onToggleScheduledActive(event.currentTarget)}
            />
            <span>Also run the active check on this schedule</span>
          </label>
          <p class="sec-muted" data-testid="scheduled-active-state">{scheduledActiveLine}</p>
        {/if}
        <div class="sec-actions">
          <button type="button" class="btn small" onclick={onConfirmPassive} disabled={acting || !passiveCandidate}>
            {confirmedHere ? 'Update confirmation' : 'Review and confirm'}
          </button>
          {#if confirmedHere}
            <button type="button" class="btn small ghost" onclick={onRunPassive} disabled={acting || passiveLoading || active}>
              Run passive audit
            </button>
            <button type="button" class="btn small ghost" onclick={onRunActiveDast} disabled={acting || passiveLoading || active}>
              Run active scan (Nuclei)…
            </button>
            <button type="button" class="btn small ghost" onclick={onRunOwaspZap} disabled={acting || passiveLoading || active}>
              Run OWASP ZAP baseline…
            </button>
            <button type="button" class="btn small ghost" onclick={onRevokePassive} disabled={acting}>
              Revoke confirmation
            </button>
          {/if}
        </div>
        {#if confirmedHere}
          <p class="sec-muted">Confirmed {confirmedHere.url} · {when(confirmedHere.confirmed_at)}</p>
        {/if}
      {:else}
        {#if auditTarget}
          <form class="sec-audit-form" onsubmit={(event) => { event.preventDefault(); onSaveAuditUrl(); }}>
            {#if !editingUrl && runConfigs.length > 1}
              <label class="sec-field">
                <span>Run configuration that serves the app</span>
                <select value={auditTarget.id} onchange={(event) => onAuditConfigChange(event.currentTarget.value)}>
                  {#each runConfigs as config (config.id)}
                    <option value={config.id}>{config.name}</option>
                  {/each}
                </select>
              </label>
            {:else}
              <p class="sec-audit-url">Run configuration: {auditTarget.name}</p>
            {/if}
            <label class="sec-field">
              <span>URL it serves</span>
              <input type="url" dir="ltr" required placeholder="http://localhost:3000/" bind:value={auditUrl} />
            </label>
            <div class="sec-actions">
              <button type="submit" class="btn small" disabled={acting || !auditUrl.trim()} title={auditUrl.trim() ? undefined : 'Enter the URL first'}>Save</button>
              {#if editingUrl}
                <button type="button" class="btn small ghost" onclick={onCancelEditAuditUrl}>Cancel</button>
              {/if}
            </div>
          </form>
          {#if auditError}<p class="sec-error" use:announceShown={{ text: auditError, assertive: true }}>{auditError}</p>{/if}
        {:else}
          <p class="sec-muted">Add a run configuration that starts the app, then give its URL here.</p>
        {/if}
        <p class="sec-muted">Save and confirm the URL above while the run configuration is running to enable Passive HTTP &amp; API audit, Nuclei, and OWASP ZAP Baseline.</p>
      {/if}
    </section>
  </details>

  {#if verifierCatalog}
    <details class="sec-settings-card" data-testid="security-verifier-catalog">
      <summary class="sec-settings-summary">
        <span><span class="sec-chevron"><Icon name="chevronRight" size={12} /></span>Static verifier coverage</span>
        <span class="sec-muted">
          {CATALOG_NUM_FMT.format(verifierCatalog.total_frameworks)} frameworks · {verifierCatalog.languages.length} ecosystems · {verifierCatalog.verifier_version}
        </span>
      </summary>
      <div class="sec-settings-body">
        <p class="sec-muted">
          Deterministic Stage-2 AST &amp; dataflow verification runs locally with zero network egress.
        </p>
        <div class="sec-catalog-grid">
          <!-- Not by `module`: C and C++ share frameworks/c_cpp, and a duplicate key throws. -->
          {#each verifierCatalog.languages as entry (entry.language)}
            <div class="sec-catalog-item">
              <span class="sec-catalog-lang">{entry.language}</span>
              <strong class="sec-catalog-count">{entry.count}</strong>
            </div>
          {/each}
        </div>
      </div>
    </details>
  {/if}

  <SecurityEdgePosturePanel {base} {acting} {active} {when} onAuditDone={onEdgeAuditDone} />
</div>

<style>
  .sec-settings-stack,
  .sec-settings-form {
    display: grid;
    gap: var(--sp-5);
  }
  /* Opened from the fixed header: land clear of the scroll edge. */
  .sec-settings-stack { scroll-margin-block-start: var(--sp-6); }
  .sec-settings-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .sec-settings-summary {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding: var(--sp-5);
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    cursor: pointer;
    list-style: none;
  }
  .sec-settings-summary::-webkit-details-marker { display: none; }
  .sec-settings-summary > :first-child { display: inline-flex; align-items: center; gap: var(--sp-3); }
  .sec-chevron { display: inline-flex; color: var(--text-dim); transition: rotate var(--dur-fast) var(--ease-out); }
  .sec-settings-card[open] > summary .sec-chevron { rotate: 90deg; }
  :global([dir='rtl']) .sec-settings-card[open] > summary .sec-chevron { rotate: -90deg; }
  .sec-settings-body {
    display: grid;
    gap: var(--sp-5);
    padding: var(--sp-5) var(--sp-5) var(--sp-6);
    border-block-start: 1px solid var(--border);
  }
  .sec-dast-engines {
    margin: 0;
    padding-inline-start: var(--sp-5);
    display: grid;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-dast-engines strong {
    color: var(--text);
  }
  .sec-fieldset {
    margin: 0;
    padding: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    display: grid;
    gap: var(--sp-4);
  }
  .sec-fieldset legend {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
    padding-inline: var(--sp-2);
  }
  .sec-checks,
  .sec-actions,
  .sec-repo-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-repo-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(260px, 100%), 1fr));
    gap: var(--sp-3);
  }
  .sec-check-item {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    font-size: var(--fs-s);
    color: var(--text);
    min-inline-size: 0;
  }
  .sec-repo-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sec-toggle-row {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sec-toggle-title {
    display: block;
    font-weight: 500;
  }
  .sec-toggle-caption {
    display: block;
    font-family: var(--font-mono);
  }
  .sec-settings-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: var(--sp-4);
  }
  .sec-per-repo-box {
    display: grid;
    gap: var(--sp-4);
    padding: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .sec-field {
    display: grid;
    gap: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text);
    min-inline-size: 0;
  }
  .sec-field input:not([type='checkbox']),
  .sec-field textarea,
  .sec-field select {
    inline-size: 100%;
    min-inline-size: 0;
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: var(--sp-3) var(--sp-4);
    font-size: var(--fs-s);
  }
  /* A native select is 20px tall beside 28px fields. */
  .sec-field select { min-block-size: 28px; }
  .sec-per-repo-box textarea {
    background: var(--surface);
  }
  .sec-muted {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-error {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .sec-audit-url {
    margin: 0;
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .sec-audit-form {
    display: grid;
    gap: var(--sp-4);
  }
  .sec-moments {
    margin: 0;
    padding-inline-start: var(--sp-6);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-catalog-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: var(--sp-3);
  }
  .sec-catalog-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
    padding: var(--sp-3) var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  .sec-catalog-lang {
    color: var(--text);
  }
  .sec-catalog-count {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
