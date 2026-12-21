<script lang="ts">
  // Unified Pass 5 Editor Insights & Safety Inspector Modal
  // Covers interactive read-only previews and non-destructive actions for:
  // SDK provenance (OT-16.05), toolchain constraints (OT-16.06), wrong project root
  // detection & rebind preview (OT-16.07), generated-source diagnostics with relatedPaths
  // (OT-16.08), interface↔impl change jumps (OT-16.09), named selections save/jump/rename
  // (OT-16.10), real .editorconfig/project formatter scope conflicts (OT-16.14),
  // disk-vs-pending EOL comparison (OT-16.16), LSP restart reasons (OT-16.23),
  // and remote FS vs analysis latency split (OT-16.24).
  import { untrack } from 'svelte';
  import { api } from '../../../lib/api/client';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Tabs, { type TabItem } from '../../../lib/components/Tabs.svelte';
  import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
  import { retryLspNow } from '../../../lib/components/cm-ide-lsp-reconnect';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { ide } from '../ideStore.svelte';
  import { buildInterfaceImplChangePairs } from './ideDiagnosticsAndNav';
  import { detectDocumentIndentation } from './ideFormattingAndText';
  import { resolveNamedSelectionAnchor } from './ideSelectionsAndFolds';
  import {
    buildFormatterScopeConflictReport,
    buildProjectRootDiagnosis,
    buildProjectSdkExplanation,
    buildProjectToolchainComparison,
    buildTabEolComparison,
    collectProjectManifests,
    explainIdeProblems,
    planRootRebind,
    previewSdkOverride,
    selectVisibleDiagnostics,
    type DaemonFormatterLayer,
    type ProjectRootRebindPlan,
    type SdkOverridePreview,
  } from './ideEditingInsightsLoader';
  import {
    ideEditingInsights,
    type EditingInsightsTab,
  } from './ideEditingInsightsState.svelte';

  const TABS: readonly TabItem<EditingInsightsTab>[] = [
    { id: 'overview', label: 'File & Diff' },
    { id: 'toolchain', label: 'SDK & Root' },
    { id: 'formatting', label: 'Format & EOL' },
    { id: 'selections', label: 'Selections' },
    { id: 'runtime', label: 'LSP & Latency' },
  ];

  const tab = $derived(ide.activeTab);
  const prefs = $derived(readIdePreferences());

  let manifestTexts = $state.raw<Map<string, string>>(new Map());
  let daemonFormatLayers = $state.raw<DaemonFormatterLayer[] | null>(null);
  let daemonRootReport = $state.raw<{
    file_path: string;
    active_lsp_root: string;
    expected_project_root: string;
    mismatch_kind: string;
    is_mismatched: boolean;
    reason: string;
  } | null>(null);
  let sdkOverridePreview = $state.raw<SdkOverridePreview | null>(null);
  let rootRebindPreview = $state.raw<ProjectRootRebindPlan | null>(null);
  let newSelectionName = $state('');
  let diagnosticsFilter = $state<'all' | 'generated'>('all');
  let diagnosticsExpanded = $state(false);

  // Refresh live manifests, daemon formatter config layers, and daemon root-mismatch check when open.
  $effect(() => {
    if (!ideEditingInsights.modalOpen) return;
    const root = ide.target.root;
    const activeTab = tab;
    const currentTabSize = prefs.tabSize;
    if (!root) return;
    let canceled = false;

    if (ide.toolchains.length === 0 && !ide.toolchainsLoading) {
      void ide.loadToolchains({ includeCatalog: false });
    }

    void collectProjectManifests({
      projectRoot: root,
      openTabs: ide.tabs,
      activeFilePath: activeTab?.path ?? null,
      readFile: async (path) => {
        const res = await api
          .get<{ content?: string }>(`/ide/fs/file?${ide.targetQuery({ path })}`)
          .catch(() => null);
        return typeof res?.content === 'string' ? res.content : null;
      },
    }).then((found) => {
      if (!canceled) manifestTexts = found;
    });

    if (activeTab && ide.target.kind === 'local') {
      void api
        .post<{ layers: DaemonFormatterLayer[] }>('/ide/lsp/format-config', {
          target: ide.targetPayload,
          path: activeTab.path,
          user_tab_size: currentTabSize,
          user_indent_style: activeTab.language === 'go' ? 'tab' : 'space',
          user_eol: activeTab.eol === '\r\n' ? 'crlf' : 'lf',
        })
        .then((res) => {
          if (!canceled) daemonFormatLayers = res.layers ?? [];
        })
        .catch(() => {
          if (!canceled) daemonFormatLayers = null;
        });

      // OT-16.07: omit `active_lsp_root` so the daemon checks the actual attached LSP server
      // root for this file, and never read `ideEditingInsights.rootMismatch` inside this
      // effect so writing the output never retriggers the check in a loop.
      void api
        .post<{
          file_path: string;
          active_lsp_root: string;
          expected_project_root: string;
          mismatch_kind: string;
          is_mismatched: boolean;
          reason: string;
        }>('/ide/lsp/check-root', {
          target: ide.targetPayload,
          lang: activeTab.language || 'typescript',
          file_path: activeTab.path,
        })
        .then((res) => {
          if (canceled) return;
          daemonRootReport = res;
          untrack(() => {
            if (res.is_mismatched) {
              ideEditingInsights.setRootMismatch({
                lang: activeTab.language || 'lsp',
                filePath: res.file_path,
                activeLspRoot: res.active_lsp_root,
                expectedProjectRoot: res.expected_project_root,
                mismatchKind: res.mismatch_kind,
                reason: res.reason,
              });
            } else if (ideEditingInsights.rootMismatch?.filePath === activeTab.path) {
              ideEditingInsights.setRootMismatch(null);
            }
          });
        })
        .catch(() => {
          if (!canceled) daemonRootReport = null;
        });
    } else {
      daemonFormatLayers = null;
      daemonRootReport = null;
    }

    return () => {
      canceled = true;
    };
  });

  const eolComparison = $derived.by(() => (tab ? buildTabEolComparison(tab) : null));
  const indentProfile = $derived.by(() => (tab ? detectDocumentIndentation(tab.content ?? '', prefs.tabSize) : null));

  const formatterConflicts = $derived.by(() => {
    if (!tab) return null;
    return buildFormatterScopeConflictReport({
      filePath: tab.path,
      language: tab.language || 'text',
      tabSize: prefs.tabSize,
      eol: tab.eol ?? '\n',
      daemonLayers: daemonFormatLayers,
    });
  });

  const sdkExplanation = $derived.by(() => {
    if (!ide.target.root) return null;
    return buildProjectSdkExplanation({
      language: tab?.language || 'node',
      projectRoot: ide.target.root,
      toolchains: ide.toolchains,
      projectEnv: ide.projectEnv,
      manifestTexts,
    });
  });

  const toolchainComparison = $derived.by(() => {
    if (!ide.target.root) return null;
    return buildProjectToolchainComparison({
      projectRoot: ide.target.root,
      toolchains: ide.toolchains,
      manifestTexts,
    });
  });

  const rootDiagnosis = $derived.by(() => {
    if (!tab || !ide.target.root) return null;
    return buildProjectRootDiagnosis({
      filePath: tab.path,
      language: tab.language || 'typescript',
      activeLspRoot: daemonRootReport?.active_lsp_root ?? ideEditingInsights.rootMismatch?.activeLspRoot ?? ide.target.root,
      knownManifestPaths: [...manifestTexts.keys()],
      daemonReport: daemonRootReport,
    });
  });

  const explainedDiagnostics = $derived.by(() => explainIdeProblems(ide.problems, tab));
  const visibleDiagnostics = $derived.by(() =>
    selectVisibleDiagnostics(explainedDiagnostics.items, {
      filter: diagnosticsFilter,
      expanded: diagnosticsExpanded,
      collapsedLimit: 8,
    }),
  );

  const ifaceImplPairs = $derived.by(() => {
    const openSnapshots = ide.tabs.map((t) => ({
      path: t.path,
      baseContent: t.savedContent ?? '',
      currentContent: t.content ?? '',
      dirty: t.dirty,
    }));
    return buildInterfaceImplChangePairs(openSnapshots);
  });

  function jumpToTarget(path: string, line: number): void {
    ideEditingInsights.close();
    void ide.openFile(path, { line, col: 1 });
  }

  function saveCurrentSelection(): void {
    if (!tab) return;
    const label = newSelectionName.trim() || `${tab.name}:${ide.cursorInfo.line}`;
    const docText = ide.getBuffer(tab.path);
    const lines = docText.split('\n');
    const mainSel = ide.cursorInfo.selections?.[0];
    let fromLine = Math.max(1, ide.cursorInfo.line || 1);
    let fromCol = Math.max(1, ide.cursorInfo.col || 1);
    let toLine = fromLine;
    let toCol = fromCol;
    let selectedText = lines[fromLine - 1] ?? '';
    if (mainSel && mainSel.anchor !== mainSel.head) {
      const startOff = Math.min(mainSel.anchor, mainSel.head);
      const endOff = Math.max(mainSel.anchor, mainSel.head);
      selectedText = docText.slice(startOff, endOff);
      const beforeStart = docText.slice(0, startOff).split('\n');
      const beforeEnd = docText.slice(0, endOff).split('\n');
      fromLine = beforeStart.length;
      fromCol = (beforeStart[beforeStart.length - 1]?.length ?? 0) + 1;
      toLine = beforeEnd.length;
      toCol = (beforeEnd[beforeEnd.length - 1]?.length ?? 0) + 1;
    }
    ideEditingInsights.saveNamedSelection({
      name: label,
      path: tab.path,
      documentText: docText,
      fromLine,
      fromCol,
      toLine,
      toCol,
      selectedText,
    });
    newSelectionName = '';
    toasts.success('Saved named selection', label);
  }

  function jumpToSelection(selId: string): void {
    const sel = ideEditingInsights.namedSelections.find((s) => s.id === selId);
    if (!sel) return;
    const openTab = ide.tabs.find((t) => t.path === sel.path);
    const resolved = openTab ? resolveNamedSelectionAnchor(sel, openTab.content) : null;
    const line = resolved ? resolved.fromLine : sel.fromLine;
    const col = resolved ? resolved.fromCol : sel.fromCol;
    ideEditingInsights.close();
    void ide.openFile(sel.path, { line, col });
    if (resolved?.relocated) toasts.info(resolved.reason);
  }

  function openSdkOverridePreview(executablePath: string): void {
    if (!sdkExplanation) return;
    const dirtyPaths = ide.tabs.filter((t) => t.dirty).map((t) => t.path);
    sdkOverridePreview = previewSdkOverride(sdkExplanation, executablePath, dirtyPaths);
  }

  function openRootRebindPreview(): void {
    if (!rootDiagnosis || !rootDiagnosis.isMismatched) return;
    const dirtyPaths = ide.tabs.filter((t) => t.dirty).map((t) => t.path);
    rootRebindPreview = planRootRebind(rootDiagnosis, dirtyPaths);
  }

  function confirmRootRebind(): void {
    if (!rootRebindPreview) return;
    const targetRoot = rootRebindPreview.toRoot;
    retryLspNow(targetRoot);
    ideEditingInsights.setRootMismatch(null);
    rootRebindPreview = null;
    toasts.success('Rebinding language server', targetRoot);
  }
</script>

{#if ideEditingInsights.modalOpen}
  <Modal
    title="Editor Insights"
    width={700}
    onclose={() => ideEditingInsights.close()}
  >
    <div class="ei-root" data-testid="ide-editing-insights-modal">
      <Tabs
        label="Editor insight sections"
        tabs={TABS}
        value={ideEditingInsights.activeTab}
        onchange={(id) => { ideEditingInsights.activeTab = id; }}
        idBase="ide-insights"
        size="s"
      />

      <div
        class="ei-panel"
        role="tabpanel"
        id="ide-insights-panel-{ideEditingInsights.activeTab}"
        aria-labelledby="ide-insights-tab-{ideEditingInsights.activeTab}"
      >
        {#if ideEditingInsights.activeTab === 'overview'}
          <div class="ei-stack">
            {#if tab}
              <div class="ei-section">
                <div class="ei-section-head">
                  <span class="ei-title">Active File</span>
                  <Badge tone={tab.dirty ? 'warn' : 'ok'} label={tab.dirty ? 'Unsaved changes' : 'Saved'} />
                </div>
                <p class="ei-mono" dir="ltr">{tab.path}</p>
                {#if indentProfile}
                  <p class="ei-note">
                    Indentation: {indentProfile.style === 'tabs' ? 'Tabs' : `${indentProfile.indentWidth} spaces`}
                    ({plural(indentProfile.spaceLines, 'space-indented line')}, {plural(indentProfile.tabLines, 'tab-indented line')})
                  </p>
                {/if}
              </div>

              {#if eolComparison}
                <div class="ei-section" data-testid="ide-insights-eol-section">
                  <div class="ei-section-head">
                    <span class="ei-title">Content vs Line Endings</span>
                    <Badge
                      tone={eolComparison.eolOnlyChange ? 'info' : eolComparison.contentChanged ? 'warn' : 'ok'}
                      label={eolComparison.eolOnlyChange ? 'EOL-only change' : eolComparison.contentChanged ? 'Content changed' : 'Clean'}
                    />
                  </div>
                  <p class="ei-note">{eolComparison.summary}</p>
                </div>
              {/if}
            {:else}
              <p class="ei-empty">Open a file to inspect its indentation, line endings, and diagnostics.</p>
            {/if}

            <div class="ei-section" data-testid="ide-insights-diagnostics-section">
              <div class="ei-section-head">
                <span class="ei-title">Generated-Source Diagnostics</span>
                <div class="ei-actions">
                  {#if explainedDiagnostics.generatedCount > 0}
                    <button
                      type="button"
                      class="btn small ghost"
                      aria-pressed={diagnosticsFilter === 'generated'}
                      onclick={() => { diagnosticsFilter = diagnosticsFilter === 'generated' ? 'all' : 'generated'; }}
                      data-testid="ide-insights-diags-filter-generated"
                    >
                      {diagnosticsFilter === 'generated'
                        ? `Show all (${explainedDiagnostics.items.length})`
                        : `Generated only (${explainedDiagnostics.generatedCount})`}
                    </button>
                  {/if}
                  <Badge
                    tone={explainedDiagnostics.generatedCount > 0 ? 'warn' : 'ok'}
                    label={`${plural(explainedDiagnostics.generatedCount, 'generated diagnostic')}`}
                  />
                </div>
              </div>
              {#if explainedDiagnostics.items.length === 0}
                <p class="ei-note">No active diagnostics to classify.</p>
              {:else}
                <div class="ei-list">
                  {#each visibleDiagnostics.visible as d (d.id)}
                    <div class="ei-row">
                      <div class="ei-row-main">
                        <span class="ei-mono" dir="ltr">{d.filePath}:{d.line}</span>
                        <span class="ei-note">{d.message}</span>
                        {#if d.generatedOrigin.isGenerated}
                          <span class="ei-hint">{d.generatedOrigin.explanation}</span>
                        {/if}
                      </div>
                      <Badge
                        tone={d.generatedOrigin.isGenerated ? 'warn' : 'neutral'}
                        label={d.generatedOrigin.isGenerated ? (d.generatedOrigin.generatorName ?? 'Generated') : 'Source'}
                      />
                    </div>
                  {/each}
                </div>
                {#if visibleDiagnostics.hiddenCount > 0 || diagnosticsExpanded}
                  <div class="ei-actions">
                    <button
                      type="button"
                      class="btn small ghost"
                      onclick={() => { diagnosticsExpanded = !diagnosticsExpanded; }}
                      data-testid="ide-insights-diags-expand"
                    >
                      {diagnosticsExpanded
                        ? 'Show fewer diagnostics'
                        : `Show all ${visibleDiagnostics.totalMatching} diagnostics (+${visibleDiagnostics.hiddenCount} more${visibleDiagnostics.hiddenGeneratedCount > 0 ? `, incl. ${visibleDiagnostics.hiddenGeneratedCount} generated` : ''})`}
                    </button>
                  </div>
                {/if}
              {/if}
            </div>

            <div class="ei-section">
              <div class="ei-section-head">
                <span class="ei-title">Interface ↔ Implementation Changes</span>
                <Badge tone={ifaceImplPairs.length > 0 ? 'info' : 'neutral'} label={plural(ifaceImplPairs.length, 'pair')} />
              </div>
              {#if ifaceImplPairs.length === 0}
                <p class="ei-note">No paired interface/implementation changes detected across open tabs.</p>
              {:else}
                <div class="ei-list">
                  {#each ifaceImplPairs as pair (pair.id)}
                    <div class="ei-row">
                      <div class="ei-row-main">
                        <span class="ei-title">{pair.symbolName}</span>
                        <span class="ei-note">{pair.driftNote}</span>
                      </div>
                      <div class="ei-actions">
                        <button type="button" class="btn small ghost" onclick={() => jumpToTarget(pair.interfaceRef.path, pair.interfaceRef.line)}>
                          Interface
                        </button>
                        <button type="button" class="btn small ghost" onclick={() => jumpToTarget(pair.implementationRef.path, pair.implementationRef.line)}>
                          Impl
                        </button>
                      </div>
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          </div>

        {:else if ideEditingInsights.activeTab === 'toolchain'}
          <div class="ei-stack">
            {#if sdkExplanation}
              <div class="ei-section" data-testid="ide-insights-sdk-section">
                <div class="ei-section-head">
                  <span class="ei-title">Project SDK Selection ({sdkExplanation.language})</span>
                  <Badge
                    tone={sdkExplanation.warning ? 'warn' : sdkExplanation.selected ? 'ok' : 'neutral'}
                    label={sdkExplanation.selected ? `${sdkExplanation.selected.sdkName} ${sdkExplanation.selected.version}` : 'Not resolved'}
                  />
                </div>
                <p class="ei-note">{sdkExplanation.summary}</p>
                {#if sdkExplanation.warning}
                  <p class="ei-hint">{sdkExplanation.warning}</p>
                {/if}
                {#if sdkExplanation.candidates.length > 0}
                  <div class="ei-list">
                    {#each sdkExplanation.candidates.slice(0, 6) as cand (`${cand.rank}:${cand.executablePath}`)}
                      <div class="ei-row">
                        <div class="ei-row-main">
                          <span class="ei-mono" dir="ltr">{cand.sdkName} {cand.version} — {cand.executablePath}</span>
                          <span class="ei-note">{cand.decisionReason}</span>
                        </div>
                        <div class="ei-actions">
                          {#if cand.selected}
                            <Badge tone="ok" label="Active" />
                          {:else if cand.available}
                            <button type="button" class="btn small ghost" onclick={() => openSdkOverridePreview(cand.executablePath)}>
                              Preview switch
                            </button>
                          {:else}
                            <Badge tone="warn" label="Unavailable" />
                          {/if}
                        </div>
                      </div>
                    {/each}
                  </div>
                {/if}
                {#if sdkOverridePreview}
                  <div class="ei-preview" data-testid="ide-insights-sdk-preview">
                    <p class="ei-note">
                      Switch {sdkOverridePreview.language} SDK to <strong>{sdkOverridePreview.nextSdk.sdkName} {sdkOverridePreview.nextSdk.version}</strong>.
                      {plural(sdkOverridePreview.preservedDirtyFiles.length, 'unsaved tab')} will remain untouched.
                    </p>
                    <div class="ei-actions">
                      <button type="button" class="btn small ghost" onclick={() => { sdkOverridePreview = null; }}>Cancel</button>
                      <button type="button" class="btn small" onclick={() => { ide.openSettings('toolchains'); sdkOverridePreview = null; ideEditingInsights.close(); }}>
                        Open Toolchains
                      </button>
                    </div>
                  </div>
                {/if}
              </div>
            {/if}

            {#if toolchainComparison}
              <div class="ei-section" data-testid="ide-insights-constraints-section">
                <div class="ei-section-head">
                  <span class="ei-title">Manifest Toolchain Constraints</span>
                  <Badge
                    tone={toolchainComparison.hasBlockingMismatch ? 'warn' : toolchainComparison.items.length > 0 ? 'ok' : 'neutral'}
                    label={toolchainComparison.items.length === 0
                      ? 'No constraints'
                      : toolchainComparison.hasBlockingMismatch
                        ? `${toolchainComparison.mismatchCount + toolchainComparison.missingCount} issue(s)`
                        : 'All satisfied'}
                  />
                </div>
                {#if toolchainComparison.items.length === 0}
                  <p class="ei-note">No version constraints found in root manifests (go.mod, package.json, Cargo.toml, pyproject.toml, .nvmrc).</p>
                {:else}
                  <div class="ei-list">
                    {#each toolchainComparison.items as item (`${item.tool}:${item.sourceFile}`)}
                      <div class="ei-row">
                        <div class="ei-row-main">
                          <span class="ei-mono" dir="ltr">{item.tool} {item.constraint} (installed: {item.installedVersion ?? 'none'})</span>
                          <span class="ei-note">{item.explanation}</span>
                          {#if item.recommendedAction}
                            <span class="ei-hint">{item.recommendedAction}</span>
                          {/if}
                        </div>
                        <Badge
                          tone={item.status === 'satisfied' ? 'ok' : item.status === 'drift_minor' ? 'info' : 'warn'}
                          label={item.status.replace(/_/g, ' ')}
                        />
                      </div>
                    {/each}
                  </div>
                {/if}
              </div>
            {/if}

            {#if rootDiagnosis}
              <div class="ei-section" data-testid="ide-insights-root-section">
                <div class="ei-section-head">
                  <span class="ei-title">LSP Project Root Alignment</span>
                  <Badge
                    tone={rootDiagnosis.isMismatched ? 'warn' : 'ok'}
                    label={rootDiagnosis.isMismatched ? rootDiagnosis.mismatchKind.replace(/_/g, ' ') : 'Aligned'}
                  />
                </div>
                <p class="ei-note">{rootDiagnosis.reason}</p>
                {#if rootDiagnosis.isMismatched}
                  <p class="ei-mono" dir="ltr">Expected root: {rootDiagnosis.expectedProjectRoot}</p>
                  <div class="ei-actions">
                    <button type="button" class="btn small" onclick={openRootRebindPreview}>Preview Rebind</button>
                  </div>
                {/if}
                {#if rootRebindPreview}
                  <div class="ei-preview" data-testid="ide-insights-root-rebind-preview">
                    <p class="ei-note">
                      Rebind {rootRebindPreview.language} LSP from <code>{rootRebindPreview.fromRoot}</code> to <code>{rootRebindPreview.toRoot}</code>.
                      {plural(rootRebindPreview.preservedDirtyFiles.length, 'unsaved tab')} preserved.
                    </p>
                    <div class="ei-actions">
                      <button type="button" class="btn small ghost" onclick={() => { rootRebindPreview = null; }}>Cancel</button>
                      <button type="button" class="btn small" onclick={confirmRootRebind}>Rebind LSP Root</button>
                    </div>
                  </div>
                {/if}
              </div>
            {/if}
          </div>

        {:else if ideEditingInsights.activeTab === 'formatting'}
          <div class="ei-stack">
            {#if formatterConflicts}
              <div class="ei-section" data-testid="ide-insights-formatter-section">
                <div class="ei-section-head">
                  <span class="ei-title">Formatter Settings by Scope</span>
                  <Badge
                    tone={formatterConflicts.hasConflicts ? 'warn' : 'ok'}
                    label={formatterConflicts.hasConflicts ? plural(formatterConflicts.conflicts.length, 'conflict') : 'Aligned'}
                  />
                </div>
                {#if formatterConflicts.conflicts.length === 0}
                  <p class="ei-note">All inspected formatter scopes agree for this file.</p>
                {:else}
                  <div class="ei-list">
                    {#each formatterConflicts.conflicts as conflict (conflict.key)}
                      <div class="ei-row">
                        <div class="ei-row-main">
                          <span class="ei-mono" dir="ltr">{conflict.key} = {String(conflict.effectiveValue)}</span>
                          <span class="ei-note">{conflict.explanation}</span>
                        </div>
                        <Badge tone="warn" label={conflict.winningSource} />
                      </div>
                    {/each}
                  </div>
                {/if}
              </div>
            {:else}
              <p class="ei-empty">Open a file to inspect formatter scope precedence.</p>
            {/if}
          </div>

        {:else if ideEditingInsights.activeTab === 'selections'}
          <div class="ei-stack">
            <div class="ei-section">
              <div class="ei-section-head">
                <span class="ei-title">Named Selections (Persist Across Renames)</span>
                <Badge tone="neutral" label={plural(ideEditingInsights.namedSelections.length, 'saved')} />
              </div>
              {#if tab}
                <form
                  class="ei-save-sel"
                  onsubmit={(e) => { e.preventDefault(); saveCurrentSelection(); }}
                  data-testid="ide-insights-save-selection-form"
                >
                  <input dir="auto"
                    type="text"
                    class="ei-input"
                    placeholder={`Label for ${tab.name}:${ide.cursorInfo.line}`}
                    bind:value={newSelectionName}
                    aria-label="Named selection label"
                  />
                  <button type="submit" class="btn small">Save current selection</button>
                </form>
              {/if}
              {#if ideEditingInsights.namedSelections.length === 0}
                <p class="ei-note">No named selections saved yet. Saved selections follow file renames automatically.</p>
              {:else}
                <div class="ei-list">
                  {#each ideEditingInsights.namedSelections as sel (sel.id)}
                    <div class="ei-row">
                      <div class="ei-row-main">
                        <span class="ei-title">{sel.name}</span>
                        <span class="ei-mono" dir="ltr">{sel.path}:{sel.fromLine}</span>
                      </div>
                      <div class="ei-actions">
                        <button type="button" class="btn small ghost" onclick={() => jumpToSelection(sel.id)}>
                          Jump
                        </button>
                        <button
                          type="button"
                          class="icon-btn"
                          aria-label={`Remove named selection ${sel.name}`}
                          title={`Remove ${sel.name}`}
                          onclick={() => ideEditingInsights.removeNamedSelection(sel.id)}
                        >
                          <Icon name="x" size={14} />
                        </button>
                      </div>
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          </div>

        {:else}
          <div class="ei-stack">
            <div class="ei-section">
              <div class="ei-section-head">
                <span class="ei-title">Remote Filesystem vs Analysis Latency</span>
                <Badge
                  tone={ideEditingInsights.latency.bottleneck === 'healthy' ? 'ok' : 'warn'}
                  label={ideEditingInsights.latency.bottleneck.replace(/_/g, ' ')}
                />
              </div>
              <p class="ei-note">{ideEditingInsights.latency.summary}</p>
              <div class="ei-grid">
                <div class="ei-metric">
                  <span class="ei-metric-label">Remote FS I/O</span>
                  <span class="ei-mono" dir="ltr">
                    p50 {ideEditingInsights.latency.remoteFs.p50Ms ?? '—'} ms · p95 {ideEditingInsights.latency.remoteFs.p95Ms ?? '—'} ms
                  </span>
                </div>
                <div class="ei-metric">
                  <span class="ei-metric-label">Language Analysis</span>
                  <span class="ei-mono" dir="ltr">
                    p50 {ideEditingInsights.latency.analysis.p50Ms ?? '—'} ms · p95 {ideEditingInsights.latency.analysis.p95Ms ?? '—'} ms
                  </span>
                </div>
              </div>
            </div>

            <div class="ei-section">
              <div class="ei-section-head">
                <span class="ei-title">Language Server Restart History</span>
                <Badge tone="neutral" label={plural(ideEditingInsights.restarts.length, 'event')} />
              </div>
              {#if ideEditingInsights.restarts.length === 0}
                <p class="ei-note">No language-server restarts recorded in this session.</p>
              {:else}
                <div class="ei-list">
                  {#each ideEditingInsights.restarts as ev (ev.id)}
                    <div class="ei-row">
                      <div class="ei-row-main">
                        <span class="ei-title">{ev.title}</span>
                        <span class="ei-note">{ev.detail}</span>
                        <span class="ei-hint">{ev.recoveryHint}</span>
                      </div>
                      <Badge tone={ev.crashLoopDetected ? 'bad' : ev.phase === 'reconnecting' ? 'warn' : 'info'} label={ev.cause.replace(/_/g, ' ')} />
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          </div>
        {/if}
      </div>
    </div>

    {#snippet footer()}
      <button type="button" class="btn" onclick={() => ideEditingInsights.close()}>Close</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .ei-root { display: flex; flex-direction: column; gap: var(--sp-4); min-inline-size: 0; }
  .ei-panel { display: flex; flex-direction: column; gap: var(--sp-4); max-block-size: 56vh; overflow-y: auto; padding-block-end: var(--sp-2); }
  .ei-stack { display: flex; flex-direction: column; gap: var(--sp-4); }
  .ei-section { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-4); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .ei-section-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); }
  .ei-title { font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  .ei-mono { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); word-break: break-all; margin: 0; }
  .ei-note { font-size: var(--fs-xs); color: var(--text-dim); margin: 0; }
  .ei-hint { font-size: var(--fs-xs); color: var(--accent-text); margin: 0; }
  .ei-empty { font-size: var(--fs-s); color: var(--text-dim); margin: 0; padding: var(--sp-4); text-align: center; }
  .ei-list { display: flex; flex-direction: column; gap: var(--sp-2); }
  .ei-row { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--sp-3); padding: var(--sp-2); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); }
  .ei-row-main { display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; }
  .ei-actions { display: flex; align-items: center; gap: var(--sp-1); flex-shrink: 0; }
  .ei-preview { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-3); background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius-s); }
  .ei-save-sel { display: flex; align-items: center; gap: var(--sp-2); }
  .ei-input { flex: 1 1 auto; min-inline-size: 0; padding-block: var(--sp-1); padding-inline: var(--sp-2); background: var(--surface); color: var(--text); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-xs); }
  .ei-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--sp-2); }
  .ei-metric { display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-2); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); }
  .ei-metric-label { font-size: var(--fs-xs); color: var(--text-dim); }
</style>
