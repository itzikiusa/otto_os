<script lang="ts">
  import { pendingNumber } from './reviewLink';
  import type { OpenReportFile } from './reportEditor';
  import { onDestroy, tick, untrack } from 'svelte';
  import { OCC_PAGE_SIZE, type ReportReturn } from './reportReturn';
  import { SvelteMap, SvelteSet } from 'svelte/reactivity';
  import ReviewHistoryButton from './ReviewHistoryButton.svelte';
  import ReportDecision from './ReportDecision.svelte';
  import SuggestionReview from './SuggestionReview.svelte';
  import OccurrencePager from './OccurrencePager.svelte';
  import { reportBacklink } from '../../../lib/reportBacklinkStore.svelte';
  import Reachability from './Reachability.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { router } from '../../../lib/router.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { loadErrorText } from '../../../lib/loadError';
  import { outcomeLabel, reviewDisposition } from './reviewOutcome';
  import type { ReviewOutcome, SecurityFinding } from '../../../lib/api/types';
  import {
    checkLabel,
    engineLabel,
    findingHasFix, findingRelevance, isReviewGuidance, reachLabels, reachState, traceLocation,
    formatPackageLabel, repoDisplayName,
    severityLabel, severityTone,
    type SecurityFindingGroupModel,
  } from './securityViewModel';
  import { matchEvidence, moduleOnly } from './reportEvidence';
  import { historyCommit, testContext } from './reportLocation';
  import { loadFindingSnippet, type ExtractedSnippet } from './securitySnippet';

  interface Props {
    group: SecurityFindingGroupModel;
    repoLabels?: ReadonlyMap<string, string>;
    reportReturn: ReportReturn;
    onlyGroup: boolean;
    registerDraft: (button: HTMLButtonElement) => () => void;
    traceRoots: readonly (string | null)[];
    suppressions: Record<string, string>;
    falsePositives: ReadonlySet<string>;
    existing: ReadonlySet<string>;
    baseline: ReadonlySet<string>;
    acting: boolean;
    forceExpanded?: boolean | null;
    forceExpandedSeq?: number;
    selectedSet?: ReadonlySet<string>;
    onToggleSelect?: (fingerprints: string[], checked: boolean) => void;
    onOpen: OpenReportFile;
    onDraft: (finding: SecurityFinding) => void;
    inProgress: Record<string, { repo_id: string; number: number }>;
    onFollowUp?: (finding: SecurityFinding) => void;
    onSuppress: (finding: SecurityFinding) => void;
    review?: { projectId: string; outcomes?: Record<string, ReviewOutcome>; base: string; scanId: string; onchanged: () => Promise<void> };
  }

  let {
    group, repoLabels,
    reportReturn,
    onlyGroup, registerDraft,
    traceRoots,
    suppressions, falsePositives,
    existing, baseline,
    acting,
    forceExpanded = null,
    forceExpandedSeq = 0,
    selectedSet,
    onToggleSelect,
    onOpen: openFile,
    onDraft, inProgress, onFollowUp,
    onSuppress, review,
  }: Props = $props();

  // SecurityResults keys each group by report and group id.
  const position = untrack(() => reportReturn.take(group.key));
  let opened = $state<boolean | null>(position ? true : null);
  const expanded = $derived(opened ?? (onlyGroup && group.findings.length === 1));
  const labelled = $derived(['issue', 'cve', 'flat'].includes(group.groupBy) && group.subtitle);
  const headline = $derived.by(() => {
    const title = labelled || group.title;
    const prefix = title.split(': ', 1)[0] + ': ';
    return title.startsWith(prefix + prefix) ? title.slice(prefix.length) : title;
  });
  const states = $derived(new Set(group.findings.map(reachState)));
  const evidence = $derived(states.size > 1 ? 'Mixed evidence' : reachLabels[reachState(group.findings[0])]);
  const match = $derived.by(() => {
    if (states.size !== 1 || !states.has('unknown') ||
      !group.findings.every(f => f.check === 'sast' || f.check === 'vulnerability')) return null;
    const first = matchEvidence(group.findings[0]);
    return group.findings.every(f => matchEvidence(f).label === first.label) ? first : null;
  });
  const fixCount = $derived(group.findings.filter(findingHasFix).length);
  const historic = $derived(group.findings.every(f => historyCommit(f)));
  const testCount = $derived(group.findings.filter(f => f.check === 'secret' && testContext(f.path)).length);
  const commonFix = $derived(group.findings.every(f => f.fix === group.fix) ? group.fix : '');
  const guidanceOnly = $derived(!!commonFix && group.findings.every(isReviewGuidance));
  const moduleMatch = $derived(group.findings.every(moduleOnly));
  const commonDescription = $derived(group.findings.every(f => f.description === group.description) ? group.description : '');
  const samePackage = $derived(group.findings.every(f => f.package_name === group.packageName
    && (f.installed_version ?? null) === group.installedVersion && (f.fixed_version ?? null) === group.fixedVersion));
  let occLimit = $state(position?.limit ?? OCC_PAGE_SIZE);
  let showAllRefs = $state(false);
  let snippetOpen = new SvelteSet<string>();
  let snippetReveal = new SvelteSet<string>();
  let snippetLoading = new SvelteSet<string>();
  let snippetErrors = new SvelteMap<string, string>();
  let snippets = new SvelteMap<string, ExtractedSnippet>();

  $effect(() => {
    void forceExpandedSeq;
    if (forceExpanded != null) {
      opened = forceExpanded;
      if (!forceExpanded) occLimit = OCC_PAGE_SIZE;
    }
  });

  const locationErrors = new SvelteMap<string, { message: string; target: SecurityFinding }>();
  let opening = $state('');
  let currentOpen: AbortController | undefined;
  onDestroy(() => currentOpen?.abort());

  async function onOpen(finding: SecurityFinding) {
    currentOpen?.abort();
    const request = currentOpen = new AbortController();
    const fp = finding.fingerprint;
    opening = fp;
    locationErrors.delete(fp);
    const message = await openFile(finding, request.signal, () => reportReturn.remember(fp));
    if (request.signal.aborted) return;
    opening = '';
    if (message) locationErrors.set(fp, { message, target: finding });
  }

  function restoreFocus(node: HTMLElement) {
    if (!position) return;
    void tick().then(() => {
      if (!node.isConnected) return;
      const control = node.querySelector<HTMLButtonElement>('[data-return-here] :is(.sec-location, .sec-actions button)');
      control?.focus({ preventScroll: true });
      control?.scrollIntoView({ block: 'center' });
    });
  }

  const single = $derived(group.findings.length === 1 ? group.findings[0] : null);
  const disposition = (fp: string) => reviewDisposition(!!inProgress[fp], falsePositives.has(fp), !!suppressions[fp], review?.outcomes?.[fp]);
  const resolution = $derived(single && disposition(single.fingerprint));
  const pkgLabel = $derived(formatPackageLabel(group.packageName, group.installedVersion, group.fixedVersion));
  const extraCves = $derived(group.cveIds.filter((id) => id !== group.title));
  const visibleRefs = $derived(showAllRefs ? group.references : group.references.slice(0, 3));
  const visibleOccurrences = $derived(group.findings.slice(0, occLimit));
  const groupFingerprints = $derived(group.findings.map((f) => f.fingerprint).filter(fp => !suppressions[fp]));
  const allSelected = $derived(
    Boolean(selectedSet) && groupFingerprints.length > 0 && groupFingerprints.every((fp) => selectedSet!.has(fp)),
  );
  const someSelected = $derived(
    Boolean(selectedSet) && !allSelected && groupFingerprints.some((fp) => selectedSet!.has(fp)),
  );
  const scannerSummary = $derived([
    group.engines.map(engineLabel).join(', '),
    group.checks.map(checkLabel).join(', '),
  ].filter(Boolean).join(' · '));

  function producer(source: SecurityFinding['sarif_source']): string {
    if (!source?.name && !source?.version) return '';
    return [source.name || 'SARIF', source.version].filter(Boolean).join(' ');
  }

  function copyFindingSummary(finding: SecurityFinding): void {
    const loc = finding.check === 'dast' || finding.check === 'edge'
      ? finding.path
      : `${repoDisplayName(finding.root, repoLabels)}/${finding.path}${finding.line ? `:${finding.line}` : ''}`;
    const lines = [
      `[${severityLabel(finding.severity)}] ${finding.cve_ids?.[0] || finding.rule}${finding.title && finding.title !== finding.rule ? ` — ${finding.title}` : ''}`,
      `Location: ${loc}`,
      `Scanner: ${engineLabel(finding.engine)} (${checkLabel(finding.check)})`,
    ];
    const imported = producer(finding.sarif_source);
    if (imported) lines.push(`Imported from ${imported}`);
    if (finding.reachability) {
      lines.push(`Reachability: ${reachLabels[reachState(finding)]}`);
      if (finding.original_severity) lines.push(`Original severity: ${severityLabel(finding.original_severity)}`);
      for (const step of finding.reachability.steps) lines.push(traceLocation(finding, step, traceRoots).label);
      if (finding.reachability.truncated) lines.push('Partial trace');
    }
    if (finding.package_name) {
      lines.push(`Package: ${formatPackageLabel(finding.package_name, finding.installed_version, finding.fixed_version)}`);
    }
    if (findingRelevance(finding) === 'low_confidence') lines.push('Low confidence');
    if (finding.fix) lines.push(`${isReviewGuidance(finding) ? 'Guidance' : 'Fix'}: ${finding.fix}`);
    void copyWithToast(lines.join('\n'), 'Finding summary');
  }

  function dastCurlUrl(finding: SecurityFinding): string | null {
    if (finding.check !== 'dast' && finding.check !== 'edge') return null;
    const raw = finding.path.trim();
    if (raw.startsWith('http://') || raw.startsWith('https://')) return raw;
    return null;
  }

  function copyDastCurl(finding: SecurityFinding): void {
    const url = dastCurlUrl(finding);
    if (!url) return;
    const escaped = url.replace(/'/g, "'\\''");
    void copyWithToast(`curl -i '${escaped}'`, 'curl command');
  }

  async function fetchSnippet(finding: SecurityFinding, revealSecret: boolean): Promise<void> {
    const fp = finding.fingerprint;
    snippetLoading.add(fp);
    snippetErrors.delete(fp);
    try {
      const commit = historyCommit(finding);
      const data = await loadFindingSnippet(finding, { revealSecret, contextRadius: commit ? 0 : undefined });
      if (commit && finding.line && data.highlightStart !== finding.line) {
        snippetErrors.set(fp, `Line ${finding.line} from commit ${commit} is unavailable in the current checkout. The file may have changed.`);
        return;
      }
      snippets.set(fp, data);
    } catch (e) {
      const commit = historyCommit(finding);
      const missing = e && typeof e === 'object' && 'status' in e && e.status === 404;
      snippetErrors.set(fp, missing
        ? `Otto couldn’t find this file in the current checkout. ${commit
          ? 'The report refers to commit ' + commit + '. The file may have been renamed or removed.'
          : 'The file may have moved since this report was saved.'}`
        : loadErrorText(e));
    } finally {
      snippetLoading.delete(fp);
    }
  }

  async function openCurrent(finding: SecurityFinding) {
    if (historyCommit(finding)) {
      const fp = finding.fingerprint;
      if (snippetLoading.has(fp)) return;
      if (!snippets.has(fp)) await fetchSnippet(finding, false);
      if (snippetErrors.has(fp)) { snippetOpen.add(fp); return; }
    }
    onOpen(finding);
  }

  function toggleSnippet(finding: SecurityFinding): void {
    const fp = finding.fingerprint;
    if (snippetOpen.has(fp)) {
      snippetOpen.delete(fp);
      return;
    }
    snippetOpen.add(fp);
    if (!snippets.has(fp)) {
      void fetchSnippet(finding, snippetReveal.has(fp));
    }
  }

  function toggleRevealSecret(finding: SecurityFinding): void {
    const fp = finding.fingerprint;
    const nextReveal = !snippetReveal.has(fp);
    if (nextReveal) snippetReveal.add(fp);
    else snippetReveal.delete(fp);
    void fetchSnippet(finding, nextReveal);
  }

  function shortUrlLabel(url: string): string {
    try {
      const parsed = new URL(url);
      const path = parsed.pathname.length > 36 ? `${parsed.pathname.slice(0, 36)}…` : parsed.pathname;
      return `${parsed.hostname}${path === '/' ? '' : path}`;
    } catch {
      return url;
    }
  }
</script>

{#snippet snippetViewer(finding: SecurityFinding)}
  {@const fp = finding.fingerprint}
  {@const commit = historyCommit(finding)}
  {#if snippetOpen.has(fp)}
    <div class="sec-snippet" data-testid="security-code-snippet">
      {#if snippetLoading.has(fp)}
        <LoadState what="code snippet" variant="compact" loading empty />
      {:else if snippetErrors.get(fp)}
        <LoadState variant="compact" what="current file" error={snippetErrors.get(fp)} empty
          onretry={() => { snippetReveal.delete(fp); void fetchSnippet(finding, false); }} />
      {:else}
        {@const snip = snippets.get(fp)}
        {#if snip}
          {#if commit}
            <p class="sec-muted">Current checkout · The reported line belongs to commit {commit}. Its contents may have changed.</p>
          {/if}
          <div class="sec-snippet-bar">
            <span class="sec-muted" dir="ltr">
              {repoDisplayName(finding.root, repoLabels)} · {finding.path}{snip.highlightStart ? `:${snip.highlightStart}` : ''}
              {#if snip.inferredLine} (matched dependency){/if}
            </span>
            <div class="sec-inline-actions">
              {#if snip.isSecret && !commit}
                <button type="button" class="btn small ghost" onclick={() => toggleRevealSecret(finding)}>
                  <Icon name={snippetReveal.has(fp) ? 'eyeOff' : 'eye'} size={12} />
                  {snippetReveal.has(fp) ? 'Hide line' : 'Reveal line'}
                </button>
              {/if}
              <button type="button" class="btn small ghost" onclick={() => onOpen(finding)}>
                Open in IDE
              </button>
            </div>
          </div>
          {#if snip.binary}
            <p class="sec-muted">Binary file preview is unavailable.</p>
          {:else if snip.lines.length === 0}
            <p class="sec-muted">File is empty.</p>
          {:else}
            <pre class="sec-code" dir="ltr">{#each snip.lines as line (line.lineNumber)}<span
                  class="sec-code-line"
                  class:sec-code-hit={line.highlighted}
                ><span class="sec-code-ln">{line.lineNumber}</span><span class="sec-code-text">{line.text}</span></span>{/each}</pre>
          {/if}
        {/if}
      {/if}
    </div>
  {/if}
{/snippet}

{#snippet occurrenceRow(finding: SecurityFinding, compact: boolean)}
  {@const fp = finding.fingerprint}
  {@const reason = suppressions[fp]}
  {@const rel = findingRelevance(finding)}
  {@const failure = locationErrors.get(fp)}
  {@const pr = inProgress[fp]}
  {@const status = disposition(fp) || outcomeLabel(review?.outcomes?.[fp]) || (existing.has(fp) ? 'Existing' : 'New')}
  {@const source = finding.sarif_source}
  {@const imported = producer(source)}
  {@const commit = historyCommit(finding)}
  {@const context = finding.check === 'secret' && testContext(finding.path)}
  {@const pkgDiff = finding.package_name && !samePackage
    ? formatPackageLabel(finding.package_name, finding.installed_version, finding.fixed_version)
    : ''}
  {@const curlTarget = dastCurlUrl(finding)}
  <div class="sec-occ" class:sec-occ-compact={compact} data-return-here={position?.fingerprint === fp || undefined}>
    <div class="sec-occ-head">
      <div class="sec-occ-loc">
        {#if compact && onToggleSelect && selectedSet}
          <input
            type="checkbox"
            class="sec-select-box"
            aria-label={`Select finding ${finding.path}`}
            checked={selectedSet.has(fp)} disabled={acting || !!reason}
            onchange={(e) => onToggleSelect([fp], e.currentTarget.checked)}
          />
        {/if}
        {#if finding.check === 'dast' || finding.check === 'edge'}
          <span class="sec-dast-loc" dir="ltr">{finding.path}</span>
        {:else}
          <button type="button" class="sec-location" onclick={() => void openCurrent(finding)} title={commit ? 'Open current checkout' : undefined} dir="ltr">
            <span class="sec-repo-name">{repoDisplayName(finding.root, repoLabels)}</span>
            <span class="sec-sep" aria-hidden="true">·</span>
            <span>{finding.path}{#if finding.line}:{finding.line}{#if source?.start_column}:{source.start_column}{/if}{/if}</span>
          </button>
        {/if}
      </div>
      <div class="sec-occ-meta">
        {#if imported}
          <span class="sec-muted sec-producer">Imported from <bdi>{imported}</bdi></span>
        {/if}
        {#if context}<Badge tone="neutral" label={context} />{/if}
        {#if commit}<span class="sec-muted">Git history · <bdi>{commit}</bdi></span>{/if}
        {#if compact && finding.severity !== group.severity}
          <Badge tone={severityTone(finding.severity)} variant="outline" label={severityLabel(finding.severity)} />
        {/if}
        {#if compact && finding.rule !== group.title}
          <span class="sec-muted">{finding.cve_ids?.[0] || finding.rule}</span>
        {/if}
        {#if pkgDiff}
          <Badge tone="accent" variant="outline" label={pkgDiff} />
        {/if}
        {#if rel === 'runtime_mitigated'}
          <Badge tone="info" label="Mitigated" title={finding.mitigation_reason ?? undefined} />
        {:else if rel === 'low_confidence'}
          <Badge tone="neutral" label="Low confidence" />
        {:else if rel === 'unreachable'}
          <Badge tone="neutral" label="Unreachable" />
        {/if}
        <span class="sec-muted" data-testid="occurrence-status">{status}{baseline.has(fp) ? ' · In baseline' : ''}</span>
      </div>
    </div>
    {#if compact && !commonDescription && finding.description}<p class="sec-desc">{finding.description}</p>{/if}
    {#if compact && !commit}<SuggestionReview {finding} showGuidance={!commonFix} />{/if}
    {#if finding.check === 'vulnerability' || finding.check === 'sast'}
      <Reachability {finding} {onOpen} {traceRoots} />
    {/if}
    {#if compact && finding.mitigation_reason && finding.mitigation_reason !== group.mitigationReason}
      <p class="sec-mitigation-note">{finding.mitigation_reason}</p>
    {/if}
    {#if pr}
      <button class="btn small ghost" type="button" onclick={() => {
        reportReturn.remember(fp);
        reportBacklink.remember(pr.repo_id, pr.number);
        router.go(`git/${encodeURIComponent(pr.repo_id)}/pr/${pr.number}`);
      }}>
        In progress · PR #{pr.number}
      </button>
    {:else if reason}
      <p class="sec-muted sec-suppressed-note">{status} · {reason}</p>
    {/if}
    <div class="sec-actions">
      {#if finding.check !== 'dast' && finding.check !== 'edge'}
        <button
          type="button"
          class="btn small ghost"
          aria-expanded={snippetOpen.has(fp)}
          onclick={() => toggleSnippet(finding)}
        >
          <Icon name={snippetOpen.has(fp) ? 'chevronUp' : 'chevronDown'} size={12} />
          {snippetOpen.has(fp) ? 'Hide code' : commit ? 'View current code' : 'View code'}
        </button>
        <button type="button" class="btn small ghost" onclick={() => void openCurrent(finding)}>
          {commit ? 'Open current file in IDE' : 'Open in IDE'}
        </button>
      {/if}
      <button type="button" class="btn small ghost" {@attach onlyGroup && single ? registerDraft : undefined} onclick={() => { reportReturn.remember(fp); onDraft(finding); }}>
        Ask an agent to fix
      </button>
      {#if onFollowUp && !reason && !pr}
        {@const pending = pendingNumber(review, fp)}
        <button type="button" class="btn small ghost" onclick={() => onFollowUp?.(finding)}>
          {pending ? 'Finish linking PR #' + pending + '…' : 'Follow up…'}
        </button>
      {/if}
      <button type="button" class="btn small ghost" onclick={() => copyFindingSummary(finding)}>
        <Icon name="copy" size={12} />
        Copy summary
      </button>
      {#if curlTarget}
        <button type="button" class="btn small ghost" onclick={() => copyDastCurl(finding)}>
          <Icon name="terminal" size={12} />
          Copy curl
        </button>
      {/if}
      {#if review}
        <ReviewHistoryButton {...review} remember={() => reportReturn.remember(fp)} fingerprint={fp} title={finding.title} disabled={acting} />
      {/if}
      <button type="button" class="btn small ghost" onclick={() => onSuppress(finding)} disabled={acting || !onFollowUp}>
        {reason ? 'Restore finding' : 'Suppress'}
      </button>
    </div>
    {#if opening === fp || failure}
      <!-- A stable region lets LoadState return keyboard focus to Retry after another failed read. -->
      <div>
        <LoadState variant="compact" what={failure?.target.path || 'current file'} error={failure?.message ?? null}
          loading={opening === fp} empty onretry={() => void onOpen(failure?.target ?? finding)} />
      </div>
    {/if}
    {@render snippetViewer(finding)}
  </div>
{/snippet}

<li class="sec-group" class:expanded data-testid="security-finding-group" use:restoreFocus>
  <div class="sec-row">
    {#if onToggleSelect && selectedSet}
      <input type="checkbox" class="sec-select-box" aria-label={`Select ${group.title}`}
        disabled={acting || !groupFingerprints.length} checked={allSelected} indeterminate={someSelected}
        onchange={(e) => onToggleSelect(groupFingerprints, e.currentTarget.checked)} />
    {/if}
    <button type="button" class="sec-row-toggle" aria-expanded={expanded}
      onclick={() => { opened = !expanded; if (!opened) occLimit = OCC_PAGE_SIZE; }}>
      <span class="sr-only">{single ? expanded ? 'Hide details' : 'Show details' : expanded ? 'Hide locations' : 'Expand locations'}</span>
      <span class="priority {group.severity}">
        {severityLabel(group.severity)}
        {#if single?.original_severity && single.original_severity !== single.severity}
          <small>from {severityLabel(single.original_severity)}</small>
        {/if}
      </span>
      <span class="subject">
        <strong dir="auto">{headline}</strong>
        <span class="byline" dir="auto">
          {#if labelled}<bdi>{group.title}</bdi>{' · '}{/if}{group.repoSummary}
        </span>
      </span>
      <span class="assessment">
        {#if group.relevance === 'runtime_mitigated'}Mitigated
        {:else if group.relevance === 'low_confidence'}Low confidence
        {:else if group.relevance === 'unreachable'}Unreachable
        {:else if moduleMatch}<span>Dependency only</span><small>Package use unknown</small>
        {:else if match}<span>{match.label}</span><small>{match.gap}</small>
        {:else if group.checks.includes('vulnerability') || group.checks.includes('sast')}<span>{evidence}</span>
        {:else if historic}Git history
        {:else}{group.checks.map(checkLabel).join(', ')}{/if}
        {#if testCount}
          <small>{single ? testContext(single.path) : `${testCount} of ${group.findings.length} in test paths`}</small>
        {/if}
        {#if group.findings.some(f => f.reachability?.truncated)}<small>Partial trace</small>{/if}
      </span>
      <span class="resolution">
        {#if resolution}{resolution}
        {:else if historic}Verify exposure
        {:else if samePackage && group.fixedVersion && group.fixedVersion !== group.installedVersion}Upgrade to {group.fixedVersion}
        {:else if fixCount === group.findings.length}Fix available
        {:else if fixCount}Fix for {fixCount} of {group.findings.length}
        {:else if guidanceOnly || group.relevance === 'low_confidence'}Review needed
        {:else}No fix listed{/if}
      </span>
      <span class="disclosure"><Icon name={expanded ? 'chevronUp' : 'chevronDown'} size={14} /></span>
    </button>
  </div>
  {#if expanded}
    <div class="sec-detail" class:single={!!single}>
      <ReportDecision findings={group.findings} {suppressions} {inProgress} />
      <div class="sec-attribution">
        <span>{scannerSummary}</span>
        {#if samePackage && pkgLabel}<bdi>{pkgLabel}</bdi>{/if}
        {#each [...extraCves, ...group.cweIds].slice(0, 6) as id, i (i)}<bdi>{id}</bdi>{/each}
      </div>
      {#if group.severity === 'unknown'}
        <p class="sec-muted">Unrated · This report provides no recognized severity. Reachability and available fixes are shown separately.</p>
      {/if}
      {#if group.relevance === 'low_confidence'}
        <p class="sec-mitigation-note">Low confidence · Severity describes potential impact if the match is genuine. The report leaves that question open.</p>
      {/if}
      {#if moduleMatch}
        <p class="sec-mitigation-note">go.mod lists a module that can contain several packages. This report doesn’t establish whether the application uses the affected package or calls the reported function.</p>
      {/if}
      {#if group.relevance === 'runtime_mitigated' && group.mitigationReason}
        <p class="sec-mitigation-note">
          <Icon name="info" size={12} />
          <span>{group.mitigationReason}</span>
        </p>
      {/if}

      {#if commonDescription && commonDescription !== headline}
        <p class="sec-desc">{commonDescription}</p>
      {/if}

      {#if testCount}
        <p class="sec-mitigation-note">Test paths can contain sample data or real credentials. Confirm the value was only a fixture before marking it not relevant.</p>
      {/if}
      {#if historic}
        <p class="sec-fix">This report describes an earlier commit. The current checkout may differ. A match alone cannot confirm that a credential was active.</p>
      {:else if single}
        <SuggestionReview finding={single} />
      {:else if commonFix}
        <p class="sec-fix"><strong>{guidanceOnly ? 'Guidance' : 'Fix'}</strong> {commonFix}</p>
      {/if}

      {#if visibleRefs.length}
        <div class="sec-refs">
          {#each visibleRefs as href (href)}
            <a class="sec-ref-link" {href} target="_blank" rel="noopener noreferrer" dir="ltr">
              <Icon name="external" size={12} />
              <span>{shortUrlLabel(href)}</span>
            </a>
          {/each}
          {#if group.references.length > 3}
            <button type="button" class="btn small ghost" onclick={() => { showAllRefs = !showAllRefs; }}>
              {showAllRefs ? 'Fewer links' : `+${group.references.length - 3} more`}
            </button>
          {/if}
        </div>
      {/if}

      {#if single}
        {@render occurrenceRow(single, false)}
      {:else}
        <div class="sec-occ-list">
          {#each visibleOccurrences as finding (finding.fingerprint)}
            {@render occurrenceRow(finding, true)}
          {/each}
          <OccurrencePager shown={occLimit} total={group.findings.length} onmore={() => { occLimit += OCC_PAGE_SIZE; }} />
        </div>
      {/if}
    </div>
  {/if}
</li>

<style>
  .sec-group { min-inline-size: 0; overflow-wrap: anywhere; border-block-end: 1px solid var(--border); }
  .sec-row { display: flex; align-items: center; gap: var(--sp-6); padding-inline: var(--sp-4); }
  .sec-row:hover { background: var(--surface-2); }
  .expanded > .sec-row { background: var(--accent-soft); }
  .sec-row-toggle {
    display: grid;
    grid-template-columns: 90px minmax(0, 1fr) minmax(120px, 15%) minmax(112px, 14%) 18px;
    gap: var(--sp-5);
    align-items: center;
    min-inline-size: 0;
    flex: 1;
    background: transparent;
    color: var(--text);
    border: 0;
    padding: var(--sp-5) 0;
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  .sec-row-toggle > * { min-inline-size: 0; }
  .priority { font-weight: 600; }
  .priority.critical { color: var(--danger); }
  .priority.high { color: var(--warning); }
  .subject { display: grid; gap: var(--sp-2); }
  .subject strong { font-size: var(--fs-m); font-weight: 600; line-height: 1.4; }
  .byline, .sec-attribution, .resolution, small, .disclosure { color: var(--text-dim); font-size: var(--fs-s); }
  .byline { text-overflow: ellipsis; white-space: nowrap; overflow: hidden; }
  .expanded .byline { white-space: normal; }
  small { display: block; font-weight: 400; }
  .sec-detail { display: grid; gap: var(--sp-4); padding: var(--sp-6); padding-inline-start: 40px; }
  .sec-attribution { display: flex; flex-wrap: wrap; gap: var(--sp-3) var(--sp-6); }
  .sec-attribution bdi { font-family: var(--font-mono); }
  .sec-detail > p { max-inline-size: 80ch; }
  @container findings (max-width: 800px) {
    .sec-row { align-items: start; gap: var(--sp-4); }
    .sec-row .sec-select-box { margin-block-start: var(--sp-3); }
    .sec-row-toggle { grid-template-columns: auto minmax(0, 1fr) auto 16px; gap: var(--sp-2) var(--sp-4); padding-block: var(--sp-3); }
    .subject { grid-row: 2; grid-column: 1 / -1; }
    .disclosure { grid-column: 4; }
    .sec-detail { padding: var(--sp-3) var(--sp-5); }
    .sec-detail.single > :global(.review-decision), .sec-detail.single > .sec-attribution { order: 1; }
    .sec-detail.single > .sec-occ { border-block-start: 0; padding-block-start: 0; gap: var(--sp-1); }
  }
  @container findings (max-width: 460px) {
    .sec-row-toggle { grid-template-columns: auto minmax(0, 1fr) 16px; }
    .disclosure { grid-column: 3; }
    .resolution { grid-row: 3; grid-column: 1 / -1; }
    .byline { white-space: normal; }
    .sec-actions :global(button) { min-block-size: 40px; }
    .sec-row .sec-select-box { inline-size: 20px; block-size: 20px; }
  }
  .sec-desc {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
    line-height: 1.45;
  }
  .sec-fix {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sec-fix strong {
    font-weight: 600;
    color: var(--text);
  }
  .sec-mitigation-note {
    margin: 0;
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    padding: var(--sp-3) var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--info);
    font-size: var(--fs-xs);
  }
  .sec-refs {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  .sec-ref-link {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--accent-text);
    text-decoration: none;
  }
  .sec-ref-link:hover {
    text-decoration: underline;
  }
  .sec-occ-list {
    display: grid;
    gap: var(--sp-4);
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
  .sec-select-box {
    margin: 0;
    inline-size: 16px;
    block-size: 16px;
    accent-color: var(--accent-solid);
    cursor: pointer;
    flex-shrink: 0;
  }
  .sec-occ {
    display: grid;
    gap: var(--sp-3);
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
  .sec-occ-compact {
    padding-block: var(--sp-4);
  }
  .sec-occ-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
  }
  .sec-occ-loc,
  .sec-occ-meta,
  .sec-actions,
  .sec-inline-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .sec-producer { min-inline-size: 0; overflow-wrap: anywhere; }
  .sec-location {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-1) 0;
    border: 0;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-s);
    font-family: var(--font-mono);
    text-align: start;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  .sec-location:hover {
    text-decoration: underline;
  }
  .sec-repo-name {
    font-weight: 600;
    color: var(--text);
  }
  .sec-sep {
    color: var(--text-dim);
  }
  .sec-dast-loc {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .sec-muted {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .sec-error {
    font-size: var(--fs-xs);
    color: var(--danger);
    margin: 0;
  }
  .sec-suppressed-note {
    font-style: italic;
  }
  .sec-snippet {
    display: grid;
    gap: var(--sp-3);
    padding: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    min-inline-size: 0;
  }
  .sec-snippet-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
  }
  .sec-code {
    margin: 0;
    padding: var(--sp-3) 0;
    overflow-x: auto;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text);
  }
  .sec-code-line {
    display: flex;
    gap: var(--sp-4);
    padding-inline: var(--sp-4);
    white-space: pre;
  }
  .sec-code-hit {
    background: var(--warning-soft);
    border-inline-start: 2px solid var(--warning);
  }
  .sec-code-ln {
    min-inline-size: 36px;
    text-align: end;
    color: var(--text-dim);
    user-select: none;
    flex-shrink: 0;
  }
  .sec-code-text {
    color: var(--text);
  }
</style>
