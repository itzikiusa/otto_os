<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { onDestroy, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { announceShown } from '../../../lib/announce.svelte';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import type {
    ReviewHistory,
    SecurityManageAction,
    SecurityScanDetail,
    SecurityScanSummary,
  } from '../../../lib/api/types';
  import { repoDisplayName } from './securityViewModel';
  import {
    analyzeReviewContinuity,
    isImportedReport,
    OCCURRENCE_KEY_COVERAGE,
    priorDecisionOf,
    type CarryoverDecision,
    type ContinuityEntry,
    type ContinuityReport,
  } from './reviewContinuity';

  type OpenReviewCommand = Omit<Extract<SecurityManageAction, { action: 'review_finding' }>, 'previous'> & {
    previous: null;
  };

  interface ConfirmedCarryover {
    scanId: string;
    fingerprint: string;
    title: string;
    currentRef: string;
    priorRef: string;
    priorScanId: string;
    priorLabel: string;
    priorReason?: string;
    priorOwner?: string;
    decision: CarryoverDecision;
  }

  let { base, detail, completed, onchanged, onclose }: {
    base: string;
    detail: SecurityScanDetail;
    completed: readonly SecurityScanSummary[];
    onchanged: () => Promise<void>;
    onclose: () => void;
  } = $props();

  const priorCandidates = $derived(completed.filter((s) => s.id !== detail.scan.id));
  const currentImported = $derived(isImportedReport(detail));
  let priorId = $state('');
  let priorDetail = $state.raw<SecurityScanDetail | null>(null);
  let loading = $state(false);
  let error = $state('');
  let applying = $state('');
  let applyError = $state('');
  let reqSeq = 0;
  let alive = true;
  let activeAbort: AbortController | undefined;
  let ownerAbort: AbortController | undefined;
  const MAX_OWNER_LOOKUPS = 8;
  const MAX_OWNER_CONCURRENCY = 2;
  const priorOwners = new SvelteMap<string, string>();
  const confirmedCarryovers = new SvelteMap<string, ConfirmedCarryover>();

  const when = (iso: string) => Number.isFinite(Date.parse(iso))
    ? formatDateTime(iso, { dateStyle: 'medium', timeStyle: 'short' }) : 'Date unavailable';
  const scopeLabel = { occurrence: 'Matching occurrence', report: 'This report only', project: 'Project suppression' } as const;
  const formatLoc = (f: { root: string; path: string; line?: number | null }) =>
    `${repoDisplayName(f.root)} · ${f.path}${f.line ? `:${f.line}` : ''}`;
  const formatActor = (actorId: string | null | undefined) =>
    !actorId ? 'Prior owner unavailable' : actorId === auth.me?.id ? 'You' : `Reviewer ${actorId}`;

  $effect(() => {
    const first = priorCandidates[0]?.id ?? '';
    if (!priorId || !priorCandidates.some((s) => s.id === priorId)) {
      priorId = first;
    }
  });

  async function loadPrior(id: string) {
    activeAbort?.abort();
    ownerAbort?.abort();
    priorOwners.clear();
    if (!id) {
      priorDetail = null;
      loading = false;
      error = '';
      return;
    }
    const seq = ++reqSeq;
    const ctrl = activeAbort = new AbortController();
    loading = true;
    error = '';
    try {
      const loaded = await api.get<SecurityScanDetail>(`${base}/scans/${encodeURIComponent(id)}`, ctrl.signal);
      if (ctrl.signal.aborted || seq !== reqSeq) return;
      priorDetail = loaded;
    } catch (e) {
      if (!ctrl.signal.aborted && seq === reqSeq) {
        priorDetail = null;
        error = loadErrorText(e);
      }
    } finally {
      if (!ctrl.signal.aborted && seq === reqSeq) loading = false;
    }
  }

  let lastScanId = untrack(() => detail.scan.id);
  $effect(() => {
    const id = detail.scan.id;
    if (id === lastScanId) return;
    lastScanId = id;
    confirmedCarryovers.clear();
    applyError = '';
    applying = '';
  });

  $effect(() => {
    void loadPrior(priorId);
  });

  const report = $derived<ContinuityReport | null>(
    priorDetail ? analyzeReviewContinuity(detail, priorDetail) : null,
  );

  // Best-effort read-only lookup of prior reviewer attribution with bounded concurrency.
  $effect(() => {
    ownerAbort?.abort();
    if (!report || !priorId) return;
    const seen = new Set<string>();
    const targets: string[] = [];
    for (const entry of [...report.uncertainCarryovers, ...report.proposals]) {
      const fp = entry.prior?.fingerprint;
      if (!fp || seen.has(fp) || priorOwners.has(`${priorId}:${fp}`)) continue;
      seen.add(fp);
      targets.push(fp);
      if (targets.length >= MAX_OWNER_LOOKUPS) break;
    }
    if (!targets.length) return;
    const ctrl = ownerAbort = new AbortController();
    const scanKey = priorId;
    let cursor = 0;
    const worker = async () => {
      while (!ctrl.signal.aborted && alive) {
        const idx = cursor++;
        if (idx >= targets.length) return;
        const fp = targets[idx];
        const query = new URLSearchParams({ fingerprint: fp });
        try {
          const hist = await api.bg.get<ReviewHistory>(
            `${base}/scans/${encodeURIComponent(scanKey)}/review-history?${query}`,
            ctrl.signal,
          );
          if (ctrl.signal.aborted || !alive || priorId !== scanKey || !hist || !Array.isArray(hist.events)) continue;
          const actor = hist.events.find((ev) => ev.actor_id)?.actor_id;
          if (actor) priorOwners.set(`${scanKey}:${fp}`, formatActor(actor));
        } catch {
          // Optional metadata only; never block or surface errors.
        }
      }
    };
    const workers = Math.min(MAX_OWNER_CONCURRENCY, targets.length);
    for (let i = 0; i < workers; i++) void worker();
  });

  onDestroy(() => {
    alive = false;
    activeAbort?.abort();
    ownerAbort?.abort();
  });

  async function confirmProposal(entry: ContinuityEntry) {
    const decision = entry.proposalDecision;
    const scanId = detail.scan.id;
    const expectedPrior = priorId;
    const fp = entry.current.fingerprint;
    if (!decision || applying || loading || !priorDetail || entry.priorScanId !== expectedPrior) return;
    // Only an open occurrence may accept a carryover; require previous: null under optimistic concurrency.
    if (priorDecisionOf(detail, fp) !== null) return;
    applying = fp;
    applyError = '';
    const owner = entry.prior ? priorOwners.get(`${entry.priorScanId}:${entry.prior.fingerprint}`) : undefined;
    try {
      const command: OpenReviewCommand = {
        action: 'review_finding',
        scan_id: scanId,
        fingerprint: fp,
        previous: null,
        decision,
      };
      await api.post(`${base}/manage`, command);
      if (!alive || detail.scan.id !== scanId) return;
      confirmedCarryovers.set(fp, {
        scanId,
        fingerprint: fp,
        title: entry.current.title,
        currentRef: formatLoc(entry.current),
        priorRef: entry.prior ? formatLoc(entry.prior) : formatLoc(entry.current),
        priorScanId: entry.priorScanId,
        priorLabel: entry.priorDecision?.label ?? 'Reviewed',
        priorReason: entry.priorDecision?.reason,
        priorOwner: owner,
        decision,
      });
      toasts.success('Carryover confirmed', 'Review decision saved for this occurrence.');
      await onchanged();
    } catch (e) {
      if (!alive || detail.scan.id !== scanId) return;
      applyError = loadErrorText(e);
      await onchanged();
    } finally {
      if (alive && detail.scan.id === scanId) applying = '';
    }
  }

  async function undoCarryover(record: ConfirmedCarryover) {
    const scanId = detail.scan.id;
    if (applying || loading || record.scanId !== scanId) return;
    const prevDecision: CarryoverDecision = record.decision;
    if (prevDecision.state !== 'not_relevant' && prevDecision.state !== 'in_progress') return;
    applying = record.fingerprint;
    applyError = '';
    try {
      const command: SecurityManageAction = {
        action: 'review_finding',
        scan_id: scanId,
        fingerprint: record.fingerprint,
        previous: prevDecision,
        decision: { state: 'reopen' },
      };
      await api.post(`${base}/manage`, command);
      if (!alive || detail.scan.id !== scanId) return;
      confirmedCarryovers.delete(record.fingerprint);
      toasts.success('Carryover undone', 'Occurrence returned to open review.');
      await onchanged();
    } catch (e) {
      if (!alive || detail.scan.id !== scanId) return;
      applyError = loadErrorText(e);
      await onchanged();
    } finally {
      if (alive && detail.scan.id === scanId) applying = '';
    }
  }
</script>

{#snippet entryCard(entry: ContinuityEntry, allowConfirm: boolean)}
  {@const owner = entry.prior ? priorOwners.get(`${entry.priorScanId}:${entry.prior.fingerprint}`) : undefined}
  <li class="cont-item" data-testid={`continuity-${entry.kind}`}>
    <div class="cont-item-head">
      <strong dir="auto">{entry.current.title}</strong>
      <span class="cont-loc" dir="ltr">{formatLoc(entry.current)}</span>
    </div>
    {#if entry.currentDecision}
      <p class="cont-current">
        Current decision · <strong>{entry.currentDecision.label}</strong>
        {#if entry.currentDecision.repoId} · <bdi>{entry.currentDecision.repoId}</bdi>{/if}
        {#if entry.currentDecision.reason} · <bdi>{entry.currentDecision.reason}</bdi>{/if}
      </p>
    {/if}
    {#if entry.priorDecision}
      <p class="cont-prior">
        Prior decision in <bdi>{entry.priorScanId}</bdi>:
        <strong>{entry.priorDecision.label}</strong>
        {#if entry.currentDecision && entry.priorDecision.repoId} · <bdi>{entry.priorDecision.repoId}</bdi>{/if}
        {#if entry.priorDecision.reason} · <bdi>{entry.priorDecision.reason}</bdi>{/if}
        {#if owner} · <bdi>{owner}</bdi>{/if}
      </p>
    {/if}
    {#if entry.prior && (entry.prior.root !== entry.current.root || entry.prior.path !== entry.current.path || entry.prior.line !== entry.current.line)}
      <p class="cont-ref" dir="ltr">Previous location: {formatLoc(entry.prior)}</p>
    {/if}
    {#each entry.reasons as reason, i (i)}
      <p class="cont-reason" dir="auto">{reason}</p>
    {/each}
    {#if allowConfirm && entry.proposalDecision}
      <div class="cont-actions">
        <button
          type="button"
          class="btn small"
          disabled={Boolean(applying)}
          onclick={() => void confirmProposal(entry)}
        >
          {applying === entry.current.fingerprint ? 'Applying…' : 'Confirm carryover'}
        </button>
      </div>
    {/if}
  </li>
{/snippet}

<Modal title="Review continuity" width={680} {onclose} dismissable={!applying}>
  <div class="cont-body" data-testid="security-review-continuity">
    {#if currentImported}
      <div class="cont-banner">
        <strong>Imported report · No stable occurrence keys</strong>
        <p>Reimported SARIF results stay open until reviewed. Otto never silently hides a new or unmatched import.</p>
      </div>
    {/if}

    {#if priorCandidates.length > 0}
      <label class="cont-picker">
        <span>Compare against prior report</span>
        <select bind:value={priorId} disabled={Boolean(applying)}>
          {#each priorCandidates as scan (scan.id)}
            <option value={scan.id}>{scan.id} · {when(scan.created_at)} · {scan.count} {scan.count === 1 ? 'finding' : 'findings'}</option>
          {/each}
        </select>
      </label>
    {:else}
      <p class="cont-muted">No earlier completed report is available in this project to compare against.</p>
    {/if}

    {#if applyError}
      <p class="cont-error" use:announceShown={{ text: applyError, assertive: true }}>{applyError}</p>
    {/if}

    {#if confirmedCarryovers.size > 0}
      <section class="cont-section" aria-label="Confirmed carryovers">
        <h3>Confirmed carryovers ({confirmedCarryovers.size})</h3>
        <ul class="cont-list">
          {#each [...confirmedCarryovers.values()] as record (record.fingerprint)}
            <li class="cont-item" data-testid="continuity-confirmed">
              <div class="cont-item-head">
                <strong dir="auto">{record.title}</strong>
                <span class="cont-loc" dir="ltr">{record.currentRef}</span>
              </div>
              <p class="cont-prior">
                Preserved from <bdi>{record.priorScanId}</bdi>: <strong>{record.priorLabel}</strong>
                {#if record.priorReason} · <bdi>{record.priorReason}</bdi>{/if}
                {#if record.priorOwner} · <bdi>{record.priorOwner}</bdi>{/if}
              </p>
              {#if record.priorRef !== record.currentRef}
                <p class="cont-ref" dir="ltr">Previous location: {record.priorRef}</p>
              {/if}
              <div class="cont-actions">
                <button
                  type="button"
                  class="btn small ghost"
                  disabled={Boolean(applying)}
                  onclick={() => void undoCarryover(record)}
                >
                  {applying === record.fingerprint ? 'Undoing…' : 'Undo carryover'}
                </button>
              </div>
            </li>
          {/each}
        </ul>
      </section>
    {/if}

    {#if priorCandidates.length > 0}
      <LoadState what="prior report" {loading} {error} empty={!report} variant="compact" onretry={() => void loadPrior(priorId)}>
        {#if report}
          <div class="cont-summary">
            <Badge tone="neutral" label={`${report.carried.length} carried`} />
            {#if report.reviewed.length}
              <Badge tone="neutral" label={`${report.reviewed.length} reviewed here`} />
            {/if}
            <Badge tone={report.reopened.length ? 'warn' : 'neutral'} label={`${report.reopened.length} reopened`} />
            {#if report.uncertainCarryovers.length > 0}
              <Badge tone="info" label={plural(report.uncertainCarryovers.length, 'uncertain carryover')} />
            {/if}
            <Badge tone={report.ambiguous.length ? 'warn' : 'neutral'} label={`${report.ambiguous.length} ambiguous`} />
            {#if report.currentImported}
              <Badge tone="info" label={plural(report.proposals.length, 'proposal')} />
              <Badge tone={report.unmatchedImports.length ? 'warn' : 'neutral'} label={plural(report.unmatchedImports.length, 'unmatched import')} />
            {/if}
          </div>

          {#if report.uncertainCarryovers.length > 0}
            <section class="cont-section" aria-label="Uncertain carryovers for review">
              <h3>Uncertain carryovers for review ({report.uncertainCarryovers.length})</h3>
              <p class="cont-muted">Possible file rename or formatting-only edit. Confirm each item explicitly to preserve the prior reason and owner, or leave it open.</p>
              <ul class="cont-list">
                {#each report.uncertainCarryovers as entry (`uncertain:${entry.current.fingerprint}`)}
                  {@render entryCard(entry, true)}
                {/each}
              </ul>
            </section>
          {/if}

          {#if report.reopened.length > 0}
            <section class="cont-section" aria-label="Reopened findings">
              <h3>Reopened ({report.reopened.length})</h3>
              <p class="cont-muted">The recorded basis changed since the prior decision. Each item returned once as open for review.</p>
              <ul class="cont-list">
                {#each report.reopened as entry (`reopened:${entry.current.fingerprint}`)}
                  {@render entryCard(entry, false)}
                {/each}
              </ul>
            </section>
          {/if}

          {#if report.ambiguous.length > 0}
            <section class="cont-section" aria-label="Ambiguous matches">
              <h3>Ambiguous matches ({report.ambiguous.length})</h3>
              <p class="cont-muted">Similar or repeated occurrences cannot inherit one another’s decision and stay open.</p>
              <ul class="cont-list">
                {#each report.ambiguous as entry (`ambiguous:${entry.current.fingerprint}`)}
                  {@render entryCard(entry, false)}
                {/each}
              </ul>
            </section>
          {/if}

          {#if report.proposals.length > 0}
            <section class="cont-section" aria-label="Reimport continuity proposals">
              <h3>Reimport continuity proposals ({report.proposals.length})</h3>
              <p class="cont-muted">Sufficient same-root provenance matched a prior decision. Confirm each item explicitly or leave it open.</p>
              <ul class="cont-list">
                {#each report.proposals as entry (`proposal:${entry.current.fingerprint}`)}
                  {@render entryCard(entry, true)}
                {/each}
              </ul>
            </section>
          {/if}

          {#if report.unmatchedImports.length > 0}
            <section class="cont-section" aria-label="Unmatched imported findings">
              <h3>Unmatched imports requiring review ({report.unmatchedImports.length})</h3>
              <ul class="cont-list">
                {#each report.unmatchedImports as entry (`unmatched:${entry.current.fingerprint}`)}
                  {@render entryCard(entry, false)}
                {/each}
              </ul>
            </section>
          {/if}

          {#if report.reviewed.length}
            <section class="cont-section" aria-label="Reviewed in this report">
              <h3>Reviewed in this report ({report.reviewed.length})</h3>
              <ul class="cont-list">
                {#each report.reviewed as entry (entry.current.fingerprint)}
                  {@render entryCard(entry, false)}
                {/each}
              </ul>
            </section>
          {/if}
          {#if report.carried.length > 0}
            <section class="cont-section" aria-label="Carried decisions">
              <h3>Carried decisions ({report.carried.length})</h3>
              <ul class="cont-list">
                {#each report.carried as entry (`carried:${entry.current.fingerprint}`)}
                  {@render entryCard(entry, false)}
                {/each}
              </ul>
            </section>
          {/if}
        {/if}
      </LoadState>
    {/if}

    <details class="cont-key-doc">
      <summary>Occurrence identity &amp; scope reference</summary>
      <ul class="cont-key-list">
        {#each OCCURRENCE_KEY_COVERAGE as row (row.recordType)}
          <li>
            <div><strong>{row.recordType}</strong> · <span>{scopeLabel[row.keyScope]}</span></div>
            <p>{row.note}</p>
          </li>
        {/each}
      </ul>
    </details>
  </div>
</Modal>

<style>
  .cont-body { display: grid; gap: var(--sp-4); font-size: var(--fs-s); line-height: 1.5; min-inline-size: 0; }
  .cont-banner { padding: var(--sp-3); border-radius: var(--radius-m); background: var(--warning-soft); border: 1px solid var(--border); display: grid; gap: var(--sp-2); }
  .cont-banner p, .cont-muted, .cont-prior, .cont-ref, .cont-reason, .cont-key-list p { margin: 0; color: var(--text-dim); overflow-wrap: anywhere; }
  .cont-picker { display: grid; gap: var(--sp-2); color: var(--text-dim); }
  .cont-picker select { min-inline-size: 0; inline-size: 100%; color: var(--text); background: var(--surface-2); border: 1px solid var(--control-border); border-radius: var(--radius-s); padding: var(--sp-3) var(--sp-4); font-size: var(--fs-s); }
  .cont-summary { display: flex; flex-wrap: wrap; gap: var(--sp-2); }
  .cont-section { display: grid; gap: var(--sp-2); }
  .cont-section h3 { margin: 0; font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .cont-list, .cont-key-list { list-style: none; margin: 0; padding: 0; display: grid; gap: var(--sp-2); }
  .cont-item { padding: var(--sp-3); border-radius: var(--radius-m); background: var(--surface-2); border: 1px solid var(--border); display: grid; gap: var(--sp-2); }
  .cont-item-head { display: flex; flex-wrap: wrap; justify-content: space-between; gap: var(--sp-2); align-items: baseline; }
  .cont-loc { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .cont-prior, .cont-current { color: var(--text); margin: 0; overflow-wrap: anywhere; }
  .cont-actions { display: flex; gap: var(--sp-2); padding-block-start: var(--sp-1); }
  .cont-error { margin: 0; color: var(--danger); }
  .cont-key-doc { border-block-start: 1px solid var(--separator); padding-block-start: var(--sp-3); }
  .cont-key-doc summary { cursor: pointer; font-weight: 600; color: var(--text); }
  .cont-key-list { padding-block-start: var(--sp-2); }
  .cont-key-list li { display: grid; gap: var(--sp-1); }
  strong { font-weight: 600; }
</style>
