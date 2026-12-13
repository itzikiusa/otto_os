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
    findingRelevance, reachLabels, reachState,
    formatPackageLabel,
    repoDisplayName,
    severityLabel,
    severityTone,
    type SecurityFindingGroupModel,
  } from './securityViewModel';
  import { loadFindingSnippet, type ExtractedSnippet } from './securitySnippet';

  interface Props {
    group: SecurityFindingGroupModel;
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

  const OCC_PAGE_SIZE = 50;
  let expanded = $state(false);
  let occLimit = $state(OCC_PAGE_SIZE);
  let showAllRefs = $state(false);
  let snippetOpen = new SvelteSet<string>();
  let snippetReveal = new SvelteSet<string>();
  let snippetLoading = new SvelteSet<string>();
  let snippetErrors = new SvelteMap<string, string>();
  let snippets = new SvelteMap<string, ExtractedSnippet>();

  $effect(() => {
    void forceExpandedSeq;
    if (forceExpanded !== null) {
      expanded = forceExpanded;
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
  const states = $derived(new Set(group.findings.map(reachState)));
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
      for (const step of finding.reachability.steps) lines.push(step.symbol ?? `${step.path}:${step.line}`);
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
  {@const pkgDiff = finding.package_name && finding.package_name !== group.packageName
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
    {#if finding.check === 'vulnerability' || finding.check === 'sast'}
      <Reachability {finding} {onOpen} />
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

<li class="sec-group" class:sec-group-mitigated={group.relevance === 'runtime_mitigated'} data-testid="security-finding-group">
  <div class="sec-group-head">
    <div class="sec-group-badges">
      {#if onToggleSelect && selectedSet}
        <input
          type="checkbox"
          class="sec-select-box"
          aria-label={`Select ${group.title}`}
          checked={allSelected}
          indeterminate={someSelected}
          onchange={(e) => onToggleSelect(groupFingerprints, e.currentTarget.checked)}
        />
      {/if}
      <Badge tone={severityTone(group.severity)} label={severityLabel(group.severity)} />
      {#if group.relevance === 'runtime_mitigated'}
        <Badge tone="info" label="Mitigated" />
        {#if group.originalSeverity && group.originalSeverity !== group.severity}
          <span class="sec-sev-shift" title="Downgraded from {severityLabel(group.originalSeverity)} to {severityLabel(group.severity)}">
            <s>{severityLabel(group.originalSeverity)}</s> → {severityLabel(group.severity)}
          </span>
        {/if}
      {:else if group.relevance === 'low_confidence'}
        <Badge tone="neutral" label="Low confidence" />
      {:else if group.relevance === 'unreachable'}
        <Badge tone="neutral" label="Unreachable" />
      {/if}
      {#if !single && (group.checks.includes('vulnerability') || group.checks.includes('sast'))}
        <Badge tone="neutral" variant="outline" label={states.size > 1 ? 'Mixed evidence' : reachLabels[reachState(group.findings[0])]} />
      {/if}
      <span class="sec-group-title" dir="ltr">{group.title}</span>
      {#each extraCves.slice(0, 3) as cve (cve)}
        <Badge tone="neutral" variant="outline" label={cve} />
      {/each}
      {#each group.cweIds.slice(0, 3) as cwe (cwe)}
        <Badge tone="neutral" variant="outline" label={cwe} />
      {/each}
      {#if pkgLabel}
        <Badge tone="accent" variant="outline" label={pkgLabel} title={pkgLabel} />
      {/if}
    </div>
    <span class="sec-muted sec-scanner-meta">{scannerSummary}</span>
  </div>

  {#if group.subtitle}
    <p class="sec-subtitle">{group.subtitle}</p>
  {/if}

  {#if group.relevance === 'runtime_mitigated' && group.mitigationReason}
    <p class="sec-mitigation-note">
      <Icon name="info" size={12} />
      <span>{group.mitigationReason}</span>
    </p>
  {/if}

  {#if group.description}
    <p class="sec-desc">{group.description}</p>
  {/if}

  {#if group.fix}
    <p class="sec-fix"><strong>Fix:</strong> {group.fix}</p>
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
    <div class="sec-multi-bar">
      <span class="sec-multi-summary">{group.repoSummary}</span>
      <button
        type="button"
        class="btn small ghost"
        aria-expanded={expanded}
        onclick={() => {
          expanded = !expanded;
          if (!expanded) occLimit = OCC_PAGE_SIZE;
        }}
      >
        <Icon name={expanded ? 'chevronUp' : 'chevronDown'} size={12} />
        {expanded ? 'Hide locations' : 'Expand locations'}
      </button>
    </div>
    {#if expanded}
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
  {/if}
</li>

<style>
  .sec-group {
    display: grid;
    gap: var(--sp-4);
    padding: var(--sp-5);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow-wrap: anywhere;
  }
  .sec-group-mitigated {
    background: var(--surface-2);
  }
  .sec-group-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
  }
  .sec-group-badges {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .sec-group-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .sec-sev-shift {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-scanner-meta {
    flex-shrink: 0;
  }
  .sec-subtitle {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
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
  .sec-multi-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding-block-start: var(--sp-3);
    border-block-start: 1px solid var(--border);
  }
  .sec-multi-summary {
    font-size: var(--fs-s);
    color: var(--text-dim);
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
    inline-size: 14px;
    block-size: 14px;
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
    padding: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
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
