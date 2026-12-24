<script lang="ts">
  import { projectSecurity } from '../security/projectSecurity.svelte';
  // The IDE's one bottom row, under the explorer and the editor: the tool panels (the dock's
  // tabs, `ideDockModel`) and "+" for the rest, the open file's path and symbol crumbs
  // (IdeEditorSubbar owns them), then its state as text. Every item
  // is a button that opens what it describes: a panel, Go to Line, indentation, wrap and line
  // endings, the language and its server. What the store does not know (encoding) is left out
  // rather than guessed. Not mounted in the stacked phone layout.
  // While it is up it REPLACES the app's status bar (two stacked status rows read as noise),
  // so it also carries the two things a person must not lose there: agents working and
  // sessions that need them. The app bar still returns by itself while the daemon is
  // disconnected (StatusBar.svelte).
  import { IDE_DIAGNOSTICS_CHANGED, hasReportedLspDiagnostics } from '../../../lib/components/cm-ide-drafts';
  import { IDE_LSP_LINK_EVENT, recentLspLinks, retryLspNow, type IdeLspLinkDetail } from '../../../lib/components/cm-ide-lsp-reconnect';
  import { IDE_PREFS_EVENT, readIdePreferences, writeIdePreferences } from '../../../lib/components/cm-ide-prefs';
  import Icon from '../../../lib/components/Icon.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { plural } from '../../../lib/plural';
  import { router } from '../../../lib/router.svelte';
  import { agentRunsWorking } from '../../../lib/stores/agentRunsWorking.svelte';
  import { runtimeWorking } from '../../../lib/stores/runtimeWorking.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { ideDockModel } from '../ideDockModel.svelte';
  import { ideEditorChrome } from './ideEditorChrome.svelte';
  import { ide } from '../ideStore.svelte';
  import { isJenkinsProjectFile } from '../jenkins/jenkinsFile';
  import { openGoToLine } from '../search/ideQuickOpen.svelte';
  import { ideShortcutLabel } from '../shell/ideShortcuts';
  import {
    applyIdeLspLink, ideEolLabel, ideLanguageLabel, ideLanguageSettingsSection, ideLspItem, ideLspLangFor,
    ideLspRecordFor, ideLspServerName, ideLspTrustedAt, ideProblemCounts, type IdeLspRecord,
  } from './ideStatusModel';

  let lspRecords = $state.raw<IdeLspRecord[]>(recentLspLinks().reduce(applyIdeLspLink, [] as IdeLspRecord[]));
  let editorPrefs = $state(readIdePreferences());
  $effect(() => {
    const onLink = (e: Event): void => {
      const d = (e as CustomEvent<IdeLspLinkDetail>).detail;
      if (d?.rootPath) lspRecords = applyIdeLspLink(lspRecords, d);
    };
    const onPrefs = (): void => { editorPrefs = readIdePreferences(); };
    window.addEventListener(IDE_LSP_LINK_EVENT, onLink);
    window.addEventListener(IDE_PREFS_EVENT, onPrefs);
    return () => {
      window.removeEventListener(IDE_LSP_LINK_EVENT, onLink);
      window.removeEventListener(IDE_PREFS_EVENT, onPrefs);
    };
  });

  const working = $derived(ws.workingCount + ws.threadsWorkingCount + agentRunsWorking.countBeside(runtimeWorking.list(ws.needsYou)));
  function showNeedsYou(): void {
    ws.statusFilter = 'needs';
    router.go('agents');
  }

  const tab = $derived(ide.activeTab);
  const selectedChars = $derived.by(() => {
    const sels = ide.cursorInfo.selections ?? [];
    let total = 0;
    for (let i = 0; i < sels.length; i++) total += Math.abs(sels[i].head - sels[i].anchor);
    return total;
  });

  const ideCounts = $derived(ideProblemCounts(ide.problems));
  const secCounts = $derived(ideProblemCounts(projectSecurity.problems));
  const counts = $derived({
    errors: ideCounts.errors + secCounts.errors,
    warnings: ideCounts.warnings + secCounts.warnings,
  });
  const langSection = $derived(tab ? ideLanguageSettingsSection(tab.path, tab.language) : null);
  const langLabel = $derived(tab ? ideLanguageLabel(tab.path, tab.language) : '');
  const eol = $derived(tab ? ideEolLabel(tab) : null);
  let diagnosticsRevision = $state(0);
  $effect(() => {
    const onDiagnostics = () => { diagnosticsRevision++; };
    window.addEventListener(IDE_DIAGNOSTICS_CHANGED, onDiagnostics);
    return () => window.removeEventListener(IDE_DIAGNOSTICS_CHANGED, onDiagnostics);
  });
  const lsp = $derived.by(() => {
    if (!tab) return null;
    const lang = ideLspLangFor(tab.path, tab.language);
    const rec = lang ? ideLspRecordFor(lspRecords, lang, tab.path) : null;
    return lang ? ideLspItem(lang, rec, ideLspTrustedAt(ide.projectEnv?.env_vars, lang, rec, ide.target.root)) : null;
  });

  const diagnostics = $derived.by(() => {
    void diagnosticsRevision;
    if (!tab || !ideLspLangFor(tab.path, tab.language)) return 'No reports';
    if (lsp?.tone === 'bad' || lsp?.action === 'trust') return 'Diagnostics unavailable';
    if (lsp?.tone !== 'ok' || !hasReportedLspDiagnostics(ide.target.root, tab.path)) return 'Awaiting diagnostics';
    return 'No problems';
  });
  const problemsTitle = $derived(
    `${counts.errors || counts.warnings ? `${plural(counts.errors, 'error')}, ${plural(counts.warnings, 'warning')}` : diagnostics} — open Problems`,
  );

  // The panel tabs. With the dock closed none is selected and any of them opens it.
  const dockOpen = $derived(ide.bottomDockOpen);
  const dockTabs = $derived(ideDockModel.tabs.map((t) => ({
    ...t,
    ...(t.id === 'problems' ? { title: problemsTitle, signal: counts.errors > 0 ? ('error' as const) : undefined } : {}),
  })));

  const goToLineKey = $derived(ideShortcutLabel('goToLine', ide.keymapPreset));

  // "Jenkins: <controller> ▾" for a Jenkinsfile or shared-library Groovy file (ide/jenkins; the
  // editor area loads it, lints on save and syncs the step catalogue in every layout).
  let jenkins = $state<typeof import('../jenkins/ideJenkins.svelte') | null>(null);
  $effect(() => {
    if (!jenkins && tab && isJenkinsProjectFile(tab.path)) void import('../jenkins/ideJenkins.svelte').then((m) => { jenkins = m; });
  });
  const jenkinsChip = $derived(jenkins && tab && isJenkinsProjectFile(tab.path) ? jenkins.ideJenkins.chip(tab.path) : null);

  function openJenkins(e: MouseEvent): void {
    if (jenkins && tab) void jenkins.ideJenkins.openMenu(e.currentTarget as HTMLElement, tab.path);
  }

  function setEol(next: '\n' | '\r\n'): void {
    if (!tab || tab.readOnly || !ide.canEditCollab) return;
    tab.eol = next;
    tab.diskEols = undefined;
    tab.dirty = true;
    toasts.info(`Line endings set to ${next === '\r\n' ? 'CRLF' : 'LF'} (save to write)`);
  }

  function setPrefs(patch: Parameters<typeof writeIdePreferences>[0]): void {
    writeIdePreferences(patch);
    editorPrefs = readIdePreferences();
  }

  /** How the text is laid out and written: indentation, wrap, line endings. */
  function openFormatMenu(e: MouseEvent): void {
    const locked = !tab || tab.readOnly || !ide.canEditCollab;
    const items: MenuItem[] = [
      ...[2, 4, 8].map((n) => ({ label: `Indent: ${n} spaces`, checked: editorPrefs.tabSize === n, action: () => setPrefs({ tabSize: n }) })),
      { separator: true },
      { label: 'Soft wrap', checked: editorPrefs.wordWrap, action: () => setPrefs({ wordWrap: !editorPrefs.wordWrap }) },
    ];
    if (tab && eol) {
      items.push(
        { separator: true },
        { label: 'LF (\\n)', checked: eol === 'LF', disabled: locked, action: () => setEol('\n') },
        { label: 'CRLF (\\r\\n)', checked: eol === 'CRLF', disabled: locked, action: () => setEol('\r\n') },
      );
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  /** The language and its server: state, restart, trust, settings. */
  function openLanguageMenu(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    const items: MenuItem[] = [];
    if (tab && lsp) {
      const lang = ideLspLangFor(tab.path, tab.language) ?? '';
      const rec = ideLspRecordFor(lspRecords, lang, tab.path);
      const trusted = ideLspTrustedAt(ide.projectEnv?.env_vars, lang, rec, ide.target.root);
      if (rec) {
        items.push({ label: `Restart ${ideLspServerName(lang)}`, icon: 'refresh', action: () => retryLspNow(rec.rootPath) });
      }
      if (rec && (lsp.action === 'trust' || trusted === false)) {
        items.push({
          label: 'Trust project…',
          icon: 'shield',
          action: () => void import('./ideLspTrustAction.svelte').then((m) => m.ideLspTrust.trust(lang, rec.rootPath)),
        });
      }
      if (items.length > 0) items.push({ separator: true });
    }
    if (langSection) items.push({ label: `${langLabel} settings…`, icon: 'gear', action: () => ide.openSettings(langSection) });
    items.push({ label: 'Plugins & Language Servers…', icon: 'plug', action: () => ide.openSettings('plugins') });
    ctxMenu.showAt(anchor, items, { align: 'end' });
  }
</script>

<footer class="ide-status" aria-label="Tool panels and editor status" data-testid="ide-status-strip">
  <div class="st-panels">
    <Tabs
      tabs={dockTabs}
      value={dockOpen ? ideDockModel.active : null}
      onchange={ideDockModel.select}
      label="IDE tool panels"
      idBase="ide-dock"
      variant="pill"
      activate={dockOpen ? 'focus' : 'manual'}
      testid="ide-dock-tabs"
    />
    <button type="button" class="icon-btn st-more" aria-label="More panels" title="More panels" aria-haspopup="menu" onclick={ideDockModel.openMenu} data-testid="ide-dock-view-menu">
      <Icon name="plus" size={12} />
    </button>
  </div>

  {@render ideEditorChrome.crumbs?.()}

  <div class="st-group">
    {#if working > 0}
      <button type="button" class="st-item" title="Agents working — open Agents" onclick={() => router.go('agents')} data-testid="ide-status-working">
        <span class="st-dot busy" aria-hidden="true"></span><span class="st-text">{working} working</span>
      </button>
    {/if}
    {#if ws.needsYouCount > 0}
      <button type="button" class="st-item st-needs" title="Show the sessions waiting on you" onclick={showNeedsYou} data-testid="ide-status-needs-you">
        {ws.needsYouCount} {ws.needsYouCount === 1 ? 'needs' : 'need'} you
      </button>
    {/if}
    {#if tab}
      {#if jenkinsChip}
        <button type="button" class="st-item" title={jenkinsChip.title} aria-haspopup="menu" onclick={openJenkins} data-testid="ide-status-jenkins" data-tone={jenkinsChip.tone}>
          <span class="st-dot {jenkinsChip.tone}" aria-hidden="true"></span><span class="st-text">{jenkinsChip.label}</span><span aria-hidden="true">▾</span>
        </button>
      {/if}
      <!-- A running server says so on the language; one that needs attention says it here. -->
      {#if lsp && lsp.tone !== 'ok'}
        <button type="button" class="st-item" title={lsp.title} aria-haspopup="menu" onclick={openLanguageMenu} data-testid="ide-status-lsp" data-tone={lsp.tone}>
          <span class="st-dot {lsp.tone}" aria-hidden="true"></span><span class="st-text">{lsp.label}</span>
        </button>
      {/if}
      <button type="button" class="st-item st-cursor" title={goToLineKey ? `Go to line (${goToLineKey})` : 'Go to line'} onclick={() => openGoToLine()} data-testid="ide-status-cursor" dir="ltr">
        Ln {ide.cursorInfo.line}, Col {ide.cursorInfo.col}{#if selectedChars > 0}<span> ({selectedChars} selected)</span>{/if}{#if ide.cursorInfo.cursors > 1}<span>{' · '}{plural(ide.cursorInfo.cursors, 'cursor')}</span>{/if}
      </button>
      <button type="button" class="st-item" title="Indentation, wrap and line endings" aria-haspopup="menu" onclick={openFormatMenu} data-testid="ide-status-indent">
        {editorPrefs.tabSize} spaces
      </button>
      {#if eol && eol !== 'LF'}
        <button type="button" class="st-item" title="Line endings" aria-haspopup="menu" onclick={openFormatMenu} data-testid="ide-status-eol">{eol}</button>
      {/if}
      <button
        type="button"
        class="st-item"
        title={lsp ? `${langLabel}: ${lsp.title.split(' — ')[0]}` : `${langLabel}: language options`}
        aria-haspopup="menu"
        onclick={openLanguageMenu}
        data-testid="ide-status-language"
      >{langLabel}</button>
    {/if}
  </div>
</footer>

<style>
  .ide-status {
    display: flex; align-items: center; justify-content: space-between; gap: var(--sp-5);
    block-size: 32px; flex-shrink: 0; padding-inline: var(--sp-4); min-inline-size: 0; overflow: hidden;
    background: var(--bg-sidebar); border-block-start: 1px solid var(--border);
    font-size: var(--fs-xs); color: var(--text-dim);
  }
  .st-panels { flex: 0 1 auto; display: flex; align-items: center; gap: var(--sp-1); min-inline-size: 0; }
  .st-more { flex: none; inline-size: 24px; block-size: 24px; }
  .st-group { margin-inline-start: auto; display: flex; align-items: center; gap: var(--sp-1); flex: 0 0 auto; }
  .st-item {
    display: inline-flex; align-items: center; gap: var(--sp-2); block-size: 22px; padding-inline: var(--sp-3);
    background: transparent; border: none; border-radius: var(--radius-s); color: inherit; font-size: var(--fs-xs);
    white-space: nowrap; min-inline-size: 0; cursor: pointer;
  }
  .st-item:hover { background: var(--hover); color: var(--text); }
  .st-cursor { font-variant-numeric: tabular-nums; }
  .st-text { overflow: hidden; text-overflow: ellipsis; }
  .st-needs { color: var(--warning); font-weight: 600; }
  .st-dot { inline-size: 7px; block-size: 7px; border-radius: 50%; flex-shrink: 0; background: var(--text-dim); }
  .st-dot.ok { background: var(--success); }
  .st-dot.busy { background: var(--warning); }
  .st-dot.bad { background: var(--danger); }
  /* A tablet: every item takes a finger. */
  @media (pointer: coarse) {
    .ide-status { block-size: 44px; }
    .st-more, .st-item { block-size: var(--hit-min); }
    .st-more { inline-size: var(--hit-min); }
  }
</style>
