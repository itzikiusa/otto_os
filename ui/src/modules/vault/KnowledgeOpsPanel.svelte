<script lang="ts">
  // Knowledge operations panel for the open note & vault (Pass 5:
  // ambiguous wikilink disambiguation, frontmatter repair preview, paragraph
  // provenance, API doc diff, template upgrade keeping annotations, section
  // retry, orphans with readership, reviewer disagreements, repeated runbooks,
  // incident-to-runbook link, package coverage, scan exclusion explainer,
  // folder move preview, and printable offline bundle).
  import { copyWithToast } from '../../lib/clipboard';
  import { announceShown } from '../../lib/announce.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { toasts } from '../../lib/toast.svelte';
  import { vault } from './vault.svelte';
  import {
    p5VaultApi,
    type ApiAmbiguousWikilink,
    type ApiDocDiffReport,
    type ApiDocumentDisagreements,
    type ApiFolderMovePreview,
    type ApiFrontmatterRepairPreview,
    type ApiOfflineBundle,
    type ApiOrphanReadership,
    type ApiPackageCoverageReport,
    type ApiParagraphProvenance,
    type ApiScanExclusion,
    type ApiSharedExtraction,
  } from './p5Api';
  import {
    buildRetrySectionPayload,
    extractHandwrittenAnnotations,
    listNoteSections,
    upgradeNoteKeepingAnnotations,
  } from './p5Maintenance';
  import { explainScanExclusion } from './p5Governance';

  let busy = $state<string | null>(null);
  let errorMsg = $state<string | null>(null);
  let ambiguous = $state<ApiAmbiguousWikilink[]>([]);
  let provenance = $state<ApiParagraphProvenance[]>([]);
  let repairPreview = $state<ApiFrontmatterRepairPreview | null>(null);
  let orphans = $state<ApiOrphanReadership[]>([]);
  let disagreements = $state<ApiDocumentDisagreements[]>([]);
  let duplicates = $state<ApiSharedExtraction[]>([]);
  let movePreview = $state<ApiFolderMovePreview | null>(null);
  let exclusion = $state<ApiScanExclusion | null>(null);
  let bundle = $state<ApiOfflineBundle | null>(null);
  let apiDiffReport = $state<ApiDocDiffReport | null>(null);
  let pkgCoverage = $state<ApiPackageCoverageReport | null>(null);
  let templatePreviewCount = $state<number | null>(null);
  let auditsLoaded = $state(false);

  let moveToPath = $state('');
  let explainPath = $state('');
  let supersedeTarget = $state('');
  let apiDiffTarget = $state('');
  let retrySectionSelector = $state('');
  let retrySectionBody = $state('');
  let templateDraft = $state('');
  let incidentRunbookPath = $state('');
  let incidentStepHeading = $state('');
  let coverageRepoRoot = $state('');

  const notePath = $derived(vault.note?.meta.path ?? '');
  const noteRaw = $derived(vault.note?.raw ?? '');
  const vaultId = $derived(vault.current?.id ?? null);
  const wsId = $derived(vault.wsId);

  const noteSections = $derived(noteRaw ? listNoteSections(noteRaw) : []);
  const noteAnnotations = $derived(noteRaw ? extractHandwrittenAnnotations(noteRaw) : []);
  const localExclusionHint = $derived(
    explainPath.trim() ? explainScanExclusion(explainPath.trim()) : null,
  );

  $effect(() => {
    void notePath;
    ambiguous = [];
    provenance = [];
    repairPreview = null;
    movePreview = null;
    bundle = null;
    apiDiffReport = null;
    templatePreviewCount = null;
    retrySectionSelector = '';
    retrySectionBody = '';
    errorMsg = null;
  });

  async function runOp<T>(label: string, fn: () => Promise<T>): Promise<T | null> {
    if (!vaultId || !wsId) return null;
    busy = label;
    errorMsg = null;
    try {
      return await fn();
    } catch (e) {
      errorMsg = loadErrorText(e);
      return null;
    } finally {
      busy = null;
    }
  }

  async function loadAmbiguous(): Promise<void> {
    const res = await runOp('ambiguous', () => p5VaultApi.ambiguousLinks(wsId, vaultId!, notePath || undefined));
    if (res) ambiguous = res;
  }

  async function applyQualified(rawTarget: string, chosenPath: string): Promise<void> {
    if (!notePath) return;
    const res = await runOp('qualify', () =>
      p5VaultApi.qualifyLink(wsId, vaultId!, {
        path: notePath,
        raw_target: rawTarget,
        chosen_path: chosenPath,
        if_hash: vault.note?.meta.hash,
      }),
    );
    if (res) {
      toasts.success('Saved qualified link', `Updated to [[${res.qualified_target}]]`);
      await vault.open(notePath);
      await loadAmbiguous();
    }
  }

  async function loadProvenance(): Promise<void> {
    if (!notePath) return;
    const res = await runOp('provenance', () => p5VaultApi.noteProvenance(wsId, vaultId!, notePath));
    if (res) provenance = res;
  }

  async function loadRepairPreview(): Promise<void> {
    if (!notePath) return;
    const res = await runOp('repair-preview', () => p5VaultApi.previewFrontmatterRepair(wsId, vaultId!, notePath));
    if (res) repairPreview = res;
  }

  async function applyRepair(): Promise<void> {
    if (!notePath) return;
    const res = await runOp('repair-apply', () =>
      p5VaultApi.applyFrontmatterRepair(wsId, vaultId!, notePath, vault.note?.meta.hash),
    );
    if (res) {
      toasts.success('Frontmatter repaired', notePath);
      repairPreview = null;
      await vault.open(notePath);
    }
  }

  async function loadVaultAudits(): Promise<void> {
    const res = await runOp('audits', async () => {
      const [o, d, dup] = await Promise.all([
        p5VaultApi.orphansWithReadership(wsId, vaultId!, 30),
        p5VaultApi.disagreements(wsId, vaultId!),
        p5VaultApi.runbookDuplicates(wsId, vaultId!),
      ]);
      return { o, d, dup };
    });
    if (res) {
      orphans = res.o;
      disagreements = res.d;
      duplicates = res.dup;
      auditsLoaded = true;
    }
  }

  async function runMovePreview(): Promise<void> {
    if (!notePath || !moveToPath.trim()) return;
    const folder = notePath.includes('/') ? notePath.slice(0, notePath.lastIndexOf('/')) : notePath;
    const res = await runOp('move-preview', () => p5VaultApi.previewMove(wsId, vaultId!, folder, moveToPath.trim()));
    if (res) movePreview = res;
  }

  async function runExplainExclusion(): Promise<void> {
    if (!explainPath.trim()) return;
    const res = await runOp('explain', () => p5VaultApi.explainExclusion(wsId, vaultId!, explainPath.trim()));
    if (res) exclusion = res;
  }

  async function runSupersede(): Promise<void> {
    if (!notePath || !supersedeTarget.trim()) return;
    const res = await runOp('supersede', () =>
      p5VaultApi.supersedeDecision(wsId, vaultId!, {
        archived_path: notePath,
        replacement_path: supersedeTarget.trim(),
        if_hash: vault.note?.meta.hash,
      }),
    );
    if (res) {
      toasts.success('Marked superseded', `${res.archived_path} → ${res.replacement_path}`);
      supersedeTarget = '';
      await vault.open(notePath);
    }
  }

  async function runApiDiff(): Promise<void> {
    if (!notePath || !apiDiffTarget.trim()) return;
    const res = await runOp('api-diff', () =>
      p5VaultApi.apiDiff(wsId, vaultId!, {
        before_path: apiDiffTarget.trim(),
        after_path: notePath,
      }),
    );
    if (res) apiDiffReport = res;
  }

  async function runRetrySection(): Promise<void> {
    if (!notePath || !retrySectionSelector || !retrySectionBody.trim()) return;
    const payload = buildRetrySectionPayload(
      notePath,
      retrySectionSelector,
      retrySectionBody,
      noteSections,
      vault.note?.meta.hash,
    );
    const res = await runOp('retry-section', () =>
      p5VaultApi.retrySection(wsId, vaultId!, payload),
    );
    if (res?.section_replaced) {
      toasts.success('Section updated', retrySectionSelector);
      retrySectionBody = '';
      await vault.open(notePath);
    }
  }

  function previewTemplateUpgradeLocal(): void {
    if (!noteRaw || !templateDraft.trim()) return;
    const preview = upgradeNoteKeepingAnnotations(noteRaw, templateDraft);
    templatePreviewCount = preview.preservedAnnotations.length;
  }

  async function applyTemplateUpgrade(): Promise<void> {
    if (!notePath || !templateDraft.trim()) return;
    const res = await runOp('template-upgrade', () =>
      p5VaultApi.upgradeTemplate(wsId, vaultId!, {
        path: notePath,
        new_template: templateDraft,
        if_hash: vault.note?.meta.hash,
        dry_run: false,
      }),
    );
    if (res?.applied) {
      toasts.success('Template upgraded', `Preserved ${plural(res.preserved_annotations.length, 'annotation')}`);
      templateDraft = '';
      templatePreviewCount = null;
      await vault.open(notePath);
    }
  }

  async function runLinkIncident(): Promise<void> {
    if (!notePath || !incidentRunbookPath.trim() || !incidentStepHeading.trim()) return;
    const res = await runOp('link-incident', () =>
      p5VaultApi.linkIncidentStep(wsId, vaultId!, {
        incident_path: notePath,
        runbook_path: incidentRunbookPath.trim(),
        step_heading: incidentStepHeading.trim(),
      }),
    );
    if (res) {
      if (res.step_exists) {
        toasts.success('Linked to runbook step', `${res.runbook_path}#${res.step_heading}`);
      } else {
        toasts.warn('Linked with missing step', res.missing_target ?? res.step_heading);
      }
      incidentStepHeading = '';
      await vault.open(notePath);
    }
  }

  async function runPackageCoverage(): Promise<void> {
    if (!coverageRepoRoot.trim()) return;
    const res = await runOp('pkg-coverage', () =>
      p5VaultApi.packageCoverage(wsId, vaultId!, coverageRepoRoot.trim()),
    );
    if (res) pkgCoverage = res;
  }

  async function buildBundle(): Promise<void> {
    if (!notePath) return;
    const res = await runOp('bundle', () =>
      p5VaultApi.offlineBundle(wsId, vaultId!, {
        paths: [notePath],
        include_linked_depth: 1,
        title: `${vault.note?.meta.title ?? notePath} — Offline Bundle`,
      }),
    );
    if (res) bundle = res;
  }

  function downloadPrintableBundle(): void {
    if (!bundle) return;
    const blob = new Blob([bundle.printable_html], { type: 'text/html;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${(notePath.split('/').pop() ?? 'bundle').replace(/\.md$/i, '')}-offline.html`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
</script>

<div class="kops-wrap" data-testid="vault-knowledge-ops">
  <div class="kops-actions">
    <button type="button" class="btn small ghost" disabled={busy !== null} onclick={loadAmbiguous}>
      <Icon name="link" size={12} /> Ambiguous links
    </button>
    <button type="button" class="btn small ghost" disabled={busy !== null || !notePath} onclick={loadRepairPreview}>
      <Icon name="gear" size={12} /> Repair frontmatter
    </button>
    <button type="button" class="btn small ghost" disabled={busy !== null || !notePath} onclick={loadProvenance}>
      <Icon name="branch" size={12} /> Revisions
    </button>
    <button type="button" class="btn small ghost" disabled={busy !== null || !notePath} onclick={buildBundle}>
      <Icon name="download" size={12} /> Offline bundle
    </button>
    <button type="button" class="btn small ghost" disabled={busy !== null} onclick={loadVaultAudits}>
      <Icon name="check" size={12} /> Vault audits
    </button>
  </div>

  {#if errorMsg}
    <div class="kops-err" use:announceShown={{ text: errorMsg, assertive: true }}>{errorMsg}</div>
  {/if}

  {#if ambiguous.length > 0}
    <div class="kops-card">
      <div class="kops-title">Ambiguous wikilinks <Badge label={String(ambiguous.length)} tone="warn" /></div>
      {#each ambiguous as item (item.src_path + ':' + item.raw_target)}
        <div class="kops-sub">[[{item.raw_target}]] in {item.src_path}</div>
        {#each item.candidates as cand (cand.path)}
          <div class="kops-row">
            <div class="kops-meta">
              <div class="kops-path">{cand.path}</div>
              <div class="kops-dim">{cand.project} · {cand.reason}</div>
            </div>
            <button type="button" class="btn small" onclick={() => applyQualified(item.raw_target, cand.path)}>
              Save link
            </button>
          </div>
        {/each}
      {/each}
    </div>
  {/if}

  {#if repairPreview}
    <div class="kops-card">
      <div class="kops-title">
        Frontmatter repair preview
        <Badge label={repairPreview.needs_repair ? plural(repairPreview.changes.length, 'change') : 'Clean'} tone={repairPreview.needs_repair ? 'warn' : 'ok'} />
      </div>
      {#each repairPreview.changes as ch (ch.field + ch.action)}
        <div class="kops-line">
          <span class="kops-field">{ch.field}</span>: {ch.after}
          <span class="kops-dim">({ch.reason})</span>
        </div>
      {/each}
      {#if repairPreview.needs_repair}
        <button type="button" class="btn small primary" disabled={busy !== null} onclick={applyRepair}>
          Apply repairs
        </button>
      {/if}
    </div>
  {/if}

  {#if provenance.length > 0}
    <div class="kops-card kops-scroll" data-testid="vault-provenance-list">
      <div class="kops-title">
        Paragraph source revisions
        <Badge label={plural(provenance.length, 'paragraph')} />
      </div>
      {#each provenance as p (p.paragraph_index)}
        <div class="kops-item">
          <div class="kops-line">
            <Badge label={p.level} />
            <span class="kops-field">{p.heading ?? `Paragraph ${p.paragraph_index + 1}`}</span>
            {#if p.source_resource}
              <code class="kops-code">{p.source_resource}</code>
            {/if}
            {#if p.source_revision}
              <code class="kops-code">@{p.source_revision}</code>
            {:else}
              <Badge label="unknown rev" tone="warn" />
            {/if}
          </div>
          {#if p.excerpt}
            <div class="kops-dim">{p.excerpt}</div>
          {/if}
        </div>
      {/each}
    </div>
  {/if}

  {#if bundle}
    <div class="kops-card" data-testid="vault-offline-bundle">
      <div class="kops-title">
        Printable offline bundle
        <Badge label={plural(bundle.documents.length, 'doc')} tone={bundle.asset_validation.export_ready ? 'ok' : 'warn'} />
      </div>
      {#if bundle.missing_targets.length > 0}
        <div class="kops-dim">Missing targets: {bundle.missing_targets.join(', ')}</div>
      {/if}
      {#if bundle.asset_validation.broken_assets.length > 0}
        <div class="kops-sub" data-testid="vault-broken-assets">
          Broken relative assets ({bundle.asset_validation.broken_assets.length}):
        </div>
        {#each bundle.asset_validation.broken_assets as ba (ba.source_path + ':' + ba.raw_link)}
          <div class="kops-line">
            <button type="button" class="kops-link" onclick={() => void vault.open(ba.source_path)}>
              {ba.source_path}
            </button>
            <code class="kops-code">{ba.raw_link}</code>
            {#if ba.error}
              <span class="kops-dim">({ba.error})</span>
            {/if}
          </div>
        {/each}
      {/if}
      <button type="button" class="btn small primary" onclick={downloadPrintableBundle}>
        Download printable HTML
      </button>
    </div>
  {/if}

  {#if auditsLoaded}
    <div class="kops-card kops-scroll" data-testid="vault-audits-card">
      <div class="kops-title">Vault audits</div>

      <div class="kops-section">
        <div class="kops-sub">
          Orphans: {orphans.length} ({orphans.filter((o) => o.archive_caution).length} with recent reads)
        </div>
        {#each orphans as o (o.path)}
          <div class="kops-row" data-testid="vault-orphan-row">
            <div class="kops-meta">
              <button type="button" class="kops-link kops-path" onclick={() => void vault.open(o.path)}>
                {o.path}
              </button>
              <div class="kops-dim">{o.recent_reads} recent / {o.total_reads} total · {o.recommendation}</div>
            </div>
            <Badge label={o.archive_caution ? 'Recent reads' : 'Cold'} tone={o.archive_caution ? 'warn' : 'ok'} />
          </div>
        {/each}
      </div>

      <div class="kops-section">
        <div class="kops-sub">
          Reviewer disagreements: {disagreements.reduce((s, d) => s + d.open_count, 0)} open across {plural(disagreements.length, 'doc')}
        </div>
        {#each disagreements as doc (doc.path)}
          <div class="kops-item" data-testid="vault-disagreement-doc">
            <div class="kops-row">
              <button type="button" class="kops-link kops-path" onclick={() => void vault.open(doc.path)}>
                {doc.path}
              </button>
              <Badge label={plural(doc.open_count, 'open')} tone="warn" />
            </div>
            {#each doc.items as it (it.id)}
              <div class="kops-dim">
                {#if it.section}<span class="kops-field">{it.section}:</span> {/if}
                {it.summary}
                {#if it.reviewers.length > 0} ({it.reviewers.join(', ')}){/if}
              </div>
            {/each}
          </div>
        {/each}
      </div>

      <div class="kops-section">
        <div class="kops-sub">
          Repeated runbook sections: {plural(duplicates.length, 'suggestion')}
        </div>
        {#each duplicates as dup (dup.fingerprint)}
          <div class="kops-item" data-testid="vault-duplicate-suggestion">
            <div class="kops-row">
              <span class="kops-field">{dup.heading}</span>
              <Badge label={`-${dup.saved_lines} lines`} />
            </div>
            <div class="kops-line">
              <span class="kops-dim">Shared path:</span>
              <code class="kops-code">{dup.suggested_shared_path}</code>
            </div>
            <div class="kops-row">
              <code class="kops-code">{dup.suggested_embed}</code>
              <button type="button" class="btn small ghost" onclick={() => void copyWithToast(dup.suggested_embed, 'embed')}>
                Copy embed
              </button>
            </div>
            {#each dup.occurrences as occ (occ.path + ':' + occ.start_line)}
              <div class="kops-line">
                <button type="button" class="kops-link" onclick={() => void vault.open(occ.path)}>
                  {occ.path}
                </button>
                <span class="kops-dim">#{occ.heading} (L{occ.start_line}–{occ.end_line})</span>
              </div>
            {/each}
            {#if dup.preview}
              <div class="kops-dim">{dup.preview}</div>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}

  <div class="kops-forms">
    <div class="kops-inline">
      <input
        dir="ltr"
        class="input kops-in"
        bind:value={moveToPath}
        placeholder="Preview move folder to…"
        aria-label="Destination folder for move backlink preview"
      />
      <button type="button" class="btn small" disabled={busy !== null || !moveToPath.trim()} onclick={runMovePreview}>
        Preview
      </button>
    </div>
    {#if movePreview}
      <div class="kops-card">
        <div class="kops-title">
          Move preview ({movePreview.from} → {movePreview.to})
          <Badge label={plural(movePreview.affected_backlinks.length, 'backlink')} />
        </div>
        {#each movePreview.affected_backlinks.slice(0, 6) as bl (bl.source_path + bl.raw_target)}
          <div class="kops-line">{bl.source_path}: {bl.raw_target} → {bl.proposed_target}</div>
        {/each}
      </div>
    {/if}

    <div class="kops-inline">
      <input
        dir="ltr"
        class="input kops-in"
        bind:value={explainPath}
        placeholder="Explain excluded path…"
        aria-label="File path to explain scan exclusion"
      />
      <button type="button" class="btn small" disabled={busy !== null || !explainPath.trim()} onclick={runExplainExclusion}>
        Explain
      </button>
    </div>
    {#if localExclusionHint && !exclusion}
      <div class="kops-dim">Rule hint: {localExclusionHint.ruleCode} — {localExclusionHint.explanation}</div>
    {/if}
    {#if exclusion}
      <div class="kops-card">
        <div class="kops-title">
          {exclusion.rule_code}
          <Badge label={exclusion.excluded ? 'Excluded' : exclusion.metadata_only ? 'Metadata only' : 'Included'} tone={exclusion.excluded ? 'warn' : 'ok'} />
        </div>
        <div class="kops-dim">{exclusion.explanation}</div>
      </div>
    {/if}

    {#if notePath}
      <div class="kops-inline">
        <input
          dir="ltr"
          class="input kops-in"
          bind:value={supersedeTarget}
          placeholder="Mark superseded by note path…"
          aria-label="Replacement decision note path"
        />
        <button type="button" class="btn small" disabled={busy !== null || !supersedeTarget.trim()} onclick={runSupersede}>
          Supersede
        </button>
      </div>

      <div class="kops-inline">
        <input
          dir="ltr"
          class="input kops-in"
          bind:value={apiDiffTarget}
          placeholder="Compare API fields against note path…"
          aria-label="Baseline API doc note path for field diff"
        />
        <button type="button" class="btn small" disabled={busy !== null || !apiDiffTarget.trim()} onclick={runApiDiff}>
          API diff
        </button>
      </div>
      {#if apiDiffReport}
        <div class="kops-card" data-testid="vault-api-diff">
          <div class="kops-title">
            API field changes
            <Badge label={`${apiDiffReport.breaking_count} breaking`} tone={apiDiffReport.breaking_count > 0 ? 'warn' : 'ok'} />
          </div>
          {#if apiDiffReport.changes.length === 0}
            <div class="kops-dim">No field changes detected.</div>
          {:else}
            {#each apiDiffReport.changes as ch (ch.scope + ':' + ch.field + ':' + ch.kind)}
              <div class="kops-line">
                <Badge label={ch.kind} tone={ch.breaking ? 'warn' : 'ok'} />
                <span class="kops-field">{ch.scope}</span> · <code class="kops-code">{ch.field}</code>
              </div>
            {/each}
          {/if}
        </div>
      {/if}

      {#if noteSections.length > 0}
        <div class="kops-card">
          <div class="kops-title">Retry one section</div>
          <select
            class="input kops-in"
            bind:value={retrySectionSelector}
            aria-label="Target section heading path to retry"
          >
            <option value="">Select unambiguous section…</option>
            {#each noteSections as sec (sec.index)}
              <option value={sec.selector}>{sec.selector}</option>
            {/each}
          </select>
          <textarea dir="auto"
            class="input kops-in kops-area"
            rows="2"
            bind:value={retrySectionBody}
            placeholder="Replacement body for selected section…"
            aria-label="Replacement body for selected section"
          ></textarea>
          <button
            type="button"
            class="btn small"
            disabled={busy !== null || !retrySectionSelector || !retrySectionBody.trim()}
            onclick={runRetrySection}
          >
            Replace section
          </button>
        </div>
      {/if}

      <div class="kops-card">
        <div class="kops-title">
          Template upgrade
          <Badge label={plural(noteAnnotations.length, 'annotation')} />
        </div>
        <textarea dir="auto"
          class="input kops-in kops-area"
          rows="2"
          bind:value={templateDraft}
          placeholder="Paste upgraded template markdown…"
          aria-label="Upgraded template markdown"
        ></textarea>
        <div class="kops-inline">
          <button type="button" class="btn small ghost" disabled={!templateDraft.trim()} onclick={previewTemplateUpgradeLocal}>
            Check annotations
          </button>
          <button type="button" class="btn small" disabled={busy !== null || !templateDraft.trim()} onclick={applyTemplateUpgrade}>
            Upgrade template
          </button>
        </div>
        {#if templatePreviewCount !== null}
          <div class="kops-dim">Will preserve {plural(templatePreviewCount, 'handwritten annotation')}.</div>
        {/if}
      </div>

      <div class="kops-card">
        <div class="kops-title">Link incident to runbook step</div>
        <input
          dir="ltr"
          class="input kops-in"
          bind:value={incidentRunbookPath}
          placeholder="Runbook path (e.g. runbooks/failover.md)"
          aria-label="Target runbook path"
        />
        <div class="kops-inline">
          <input
            dir="auto"
            class="input kops-in"
            bind:value={incidentStepHeading}
            placeholder="Step heading…"
            aria-label="Runbook step heading"
          />
          <button
            type="button"
            class="btn small"
            disabled={busy !== null || !incidentRunbookPath.trim() || !incidentStepHeading.trim()}
            onclick={runLinkIncident}
          >
            Link step
          </button>
        </div>
      </div>
    {/if}

    <div class="kops-inline">
      <input
        dir="ltr"
        class="input kops-in"
        bind:value={coverageRepoRoot}
        placeholder="Repo root for package coverage…"
        aria-label="Repository root path for package coverage"
      />
      <button type="button" class="btn small" disabled={busy !== null || !coverageRepoRoot.trim()} onclick={runPackageCoverage}>
        Coverage
      </button>
    </div>
    {#if pkgCoverage}
      <div class="kops-card" data-testid="vault-package-coverage">
        <div class="kops-title">
          Package coverage
          <Badge label={`${pkgCoverage.overall_coverage_pct}%`} tone={pkgCoverage.overall_coverage_pct >= 50 ? 'ok' : 'warn'} />
        </div>
        {#each pkgCoverage.packages as pkg (pkg.package_path)}
          <div class="kops-row">
            <span class="kops-path">{pkg.package_name} ({pkg.package_path})</span>
            <span class="kops-dim">{pkg.documented_files}/{pkg.total_files} ({pkg.coverage_pct}%)</span>
          </div>
        {/each}
      </div>
    {/if}
  </div>
</div>

<style>
  .kops-wrap { display: flex; flex-direction: column; gap: 8px; padding-block: 4px; }
  .kops-actions { display: flex; flex-wrap: wrap; gap: 4px; }
  .kops-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .kops-scroll { max-block-size: 280px; overflow-y: auto; }
  .kops-section { display: flex; flex-direction: column; gap: 4px; padding-block-start: 4px; border-block-start: 1px solid var(--border); }
  .kops-section:first-of-type { border-block-start: 0; padding-block-start: 0; }
  .kops-item { display: flex; flex-direction: column; gap: 2px; padding-block: 4px; }
  .kops-title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .kops-sub { font-size: var(--fs-xs); color: var(--text-dim); font-weight: 600; }
  .kops-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .kops-meta { min-inline-size: 0; flex: 1; }
  .kops-path { font-size: var(--fs-xs); color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .kops-link {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
    text-align: start;
  }
  .kops-link:hover { text-decoration: underline; }
  .kops-dim { font-size: var(--fs-xs); color: var(--text-dim); }
  .kops-line { font-size: var(--fs-xs); color: var(--text); display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
  .kops-field { font-weight: 600; }
  .kops-code { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--accent-text); }
  .kops-err { font-size: var(--fs-xs); color: var(--danger); }
  .kops-forms { display: flex; flex-direction: column; gap: 6px; }
  .kops-inline { display: flex; gap: 4px; align-items: center; }
  .kops-in { flex: 1; min-inline-size: 0; font-size: var(--fs-xs); }
  .kops-area { resize: vertical; font-family: var(--font-mono); }
</style>
