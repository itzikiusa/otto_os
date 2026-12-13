<script lang="ts">
  import { SvelteMap, SvelteSet } from 'svelte/reactivity';
  import Reachability from './Reachability.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { loadErrorText } from '../../../lib/loadError';
  import type { SecurityFinding } from '../../../lib/api/types';
  import {
    checkLabel,
    engineLabel,
    findingHasFix, findingRelevance, reachLabels, reachState, traceLocation,
    formatPackageLabel,
    repoDisplayName,
    severityLabel,
    severityTone,
    type SecurityFindingGroupModel,
  } from './securityViewModel';
  import { loadFindingSnippet, type ExtractedSnippet } from './securitySnippet';

  interface Props {
    group: SecurityFindingGroupModel;
    onlyGroup: boolean;
    traceRoots: readonly (string | null)[];
    suppressions: Record<string, string>;
    existing: ReadonlySet<string>;
    baseline: ReadonlySet<string>;
    acting: boolean;
    forceExpanded?: boolean | null;
    forceExpandedSeq?: number;
    selectedSet?: ReadonlySet<string>;
    onToggleSelect?: (fingerprints: string[], checked: boolean) => void;
    onOpen: (finding: SecurityFinding) => void;
    onDraft: (finding: SecurityFinding) => void;
    onSuppress: (finding: SecurityFinding) => void;
  }

  let {
    group,
    onlyGroup,
    traceRoots,
    suppressions,
    existing,
    baseline,
    acting,
    forceExpanded = null,
    forceExpandedSeq = 0,
    selectedSet,
    onToggleSelect,
    onOpen,
    onDraft,
    onSuppress,
  }: Props = $props();

  const rowId = $props.id();
  const OCC_PAGE_SIZE = 50;
  let opened = $state<boolean | null>(null);
  const expanded = $derived(opened ?? (onlyGroup && group.findings.length === 1));
  const labelled = $derived(['issue', 'cve', 'flat'].includes(group.groupBy) && group.subtitle);
  const headline = $derived(labelled || group.title);
  const states = $derived(new Set(group.findings.map(reachState)));
  const evidence = $derived(states.size > 1 ? 'Mixed evidence' : reachLabels[reachState(group.findings[0])]);
  const fixCount = $derived(group.findings.filter(findingHasFix).length);
  const commonFix = $derived(group.findings.every(f => f.fix === group.fix) ? group.fix : '');
  const commonDescription = $derived(group.findings.every(f => f.description === group.description) ? group.description : '');
  const samePackage = $derived(group.findings.every(f => f.package_name === group.packageName
    && (f.installed_version ?? null) === group.installedVersion && (f.fixed_version ?? null) === group.fixedVersion));
  let occLimit = $state(OCC_PAGE_SIZE);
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

  $effect(() => {
    void group.key;
    occLimit = OCC_PAGE_SIZE;
  });

  const single = $derived(group.findings.length === 1 ? group.findings[0] : null);
  const pkgLabel = $derived(formatPackageLabel(group.packageName, group.installedVersion, group.fixedVersion));
  const extraCves = $derived(group.cveIds.filter((id) => id !== group.title));
  const visibleRefs = $derived(showAllRefs ? group.references : group.references.slice(0, 3));
  const visibleOccurrences = $derived(group.findings.slice(0, occLimit));
  const remainingOccurrences = $derived(Math.max(0, group.findings.length - occLimit));
  const groupFingerprints = $derived(group.findings.map((f) => f.fingerprint));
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

  function copyFindingSummary(finding: SecurityFinding): void {
    const loc = finding.check === 'dast' || finding.check === 'edge'
      ? finding.path
      : `${repoDisplayName(finding.root)}/${finding.path}${finding.line ? `:${finding.line}` : ''}`;
    const lines = [
      `[${severityLabel(finding.severity)}] ${finding.cve_ids?.[0] || finding.rule}${finding.title && finding.title !== finding.rule ? ` — ${finding.title}` : ''}`,
      `Location: ${loc}`,
      `Scanner: ${engineLabel(finding.engine)} (${checkLabel(finding.check)})`,
    ];
    if (finding.reachability) {
      lines.push(`Reachability: ${reachLabels[reachState(finding)]}`);
      if (finding.original_severity) lines.push(`Original severity: ${severityLabel(finding.original_severity)}`);
      for (const step of finding.reachability.steps) lines.push(traceLocation(finding, step, traceRoots).label);
      if (finding.reachability.truncated) lines.push('Partial trace');
    }
    if (finding.package_name) {
      lines.push(`Package: ${formatPackageLabel(finding.package_name, finding.installed_version, finding.fixed_version)}`);
    }
    if (finding.fix) lines.push(`Fix: ${finding.fix}`);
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
      const data = await loadFindingSnippet(finding, { revealSecret });
      snippets.set(fp, data);
    } catch (e) {
      snippetErrors.set(fp, loadErrorText(e));
    } finally {
      snippetLoading.delete(fp);
    }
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
  {#if snippetOpen.has(fp)}
    <div class="sec-snippet" data-testid="security-code-snippet">
      {#if snippetLoading.has(fp)}
        <LoadState what="code snippet" variant="compact" loading empty />
      {:else if snippetErrors.get(fp)}
        <p class="sec-error">{snippetErrors.get(fp)}</p>
      {:else}
        {@const snip = snippets.get(fp)}
        {#if snip}
          <div class="sec-snippet-bar">
            <span class="sec-muted" dir="ltr">
              {repoDisplayName(finding.root)} · {finding.path}{snip.highlightStart ? `:${snip.highlightStart}` : ''}
              {#if snip.inferredLine} (matched dependency){/if}
            </span>
            <div class="sec-inline-actions">
              {#if snip.isSecret}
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
  {@const reason = suppressions[finding.fingerprint]}
  {@const rel = findingRelevance(finding)}
  {@const fp = finding.fingerprint}
  {@const pkgDiff = finding.package_name && !samePackage
    ? formatPackageLabel(finding.package_name, finding.installed_version, finding.fixed_version)
    : ''}
  {@const curlTarget = dastCurlUrl(finding)}
  <div class="sec-occ" class:sec-occ-compact={compact}>
    <div class="sec-occ-head">
      <div class="sec-occ-loc">
        {#if compact && onToggleSelect && selectedSet}
          <input
            type="checkbox"
            class="sec-select-box"
            aria-label={`Select finding ${finding.path}`}
            checked={selectedSet.has(fp)}
            onchange={(e) => onToggleSelect([fp], e.currentTarget.checked)}
          />
        {/if}
        {#if finding.check === 'dast' || finding.check === 'edge'}
          <span class="sec-dast-loc" dir="ltr">{finding.path}</span>
        {:else}
          <button type="button" class="sec-location" onclick={() => onOpen(finding)} dir="ltr">
            <span class="sec-repo-name">{repoDisplayName(finding.root)}</span>
            <span class="sec-sep" aria-hidden="true">·</span>
            <span>{finding.path}{finding.line ? `:${finding.line}` : ''}</span>
          </button>
        {/if}
      </div>
      <div class="sec-occ-meta">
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
        <span class="sec-muted">
          {existing.has(fp) ? 'Existing' : 'New'}{baseline.has(fp) ? ' · In baseline' : ''}
        </span>
      </div>
    </div>
    {#if compact && !commonDescription && finding.description}<p class="sec-desc">{finding.description}</p>{/if}
    {#if compact && !commonFix && finding.fix}<p class="sec-fix"><strong>Fix</strong> {finding.fix}</p>{/if}
    {#if finding.check === 'vulnerability' || finding.check === 'sast'}
      <Reachability {finding} {onOpen} {traceRoots} />
    {/if}
    {#if compact && finding.mitigation_reason && finding.mitigation_reason !== group.mitigationReason}
      <p class="sec-mitigation-note">{finding.mitigation_reason}</p>
    {/if}
    {#if reason}
      <p class="sec-muted sec-suppressed-note">Suppressed · {reason}</p>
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
          {snippetOpen.has(fp) ? 'Hide code' : 'View code'}
        </button>
        <button type="button" class="btn small ghost" onclick={() => onOpen(finding)}>
          Open in IDE
        </button>
      {/if}
      <button type="button" class="btn small ghost" onclick={() => onDraft(finding)}>
        Ask an agent to fix
      </button>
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
      <button type="button" class="btn small ghost" onclick={() => onSuppress(finding)} disabled={acting}>
        {reason ? 'Restore finding' : 'Suppress'}
      </button>
    </div>
    {@render snippetViewer(finding)}
  </div>
{/snippet}

<li class="sec-group" class:expanded data-testid="security-finding-group">
  <div class="sec-row">
    {#if onToggleSelect && selectedSet}
      <input type="checkbox" class="sec-select-box" aria-label={`Select ${group.title}`}
        checked={allSelected} indeterminate={someSelected}
        onchange={(e) => onToggleSelect(groupFingerprints, e.currentTarget.checked)} />
    {/if}
    <button type="button" class="sec-row-toggle" aria-expanded={expanded} aria-describedby={rowId}
      aria-label={single ? `${expanded ? 'Hide' : 'Show'} details for ${headline}` : expanded ? 'Hide locations' : 'Expand locations'}
      onclick={() => { opened = !expanded; if (!opened) occLimit = OCC_PAGE_SIZE; }}>
      <span class="priority {group.severity}">
        {severityLabel(group.severity)}
        {#if single?.original_severity && single.original_severity !== single.severity}
          <small>from {severityLabel(single.original_severity)}</small>
        {/if}
      </span>
      <span class="subject" id={rowId}>
        <strong dir="auto">{headline}</strong>
        <span class="byline" dir="auto">
          {#if labelled}<bdi>{group.title}</bdi>{' · '}{/if}{group.repoSummary}
        </span>
      </span>
      <span class="assessment">
        {#if group.relevance === 'runtime_mitigated'}Mitigated
        {:else if group.relevance === 'low_confidence'}Low confidence
        {:else if group.relevance === 'unreachable'}Unreachable
        {:else if group.checks.includes('vulnerability') || group.checks.includes('sast')}<span>{evidence}</span>
        {:else}{group.checks.map(checkLabel).join(', ')}{/if}
        {#if group.findings.some(f => f.reachability?.truncated)}<small>Partial trace</small>{/if}
      </span>
      <span class="resolution">
        {#if samePackage && group.fixedVersion && group.fixedVersion !== group.installedVersion}Upgrade to {group.fixedVersion}
        {:else if fixCount === group.findings.length}Fix available
        {:else if fixCount}Fix for {fixCount} of {group.findings.length}
        {:else}No fix listed{/if}
      </span>
      <span class="disclosure"><Icon name={expanded ? 'chevronUp' : 'chevronDown'} size={14} /></span>
    </button>
  </div>
  {#if expanded}
    <div class="sec-detail">
      <div class="sec-attribution">
        <span>{scannerSummary}</span>
        {#if samePackage && pkgLabel}<bdi>{pkgLabel}</bdi>{/if}
        {#each [...extraCves, ...group.cweIds].slice(0, 6) as id, i (i)}<bdi>{id}</bdi>{/each}
      </div>
      {#if group.relevance === 'runtime_mitigated' && group.mitigationReason}
        <p class="sec-mitigation-note">
          <Icon name="info" size={12} />
          <span>{group.mitigationReason}</span>
        </p>
      {/if}

      {#if commonDescription && commonDescription !== headline}
        <p class="sec-desc">{commonDescription}</p>
      {/if}

      {#if commonFix}
        <p class="sec-fix"><strong>Fix</strong> {commonFix}</p>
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
          {#if remainingOccurrences > 0}
            <div class="sec-occ-more">
              <button
                type="button"
                class="btn small ghost"
                onclick={() => { occLimit += OCC_PAGE_SIZE; }}
              >
                Show {Math.min(OCC_PAGE_SIZE, remainingOccurrences)} more ({remainingOccurrences} remaining)
              </button>
            </div>
          {/if}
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
    .sec-row .sec-select-box { margin-block-start: var(--sp-5); }
    .sec-row-toggle { grid-template-columns: auto minmax(0, 1fr) auto 16px; gap: var(--sp-3) var(--sp-4); }
    .subject { grid-row: 2; grid-column: 1 / -1; }
    .disclosure { grid-column: 4; }
    .sec-detail { padding: var(--sp-5); }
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
  .sec-occ-more {
    display: flex;
    justify-content: center;
    padding-block-start: var(--sp-2);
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
