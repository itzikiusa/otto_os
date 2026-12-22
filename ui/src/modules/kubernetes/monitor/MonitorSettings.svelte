<script lang="ts">
  import Badge from '../../../lib/components/Badge.svelte';
  import { announce, announceShown, focusAppContent } from '../../../lib/announce.svelte';
  // Per-cluster monitoring settings: enable, cadence, namespaces, probes
  // (preset-fillable; JSON probes carry field mappings, prometheus probes
  // carry include/exclude globs), exclusions, transport / concurrency /
  // retention, and a "Test probes" dry run that shows what one pod parses to.
  // Client-side validation mirrors the daemon's limits so most mistakes never
  // round-trip.
  import { rel } from '../../../lib/stores/now.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toastError } from '../../../lib/toastError';
  import { kindLabel } from '../../../lib/labels';
  import { plural } from '../../../lib/plural';
  import { onDestroy, untrack, tick } from 'svelte';
  import { appLive } from '../../../lib/live';
  import { toasts } from '../../../lib/toast.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { k8sApi } from '../../../lib/api/k8s';
  import type {
    K8sCluster,
    K8sExclusion,
    K8sMapping,
    K8sMonitorConfig,
    K8sMonitorPreset,
    K8sMonitorStatus,
    K8sMonitorTestResp,
    K8sProbe,
    K8sProbeFormat,
    K8sUnit,
  } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Switch from '../../../lib/components/Switch.svelte';
  import { collectorLine, rbacMessage } from './monitor-util';
  import { revalidateAfterRemove, validateMonitorConfig } from './monitor-settings';

  interface Props {
    cluster: K8sCluster;
    canEdit: boolean;
    onsaved?: (cfg: K8sMonitorConfig, status: K8sMonitorStatus | null) => void;
  }
  let { cluster, canEdit, onsaved }: Props = $props();

  let cfg = $state<K8sMonitorConfig | null>(null);
  let status = $state.raw<K8sMonitorStatus | null>(null);
  let presets = $state.raw<K8sMonitorPreset[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  let saving = $state(false);
  let toggling = $state(false);
  let toggleError = $state('');
  // The switch updates the persisted config only; other fields remain drafts.
  let savedConfig: K8sMonitorConfig | null = null;
  let loadGeneration = 0;
  let running = $state(false);
  let errors = $state<Record<string, string>>({});
  let settingsEl = $state<HTMLDivElement | null>(null);
  /** UX-5-09: the id of a field's inline error (its `aria-describedby`). */
  const errId = (key: string): string => `mon-${key.replace(/\./g, '-')}-err`;
  /** `aria-invalid` + `aria-describedby` for the field validated under `key`. */
  function invalid(key: string): { 'aria-invalid'?: 'true'; 'aria-describedby'?: string } {
    return errors[key] ? { 'aria-invalid': 'true', 'aria-describedby': errId(key) } : {};
  }
  const errorCount = $derived(Object.keys(errors).length);
  let nsText = $state('');
  let testOpen = $state(false);
  let testBusy = $state(false);
  let testResult = $state.raw<K8sMonitorTestResp | null>(null);
  let testError = $state('');
  let testPod = $state('');

  const FORMATS: K8sProbeFormat[] = ['json', 'prometheus', 'health'];
  const UNITS: K8sUnit[] = ['number', 'bytes', 'bytes_human', 'duration_human', 'percent'];
  const NEEDS_NS = $derived(!cluster.default_namespace);
  // Metadata refreshes replace the cluster object without changing the form's
  // owner. Reload only on an identity change, preserving unsaved settings.
  const clusterId = $derived(cluster.id);

  async function load(): Promise<void> {
    const generation = ++loadGeneration;
    const id = cluster.id;
    loading = true;
    toggling = false;
    saving = false;
    testBusy = false;
    testOpen = false;
    toggleError = '';
    savedConfig = null;
    changedElsewhere = false;
    cfg = null;
    try {
      const r = await k8sApi.monitor(id);
      if (generation !== loadGeneration || id !== cluster.id) return;
      savedConfig = structuredClone(r.config);
      cfg = r.config;
      status = r.status;
      presets = r.presets;
      nsText = r.config.namespaces.join(', ');
      loadError = '';
    } catch (e) {
      if (generation === loadGeneration && id === cluster.id) loadError = loadErrorText(e);
    } finally {
      if (generation === loadGeneration && id === cluster.id) loading = false;
    }
  }

  async function setEnabled(enabled: boolean): Promise<void> {
    if (!savedConfig || !cfg || saving || toggling || testBusy) return;
    const id = cluster.id;
    const generation = loadGeneration;
    toggling = true;
    toggleError = '';
    try {
      const r = await k8sApi.monitorSave(id, { ...savedConfig, enabled });
      if (id !== cluster.id || generation !== loadGeneration || !cfg) return;
      savedConfig = structuredClone(r.config);
      cfg.enabled = r.config.enabled;
      status = r.status;
      onsaved?.(r.config, r.status);
    } catch (e) {
      if (id === cluster.id && generation === loadGeneration) toggleError = loadErrorText(e);
    } finally {
      if (id === cluster.id && generation === loadGeneration) toggling = false;
    }
  }

  $effect(() => {
    void clusterId;
    untrack(() => void load());
  });

  // Saved from another window, a teammate or an agent: a form without edits
  // takes the saved values; one with edits keeps them and says so.
  let changedElsewhere = $state(false);
  let heard = $state(0);
  onDestroy(appLive.on(['k8s_cluster_updated'], (ev) => { if (ev.cluster_id === cluster.id && !ev.deleted) heard += 1; }));
  onDestroy(appLive.onResync(() => (heard += 1)));
  $effect(() => {
    // Waits for our own write or test: its answer is the newest version then.
    if (!heard || loading || saving || toggling || testBusy) return;
    heard = 0;
    untrack(() => void followSaved());
  });
  const splitNamespaces = (text: string): string[] => text.split(/[,\s]+/).map((s) => s.trim()).filter(Boolean);
  function hasEdits(): boolean {
    return !!cfg && !!savedConfig && JSON.stringify({ ...cfg, namespaces: splitNamespaces(nsText) }) !== JSON.stringify(savedConfig);
  }
  function showSaved(c: K8sMonitorConfig): void {
    savedConfig = structuredClone(c);
    cfg = c;
    nsText = c.namespaces.join(', ');
    errors = {};
    changedElsewhere = false;
  }
  async function followSaved(): Promise<void> {
    if (!savedConfig || !cfg) return;
    const id = cluster.id;
    const generation = loadGeneration;
    try {
      const r = await k8sApi.monitor(id);
      if (generation !== loadGeneration || id !== cluster.id || !cfg || !savedConfig || saving || toggling || testBusy) return;
      status = r.status;
      if (JSON.stringify(r.config) === JSON.stringify(savedConfig)) return;
      if (hasEdits()) {
        savedConfig = structuredClone(r.config);
        cfg.enabled = r.config.enabled; // the switch is never a draft
        changedElsewhere = hasEdits();
      } else showSaved(r.config);
      onsaved?.(r.config, r.status);
    } catch {
      // The settings shown stay; the next change or reconnect reads again.
    }
  }

  function validate(c: K8sMonitorConfig): Record<string, string> {
    return validateMonitorConfig(c, NEEDS_NS);
  }
  /** UC-6-05: errors are keyed by row index, so a removal re-runs the
   *  validation (only while errors show) instead of leaving a message on the
   *  row that slid into the removed one's slot. */
  function revalidate(): void {
    if (cfg) errors = revalidateAfterRemove(errors, cfg, NEEDS_NS);
  }

  function syncNamespaces(): void {
    if (!cfg) return;
    cfg.namespaces = splitNamespaces(nsText);
  }

  async function save(): Promise<void> {
    if (!cfg || toggling || testBusy) return;
    syncNamespaces();
    errors = validate(cfg);
    if (Object.keys(errors).length) {
      // Inline only (no toast): move to the first invalid field.
      await tick();
      const first = settingsEl?.querySelector<HTMLElement>('[aria-invalid="true"]');
      first?.scrollIntoView({ block: 'center' });
      first?.focus();
      return;
    }
    const id = cluster.id;
    const generation = loadGeneration;
    saving = true;
    try {
      const r = await k8sApi.monitorSave(id, cfg);
      if (id !== cluster.id || generation !== loadGeneration) return;
      showSaved(r.config);
      status = r.status;
      toasts.success('Monitoring saved', r.config.enabled ? 'The collector picks the change up within 15 s.' : 'Monitoring is off for this cluster.');
      onsaved?.(r.config, r.status);
    } catch (e) {
      if (id === cluster.id && generation === loadGeneration) toastError('Couldn’t save the monitor settings', e);
    } finally {
      if (id === cluster.id && generation === loadGeneration) saving = false;
    }
  }

  async function runNow(): Promise<void> {
    running = true;
    try {
      status = await k8sApi.monitorRun(cluster.id);
      if (status.last_error) toasts.warn('Cycle finished with notes', status.last_error);
      else toasts.success('Cycle finished', collectorLine(status, true, rel));
      if (cfg) onsaved?.(cfg, status);
    } catch (e) {
      toastError('Couldn’t run the monitor cycle', e);
    } finally {
      running = false;
    }
  }

  async function runTest(): Promise<void> {
    if (saving || toggling || testBusy) return;
    if (cfg) {
      syncNamespaces();
      errors = validate(cfg);
      if (Object.keys(errors).length) {
        testOpen = false;
        await tick();
        const first = settingsEl?.querySelector<HTMLElement>('[aria-invalid="true"]');
        first?.scrollIntoView({ block: 'center' });
        first?.focus();
        return;
      }
    }
    const id = cluster.id;
    const generation = loadGeneration;
    testBusy = true;
    testError = '';
    testResult = null;
    try {
      // Test what is on screen: save first so the daemon sees the same probes.
      if (cfg) {
        const r = await k8sApi.monitorSave(id, cfg);
        if (id !== cluster.id || generation !== loadGeneration) return;
        showSaved(r.config);
        status = r.status;
        onsaved?.(r.config, r.status);
      }
      const result = await k8sApi.monitorTest(id, { pod: testPod.trim() || undefined });
      if (id === cluster.id && generation === loadGeneration) testResult = result;
    } catch (e) {
      if (id === cluster.id && generation === loadGeneration) testError = loadErrorText(e);
    } finally {
      if (id === cluster.id && generation === loadGeneration) testBusy = false;
    }
  }

  // --- probe editing -----------------------------------------------------------
  function addProbe(): void {
    if (!cfg) return;
    cfg.probes = [...cfg.probes, { name: `probe${cfg.probes.length + 1}`, port: null, path: '/metrics', format: 'prometheus', mappings: [], include: [], exclude: [], timeout_ms: 3000 }];
  }
  function removeProbe(i: number): void {
    if (!cfg) return;
    cfg.probes = cfg.probes.filter((_, j) => j !== i);
    revalidate();
  }
  function applyPreset(p: K8sMonitorPreset): void {
    if (!cfg) return;
    cfg.probes = p.probes.map((x) => ({ ...x, mappings: [...(x.mappings ?? [])], include: [...(x.include ?? [])], exclude: [...(x.exclude ?? [])] }));
    toasts.info('Preset applied', `${p.probes.length} probe(s) from “${p.title}”. Adjust ports if your services differ.`);
  }
  function presetMenu(e: MouseEvent): void {
    ctxMenu.show(
      e,
      presets.map((p) => ({ label: p.title, icon: 'layers', action: () => applyPreset(p) })),
    );
  }
  function formatMenu(e: MouseEvent, p: K8sProbe): void {
    ctxMenu.show(
      e,
      FORMATS.map((f) => ({ label: f, action: () => (p.format = f) })),
    );
  }
  function addMapping(p: K8sProbe): void {
    p.mappings = [...(p.mappings ?? []), { field: '', metric: '', label: null, unit: 'number' }];
  }
  function removeMapping(p: K8sProbe, j: number): void {
    p.mappings = (p.mappings ?? []).filter((_, k) => k !== j);
    revalidate();
  }
  function unitMenu(e: MouseEvent, m: K8sMapping): void {
    ctxMenu.show(
      e,
      UNITS.map((u) => ({ label: u, action: () => (m.unit = u) })),
    );
  }
  function globs(list: string[] | undefined): string {
    return (list ?? []).join('\n');
  }
  function setGlobs(p: K8sProbe, key: 'include' | 'exclude', text: string): void {
    p[key] = text
      .split(/[,\s]+/)
      .map((s) => s.trim())
      .filter(Boolean);
  }

  // --- exclusions ---------------------------------------------------------------
  function addExclusion(kind: K8sExclusion['kind']): void {
    if (!cfg) return;
    const x: K8sExclusion = kind === 'label' ? { kind: 'label', selector: '' } : { kind, match: '' };
    cfg.exclusions = [...cfg.exclusions, x];
  }
  function exclusionMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Pod name glob', action: () => addExclusion('pod') },
      { label: 'Workload glob (kind:name)', action: () => addExclusion('workload') },
      { label: 'Namespace glob', action: () => addExclusion('namespace') },
      { label: 'Label selector', action: () => addExclusion('label') },
    ]);
  }
  function removeExclusion(i: number): void {
    if (!cfg) return;
    cfg.exclusions = cfg.exclusions.filter((_, j) => j !== i);
    revalidate();
  }
  function transportMenu(e: MouseEvent): void {
    if (!cfg) return;
    const c = cfg;
    ctxMenu.show(e, [
      { label: 'auto — try the API-server proxy, else port-forward (or API-only if RBAC denies both)', action: () => (c.transport = 'auto') },
      { label: 'proxy — pods/proxy through the API server', action: () => (c.transport = 'proxy') },
      { label: 'port_forward — kubectl port-forward per pod', action: () => (c.transport = 'port_forward') },
      { label: 'none — API + metrics-server only (no pod scraping)', action: () => (c.transport = 'none') },
    ]);
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  const errorSummary = $derived(errorCount ? (errors.probes ?? `Fix the ${plural(errorCount, 'highlighted field')} to save.`) : '');
  $effect(() => { if (errorSummary) announce(errorSummary, { assertive: true }); });
  $effect(() => { if (toggleError) announce(`Couldn’t update monitoring: ${toggleError} Try the switch again.`, { assertive: true }); });
</script>

<div class="settings" data-testid="k8s-monitor-settings" bind:this={settingsEl}>
  {#if !cfg}
    <LoadState what="monitoring settings" {loading} error={loadError} empty onretry={() => void load()} rows={6} />
  {:else}
    <section class="card block">
      <div class="row between">
        <!-- A <label> around the switch makes its text a click target too (a
             <button> is labelable); the switch keeps its own accessible name. -->
        <label class="toggle">
          <span class="sw-slot" data-testid="k8s-monitor-enabled"><Switch checked={cfg.enabled} onchange={(v) => void setEnabled(v)} label="Monitoring" disabled={!canEdit || saving || toggling || testBusy} /></span>
          <span class="strong">{toggling ? 'Updating monitoring…' : `Monitoring ${cfg.enabled ? 'on' : 'off'}`}</span>
        </label>
        <div class="row">
          {#if canEdit}
            <button class="btn small" onclick={() => void runNow()} disabled={running || saving} title="Run one collection cycle now"><Icon name="play" size={12} /> {running ? 'Running…' : 'Run once'}</button>
            <button class="btn small" onclick={() => { testOpen = true; testResult = null; testError = ''; }}><Icon name="zap" size={12} /> {cfg.probes.length ? 'Test probes' : 'Test'}</button>
            <button class="btn small primary" onclick={() => void save()} disabled={saving || toggling || testBusy} data-testid="k8s-monitor-save">{saving ? 'Saving…' : 'Save'}</button>
          {/if}
        </div>
      </div>
      <div class="dim status">{collectorLine(status, cfg.enabled, rel)}</div>
      <div class="dim">The switch saves immediately. Use Save for changes to the settings below.</div>
      {#if changedElsewhere}
        <div class="row elsewhere" data-testid="k8s-monitor-changed-elsewhere">
          <span class="dim" use:announceShown={'These settings were changed elsewhere.'}>These settings were changed elsewhere. Save replaces them with yours.</span>
          <button class="btn small" onclick={() => { if (savedConfig) showSaved(structuredClone(savedConfig)); void focusAppContent(); }}>Load saved settings</button>
        </div>
      {/if}
      {#if errorCount}<p class="err field-error">{errors.probes ?? `Fix the ${plural(errorCount, 'highlighted field')} to save.`}</p>{/if}
      {#if toggleError}<p class="error">Couldn’t update monitoring: {toggleError} Try the switch again.</p>{/if}
      {#if rbacMessage(status?.metrics_server)}
        <div class="rbac"><strong>metrics-server denied.</strong> Ask your cluster admin for: <code>{rbacMessage(status?.metrics_server)}</code></div>
      {/if}
      <div class="grid3">
        <label class="field">
          <span>Interval <span class="dim">(seconds, 15–3600)</span></span>
          <input class="input" type="number" min="15" max="3600" bind:value={cfg.interval_secs} {...invalid('interval_secs')} disabled={!canEdit} data-testid="k8s-monitor-interval" />
          {#if errors.interval_secs}<p class="err field-error" id={errId('interval_secs')}>{errors.interval_secs}</p>{/if}
        </label>
        <label class="field">
          <span>Concurrency <span class="dim">(pods read at once, 1–32)</span></span>
          <input class="input" type="number" min="1" max="32" bind:value={cfg.concurrency} {...invalid('concurrency')} disabled={!canEdit} />
          {#if errors.concurrency}<p class="err field-error" id={errId('concurrency')}>{errors.concurrency}</p>{/if}
        </label>
        <label class="field">
          <span title="Hourly history is kept this long; minute-by-minute detail for 2 days">Retention <span class="dim">(days, 1–90)</span></span>
          <input class="input" type="number" min="1" max="90" bind:value={cfg.retention_days} {...invalid('retention_days')} disabled={!canEdit} />
          {#if errors.retention_days}<p class="err field-error" id={errId('retention_days')}>{errors.retention_days}</p>{/if}
        </label>
        <label class="field">
          <span title="Most Prometheus series stored for one pod; histogram buckets are dropped first">Series cap per pod <span class="dim">(100–10,000)</span></span>
          <input class="input" type="number" min="100" max="10000" step="100" bind:value={cfg.series_cap} {...invalid('series_cap')} disabled={!canEdit} data-testid="k8s-monitor-series-cap" />
          {#if errors.series_cap}<p class="err field-error" id={errId('series_cap')}>{errors.series_cap}</p>{/if}
        </label>
      </div>
      <div class="grid2">
        <label class="field">
          <span>Namespaces {#if !NEEDS_NS}<span class="dim">(blank = {cluster.default_namespace})</span>{/if}</span>
          <textarea dir="ltr" class="input mono grow" style:--min-rows={3} placeholder={NEEDS_NS ? 'required: e.g. groove, groove-jobs' : cluster.default_namespace ?? ''} bind:value={nsText} {...invalid('namespaces')} onblur={syncNamespaces} spellcheck="false" disabled={!canEdit} data-testid="k8s-monitor-namespaces"></textarea>
          {#if errors.namespaces}<p class="err field-error" id={errId('namespaces')}>{errors.namespaces}</p>{/if}
        </label>
        <div class="field">
          <span>Transport</span>
          <button class="input picker" onclick={transportMenu} disabled={!canEdit}>{cfg.transport} <Icon name="chevronDown" size={12} /></button>
        </div>
      </div>
      <label class="toggle small">
        <span class="sw-slot" data-testid="k8s-monitor-metrics-server"><Switch checked={cfg.metrics_server} onchange={(v) => { if (cfg) cfg.metrics_server = v; }} label="Probe metrics-server every cycle" disabled={!canEdit} /></span>
        <span>Probe metrics-server every cycle <span class="dim">(CPU + working-set memory; turn off when RBAC denies it — saves one call per namespace per cycle)</span></span>
      </label>
      <label class="toggle small">
        <span class="sw-slot" data-testid="k8s-monitor-request-labels"><Switch checked={Boolean(cfg.request_labels)} onchange={(v) => { if (cfg) cfg.request_labels = v; }} label="Keep request path labels" disabled={!canEdit} /></span>
        <span>Keep request path labels <span class="dim">(per-route <code>path</code> + <code>method</code> on the request / latency counters — never on histogram buckets — so the Fleet dashboard’s Requests tab can drill down to a route; multiplies request rows per pod by the number of routes)</span></span>
      </label>
    </section>

    <section class="card block">
      <div class="row between">
        <h3>Probes <span class="dim">({cfg.probes.length}/10)</span></h3>
        {#if canEdit}
          <div class="row">
            <button class="btn small" onclick={presetMenu} data-testid="k8s-monitor-preset"><Icon name="layers" size={12} /> Preset</button>
            <button class="btn small" onclick={addProbe} disabled={cfg.probes.length >= 10} title={cfg.probes.length >= 10 ? 'Up to 10 probes per cluster' : undefined}><Icon name="plus" size={12} /> Probe</button>
          </div>
        {/if}
      </div>
      <p class="dim help">Each probe is an HTTP GET on every running pod (port defaults to the container’s first declared port). <b>json</b> probes map fields to metrics or labels, <b>prometheus</b> probes ingest the text format (globs bound cardinality), <b>health</b> probes record <code>up</code>.</p>
      {#if !cfg.probes.length}
        <div class="dim">No probes yet — pick a preset or add one.</div>
      {/if}
      {#each cfg.probes as p, i (i)}
        <div class="probe" data-testid="k8s-monitor-probe">
          <div class="grid-probe">
            <label class="field"><span>Name</span><input dir="auto" class="input" bind:value={p.name} {...invalid(`probe.${i}.name`)} disabled={!canEdit} />{#if errors[`probe.${i}.name`]}<p class="err field-error" id={errId(`probe.${i}.name`)}>{errors[`probe.${i}.name`]}</p>{/if}</label>
            <label class="field"><span>Port</span><input class="input" type="number" min="1" max="65535" placeholder="first" title="Blank = the container’s first declared port" bind:value={p.port} {...invalid(`probe.${i}.port`)} disabled={!canEdit} />{#if errors[`probe.${i}.port`]}<p class="err field-error" id={errId(`probe.${i}.port`)}>{errors[`probe.${i}.port`]}</p>{/if}</label>
            <label class="field wide"><span>Path</span><input dir="ltr" class="input mono" bind:value={p.path} {...invalid(`probe.${i}.path`)} disabled={!canEdit} />{#if errors[`probe.${i}.path`]}<p class="err field-error" id={errId(`probe.${i}.path`)}>{errors[`probe.${i}.path`]}</p>{/if}</label>
            <div class="field"><span>Format</span><button class="input picker" onclick={(e) => formatMenu(e, p)} disabled={!canEdit}>{p.format} <Icon name="chevronDown" size={12} /></button></div>
            <label class="field"><span>Timeout (ms)</span><input class="input" type="number" min="100" max="30000" bind:value={p.timeout_ms} disabled={!canEdit} /></label>
            {#if canEdit}<button class="icon-btn del" onclick={() => removeProbe(i)} title="Remove probe" aria-label="Remove probe"><Icon name="trash" size={13} /></button>{/if}
          </div>
          {#if p.format === 'json'}
            <div class="sub-block">
              <div class="row between"><span class="dim small">Field mappings</span>{#if canEdit}<button class="btn small ghost" onclick={() => addMapping(p)}><Icon name="plus" size={12} /> Mapping</button>{/if}</div>
              {#each p.mappings ?? [] as m, j (j)}
                <div class="map">
                  <input dir="ltr" class="input mono" placeholder="memory_stats.sys" bind:value={m.field} {...invalid(`probe.${i}.map.${j}`)} disabled={!canEdit} title="Dotted path; numbers index arrays" />
                  <input dir="ltr" aria-label="Metric name" class="input mono" placeholder="metric name" bind:value={m.metric} disabled={!canEdit} />
                  <input dir="ltr" aria-label="Metric label" class="input mono" placeholder="or label" bind:value={m.label} disabled={!canEdit} />
                  <button class="input picker" onclick={(e) => unitMenu(e, m)} disabled={!canEdit}>{m.unit ?? 'number'} <Icon name="chevronDown" size={12} /></button>
                  {#if canEdit}<button class="icon-btn" onclick={() => removeMapping(p, j)} aria-label="Remove mapping" title="Remove mapping"><Icon name="x" size={12} /></button>{/if}
                  {#if errors[`probe.${i}.map.${j}`]}<p class="err field-error span" id={errId(`probe.${i}.map.${j}`)}>{errors[`probe.${i}.map.${j}`]}</p>{/if}
                </div>
              {/each}
            </div>
          {:else if p.format === 'prometheus'}
            <div class="sub-block grid2">
              <label class="field"><span>Include globs <span class="dim">(one per line; blank = all)</span></span><textarea dir="ltr" class="input mono grow" style:--min-rows={4} value={globs(p.include)} onchange={(e) => setGlobs(p, 'include', e.currentTarget.value)} placeholder={'http_*\nprocess_*'} spellcheck="false" disabled={!canEdit}></textarea></label>
              <label class="field"><span>Exclude globs <span class="dim">(one per line)</span></span><textarea dir="ltr" class="input mono grow" style:--min-rows={4} value={globs(p.exclude)} onchange={(e) => setGlobs(p, 'exclude', e.currentTarget.value)} placeholder="*_bucket" spellcheck="false" disabled={!canEdit}></textarea></label>
            </div>
          {/if}
        </div>
      {/each}
    </section>

    <section class="card block">
      <div class="row between">
        <h3>Exclusions <span class="dim">({cfg.exclusions.length})</span></h3>
        {#if canEdit}<button class="btn small" onclick={exclusionMenu} data-testid="k8s-monitor-add-exclusion"><Icon name="plus" size={12} /> Exclusion</button>{/if}
      </div>
      <p class="dim help">Excluded pods are still counted (phase, restarts) but never scraped. Globs use <code>*</code> and <code>?</code>; workload globs match <code>kind:name</code> (e.g. <code>cronjob:*</code>).</p>
      {#each cfg.exclusions as x, i (i)}
        <div class="ex">
          <Badge label={kindLabel(x.kind)} />
          {#if x.kind === 'label'}
            <input dir="ltr" aria-label="Label selector" class="input mono" placeholder="app=frb,tier!=web" bind:value={x.selector} {...invalid(`ex.${i}`)} disabled={!canEdit} />
          {:else}
            <input dir="ltr" aria-label="Name pattern" class="input mono" placeholder={x.kind === 'workload' ? 'cronjob:*' : '*-confsrv-*'} bind:value={x.match} {...invalid(`ex.${i}`)} disabled={!canEdit} />
          {/if}
          {#if canEdit}<button class="icon-btn" onclick={() => removeExclusion(i)} aria-label="Remove exclusion" title="Remove exclusion"><Icon name="x" size={12} /></button>{/if}
          {#if errors[`ex.${i}`]}<p class="err field-error span" id={errId(`ex.${i}`)}>{errors[`ex.${i}`]}</p>{/if}
        </div>
      {/each}
    </section>
  {/if}
</div>

{#if testOpen && cfg}
  <Modal title="Test probes" width={720} onclose={() => (testOpen = false)}>
    <div class="test">
      <div class="row">
        <input dir="ltr" aria-label="Test pod name" class="input mono" placeholder="pod name (blank = first running pod)" bind:value={testPod} />
        <button class="btn primary" onclick={() => void runTest()} disabled={testBusy || saving || toggling}>{testBusy ? 'Testing…' : 'Save & test'}</button>
      </div>
      <p class="dim help">Saves the current form, then fetches every probe from one pod and shows what parsed. Nothing is written to the metrics store.</p>
      {#if testError}<div class="error">{testError}</div>{/if}
      {#if testResult}
        <div class="dim small">Pod <b class="mono">{testResult.namespace}/{testResult.pod}</b> · transport <b>{testResult.transport === 'none' ? 'API + metrics-server only' : testResult.transport}</b> · metrics-server <b>{testResult.metrics_server.split(':')[0]}</b></div>
        {#if testResult.transport === 'none' && !testResult.probes.length}
          <div class="dim small">Pod scraping is disabled or denied by cluster RBAC. Pod status, restarts, events, and metrics-server CPU/memory are still collected.</div>
        {/if}
        {#each testResult.probes as pr (pr.name)}
          <div class="tp" class:bad={!pr.ok} data-testid="k8s-monitor-test-probe">
            <div class="row between">
              <span><b>{pr.name}</b> {#if pr.port}<span class="dim">:{pr.port}</span>{/if}</span>
              <span class="dim small">{pr.ok ? `HTTP ${pr.status} · ${pr.ms} ms · ${plural(pr.sample_count ?? 0, 'sample')}` : (pr.error ?? `HTTP ${pr.status}`)}{#if pr.parse_errors}{' '}· {plural(pr.parse_errors, 'parse error')}{/if}{#if pr.capped}{' '}· capped{/if}</span>
            </div>
            {#if pr.labels && Object.keys(pr.labels).length}
              <div class="row wrap">{#each Object.entries(pr.labels) as [k, v] (k)}<Badge tone="accent" label="{k}={v}" />{/each}</div>
            {/if}
            {#if pr.samples?.length}
              <table class="samples">
                <tbody>
                  {#each pr.samples as s, i (i)}
                    <tr><td class="mono">{s.metric}</td><td class="mono dim">{Object.entries(s.labels).map(([k, v]) => `${k}="${v}"`).join(' ')}</td><td class="mono num">{s.value}</td></tr>
                  {/each}
                </tbody>
              </table>
            {:else if pr.ok && pr.body_preview}
              <pre class="preview">{pr.body_preview}</pre>
            {/if}
          </div>
        {/each}
      {/if}
    </div>
  </Modal>
{/if}

<style>
  .settings {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .block {
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .row.between {
    justify-content: space-between;
  }
  .row.wrap {
    flex-wrap: wrap;
  }
  .toggle {
    display: flex;
    align-items: center;
    gap: 8px;
    cursor: pointer;
  }
  .toggle.small {
    align-items: flex-start;
  }
  .sw-slot {
    display: inline-flex;
    flex: none;
    padding-block-start: 1px;
  }
  .strong {
    font-weight: 600;
  }
  .status {
    font-size: var(--fs-s);
  }
  .rbac {
    font-size: var(--fs-s);
    padding: 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 30%, var(--border));
  }
  .rbac code {
    display: block;
    margin-top: 4px;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    word-break: break-word;
    user-select: all;
  }
  .grid2 {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }
  .grid3 {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 10px;
  }
  .field {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--fs-s);
    min-width: 0;
  }
  .field > span {
    color: var(--text-dim);
  }
  .picker {
    text-align: start;
    cursor: pointer;
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  .err {
    margin: 0;
    color: var(--danger);
    font-style: normal;
    font-size: var(--fs-xs);
  }
  .err.span {
    grid-column: 1 / -1;
  }
  .help {
    margin: 0;
    font-size: var(--fs-s);
  }
  .probe {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .grid-probe {
    display: grid;
    grid-template-columns: 1.2fr 0.7fr 2fr 1fr 0.9fr auto;
    gap: 8px;
    align-items: end;
  }
  .del {
    margin-bottom: 4px;
  }
  .sub-block {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 6px;
    border-top: 1px dashed var(--border);
  }
  .map {
    display: grid;
    grid-template-columns: 1.6fr 1.2fr 1fr 1fr auto;
    gap: 6px;
    align-items: center;
  }
  .ex {
    display: grid;
    grid-template-columns: auto 1fr auto;
    gap: 8px;
    align-items: center;
  }
  .small {
    font-size: var(--fs-xs);
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    direction: ltr;
    text-align: start;
    font-family: var(--font-mono);
  }
  .error {
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .test {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-height: 70vh;
    overflow: auto;
  }
  .test .row .input {
    flex: 1;
  }
  .tp {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 8px 10px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-s);
  }
  .tp.bad {
    border-color: color-mix(in srgb, var(--status-exited) 40%, var(--border));
  }
  .samples {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-xs);
  }
  .samples td {
    padding: 2px 6px;
    border-top: 1px solid var(--border);
    vertical-align: top;
    word-break: break-all;
  }
  .elsewhere {
    flex-wrap: wrap;
  }
  .samples .num {
    text-align: end;
    white-space: nowrap;
  }
  .preview {
    margin: 0;
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    word-break: break-all;
    max-height: 120px;
    overflow: auto;
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .grid3,
    .grid2,
    .grid-probe,
    .map {
      grid-template-columns: 1fr;
    }
  }
</style>
