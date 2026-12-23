<script lang="ts">
  import SecurityFirstReport from './SecurityFirstReport.svelte'; import { formatDate, formatDateTime } from '../../../lib/intlCache';
  import { reportOpener, type ReportView } from './reportEditor';
  import { onMount, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte'; import { usePageActive } from '../../../lib/pageActive.svelte'; import { useResourceSync } from '../../../lib/resourceSync.svelte'; import type { Poller } from '../../../lib/poll'; const isPageActive = usePageActive();
  import { announceShown } from '../../../lib/announce.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import ReportNavigation from './ReportNavigation.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type {
    ConfirmPassiveAudit, DiscoveredEndpoint, PassiveAuditTarget, ProjectPassiveAudit, ProjectScans, RunDastRequest,
    ScanSettings, SecurityCheck, SecurityFinding, SecurityManageAction, SecurityScanDetail,
    SecurityScanSummary, SecuritySchedule, SecuritySeverity, StartSecurityScanRequest,
  } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import type { IdeDiagnostic } from '../store/ideTypes';
  import { EditorReportRefresh } from './editorReportRefresh.svelte';
  import { linkReview } from './reviewLink';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { chooseReport, confirmationFor, latestFileScan, projectSecurityPath, readScanDetail, scanDetailChanged } from './projectSecurityData';
  import { getSecurityUiState, setSecurityUiState, type SecurityGroupBy, type SecurityRelevanceFilter } from './projectSecurity.svelte';
  import {
    buildScannedScopeSummary, countActiveSecondaryFilters, filterFindings,
    groupFindings, summarizeFindings, type SecurityFilterState, type ReachFilter,
  } from './securityViewModel';
  import SecurityTrend from './SecurityTrend.svelte';
  import { SeverityVisibility } from './severityVisibility.svelte';
  import { lookupCandidates } from './securityLookup';
  import { bulkReview, countOutside, promptSuppression, pruneSelection } from './bulkReview';
  import { reviewRows, reviewState, selectableIds, type ReviewFilter } from './securityReportActions';
  import SecurityImport from './SecurityImport.svelte';
  import SecurityReviewCounts from './SecurityReviewCounts.svelte';
  import { clearSnippetCache } from './securitySnippet';
  import { reportExports } from './securityReportExport';
  import { activeDastPrompt, confirmPassivePrompt, owaspZapPrompt, scheduledActivePrompt } from './securityDastPrompts';
  import SecurityResults from './SecurityResults.svelte';
  import { focusCollapsedControl, GROUP_PAGE_SIZE, ReportReturn, reportQuickFilters, revealPanel, settingsButton } from './reportReturn';
  import SecurityPanelBoundary from './SecurityPanelBoundary.svelte';
  import { ReportCue } from './reportCue';
  import { formKey, formSettings, settingsForm, settingsStep } from './settingsForm';
  import IdeSavedElsewhere from '../settings/IdeSavedElsewhere.svelte';
  import SecurityFindingGroup from './SecurityFindingGroup.svelte';
  import SecurityFindingsToolbar from './SecurityFindingsToolbar.svelte';
  import SecurityReviewRules from './SecurityReviewRules.svelte';
  import SecurityRoutesPanel from './SecurityRoutesPanel.svelte';
  import SecurityReportBar from './SecurityReportBar.svelte';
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
    reportView: ReportView;
    onDraft: (finding: SecurityFinding) => void;
    onAudit?: () => void;
    onDiagnostics: (items: IdeDiagnostic[]) => void;
  }

  let { projectId, projectName, roots = [], onBack, onOpen, reportView, onDraft, onAudit, onDiagnostics }: Props = $props();
  const initialUi = untrack(() => getSecurityUiState(projectId));
  const Compare = lazyComponent(() => import('./SecurityCompare.svelte'));
  const Continuity = lazyComponent(() => import('./ReviewContinuity.svelte'));
  let comparing = $state('');
  let continuityOpen = $state(false);
  const Handoff = lazyComponent(() => import('./SecurityHandoff.svelte'));
  let followUp = $state.raw<{ projectId: string; finding: SecurityFinding; scan: SecurityScanSummary } | null>(null);
  let overview = $state.raw<ProjectScans | null>(null);
  let detail = $state.raw<SecurityScanDetail | null>(null);
  let selected = $state(initialUi.selected);
  let settings = $state<ScanSettings | null>(null);
  let loading = $state(true);
  let error = $state('');
  let acting = $state(false);
  let showSettings = $state(false); // Never restored: an open panel above a restored scroll position would make the first click close it unseen.
  let showRoutes = $state(false);
  let showFilters = $state(initialUi.showFilters);
  let showSuppressed = $state(initialUi.showSuppressed);
  let reviewFilter = $state<ReviewFilter>(initialUi.reviewFilter ?? 'all');
  let metadata = $state.raw(initialUi.metadata);
  const levels = untrack(() => new SeverityVisibility(projectId, initialUi.severity));
  let checkFilter = $state(initialUi.checkFilter);
  let engineFilter = $state(initialUi.engineFilter);
  let repoFilter = $state(initialUi.repoFilter);
  let relevanceFilter = $state<SecurityRelevanceFilter>(initialUi.relevanceFilter);
  let reachFilter = $state(initialUi.reachFilter);
  let groupBy = $state<SecurityGroupBy>(initialUi.groupBy);
  let search = $state(initialUi.search);
  let debouncedSearch = $state(initialUi.search);
  const reportReturn: ReportReturn = untrack(() => new ReportReturn(projectId, () => detail?.scan, () => ({ ...quick })));
  const quickFilters = reportQuickFilters(reportReturn, initialUi.selected);
  const quick = $state(quickFilters.initial);
  let forceExpanded = $state<boolean | null>(null);
  let forceExpandedSeq = $state(0);
  let selectedFingerprints = new SvelteSet<string>();
  let selectedScanRoots = $state<string[] | null>(initialUi.selectedScanRoots);
  let customScopeOpen = $state(false);
  let limit = $state(GROUP_PAGE_SIZE);
  let cron = $state('');
  let timezone = $state('UTC');
  let excludes = $state('');
  let schedulePreview = $state<SecuritySchedule | null>(null);
  let savedKey = ''; // the saved version the form started from
  let savedElsewhere = $state(false);
  let passive = $state<ProjectPassiveAudit | null>(null);
  let passiveConfig = $state('');
  let passiveScheduled = $state(false);
  let passiveError = $state('');
  let passiveLoading = $state(false);
  let auditConfig = $state('');
  let auditUrl = $state('');
  let auditError = $state('');
  let editingUrl = $state(false);
  let importer = $state<ReturnType<typeof SecurityImport>>();
  let results = $state<ReturnType<typeof SecurityResults>>();
  let request = 0;
  let alive = true;
  let poller: Poller | undefined;
  const editorReport = new EditorReportRefresh();

  const base = $derived(projectSecurityPath(projectId));
  const projectRoots = $derived(overview?.roots?.length ? overview.roots : roots);
  const excludedRootSet = $derived(new Set(overview?.settings.excluded_roots ?? []));
  const traceRoots = $derived.by(() => {
    const allowed = new Set(projectRoots);
    return (detail?.scan.scanned_roots ?? []).map(root => allowed.has(root) ? root : null);
  });
  const activeProjectRoots = $derived(projectRoots.filter((r) => !excludedRootSet.has(r)));
  const validSelectedRoots = $derived(
    selectedScanRoots ? selectedScanRoots.filter((r) => projectRoots.includes(r)) : null,
  );
  const invalidScope = $derived(validSelectedRoots?.length === 0);
  const showScope = $derived(projectRoots.length > 1 || selectedScanRoots !== null);
  const passiveCandidate = $derived(passive?.candidates.find((candidate) => candidate.run_config_id === passiveConfig));
  const auditTarget = $derived(ide.runConfigs.find((config) => config.id === auditConfig) ?? ide.runConfigs[0]);
  const confirmedHere = $derived(confirmationFor(passive, passiveConfig));
  const passiveRunReady = $derived(!!passive?.confirmed && passive.candidates.some((candidate) =>
    candidate.run_config_id === passive?.confirmed?.run_config_id && candidate.url === passive?.confirmed?.url));
  const active = $derived(overview?.scans.find((scan) => scan.status === 'running' || scan.status === 'queued'));
  const grant = $derived(passive?.active_schedule.grant ?? null);
  const scheduledActiveOn = $derived(!!grant && !grant.invalidated_at);
  const day = (date: string) => formatDate(date, { day: 'numeric', month: 'short', year: 'numeric' });
  const scheduledActiveLine = $derived(scheduledActiveOn && grant ? `On for ${grant.target_url} until ${day(grant.expires_at)}`
    : grant?.invalid_reason ? `Paused: ${grant.invalid_reason}`
    : passive?.active_schedule.blocked ? `Off · ${passive.active_schedule.blocked}` : 'Off');

  const visibleDetail = $derived(levels.visible(detail));
  const allReviews = $derived(reviewState(detail));
  const { inProgress, suppressions, falsePositives, counts } = $derived(allReviews);
  const reviewMatches = $derived(reviewRows(visibleDetail?.findings ?? [], showSuppressed ? reviewFilter : 'all', allReviews));
  const existing = $derived(new Set(detail?.annotations.existing));
  const baseline = $derived(new Set(detail?.annotations.baseline));
  const filterState = $derived({ metadata, reviewFilter, severity: levels.priority, checkFilter, engineFilter, repoFilter, relevanceFilter, reachFilter, search: debouncedSearch, showSuppressed, ...quick });
  const summaryRows = $derived(detail === visibleDetail ? reviewMatches : reviewRows(detail?.findings ?? [], showSuppressed ? reviewFilter : 'all', allReviews));
  const summary = $derived(summarizeFindings(detail, showSuppressed, relevanceFilter, suppressions, summaryRows));
  const visibleSummary = $derived(detail === visibleDetail ? summary : summarizeFindings(visibleDetail, showSuppressed, relevanceFilter, suppressions, reviewMatches));
  const scannedScope = $derived(buildScannedScopeSummary(detail, projectRoots));
  const repoLabels = $derived(scannedScope?.labels);
  const candidates = $derived(lookupCandidates(reviewMatches, debouncedSearch, reachFilter));
  const filteredFindings = $derived(filterFindings(candidates.rows, suppressions, { ...filterState, search: candidates.search }, existing));
  const groups = $derived(groupFindings(filteredFindings, groupBy, repoLabels));
  const visibleGroups = $derived(groups.slice(0, limit));
  const matchingIds = $derived(selectableIds(groups, suppressions));
  const displayedIds = $derived(groups.length > limit ? selectableIds(visibleGroups, suppressions) : matchingIds);
  $effect(() => { if (selectedFingerprints.size) pruneSelection(selectedFingerprints, matchingIds); });
  const hiddenCount = $derived(countOutside(selectedFingerprints, displayedIds));
  const hasMultiGroups = $derived(groups.some((g) => g.findings.length > 1));
  const activeSecondaryFilters = $derived(countActiveSecondaryFilters(filterState) + levels.hidden.length);
  const isTruncated = $derived(Boolean(detail?.truncated || detail?.scan.truncated));
  const liveProgress = $derived(
    detail?.scan.status === 'queued' || detail?.scan.status === 'running'
      ? (detail.progress ?? detail.scan.progress ?? (active?.id === detail.scan.id ? active.progress : null) ?? null)
      : null,
  );
  const completed = $derived((overview?.scans ?? []).filter((scan) => scan.status === 'completed'));
  const hasHistory = $derived(existing.size > 0 || completed.some(s => s.created_at < (detail?.scan.created_at ?? '')));
  const when = (date: string, timeZone?: string) => Number.isFinite(Date.parse(date)) ? formatDateTime(date, { timeZone }) : 'Date unavailable';

  $effect(() => {
    const q = search;
    if (!q.trim()) { debouncedSearch = ''; return; }
    const timer = setTimeout(() => { debouncedSearch = q; }, 100);
    return () => clearTimeout(timer);
  });

  $effect(() => {
    setSecurityUiState(projectId, {
      selected, showSettings, showFilters, metadata, reviewFilter, severity: levels.priority, checkFilter, engineFilter,
      repoFilter, relevanceFilter, reachFilter, groupBy, search, showSuppressed, selectedScanRoots,
    });
  });

  $effect(() => {
    void [selected, metadata, levels.priority, levels.hidden, checkFilter, engineFilter, repoFilter, relevanceFilter, reachFilter, groupBy, debouncedSearch, showSuppressed, reviewFilter, quick.fixAvailableOnly, quick.hasCveOnly, quick.comparisonFilter];
    limit = GROUP_PAGE_SIZE;
  });
  // A saved view that asks for reviewed rows stays empty when no rows qualify.
  // Clearing that filter automatically would silently replace it with all rows.
  $effect(() => { if (!showSuppressed) reviewFilter = 'all'; });
  $effect(() => { void selected; selectedFingerprints.clear(); forceExpanded = null; });

  function resetSettings(saved: ProjectScans) {
    const form = settingsForm(saved);
    ({ settings, excludes, cron, timezone } = form);
    schedulePreview = saved.schedule;
    savedKey = formKey(form);
    savedElsewhere = false;
  }
  /** Settings saved in another window: an unedited form shows them, edits stay with a line above. */
  function followSettings(saved: ProjectScans) {
    const next = formKey(settingsForm(saved));
    const form = settings && showSettings ? formKey({ settings, excludes, cron, timezone }) : savedKey;
    const step = settingsStep(savedKey, form, next);
    if (step === 'load') resetSettings(saved);
    else savedElsewhere = step === 'moved';
  }

  let page = $state<HTMLDivElement>();
  function toggleSettings() {
    showSettings = !showSettings;
    if (showSettings && overview) { resetSettings(overview); void refreshPassive(); }
    if (showSettings) void revealPanel(page, 'settings');
  }
  function toggleRoutes() { showRoutes = !showRoutes; if (showRoutes) void revealPanel(page, 'routes'); }

  function scanPollMs() {
    if (!active) return 60_000;
    return active.progress ? 1200 : 3500;
  }

  /** `cued`: something changed in another window. A whole read in the background; it throws when it fails. */
  async function refresh(preferred?: string, signal?: AbortSignal, cued = false): Promise<void> {
    const current = ++request, whole = !signal || cued;
    editorReport.invalidate(!signal);
    if (preferred && preferred !== selected) {
      clearSnippetCache(); selected = preferred; quickFilters.change(selected, quick);
      if (reachFilter === 'needs_review') reachFilter = 'all';
      detail = null;
    }
    if (!detail) error = '';
    try {
      const isActivePoll = Boolean(!whole && active && overview);
      const query = isActivePoll ? '?include_engines=false&include_dast=false' : !overview ? '?include_latest_detail=true' : '';
      const next = await api.get<ProjectScans>(`${base}${query}`, signal);
      if (!alive || current !== request) return;
      const choice = chooseReport(next.scans, preferred, selected, { user: auth.me?.id, workspace: ws.currentId, project: projectId });
      const last = latestFileScan(next.scans);
      const wasActive = !!active; const hadProgress = !!active?.progress;
      overview = isActivePoll && overview
        ? { ...next, engine: next.engine ?? overview.engine, opengrep: next.opengrep ?? overview.opengrep, nuclei: next.nuclei ?? overview.nuclei, gosec: next.gosec ?? overview.gosec, gitleaks: next.gitleaks ?? overview.gitleaks, govulncheck: next.govulncheck ?? overview.govulncheck, zap: next.zap ?? overview.zap }
        : next;
      if (wasActive !== !!active || hadProgress !== !!active?.progress) poller?.reschedule?.();
      followSettings(overview);
      selected = choice?.id ?? '';
      quickFilters.change(selected, quick);
      if (detail && detail.scan.id !== selected) { clearSnippetCache(); detail = null; }
      const readDetail = whole || scanDetailChanged(detail?.scan, choice);
      const readDiagnostics = whole || scanDetailChanged(editorReport.last, last);
      const emb = next.latest_detail ?? null;
      const scan = !readDetail ? detail : !choice ? null : emb?.scan.id === choice.id ? emb : await readScanDetail(base, choice.id, signal);
      if (!alive || current !== request) return;
      if (readDetail) { detail = scan; limit = reportReturn.restore(() => groups) ?? limit; }
      error = ''; loading = false;
      if (readDiagnostics) await editorReport.update(base, last, scan?.scan.id === last?.id ? scan : emb, onDiagnostics, { signal });
    } catch (e) {
      if (alive && current === request) {
        if (cued) throw e;
        error = loadErrorText(e);
      }
    } finally {
      if (alive && current === request) loading = false;
    }
  }
  const cue = new ReportCue(() => poller?.now({ background: true }), (signal) => refresh(undefined, signal, true));
  useResourceSync({ kinds: ['ide_security'], ignoreOwn: true, refetch: () => cue.mark() }); // scans, reviews and settings from another window
  $effect(() => { if (!acting) cue.settled(); });
  onMount(() => {
    void refreshPassive();
    poller = pagePollWhileVisible(async (signal) => {
      if (cue.owed && overview && !acting) return cue.take(signal);
      if (!overview || (active || overview.schedule) && !acting) await refresh(undefined, signal);
    }, { get ms() { return scanPollMs(); } }, isPageActive);
    return () => {
      alive = false;
      editorReport.invalidate();
      exportNotice.clear();
      poller?.stop();
      clearSnippetCache();
    };
  });

  async function action(run: () => Promise<void>) {
    if (acting || (typeof alive === 'boolean' && !alive)) return; acting = true;
    error = '';
    try { await run(); }
    catch (e) { if (typeof alive !== 'boolean' || alive) error = loadErrorText(e); }
    finally { if (typeof alive !== 'boolean' || alive) acting = false; }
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
    if (!accepted || (typeof alive === 'boolean' && !alive) || acting) return;
    const command: ConfirmPassiveAudit = {
      run_config_id: candidate.run_config_id, url: candidate.url,
      allow_public: candidate.public, scheduled,
    };
    await action(async () => {
      await api.put<PassiveAuditTarget>(`${base}/dast`, command);
      await refreshPassive();
    });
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
    if (!accepted || (typeof alive === 'boolean' && !alive) || acting) return;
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
    if (!accepted || (typeof alive === 'boolean' && !alive) || acting) return;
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
    if (!accepted || (typeof alive === 'boolean' && !alive) || acting) return;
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
      if (!validSelectedRoots) {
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
    if (acting || active || invalidScope) return;
    void action(async () => {
      const scoped = validSelectedRoots;
      const body: StartSecurityScanRequest | undefined = scoped ? { roots: scoped } : undefined;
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
      if (alive) await refresh();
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
    const config = formSettings({ settings, excludes });
    const schedule = cron.trim() ? { cron, timezone } : null;
    void action(async () => {
      if (schedule) await manage({ action: 'preview_schedule', schedule });
      const saved = await api.put<ScanSettings>(base, config);
      if (overview) { overview = { ...overview, settings: saved }; savedKey = formKey(settingsForm(overview)); }
      schedulePreview = await manage<SecuritySchedule | null>({ action: 'set_schedule', schedule });
      savedKey = formKey(settingsForm({ settings: saved, schedule: schedulePreview })); // even when the refresh fails
      await refresh();
      if (!error) showSettings = false;
    });
  }

  async function suppress(finding: SecurityFinding) {
    if (!detail || detail.scan.status !== 'completed') return;
    const scan_id = detail.scan.id, old = suppressions[finding.fingerprint], pr = inProgress[finding.fingerprint];
    const review = old ? null : await promptSuppression();
    if (!alive || selected !== scan_id || (!old && !review)) return;
    await action(async () => {
      await manage({ action: 'review_finding', scan_id, fingerprint: finding.fingerprint,
        ...(review ? {} : { previous: pr ? { state: 'in_progress' as const, ...pr }
          : { state: 'not_relevant' as const, reason: old, false_positive: falsePositives.has(finding.fingerprint) } }),
        decision: review ? { state: 'not_relevant', ...review } : { state: 'reopen' } });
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
    for (const id of displayedIds) selectedFingerprints.add(id);
  }
  async function bulkSuppressSelected() {
    if (acting || !detail) return;
    const reportId = detail.scan.id;
    const stillCurrent = () => alive && selected === reportId && detail?.scan.id === reportId && detail.scan.status === 'completed';
    await bulkReview({ selectedFingerprints, hiddenCount, projectName, reportId, suppressions,
      matchingIds: () => matchingIds, stillCurrent, action, manage, refresh: async () => { await refresh(); return !error; } });
  }
  async function linkPullRequest(repo_id: string, number: number, reconcile: boolean) {
    const target = followUp;
    if (!target) throw new Error('Reopen the report to finish linking.');
    await linkReview(base, target.scan.id, target.finding.fingerprint, repo_id, number, reconcile,
      () => alive && followUp === target && projectId === target.projectId && detail?.scan.id === target.scan.id, refresh);
  }

  const exportNotice = reportExports(toasts);
  function exportReport(format: Parameters<typeof exportNotice.download>[0]) {
    if (detail?.scan.status !== 'completed') return;
    const id = detail.scan.id;
    void action(() => exportNotice.download(format, base, id));
  }
  function openDiscoveredEndpoint(endpoint: DiscoveredEndpoint) {
    onOpen({ fingerprint: `route:${endpoint.root}:${endpoint.method}:${endpoint.path}`, engine: endpoint.framework, check: 'sast', severity: 'low', root: endpoint.root, path: endpoint.file, line: endpoint.line ?? 1, rule: `${endpoint.method} ${endpoint.path}`, title: `${endpoint.method} ${endpoint.path}`, description: '', fix: '' });
  }
  function toggleSeverityChip(level: SecuritySeverity) { levels.priority = levels.priority === level ? 'all' : level; }
  function toggleEngineChip(engine: string) { engineFilter = engineFilter === engine ? 'all' : engine; }
  function resetAllFilters() { levels.showAll(); resetViewFilters(); }
  function resetViewFilters(rule?: SecurityFilterState) {
    levels.priority = rule?.severity ?? 'all'; checkFilter = rule?.checkFilter ?? 'all'; engineFilter = 'all'; repoFilter = 'all';
    reachFilter = rule?.reachFilter ?? 'all'; relevanceFilter = rule?.relevanceFilter ?? 'actionable'; search = ''; debouncedSearch = '';
    metadata = rule?.metadata; showSuppressed = rule?.showSuppressed ?? false;
    reviewFilter = rule?.reviewFilter ?? 'all'; quick.fixAvailableOnly = false; quick.hasCveOnly = false; quick.comparisonFilter = 'all';
  }
  function reviewGaps(filter: ReachFilter = 'needs_review') {
    const status = { showSuppressed, reviewFilter };
    resetViewFilters();
    ({ showSuppressed, reviewFilter } = status);
    relevanceFilter = 'all';
    reachFilter = filter;
  }
  function toggleExpandAllGroups() { forceExpanded = !forceExpanded; forceExpandedSeq += 1; }

  // Move secondary controls with the phone chrome. Waiting for a later
  // header measurement briefly hides the primary action after a resize.
  $effect.pre(() => focusCollapsedControl(viewport.isPhone));
  const secondary = $derived([
    { label: 'API routes', inMenu: true, disabled: acting, expanded: showRoutes, action: toggleRoutes },
    { label: 'Settings', ...settingsButton(showSettings, !!settings), action: toggleSettings },
    ...(onAudit ? [{ label: 'AI audit', inMenu: true, disabled: acting, action: onAudit }] : []),
    ...(passiveRunReady ? [{ label: 'Run passive audit', disabled: acting || passiveLoading || !!active, action: runPassive }] : []),
  ]);
  function toolbarMenu(): MenuItem[] {
    return viewport.isPhone ? [...secondary.filter(item => !('inMenu' in item)), { separator: true }, ...securityMore()] : securityMore();
  }
  function securityMore(): MenuItem[] {
    const savedAction = (name: string | (() => string), action: () => void): MenuItem => ({ action,
      get label() { return typeof name === 'string' ? name : name(); },
      get disabled() { return acting || detail?.scan.status !== 'completed'; } });
    const items: MenuItem[] = [
      savedAction('Export report (Markdown)', () => exportReport('markdown')),
      savedAction('Export report (JSON)', () => exportReport('json')),
      savedAction('Export review counts (JSON)', () => exportReport('status')),
      savedAction('Export SARIF', () => exportReport('sarif')),
      savedAction('Compare with SARIF…', () => { exportNotice.clear(); comparing = detail?.scan.id ?? ''; }),
      savedAction('Review continuity…', () => { exportNotice.clear(); continuityOpen = true; }),
      { label: 'Import SARIF', disabled: acting, action: () => importer?.pick() },
      { label: showRoutes ? 'Hide API routes / OpenAPI' : 'Discover API routes / OpenAPI', disabled: acting, action: () => toggleRoutes() },
      savedAction(() => overview?.baseline && overview.baseline === detail?.scan.id ? 'Clear baseline' : 'Set baseline', selectBaseline),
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
  {#if counts.pending || counts.dismissed || reviewFilter !== 'all'}
    <SecurityReviewCounts {counts} flagged={allReviews.flaggedCount} {showSuppressed} bind:reviewFilter
      onToggle={() => { const show = !showSuppressed; resetViewFilters(); showSuppressed = show; if (show) relevanceFilter = 'all'; }} />
  {/if}
  {#if detail?.scan.status === 'completed'}
    <SecurityReviewRules {projectId} scanId={detail.scan.id} reports={completed} findings={detail.findings} reviews={allReviews}
      hidden={levels.hidden} filters={filterState} onApply={resetViewFilters} />
  {/if}
  <SecurityFindingsToolbar
    {repoLabels} bind:search bind:metadata bind:groupBy bind:showFilters bind:severity={levels.priority} bind:checkFilter bind:engineFilter
    bind:repoFilter bind:reachFilter bind:relevanceFilter bind:showSuppressed bind:fixAvailableOnly={quick.fixAvailableOnly} bind:hasCveOnly={quick.hasCveOnly} bind:comparisonFilter={quick.comparisonFilter}
    hiddenSeverities={levels.hidden} onToggleHidden={(level) => levels.toggle(level, detail, selectedFingerprints)}
    hasExistingHistory={hasHistory} {hasMultiGroups} allExpanded={Boolean(forceExpanded)}
    selectedCount={selectedFingerprints.size} {hiddenCount}
    onSelectMatching={groups.length > limit ? () => {
      for (const id of matchingIds) selectedFingerprints.add(id);
    } : undefined} {acting} {activeSecondaryFilters} summary={visibleSummary} hiddenBySeverity={(detail?.findings.length ?? 0) - (visibleDetail?.findings.length ?? 0)}
    groupCount={groups.length} findings={filteredFindings} {detail} reviews={allReviews}
    onReset={resetAllFilters} onToggleExpandAll={toggleExpandAllGroups}
    onSelectAllVisible={selectAllVisibleFindings} onClearSelection={() => selectedFingerprints.clear()}
    onBulkSuppress={detail?.scan.status === 'completed' ? () => void bulkSuppressSelected() : undefined}
  />
  {#if groups.length === 0}
    {@const filtered = !!detail?.findings.length && (activeSecondaryFilters > 0 || !!search.trim())}
    {@const reviewed = !filtered && !!detail?.findings.length && counts.pending + counts.dismissed === detail.findings.length}
    <EmptyState icon="shield"
      title={reviewed ? 'No open findings among loaded results' : detail?.findings.length ? 'No matching findings' : scannedScope?.unavailable.size || isTruncated || detail?.scan.skipped?.length
        ? 'No visible findings · Coverage incomplete' : 'No findings in this scan'}
      body={reviewed ? 'Choose “Include reviewed findings” to see items in progress or marked not relevant.' : filtered ? 'Try clearing a filter or showing runtime-mitigated findings.' : undefined}
      actionLabel={filtered ? 'Reset filters' : undefined} onaction={filtered ? resetAllFilters : undefined}
    />
  {:else}
    <SecurityResults bind:this={results} reportId={detail?.scan.id} {visibleGroups} total={groups.length} onMore={() => { limit += GROUP_PAGE_SIZE; }}>
      {#snippet children(group, registerDraft)}
          <SecurityFindingGroup
            {group} {repoLabels} {reportReturn} onlyGroup={groups.length === 1} {registerDraft} {suppressions} {falsePositives} {existing} {baseline} {acting} {forceExpanded} {forceExpandedSeq}
            selectedSet={selectedFingerprints} onToggleSelect={toggleSelectFingerprints}
            review={detail?.scan.status === 'completed' ? { base, projectId, scanId: detail.scan.id, outcomes: detail.annotations.outcomes, onchanged: () => refresh() } : undefined}
            {inProgress} onFollowUp={detail?.scan.status === 'completed' ? (finding) => {
              if (detail) followUp = { projectId, finding, scan: detail.scan };
            } : undefined}
            onOpen={reportOpener(ide, reportView)} {onDraft} {traceRoots} onSuppress={(finding) => void suppress(finding)}
          />
      {/snippet}
    </SecurityResults>
  {/if}
{/snippet}

<PageHeader title="Security" subtitle={projectName} icon={viewport.isPhone ? undefined : 'shield'} more={toolbarMenu}>
  {#snippet leading()}
    <ReportNavigation {reportReturn} {onBack} jump={visibleGroups.length ? results?.focusFirst : undefined} draftButton={results?.getDraftButton()} />
  {/snippet}
  {#snippet actions()}
    {#if !viewport.isPhone}
      {#each secondary as item (item.label)}
        <button type="button" class="btn small ghost" data-report-control onclick={item.action} disabled={item.disabled} title={'title' in item ? item.title : undefined}
          aria-expanded={'expanded' in item ? item.expanded : undefined}>{item.label}</button>
      {/each}
    {/if}
    {#if active}
      <button type="button" class="btn small" onclick={cancel} disabled={acting} aria-label="Cancel scan">{viewport.isPhone ? 'Cancel' : 'Cancel scan'}</button>
    {:else if overview?.scans.length}
      <button type="button" class="btn small primary" onclick={scanNow} disabled={acting || invalidScope} aria-label="Scan now">{viewport.isPhone ? 'Scan' : 'Scan now'}</button>
    {/if}
  {/snippet}
</PageHeader>

<PageBody width="full">
  <SecurityImport bind:this={importer} bind:busy={acting} {manage} onsaved={(id) => refresh(id)} />
  <div class="security" data-testid="ide-security-page" bind:this={page}>
    {#if loading}
      <LoadState what="project security" variant="page" loading empty />
    {:else if error && !overview}
      <EmptyState variant="page" headingLevel={2} tone="error" title="Couldn’t load security scans"
        body={error} actionLabel="Retry" onaction={() => { loading = true; void refresh(); }} />
    {:else}
      <LoadState what="editor diagnostics" variant="compact" empty loading={editorReport.retrying} error={editorReport.error}
        onretry={() => void editorReport.update(base, latestFileScan(overview?.scans ?? []), null, onDiagnostics, { retry: true })} />
      {#if error && detail}<p class="sec-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}

      {#if showSettings && settings}<SecurityPanelBoundary panel="settings" what="security settings" reload={() => refresh()}>
        {#if savedElsewhere}<IdeSavedElsewhere onload={() => { if (overview) resetSettings(overview); }} />{/if}
        <SecuritySettingsPanel
          {base} bind:settings roots={projectRoots}
          bind:excludes bind:cron bind:timezone {schedulePreview}
          {acting} active={!!active} {passive} bind:passiveConfig bind:passiveScheduled
          {passiveError} {passiveLoading} {passiveCandidate} {confirmedHere}
          {scheduledActiveOn} {scheduledActiveLine} {editingUrl} {auditTarget}
          runConfigs={ide.runConfigs} bind:auditUrl {auditError} zapVersion={overview?.zap ?? null} verifierCatalog={overview?.verifier_catalog ?? null} {when}
          onChangeCheck={changeCheck} onPreviewSchedule={preview} onSaveSettings={saveSettings}
          onRefreshPassive={() => void refreshPassive()} onEditAuditUrl={editAuditUrl}
          onCancelEditAuditUrl={() => { editingUrl = false; auditError = ''; }}
          onSaveAuditUrl={() => void saveAuditUrl()} onAuditConfigChange={(id) => { auditConfig = id; }}
          onConfirmPassive={() => void confirmPassive()} onRunPassive={runPassive}
          onRunActiveDast={() => void runActiveDast()} onRunOwaspZap={() => void runOwaspZap()}
          onRevokePassive={revokePassive} onToggleScheduledActive={(input) => void toggleScheduledActive(input)}
          onEdgeAuditDone={(scanId) => refresh(scanId)}
        />
      </SecurityPanelBoundary>{/if}
      {#if showRoutes}<SecurityPanelBoundary panel="routes" what="API routes" reload={() => refresh()}>
        <SecurityRoutesPanel {base} {projectName} onOpenEndpoint={openDiscoveredEndpoint} onClose={() => { showRoutes = false; }} />
      </SecurityPanelBoundary>{/if}
      <SecurityReviewsLine roots={projectRoots} />
      {#if overview?.schedule && !showSettings}
        <p class="sec-muted">Next scan {overview.schedule.next_runs[0] ? when(overview.schedule.next_runs[0], overview.schedule.timezone) : 'unavailable'} · {overview.schedule.timezone}</p>
      {/if}
      <SecurityReportBar {overview} multiRoot={showScope} {selected} {when} active={!!active}
        nextCount={validSelectedRoots?.length ?? null}
        onSelect={(id) => { limit = GROUP_PAGE_SIZE; void refresh(id); }}>
        {#if showScope && !active}
          <SecurityScanScopePicker {projectRoots} {activeProjectRoots} bind:selectedScanRoots bind:customScopeOpen onScopeSelect={handleScopeSelect} onToggleRoot={toggleCustomScanRoot} />
        {/if}
      </SecurityReportBar>

      {#if !overview?.scans.length}
        <SecurityFirstReport {invalidScope} {acting} {showSettings} {scanNow} />
      {:else}
        {#if detail}
          <SecurityScanStatus {detail} {scannedScope} {summary} {isTruncated} {liveProgress}
            severity={levels.priority} {engineFilter} {repoFilter} {relevanceFilter} {reachFilter}
            onReviewGaps={reviewGaps} onToggleSeverity={toggleSeverityChip} onToggleEngine={toggleEngineChip}
            onToggleRepo={(path) => { repoFilter = repoFilter === path ? 'all' : path; }}
            onToggleMitigated={() => { relevanceFilter = relevanceFilter === 'runtime_mitigated' ? 'actionable' : 'runtime_mitigated'; }}
            onContinuity={() => { exportNotice.clear(); continuityOpen = true; }} />
        {/if}

        {#if !detail && error}
          <EmptyState tone="error" title="Couldn’t load report" body={error} actionLabel="Retry" onaction={() => void refresh(selected)} />
        {:else if !detail}
          <LoadState what="report" loading empty />
        {:else if detail.scan.status === 'failed'}
          <EmptyState tone="error" title="Scan failed" body={detail.scan.error ?? 'Start a new scan to retry.'} />
        {:else if detail?.scan.status === 'queued' || detail?.scan.status === 'running'}
          {#if detail.findings.length > 0}
            {@render findingsSection()}
          {/if}
        {:else if detail?.scan.status === 'cancelled'}
          <p use:announceShown={'Scan canceled'}>Scan canceled</p>
        {:else if detail}
          {@render findingsSection()}
        {/if}

        <SecurityTrend {completed} scan={detail?.scan} {isTruncated} {when} />
      {/if}
    {/if}
  </div>
</PageBody>

{#if comparing}
  <LazyMount lazy={Compare} what="report comparison" quiet onerror={() => comparing = ''} props={{ base, scanId: comparing, onclose: () => comparing = '' }} />
{:else if continuityOpen && detail?.scan.status === 'completed'}
  <LazyMount lazy={Continuity} what="review continuity" quiet onerror={() => continuityOpen = false} props={{ base, detail, completed, onchanged: () => refresh(), onclose: () => continuityOpen = false }} />
{:else if followUp && followUp.projectId === projectId && followUp.scan.id === detail?.scan.id}
  <LazyMount lazy={Handoff} what="the follow-up draft" quiet onerror={() => followUp = null} props={{ ...followUp, onlink: linkPullRequest, onclose: () => followUp = null }} />
{/if}

<style>
  .security { container: security / inline-size; display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-5); min-inline-size: 0; max-inline-size: var(--list-col); margin-inline: auto; padding-block-end: var(--sp-8); }
  .sec-muted { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .sec-error { margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
</style>
