<script lang="ts">
  import { projectSecurity } from '../security/projectSecurity.svelte';
  // IDE status strip (22px, under the dock): one home for the editor's state, as text. Every
  // item is a button that opens what it describes — the branch menu, Problems, Go to Line,
  // the language's settings, the language server's health. What the store does not know
  // (encoding) is left out rather than guessed. Not mounted in the stacked phone layout.
  // While it is up it REPLACES the app's status bar (two stacked status rows read as noise),
  // so it also carries the two things a person must not lose there: agents working and
  // sessions that need them. The app bar still returns by itself while the daemon is
  // disconnected (StatusBar.svelte).
  import { IDE_DIAGNOSTICS_CHANGED, hasReportedLspDiagnostics } from '../../../lib/components/cm-ide-drafts';
  import { IDE_LSP_LINK_EVENT, recentLspLinks, retryLspNow, type IdeLspLinkDetail } from '../../../lib/components/cm-ide-lsp-reconnect';
  import { IDE_PREFS_EVENT, readIdePreferences, writeIdePreferences } from '../../../lib/components/cm-ide-prefs';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { plural } from '../../../lib/plural';
  import { router } from '../../../lib/router.svelte';
  import { agentRunsWorking } from '../../../lib/stores/agentRunsWorking.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { ideGit } from '../git/ideGitController.svelte';
  import { ide } from '../ideStore.svelte';
  import { isJenkinsProjectFile } from '../jenkins/jenkinsFile';
  import { openGoToLine } from '../search/ideQuickOpen.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import IdeIndexStatusPill from './IdeIndexStatusPill.svelte';
  import { ideEditingInsights, type LiveRootMismatchNotice } from './ideEditingInsightsState.svelte';
  import { ideRemoteRecovery } from '../store/ideRemoteRecoveryState.svelte';

  const EditingInsightsModal = lazyComponent(() => import('./IdeEditingInsightsModal.svelte'));
  const ScratchPromoteModal = lazyComponent(() => import('../shell/IdeScratchPromoteModal.svelte'));
  import {
    applyIdeLspLink, ideEolLabel, ideLanguageLabel, ideLanguageSettingsSection, ideLspItem, ideLspLangFor,
    ideLspRecordFor, ideLspTrustedAt, ideProblemCounts, type IdeLspRecord,
  } from './ideStatusModel';

  let lspRecords = $state.raw<IdeLspRecord[]>(recentLspLinks().reduce(applyIdeLspLink, [] as IdeLspRecord[]));
  let editorPrefs = $state(readIdePreferences());
  $effect(() => {
    const onLink = (e: Event): void => {
      const d = (e as CustomEvent<IdeLspLinkDetail>).detail;
      if (d?.rootPath) {
        lspRecords = applyIdeLspLink(lspRecords, d);
        const knownLang = d.lang ?? lspRecords.find((r) => r.rootPath === d.rootPath)?.lang ?? 'lsp';
        const serverName = knownLang === 'lsp' ? 'Language server' : knownLang;
        if (d.state === 'waiting') {
          ideEditingInsights.recordLspRestart({
            lang: knownLang,
            serverName,
            rootPath: d.rootPath,
            explicitCause: 'daemon_shutdown',
            phase: 'reconnecting',
          });
        } else if (d.state === 'reconnecting' || d.state === 'lost' || d.state === 'ready' || d.state === 'connected') {
          ideEditingInsights.recordLspTransportStatus({
            lang: knownLang,
            serverName,
            rootPath: d.rootPath,
            state: d.state === 'connected' ? 'ready' : d.state,
            reason: d.reason ?? null,
          });
        }
      }
    };
    const onRootMismatch = (e: Event): void => {
      const detail = (e as CustomEvent<{ lang?: string; report?: { is_mismatched?: boolean; file_path?: string; active_lsp_root?: string; expected_project_root?: string; mismatch_kind?: string; reason?: string } }>).detail;
      const rep = detail?.report;
      if (rep?.is_mismatched && rep.file_path && rep.active_lsp_root && rep.expected_project_root) {
        const notice: LiveRootMismatchNotice = {
          lang: detail.lang ?? 'lsp',
          filePath: rep.file_path,
          activeLspRoot: rep.active_lsp_root,
          expectedProjectRoot: rep.expected_project_root,
          mismatchKind: rep.mismatch_kind ?? 'nested_subproject',
          reason: rep.reason ?? 'File belongs to a different project root.',
        };
        ideEditingInsights.setRootMismatch(notice);
      } else {
        ideEditingInsights.setRootMismatch(null);
      }
    };
    const onPrefs = (): void => { editorPrefs = readIdePreferences(); };
    window.addEventListener(IDE_LSP_LINK_EVENT, onLink);
    window.addEventListener('otto:ide-lsp-root-mismatch', onRootMismatch);
    window.addEventListener(IDE_PREFS_EVENT, onPrefs);
    return () => {
      window.removeEventListener(IDE_LSP_LINK_EVENT, onLink);
      window.removeEventListener('otto:ide-lsp-root-mismatch', onRootMismatch);
      window.removeEventListener(IDE_PREFS_EVENT, onPrefs);
    };
  });

  const working = $derived(ws.workingCount + agentRunsWorking.count);
  function showNeedsYou(): void {
    ws.needsYouFilter = true;
    router.go('agents');
  }

  const tab = $derived(ide.activeTab);
  const repoStatus = $derived.by(() => {
    const path = ide.activePath ?? ide.target.root;
    if (!path) return null;
    const repo = ideGit.findKnownRepoForPath(path);
    return repo ? (git.statusById[repo.id] ?? null) : null;
  });
  const branch = $derived(repoStatus?.branch ?? null);
  const gitDirtyCount = $derived(repoStatus?.changes?.length ?? 0);
  const gitAhead = $derived(repoStatus?.ahead ?? 0);
  const gitBehind = $derived(repoStatus?.behind ?? 0);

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
  const reconnect = $derived(!counts.errors && !counts.warnings && diagnostics === 'Diagnostics unavailable');
  const sshConnId = $derived(ide.target.kind === 'ssh' ? (ide.target.connection_id ?? null) : null);
  const sshBlocked = $derived(ideRemoteRecovery.blockedVerificationFor(sshConnId));
  const sshDisconnected = $derived(ideRemoteRecovery.isConnectionDisconnected(sshConnId));
  const sshPendingPlans = $derived(
    sshConnId ? ideRemoteRecovery.plans.filter((p) => p.draft.connectionId === sshConnId).length : 0,
  );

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

  function openBranches(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    const path = ide.activePath ?? ide.target.root;
    void import('../git/ideGitQuickMenu').then((m) => m.gitOpenBranchesMenu(path, anchor));
  }

  function openEolMenu(e: MouseEvent): void {
    if (!tab) return;
    const disabled = tab.readOnly || !ide.canEditCollab;
    const savedEol = tab.savedEol ?? tab.eol ?? '\n';
    const setEol = (next: '\n' | '\r\n'): void => {
      if (!tab || disabled) return;
      if (!tab.savedEol) {
        tab.savedEol = tab.eol ?? '\n';
        tab.savedDiskEols = tab.diskEols ? [...tab.diskEols] : undefined;
      }
      tab.eol = next;
      tab.diskEols = undefined;
      const eolChanged = next !== tab.savedEol || Boolean(tab.savedDiskEols?.length);
      const contentChanged = tab.content !== tab.savedContent;
      tab.dirty = eolChanged || contentChanged;
      toasts.info(`Line endings set to ${next === '\r\n' ? 'CRLF' : 'LF'} (save to write)`);
    };
    const revertEol = (): void => {
      if (!tab || disabled) return;
      tab.eol = tab.savedEol ?? '\n';
      tab.diskEols = tab.savedDiskEols ? [...tab.savedDiskEols] : undefined;
      tab.dirty = tab.content !== tab.savedContent;
      toasts.info(`Reverted pending line ending change to ${tab.eol === '\r\n' ? 'CRLF' : 'LF'}`);
    };
    const eolPending = (tab.eol ?? '\n') !== savedEol || Boolean(tab.savedDiskEols?.length && !tab.diskEols?.length);
    const items: MenuItem[] = [
      { label: 'LF (\\n)', checked: tab.eol === '\n' && !tab.diskEols?.length, disabled, action: () => setEol('\n') },
      { label: 'CRLF (\\r\\n)', checked: tab.eol === '\r\n' && !tab.diskEols?.length, disabled, action: () => setEol('\r\n') },
    ];
    if (eolPending) {
      items.push(
        { separator: true },
        { label: `Revert EOL to disk (${savedEol === '\r\n' ? 'CRLF' : 'LF'})`, icon: 'undo', disabled, action: revertEol },
      );
    }
    items.push(
      { separator: true },
      { label: 'Compare EOL vs content…', icon: 'info', action: () => ideEditingInsights.open('overview') },
    );
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  function openIndentMenu(e: MouseEvent): void {
    const sizes = [2, 4, 8];
    const items: MenuItem[] = sizes.map((n) => ({
      label: `Indent: ${n} spaces`,
      checked: editorPrefs.tabSize === n,
      action: () => {
        writeIdePreferences({ tabSize: n });
        editorPrefs = readIdePreferences();
      },
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  function toggleWrap(): void {
    writeIdePreferences({ wordWrap: !editorPrefs.wordWrap });
    editorPrefs = readIdePreferences();
  }

  function onLsp(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    if (!tab || !lsp) {
      ide.openSettings('plugins');
      return;
    }
    const lang = ideLspLangFor(tab.path, tab.language) ?? '';
    const rec = ideLspRecordFor(lspRecords, lang, tab.path);
    const trusted = ideLspTrustedAt(ide.projectEnv?.env_vars, lang, rec, ide.target.root);
    const items: MenuItem[] = [];
    if (rec) {
      items.push({
        label: `Restart ${lsp.label.replace(/\s+(restarting…|disconnected|unavailable|needs trust)$/, '')}`,
        icon: 'refresh',
        action: () => retryLspNow(rec.rootPath),
      });
    }
    if (rec && (lsp.action === 'trust' || trusted === false)) {
      items.push({
        label: 'Trust project…',
        icon: 'shield',
        action: () => void import('./ideLspTrustAction.svelte').then((m) => m.ideLspTrust.trust(lang, rec.rootPath)),
      });
    }
    if (items.length > 0) items.push({ separator: true });
    items.push({
      label: 'Restart history & latency…',
      icon: 'info',
      action: () => ideEditingInsights.open('runtime'),
    });
    items.push({
      label: 'Plugins & Language Servers…',
      icon: 'plug',
      action: () => ide.openSettings('plugins'),
    });
    ctxMenu.showAt(anchor, items, { align: 'end' });
  }
</script>

<footer class="ide-status" aria-label="Editor status" data-testid="ide-status-strip">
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
    {#if branch}
      <button type="button" class="st-item" title="Branches — check out or create" aria-haspopup="menu" onclick={openBranches} data-testid="ide-status-branch">
        <Icon name="branch" size={12} />
        <span class="st-text">{branch}</span>
        {#if gitDirtyCount > 0}<span class="st-git-dirty" title={`${plural(gitDirtyCount, 'uncommitted change')}`}>*</span>{/if}
        {#if gitAhead > 0 || gitBehind > 0}
          <span class="st-git-sync mono" title={`${gitAhead} ahead, ${gitBehind} behind`}>
            {#if gitAhead > 0}↑{gitAhead}{/if}{#if gitBehind > 0}↓{gitBehind}{/if}
          </span>
        {/if}
      </button>
    {/if}
    <button
      type="button"
      class="st-item"
      title={reconnect ? 'Language server options' : 'Open Problems'}
      aria-label={counts.errors || counts.warnings ? `${plural(counts.errors, 'error')}, ${plural(counts.warnings, 'warning')} — open Problems` : diagnostics + (reconnect ? ' — language server options' : ' — open Problems')}
      onclick={e => reconnect ? onLsp(e) : ide.openBottomTab('problems')}
      data-testid="ide-status-problems"
    >
      {#if counts.errors || counts.warnings}
        <span class="st-err" class:zero={!counts.errors}><Icon name="x" size={12} />{counts.errors}</span>
        <span class="st-warn" class:zero={!counts.warnings}><Icon name="warning" size={12} />{counts.warnings}</span>
      {:else}
        {#if diagnostics === 'No problems'}<span class="st-ok"><Icon name="check" size={12} /></span>
        {:else}<Icon name={reconnect ? 'warning' : 'info'} size={12} />{/if}<span class="st-text">{diagnostics}</span>
      {/if}
    </button>
    <IdeIndexStatusPill />
    {#if ideEditingInsights.rootMismatch}
      <button
        type="button"
        class="st-item st-warn"
        title={ideEditingInsights.rootMismatch.reason}
        onclick={() => ideEditingInsights.open('toolchain')}
        data-testid="ide-status-root-mismatch"
      >
        <Icon name="warning" size={12} />
        <span class="st-text">LSP root mismatch</span>
      </button>
    {/if}
    {#if sshBlocked}
      <button
        type="button"
        class="st-item st-err"
        title={sshBlocked.reason}
        onclick={() => ideRemoteRecovery.openModalForPlan(tab?.path)}
        data-testid="ide-status-ssh-blocked"
      >
        <Icon name="shieldOff" size={12} />
        <span class="st-text">SSH host mismatch</span>
      </button>
    {:else if sshPendingPlans > 0}
      <button
        type="button"
        class="st-item st-warn"
        title="Review and merge recovered remote SSH edits"
        onclick={() => ideRemoteRecovery.openModalForPlan(tab?.path)}
        data-testid="ide-status-ssh-recovery"
      >
        <Icon name="merge" size={12} />
        <span class="st-text">Recover {plural(sshPendingPlans, 'remote file')}</span>
      </button>
    {:else if sshDisconnected}
      <span class="st-item st-warn" title="SSH disconnected — unsaved local edits preserved safely" data-testid="ide-status-ssh-offline">
        <Icon name="warning" size={12} />
        <span class="st-text">SSH offline (drafts safe)</span>
      </span>
    {/if}
  </div>

  {#if tab}
    <div class="st-group end">
      <button type="button" class="st-item mono" title="Go to line (⌘G)" onclick={() => openGoToLine()} data-testid="ide-status-cursor" dir="ltr">
        Ln {ide.cursorInfo.line}, Col {ide.cursorInfo.col}{#if selectedChars > 0}<span class="st-dim"> ({selectedChars} selected)</span>{/if}{#if ide.cursorInfo.cursors > 1}<span class="st-dim"> · {plural(ide.cursorInfo.cursors, 'cursor')}</span>{/if}
      </button>
      <button type="button" class="st-item" title="Indentation width — click to change" aria-haspopup="menu" onclick={openIndentMenu} data-testid="ide-status-indent">
        Spaces: {editorPrefs.tabSize}
      </button>
      <button
        type="button"
        class="st-item st-wrap-pill"
        class:is-on={editorPrefs.wordWrap}
        aria-pressed={editorPrefs.wordWrap}
        title={editorPrefs.wordWrap ? 'Soft wrap enabled — click to disable' : 'Soft wrap disabled — click to enable'}
        onclick={toggleWrap}
        data-testid="ide-status-wrap"
      >Wrap</button>
      {#if langSection}
        <button type="button" class="st-item" title="Language settings" onclick={() => ide.openSettings(langSection)} data-testid="ide-status-language">{langLabel}</button>
      {:else}
        <span class="st-item static" data-testid="ide-status-language">{langLabel}</span>
      {/if}
      {#if eol}
        <button type="button" class="st-item" title="Line endings — click to convert LF / CRLF" aria-haspopup="menu" onclick={openEolMenu} data-testid="ide-status-eol">{eol}</button>
      {/if}
      {#if jenkinsChip}
        <button type="button" class="st-item" title={jenkinsChip.title} aria-haspopup="menu" onclick={openJenkins} data-testid="ide-status-jenkins" data-tone={jenkinsChip.tone}>
          <span class="st-dot {jenkinsChip.tone}" aria-hidden="true"></span><span class="st-text">{jenkinsChip.label}</span><span aria-hidden="true">▾</span>
        </button>
      {/if}
      {#if lsp}
        <button type="button" class="st-item" title={lsp.title} aria-haspopup="menu" onclick={onLsp} data-testid="ide-status-lsp" data-tone={lsp.tone}>
          <span class="st-dot {lsp.tone}" aria-hidden="true"></span><span class="st-text">{lsp.label}</span>
        </button>
      {/if}
    </div>
  {/if}
</footer>
{#if ideEditingInsights.modalOpen}
  <LazyMount lazy={EditingInsightsModal} what="editor insights" quiet />
{/if}
{#if ideEditingInsights.scratchPromotePath}
  <LazyMount lazy={ScratchPromoteModal} what="scratch promotion" quiet />
{/if}

<style>
  .ide-status {
    display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3);
    block-size: 22px; flex-shrink: 0; padding-inline: var(--sp-2); min-inline-size: 0; overflow: hidden;
    background: var(--surface); border-block-start: 1px solid var(--border);
    font-size: var(--fs-xs); color: var(--text-dim);
  }
  .st-group { display: flex; align-items: center; gap: var(--sp-1); min-inline-size: 0; }
  .st-group.end { flex-shrink: 0; }
  .st-item {
    display: inline-flex; align-items: center; gap: var(--sp-2); block-size: 20px; padding-inline: var(--sp-3);
    background: transparent; border: none; border-radius: var(--radius-s); color: inherit; font-size: var(--fs-xs);
    white-space: nowrap; min-inline-size: 0;
  }
  button.st-item { cursor: pointer; }
  button.st-item:hover { background: var(--hover); color: var(--text); }
  .st-item.static { cursor: default; }
  .st-item.mono { font-family: var(--font-mono); }
  .st-text { overflow: hidden; text-overflow: ellipsis; }
  .st-dim { color: var(--text-dim); }
  .st-needs { color: var(--warning); font-weight: 600; }
  .st-err, .st-warn, .st-ok { display: inline-flex; align-items: center; gap: var(--sp-1); }
  .st-err { color: var(--danger); }
  .st-warn { color: var(--warning); }
  .st-err.zero, .st-warn.zero { color: var(--text-dim); }
  .st-ok { color: var(--success); }
  .st-dot { inline-size: 7px; block-size: 7px; border-radius: 50%; flex-shrink: 0; background: var(--text-dim); }
  .st-dot.ok { background: var(--success); }
  .st-dot.busy { background: var(--warning); }
  .st-dot.bad { background: var(--danger); }
  .st-git-dirty { color: var(--warning); font-weight: 600; }
  .st-git-sync { color: var(--accent-text); font-size: var(--fs-xs); }
  .st-wrap-pill.is-on { background: var(--accent-soft); color: var(--accent-text); }
</style>
