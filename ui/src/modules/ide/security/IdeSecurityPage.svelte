<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { pollWhileVisible, type Poller } from '../../../lib/poll';
  import { announceShown } from '../../../lib/announce.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type {
    ConfirmPassiveAudit, DiscoveredEndpoint, PassiveAuditTarget, ProjectPassiveAudit, ProjectScans, RunDastRequest,
    ScanSettings, SecurityCheck, SecurityFinding, SecurityManageAction,
    SecurityScanDetail, SecurityScanSummary, SecuritySchedule, SecuritySeverity,
    StartSecurityScanRequest,
  } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import type { IdeDiagnostic } from '../store/ideTypes';
  import { diagnostics, latestFileScan, projectSecurityPath, scanDetailChanged } from './projectSecurityData';
  import { getSecurityUiState, setSecurityUiState, type SecurityGroupBy, type SecurityRelevanceFilter } from './projectSecurity.svelte';
  import {
    buildScannedScopeSummary, countActiveSecondaryFilters, engineLabel, filterFindings,
    groupFindings, summarizeFindings, type SecurityComparisonFilter,
  } from './securityViewModel';
  import { clearSnippetCache } from './securitySnippet';
  import { downloadJsonReport, downloadMarkdownReport, downloadSarifReport } from './securityReportExport';
  import { activeDastPrompt, confirmPassivePrompt, owaspZapPrompt, scheduledActivePrompt } from './securityDastPrompts';
  import SecurityFindingGroup from './SecurityFindingGroup.svelte';
  import SecurityFindingsToolbar from './SecurityFindingsToolbar.svelte';
  import SecurityRoutesPanel from './SecurityRoutesPanel.svelte';
  import SecurityScanScopePicker from './SecurityScanScopePicker.svelte';
  import SecurityScanStatus from './SecurityScanStatus.svelte';
  import SecuritySettingsPanel from './SecuritySettingsPanel.svelte';
  import SecurityReviewsLine from './SecurityReviewsLine.svelte';
  import { ide } from '../ideStore.svelte';

  interface Props {
    projectId: string;
    projectName: string;
    roots?: string[];
    onBack: () => void;
    onOpen: (finding: SecurityFinding) => void;
    onDraft: (finding: SecurityFinding) => void;
    onAudit?: () => void;
    onDiagnostics: (items: IdeDiagnostic[]) => void;
  }

  let { projectId, projectName, roots = [], onBack, onOpen, onDraft, onAudit, onDiagnostics }: Props = $props();
  const initialUi = untrack(() => getSecurityUiState(projectId));

  const checkLabels: [SecurityCheck, string][] = [
    ['vulnerability', 'Dependencies'], ['secret', 'Secrets'], ['misconfiguration', 'Misconfiguration'],
    ['license', 'Licenses'], ['sast', 'Source analysis'],
  ];

  let overview = $state.raw<ProjectScans | null>(null);
  let detail = $state.raw<SecurityScanDetail | null>(null);
  let selected = $state(initialUi.selected);
  let settings = $state<ScanSettings | null>(null);
  let loading = $state(true);
  let error = $state('');
  let acting = $state(false);
  let showSettings = $state(initialUi.showSettings);
  let showRoutes = $state(false);
  let showFilters = $state(initialUi.showFilters);
  let showSuppressed = $state(initialUi.showSuppressed);
  let severity = $state(initialUi.severity);
  let checkFilter = $state(initialUi.checkFilter);
  let engineFilter = $state(initialUi.engineFilter);
  let repoFilter = $state(initialUi.repoFilter);
  let relevanceFilter = $state<SecurityRelevanceFilter>(initialUi.relevanceFilter);
  let reachFilter = $state(initialUi.reachFilter);
  let groupBy = $state<SecurityGroupBy>(initialUi.groupBy);
  let search = $state(initialUi.search);
  let debouncedSearch = $state(initialUi.search);
  let fixAvailableOnly = $state(false);
  let hasCveOnly = $state(false);
  let comparisonFilter = $state<SecurityComparisonFilter>('all');
  let forceExpanded = $state<boolean | null>(null);
  let forceExpandedSeq = $state(0);
  let selectedFingerprints = new SvelteSet<string>();
  let selectedScanRoots = $state<string[] | null>(initialUi.selectedScanRoots);
  let customScopeOpen = $state(false);
  let limit = $state(100);
  let cron = $state('');
  let timezone = $state('UTC');
  let excludes = $state('');
  let schedulePreview = $state<SecuritySchedule | null>(null);
  let passive = $state<ProjectPassiveAudit | null>(null);
  let passiveConfig = $state('');
  let passiveScheduled = $state(false);
  let passiveError = $state('');
  let passiveLoading = $state(false);
  let auditConfig = $state('');
  let auditUrl = $state('');
  let auditError = $state('');
  let editingUrl = $state(false);
  let importInput = $state<HTMLInputElement>();
  let request = 0;
  let alive = true;
  let poller: Poller | undefined;
  let lastDiagnostics: SecurityScanSummary | undefined;

  const base = $derived(projectSecurityPath(projectId));
  const projectRoots = $derived(overview?.roots?.length ? overview.roots : roots);
  const excludedRootSet = $derived(new Set(overview?.settings.excluded_roots ?? []));
  const activeProjectRoots = $derived(projectRoots.filter((r) => !excludedRootSet.has(r)));
  const validSelectedRoots = $derived(
    selectedScanRoots ? selectedScanRoots.filter((r) => projectRoots.includes(r)) : null,
  );
  const passiveCandidate = $derived(passive?.candidates.find((candidate) => candidate.run_config_id === passiveConfig));
  const auditTarget = $derived(ide.runConfigs.find((config) => config.id === auditConfig) ?? ide.runConfigs[0]);
  const confirmedHere = $derived(confirmationFor(passive, passiveConfig));
  const passiveRunReady = $derived(!!passive?.confirmed && passive.candidates.some((candidate) =>
    candidate.run_config_id === passive?.confirmed?.run_config_id && candidate.url === passive?.confirmed?.url));
  const active = $derived(overview?.scans.find((scan) => scan.status === 'running' || scan.status === 'queued'));
  const grant = $derived(passive?.active_schedule.grant ?? null);
  const scheduledActiveOn = $derived(!!grant && !grant.invalidated_at);
  const day = (date: string) => new Date(date).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
  const scheduledActiveLine = $derived(scheduledActiveOn && grant ? `On for ${grant.target_url} until ${day(grant.expires_at)}`
    : grant?.invalid_reason ? `Paused: ${grant.invalid_reason}`
    : passive?.active_schedule.blocked ? `Off · ${passive.active_schedule.blocked}` : 'Off');

  const suppressions = $derived(detail?.annotations.suppressions ?? {});
  const existing = $derived(new Set(detail?.annotations.existing));
  const baseline = $derived(new Set(detail?.annotations.baseline));
  const filterState = $derived({ severity, checkFilter, engineFilter, repoFilter, relevanceFilter, reachFilter, search: debouncedSearch, showSuppressed, fixAvailableOnly, hasCveOnly, comparisonFilter });
  const summary = $derived(summarizeFindings(detail, showSuppressed, relevanceFilter));
  const scannedScope = $derived(buildScannedScopeSummary(detail, projectRoots));
  const filteredFindings = $derived(filterFindings(detail?.findings ?? [], suppressions, filterState, existing));
  const groups = $derived(groupFindings(filteredFindings, groupBy));
  const visibleGroups = $derived(groups.slice(0, limit));
  const hasMultiGroups = $derived(groups.some((g) => g.findings.length > 1));
  const activeSecondaryFilters = $derived(countActiveSecondaryFilters(filterState));
  const installedEngines = $derived.by(() => {
    if (!overview) return [] as Array<{ name: string; version: string; updated_at: string }>;
    const raw: Array<[string, ProjectScans['engine'] | undefined]> = [['Trivy', overview.engine], ['Opengrep', overview.opengrep], ['gosec', overview.gosec], ['Gitleaks', overview.gitleaks], ['govulncheck', overview.govulncheck], ['Nuclei', overview.nuclei], ['OWASP ZAP', overview.zap]];
    return raw.filter((e): e is [string, NonNullable<ProjectScans['engine']>] => typeof e[1] === 'object' && e[1] !== null).map(([name, meta]) => ({ name, version: meta.version, updated_at: meta.updated_at }));
  });
  const isTruncated = $derived(Boolean(detail?.truncated || detail?.scan.truncated));
  const liveProgress = $derived(
    detail?.scan.status === 'queued' || detail?.scan.status === 'running'
      ? (detail.progress ?? detail.scan.progress ?? (active?.id === detail.scan.id ? active.progress : null) ?? null)
      : null,
  );
  const completed = $derived((overview?.scans ?? []).filter((scan) => scan.status === 'completed'));
  const maxTrend = $derived(Math.max(1, ...completed.slice(0, 8).map((scan) => scan.count)));
  const when = (date: string, timeZone?: string) => new Date(date).toLocaleString(undefined, { timeZone });

  $effect(() => {
    const q = search;
    if (!q.trim()) { debouncedSearch = ''; return; }
    const timer = setTimeout(() => { debouncedSearch = q; }, 100);
    return () => clearTimeout(timer);
  });

  $effect(() => {
    setSecurityUiState(projectId, {
      selected, showSettings, showFilters, severity, checkFilter, engineFilter,
      repoFilter, relevanceFilter, reachFilter, groupBy, search, showSuppressed, selectedScanRoots,
    });
  });

  $effect(() => {
    void [selected, severity, checkFilter, engineFilter, repoFilter, relevanceFilter, reachFilter, groupBy, debouncedSearch, showSuppressed, fixAvailableOnly, hasCveOnly, comparisonFilter];
    limit = 100;
  });

  $effect(() => { void selected; selectedFingerprints.clear(); forceExpanded = null; });

  function resetSettings(saved: ProjectScans) {
    const rawRootExcludes = saved.settings.root_excludes ?? {};
    const clonedRootExcludes = Object.fromEntries(
      Object.entries(rawRootExcludes).map(([k, v]) => [k, [...v]]),
    );
    settings = {
      ...saved.settings,
      checks: [...saved.settings.checks],
      excludes: [...saved.settings.excludes],
      include_tests: saved.settings.include_tests ?? true,
      excluded_roots: [...(saved.settings.excluded_roots ?? [])],
      root_excludes: clonedRootExcludes,
    };
    excludes = saved.settings.excludes.join('\n');
    cron = saved.schedule?.cron ?? '';
    timezone = saved.schedule?.timezone ?? Intl.DateTimeFormat().resolvedOptions().timeZone ?? 'UTC';
    schedulePreview = saved.schedule;
  }

  function toggleSettings() {
    showSettings = !showSettings;
    if (showSettings && overview) {
      resetSettings(overview);
      void refreshPassive();
    }
  }

  function scanPollMs() {
    if (!active) return 60_000;
    return active.progress ? 1200 : 3500;
  }

  async function refresh(preferred?: string, signal?: AbortSignal): Promise<void> {
    const current = ++request;
    try {
      const isActivePoll = Boolean(signal && active && overview);
      const query = isActivePoll ? '?include_engines=false&include_dast=false' : !overview ? '?include_latest_detail=true' : '';
      const next = await api.get<ProjectScans>(`${base}${query}`, signal);
      if (!alive || current !== request) return;
      const id = preferred || selected;
      const choice = next.scans.find((item) => item.id === id) ?? next.scans[0];
      const last = latestFileScan(next.scans);
      const wasActive = !!active; const hadProgress = !!active?.progress;
      overview = isActivePoll && overview
        ? { ...next, engine: next.engine ?? overview.engine, opengrep: next.opengrep ?? overview.opengrep, nuclei: next.nuclei ?? overview.nuclei, gosec: next.gosec ?? overview.gosec, gitleaks: next.gitleaks ?? overview.gitleaks, govulncheck: next.govulncheck ?? overview.govulncheck, zap: next.zap ?? overview.zap }
        : next;
      if (wasActive !== !!active || hadProgress !== !!active?.progress) poller?.reschedule?.();
      if (!settings) resetSettings(overview);
      selected = choice?.id ?? '';
      const readDetail = !signal || scanDetailChanged(detail?.scan, choice);
      const readDiagnostics = !signal || scanDetailChanged(lastDiagnostics, last);
      const emb = next.latest_detail ?? null;
      const scan = !readDetail ? detail : !choice ? null : emb?.scan.id === choice.id ? emb : await api.get<SecurityScanDetail>(`${base}/scans/${choice.id}`, signal);
      const diagnosticScan = !readDiagnostics || !last ? null : last.id === scan?.scan.id ? scan : emb?.scan.id === last.id ? emb : await api.bg.get<SecurityScanDetail>(`${base}/scans/${last.id}`, signal);
      if (!alive || current !== request) return;
      if (readDetail) detail = scan;
      if (readDiagnostics) {
        onDiagnostics(diagnosticScan ? diagnostics(diagnosticScan) : []);
        lastDiagnostics = last;
      }
      error = '';
    } catch (e) {
      if (alive && current === request) error = loadErrorText(e);
    } finally {
      if (alive && current === request) loading = false;
    }
  }

  onMount(() => {
    void refreshPassive();
    poller = pollWhileVisible(async (signal) => {
      if (!overview || (active || overview.schedule) && !acting) await refresh(undefined, signal);
    }, { get ms() { return scanPollMs(); } });
    return () => {
      alive = false;
      poller?.stop();
      clearSnippetCache();
    };
  });

  async function action(run: () => Promise<void>) {
    acting = true;
    error = '';
    try { await run(); }
    catch (e) { error = loadErrorText(e); }
    finally { acting = false; }
  }

  function manage<T>(command: SecurityManageAction): Promise<T> {
    return api.post<T>(`${base}/manage`, command);
  }

  async function refreshPassive() {
    if (passiveLoading) return;
    passiveLoading = true;
    try {
      const result = await api.bg.get<ProjectPassiveAudit>(`${base}/dast`);
      if (!alive) return;
      passive = result;
      passiveConfig = result.confirmed?.run_config_id ?? result.candidates[0]?.run_config_id ?? '';
      passiveScheduled = result.confirmed?.scheduled ?? false;
      passiveError = '';
    } catch (e) {
      if (alive) passiveError = loadErrorText(e);
    } finally {
      if (alive) passiveLoading = false;
    }
  }

  async function confirmPassive() {
    const candidate = passiveCandidate;
    if (!candidate) return;
    const scheduled = passiveScheduled;
    const prompt = confirmPassivePrompt(candidate, scheduled);
    const accepted = await confirmer.ask(prompt.message, { title: prompt.title, confirmLabel: prompt.confirmLabel });
    if (!accepted) return;
    const command: ConfirmPassiveAudit = {
      run_config_id: candidate.run_config_id, url: candidate.url,
      allow_public: candidate.public, scheduled,
    };
    await action(async () => {
      await api.put<PassiveAuditTarget>(`${base}/dast`, command);
      await refreshPassive();
    });
  }

  /** The confirmation of `configId`'s saved URL; a confirmation of another configuration or URL is not shown as this one's. */
  function confirmationFor(audit: ProjectPassiveAudit | null, configId: string) {
    const confirmed = audit?.confirmed;
    return confirmed && confirmed.run_config_id === configId
      && audit.candidates.some((candidate) => candidate.run_config_id === configId && candidate.url === confirmed.url) ? confirmed : null;
  }

  /** Reopens the URL field for the selected run configuration, filled with its saved URL. */
  function editAuditUrl() {
    auditConfig = passiveConfig;
    auditUrl = passiveCandidate?.url ?? '';
    auditError = '';
    editingUrl = true;
  }

  /** Writes the audit URL into the run configuration (`OTTO_SECURITY_URL`); confirming it stays a separate step. */
  async function saveAuditUrl() {
    const config = auditTarget;
    const url = auditUrl.trim();
    if (!config || !url) return;
    auditError = '';
    await action(async () => {
      const saved = await ide.saveRunConfig({ ...config, env_overrides: { ...config.env_overrides, OTTO_SECURITY_URL: url } });
      if (!saved) return;
      await refreshPassive();
      if (!passive?.candidates.some((candidate) => candidate.run_config_id === saved.id)) {
        auditError = 'Otto can’t audit this URL. Use http://localhost:… or a public https:// address, without a login, query or #fragment.';
        return;
      }
      passiveConfig = saved.id;
      editingUrl = false;
    });
  }

  function revokePassive() {
    void action(async () => {
      await api.del(`${base}/dast`);
      await refreshPassive();
    });
  }

  async function toggleScheduledActive(input: HTMLInputElement) {
    const offer = passive?.active_schedule.offer;
    if (!input.checked) {
      await action(async () => {
        await api.del(`${base}/dast/schedule`);
        await refreshPassive();
      });
      return;
    }
    input.checked = false;
    if (!offer) return;
    const config = passive?.candidates.find((candidate) => candidate.run_config_id === offer.run_config_id);
    const runs = overview?.schedule?.cron === offer.cron ? overview.schedule.next_runs.slice(0, 3) : [];
    const until = day(new Date(Date.now() + 30 * 86_400_000).toISOString());
    const prompt = scheduledActivePrompt(offer, config?.run_config_name, runs, until, when);
    const accepted = await confirmer.ask(prompt.message, { title: prompt.title, confirmLabel: prompt.confirmLabel });
    if (!accepted) return;
    await action(async () => {
      await api.put(`${base}/dast/schedule`, offer);
      await refreshPassive();
    });
  }

  function runPassive() {
    void action(async () => {
      const scan = await api.post<{ id: string }>(`${base}/dast/run`);
      await refresh(scan.id);
    });
  }

  async function runActiveDast() {
    const confirmed = passive?.confirmed;
    if (!confirmed || !passiveRunReady) return;
    const prompt = activeDastPrompt(confirmed);
    const accepted = await confirmer.ask(prompt.message, { title: prompt.title, confirmLabel: prompt.confirmLabel });
    if (!accepted) return;
    const body: RunDastRequest = {
      active: true,
      run_config_id: confirmed.run_config_id,
      url: confirmed.url,
      confirmed_at: confirmed.confirmed_at,
    };
    await action(async () => {
      const scan = await api.post<{ id: string }>(`${base}/dast/run`, body);
      await refresh(scan.id);
    });
  }

  async function runOwaspZap() {
    const confirmed = passive?.confirmed;
    if (!confirmed || !passiveRunReady) return;
    const prompt = owaspZapPrompt(confirmed, overview?.zap ?? null);
    const accepted = await confirmer.ask(prompt.message, { title: prompt.title, confirmLabel: prompt.confirmLabel });
    if (!accepted) return;
    const body: RunDastRequest = {
      active: false,
      owasp_zap: true,
      run_config_id: confirmed.run_config_id,
      url: confirmed.url,
      confirmed_at: confirmed.confirmed_at,
    };
    await action(async () => {
      const scan = await api.post<{ id: string }>(`${base}/dast/run`, body);
      await refresh(scan.id);
    });
  }

  function handleScopeSelect(value: string) {
    if (value === '__all__') {
      selectedScanRoots = null;
      customScopeOpen = false;
    } else if (value === '__custom__') {
      if (!validSelectedRoots || validSelectedRoots.length === 0) {
        selectedScanRoots = activeProjectRoots.length ? [...activeProjectRoots] : [...projectRoots];
      }
      customScopeOpen = true;
    } else {
      selectedScanRoots = [value];
      customScopeOpen = false;
    }
  }

  function toggleCustomScanRoot(root: string, checked: boolean) {
    const current = new Set(validSelectedRoots ?? activeProjectRoots);
    if (checked) current.add(root);
    else current.delete(root);
    selectedScanRoots = [...current];
  }

  function scanNow() {
    void action(async () => {
      const scoped = validSelectedRoots;
      const body: StartSecurityScanRequest | undefined = scoped && scoped.length > 0 ? { roots: scoped } : undefined;
      const result = body
        ? await api.post<{ id: string }>(`${base}/scans`, body)
        : await api.post<{ id: string }>(`${base}/scans`);
      customScopeOpen = false;
      await refresh(result.id);
    });
  }

  function cancel() {
    if (!active) return;
    const id = active.id;
    void action(async () => {
      await api.del(`${base}/scans/${id}`);
      await refresh(id);
    });
  }

  function changeCheck(check: SecurityCheck, checked: boolean) {
    if (!settings) return;
    settings.checks = checked ? [...settings.checks, check] : settings.checks.filter((item) => item !== check);
  }

  function preview() {
    void action(async () => {
      schedulePreview = await manage<SecuritySchedule>({ action: 'preview_schedule', schedule: { cron, timezone } });
    });
  }

  function saveSettings(event: SubmitEvent) {
    event.preventDefault();
    if (!settings) return;
    const config: ScanSettings = {
      ...settings,
      excludes: excludes.split('\n').map((line) => line.trim()).filter(Boolean),
      include_tests: settings.include_tests ?? true,
      excluded_roots: settings.excluded_roots ?? [],
      root_excludes: settings.root_excludes ?? {},
    };
    const schedule = cron.trim() ? { cron, timezone } : null;
    void action(async () => {
      if (schedule) await manage({ action: 'preview_schedule', schedule });
      const saved = await api.put<ScanSettings>(base, config);
      if (overview) overview = { ...overview, settings: saved };
      schedulePreview = await manage<SecuritySchedule | null>({ action: 'set_schedule', schedule });
      await refresh();
      if (!error) showSettings = false;
    });
  }

  async function suppress(finding: SecurityFinding) {
    const old = detail?.annotations.suppressions[finding.fingerprint];
    const reason = old ? null : await confirmer.promptText('Why should this finding be suppressed?', {
      title: 'Suppress finding', confirmLabel: 'Suppress',
      validate: (value) => value.trim() && new TextEncoder().encode(value).length <= 800
        ? null : 'Enter a reason of 1–800 bytes.',
    });
    if (!old && reason === null) return;
    await action(async () => {
      await manage({ action: 'set_suppression', fingerprint: finding.fingerprint, reason });
      await refresh();
    });
  }

  function selectBaseline() {
    if (detail?.scan.status !== 'completed') return;
    const scan_id = overview?.baseline === detail.scan.id ? null : detail.scan.id;
    void action(async () => {
      await manage({ action: 'set_baseline', scan_id });
      await refresh();
    });
  }

  function toggleSelectFingerprints(fingerprints: string[], checked: boolean) {
    for (let i = 0; i < fingerprints.length; i += 1) {
      if (checked) selectedFingerprints.add(fingerprints[i]); else selectedFingerprints.delete(fingerprints[i]);
    }
  }
  function selectAllVisibleFindings() {
    for (let i = 0; i < filteredFindings.length; i += 1) { const fp = filteredFindings[i].fingerprint; if (!suppressions[fp]) selectedFingerprints.add(fp); }
  }
  async function bulkSuppressSelected() {
    const targets = [...selectedFingerprints].filter((fp) => !suppressions[fp]);
    if (targets.length === 0) { selectedFingerprints.clear(); return; }
    const plural = targets.length === 1 ? 'finding' : 'findings';
    const reason = await confirmer.promptText(`Why should these ${targets.length} ${plural} be suppressed?`, {
      title: `Suppress ${targets.length} ${plural}`, confirmLabel: 'Suppress',
      validate: (value) => value.trim() && new TextEncoder().encode(value).length <= 800 ? null : 'Enter a reason of 1–800 bytes.',
    });
    if (reason === null) return;
    await action(async () => {
      await Promise.all(targets.map((fingerprint) => manage({ action: 'set_suppression', fingerprint, reason })));
      selectedFingerprints.clear();
      await refresh();
      toasts.success(`Suppressed ${targets.length} ${plural}`);
    });
  }
  function exportSarif() {
    if (detail?.scan.status !== 'completed') return;
    const id = detail.scan.id;
    void action(async () => { await downloadSarifReport(base, id); toasts.success('Exported SARIF report'); });
  }
  function exportReport(format: 'markdown' | 'json') {
    if (detail?.scan.status !== 'completed') return;
    const id = detail.scan.id;
    void action(async () => {
      if (format === 'markdown') await downloadMarkdownReport(base, id, true); else await downloadJsonReport(base, id, true);
      toasts.success(format === 'markdown' ? 'Exported Markdown report' : 'Exported JSON report');
    });
  }
  function openDiscoveredEndpoint(endpoint: DiscoveredEndpoint) {
    onOpen({ fingerprint: `route:${endpoint.root}:${endpoint.method}:${endpoint.path}`, engine: endpoint.framework, check: 'sast', severity: 'low', root: endpoint.root, path: endpoint.file, line: endpoint.line ?? 1, rule: `${endpoint.method} ${endpoint.path}`, title: `${endpoint.method} ${endpoint.path}`, description: '', fix: '' });
  }
  function importSarif(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    void action(async () => {
      if (file.size > 16 * 1024 * 1024) throw new Error('Choose a SARIF file smaller than 16 MiB.');
      const sarif: unknown = JSON.parse(await file.text());
      const result = await manage<{ scan_id: string }>({ action: 'import_sarif', sarif });
      await refresh(result.scan_id);
    });
  }
  function toggleSeverityChip(level: SecuritySeverity) { severity = severity === level ? 'all' : level; }
  function toggleEngineChip(engine: string) { engineFilter = engineFilter === engine ? 'all' : engine; }
  function resetAllFilters() {
    severity = 'all'; checkFilter = 'all'; engineFilter = 'all'; repoFilter = 'all';
    reachFilter = 'all'; relevanceFilter = 'actionable'; search = ''; debouncedSearch = '';
    showSuppressed = false; fixAvailableOnly = false; hasCveOnly = false; comparisonFilter = 'all';
  }
  function toggleExpandAllGroups() { forceExpanded = !forceExpanded; forceExpandedSeq += 1; }

  function securityMore(): MenuItem[] {
    const completed = detail?.scan.status === 'completed';
    const items: MenuItem[] = [
      { label: 'Export report (Markdown)', disabled: acting || !completed, action: () => exportReport('markdown') },
      { label: 'Export report (JSON)', disabled: acting || !completed, action: () => exportReport('json') },
      { label: 'Export SARIF', disabled: acting || !completed, action: exportSarif },
      { label: 'Import SARIF', disabled: acting, action: () => importInput?.click() },
      { label: showRoutes ? 'Hide API routes / OpenAPI' : 'Discover API routes / OpenAPI', disabled: acting, action: () => { showRoutes = !showRoutes; } },
      { label: overview?.baseline && overview.baseline === detail?.scan.id ? 'Clear baseline' : 'Set baseline', disabled: acting || !completed, action: selectBaseline },
    ];
    if (passiveRunReady) {
      items.push({ label: 'Run active scan (Nuclei)…', disabled: acting || passiveLoading || !!active, action: () => void runActiveDast() });
      items.push({ label: 'Run OWASP ZAP baseline…', disabled: acting || passiveLoading || !!active, action: () => void runOwaspZap() });
    }
    if (typeof onAudit === 'function') {
      items.push({ label: 'Run defensive security audit (Thread)…', disabled: acting, action: () => onAudit?.() });
    }
    return items;
  }
</script>

{#snippet findingsSection()}
  <SecurityFindingsToolbar
    bind:search bind:groupBy bind:showFilters bind:severity bind:checkFilter bind:engineFilter
    bind:repoFilter bind:reachFilter bind:relevanceFilter bind:showSuppressed bind:fixAvailableOnly bind:hasCveOnly bind:comparisonFilter
    hasExistingHistory={existing.size > 0} {hasMultiGroups} allExpanded={Boolean(forceExpanded)}
    selectedCount={selectedFingerprints.size} {acting} {activeSecondaryFilters} {summary}
    groupCount={groups.length} findingCount={filteredFindings.length}
    onReset={resetAllFilters} onToggleExpandAll={toggleExpandAllGroups} onToggleSeverity={toggleSeverityChip}
    onSelectAllVisible={selectAllVisibleFindings} onClearSelection={() => selectedFingerprints.clear()}
    onBulkSuppress={() => void bulkSuppressSelected()}
  />
  {#if groups.length === 0}
    <EmptyState
      icon="shield"
      title={detail?.findings.length ? 'No matching findings' : 'No findings in this scan'}
      body={detail?.findings.length && (activeSecondaryFilters > 0 || search.trim()) ? 'Try clearing a filter or showing runtime-mitigated findings.' : undefined}
      actionLabel={detail?.findings.length && (activeSecondaryFilters > 0 || search.trim()) ? 'Reset filters' : undefined}
      onaction={detail?.findings.length && (activeSecondaryFilters > 0 || search.trim()) ? resetAllFilters : undefined}
    />
  {:else}
    <ul class="sec-groups" aria-label="Security findings">
      {#each visibleGroups as group (group.key)}
        <SecurityFindingGroup
          {group} {suppressions} {existing} {baseline} {acting} {forceExpanded} {forceExpandedSeq}
          selectedSet={selectedFingerprints} onToggleSelect={toggleSelectFingerprints}
          {onOpen} {onDraft} onSuppress={(finding) => void suppress(finding)}
        />
      {/each}
    </ul>
    {#if groups.length > limit}
      <div class="sec-more-wrap">
        <button type="button" class="btn small" onclick={() => { limit += 100; }}>
          Show more findings ({groups.length - limit} more {groups.length - limit === 1 ? 'group' : 'groups'})
        </button>
      </div>
    {/if}
  {/if}
{/snippet}

<PageHeader title="Security" subtitle={projectName} icon="shield" more={securityMore}>
  {#snippet leading()}
    <button type="button" class="btn small ghost" onclick={onBack}>Back to IDE</button>
  {/snippet}
  {#snippet actions()}
    <button type="button" class="btn small ghost" onclick={() => { showRoutes = !showRoutes; }}
      disabled={acting} aria-expanded={showRoutes}>API Routes</button>
    <button type="button" class="btn small ghost" onclick={toggleSettings}
      disabled={!settings || acting} aria-expanded={showSettings}>Settings</button>
    {#if onAudit}
      <button type="button" class="btn small ghost" onclick={onAudit} disabled={acting}>AI Audit</button>
    {/if}
    {#if passiveRunReady}
      <button type="button" class="btn small ghost" onclick={runPassive} disabled={acting || passiveLoading || !!active}>Run passive audit</button>
    {/if}
    {#if active}
      <button type="button" class="btn small" onclick={cancel} disabled={acting}>Cancel scan</button>
    {:else if overview?.scans.length}
      <button
        type="button"
        class="btn small primary"
        onclick={scanNow}
        disabled={acting || (customScopeOpen && (!validSelectedRoots || validSelectedRoots.length === 0))}
      >Scan now</button>
    {/if}
  {/snippet}
</PageHeader>

<PageBody width="full">
  <input hidden type="file" accept=".sarif,.json,application/sarif+json" bind:this={importInput} onchange={importSarif} />
  <div class="security" data-testid="ide-security-page">
    {#if loading}
      <LoadState what="project security" variant="page" loading empty />
    {:else if error && !overview}
      <EmptyState variant="page" headingLevel={2} tone="error" title="Couldn’t load security scans"
        body={error} actionLabel="Retry" onaction={() => { loading = true; void refresh(); }} />
    {:else}
      {#if error}<p class="sec-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}

      {#if showSettings && settings}
        <SecuritySettingsPanel
          {base} bind:settings {checkLabels} roots={projectRoots}
          bind:excludes bind:cron bind:timezone {schedulePreview}
          {acting} active={!!active} {passive} bind:passiveConfig bind:passiveScheduled
          {passiveError} {passiveLoading} {passiveCandidate} {confirmedHere}
          {scheduledActiveOn} {scheduledActiveLine} {editingUrl} {auditTarget}
          runConfigs={ide.runConfigs} bind:auditUrl {auditError} zapVersion={overview?.zap ?? null} {when}
          onChangeCheck={changeCheck} onPreviewSchedule={preview} onSaveSettings={saveSettings}
          onRefreshPassive={() => void refreshPassive()} onEditAuditUrl={editAuditUrl}
          onCancelEditAuditUrl={() => { editingUrl = false; auditError = ''; }}
          onSaveAuditUrl={() => void saveAuditUrl()} onAuditConfigChange={(id) => { auditConfig = id; }}
          onConfirmPassive={() => void confirmPassive()} onRunPassive={runPassive}
          onRunActiveDast={() => void runActiveDast()} onRunOwaspZap={() => void runOwaspZap()}
          onRevokePassive={revokePassive} onToggleScheduledActive={(input) => void toggleScheduledActive(input)}
          onEdgeAuditDone={(scanId) => refresh(scanId)}
        />
      {/if}

      {#if showRoutes}
        <SecurityRoutesPanel {base} {projectName} onOpenEndpoint={openDiscoveredEndpoint} onClose={() => { showRoutes = false; }} />
      {/if}
      <SecurityReviewsLine roots={projectRoots} />
      {#if overview?.schedule && !showSettings}
        <p class="sec-muted">Next scan {overview.schedule.next_runs[0] ? when(overview.schedule.next_runs[0], overview.schedule.timezone) : 'unavailable'} · {overview.schedule.timezone}</p>
      {/if}
      {#if installedEngines.length > 0}
        <details class="sec-engines-details">
          <summary>Scanners ({installedEngines.length} ready) · {installedEngines.map((e) => e.name).join(', ')}</summary>
          <div class="sec-engine-list">{#each installedEngines as eng (eng.name)}<span>{eng.name} {eng.version} · updated {when(eng.updated_at)}</span>{/each}</div>
        </details>
      {/if}
      {#if projectRoots.length > 1 && !active}
        <SecurityScanScopePicker {projectRoots} {activeProjectRoots} bind:selectedScanRoots bind:customScopeOpen onScopeSelect={handleScopeSelect} onToggleRoot={toggleCustomScanRoot} />
      {/if}

      {#if !overview?.scans.length}
        <EmptyState variant="page" headingLevel={2} icon="shield" title="No security scans yet"
          body="Run a scan to review findings and build a project history." actionLabel="Scan now" onaction={scanNow} />
      {:else}
        <div class="sec-scan-header">
          <label class="sec-field sec-scan-picker">
            <span>Scan</span>
            <select value={selected} onchange={(event) => { limit = 100; void refresh(event.currentTarget.value); }}>
              {#each overview.scans as scan (scan.id)}
                <option value={scan.id}>
                  {when(scan.created_at)}{scan.trigger === 'scheduled' ? ' · scheduled' : ''}{scan.engines.some((run) => run.name === 'nuclei') ? ' · active' : ''}{scan.engines.some((run) => run.name === 'owasp-zap') ? ' · OWASP ZAP' : ''} · {scan.status} · {scan.count} findings
                </option>
              {/each}
            </select>
          </label>
        </div>

        {#if detail}
          <SecurityScanStatus
            {detail} {scannedScope} {summary} {isTruncated} {liveProgress}
            {severity} {engineFilter} {repoFilter} {relevanceFilter}
            onToggleSeverity={toggleSeverityChip} onToggleEngine={toggleEngineChip}
            onToggleRepo={(path) => { repoFilter = repoFilter === path ? 'all' : path; }}
            onToggleMitigated={() => { relevanceFilter = relevanceFilter === 'runtime_mitigated' ? 'actionable' : 'runtime_mitigated'; }}
          />
        {/if}

        {#if detail?.scan.status === 'failed'}
          <EmptyState tone="error" title="Scan failed" body={detail.scan.error ?? 'Start a new scan to retry.'} />
        {:else if detail?.scan.status === 'queued' || detail?.scan.status === 'running'}
          {#if detail.findings.length > 0}
            {@render findingsSection()}
          {/if}
        {:else if detail?.scan.status === 'cancelled'}
          <p use:announceShown={'Scan canceled'}>Scan canceled</p>
        {:else if detail}
          {#if detail.scan.engines.length}
            <p class="sec-muted">{detail.scan.engines.map((run) =>
              `${engineLabel(run.name)} · ${run.mode} · ${(run.metrics.wall_ms / 1000).toFixed(1)} s`).join(' / ')}</p>
          {/if}
          {#each detail.scan.skipped ?? [] as note (note.engine)}
            <p class={note.failed ? 'sec-error' : 'sec-muted'}>{note.failed ? note.reason : `${engineLabel(note.engine)} skipped: ${note.reason}`}</p>
          {/each}
          {@render findingsSection()}
        {/if}

        {#if completed.length > 1}
          <details class="sec-trend"><summary>Finding trend</summary>
            <ul aria-label="Findings in recent completed scans">
              {#each completed.slice(0, 8).reverse() as scan (scan.id)}
                <li><span>{when(scan.created_at)}</span>
                  <meter value={scan.count} min="0" max={maxTrend} aria-label={`${scan.count} findings`}></meter>
                  <span>{scan.count}</span></li>
              {/each}
            </ul>
          </details>
        {/if}
      {/if}
    {/if}
  </div>
</PageBody>

<style>
  .security { display: grid; gap: var(--sp-5); min-inline-size: 0; max-inline-size: var(--list-col); margin-inline: auto; padding-block-end: var(--sp-8); }
  .sec-engine-list, .sec-muted { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .sec-engine-list, .sec-scan-header { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-4); }
  .sec-error { margin: 0; font-size: var(--fs-s); color: var(--danger); }
  .sec-scan-picker { flex: 1 1 280px; }
  .sec-field { display: grid; gap: var(--sp-2); font-size: var(--fs-xs); color: var(--text-dim); min-inline-size: 0; }
  .sec-field select { inline-size: 100%; min-inline-size: 0; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); padding: var(--sp-3) var(--sp-4); font-size: var(--fs-s); }
  .sec-groups { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--sp-4); }
  .sec-more-wrap { display: flex; justify-content: center; }
  .sec-trend { border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); padding: var(--sp-5); }
  .sec-trend ul { list-style: none; margin: var(--sp-4) 0 0; padding: 0; }
  .sec-trend li { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-4); padding-block: var(--sp-2); font-size: var(--fs-s); }
  .sec-trend meter { min-inline-size: 50px; flex: 1; }
  .sec-engines-details { font-size: var(--fs-xs); color: var(--text-dim); }
  .sec-engines-details summary { cursor: pointer; user-select: none; }
  .sec-engines-details .sec-engine-list { margin-block-start: var(--sp-3); padding: var(--sp-3) var(--sp-4); border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); }
</style>
