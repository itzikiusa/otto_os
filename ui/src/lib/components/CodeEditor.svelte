<script module lang="ts">
  import type * as CmIdeThemeType from './cm-ide-theme';
  export type { CursorChangeInfo } from './cm-editor-helpers';
  export { registerIdeEditorCore } from './cm-ide-loader';
  let lspLoader: typeof import('./cm-editor-ondemand') | null = null;
</script>

<script lang="ts">
  // CodeMirror 6 editor with LSP, multi-cursor, 1-click gutter breakpoints, 6 IDE color schemes & durable ⌘Z undo.
  import { onDestroy, untrack } from 'svelte';
  import { EditorView, lineNumbers, keymap, drawSelection, placeholder as cmPlaceholder, hoverTooltip, type HoverTooltipSource } from '@codemirror/view';
  import { EditorSelection, EditorState, Compartment, Prec, type Text, type StateEffect, type Extension } from '@codemirror/state';
  import { defaultKeymap, selectAll } from '@codemirror/commands';
  import { registerLiveParker, PERSIST_MAX_BYTES } from '../editor-history';
  import { search, searchKeymap, openSearchPanel } from '@codemirror/search';
  import { completionKeymap, type CompletionSource } from '@codemirror/autocomplete';
  import { lintGutter, lintKeymap } from '@codemirror/lint';
  import { keptDiagnosticsResetEffects } from './cm-editor-swap';
  import { indentOnInput, bracketMatching, foldKeymap, defaultHighlightStyle, syntaxHighlighting } from '@codemirror/language';
  import { oneDark, oneDarkTheme } from '@codemirror/theme-one-dark';
  import { cmLangNow, cmLangPending, loadCmLang } from './cm-langs';
  import { coreHistMod, coreReadyListeners, coreSmartMod, coreThemeMod, ensureIdeExtensionsMod, getLoadedIdeMod } from './cm-ide-loader';
  import type { SqlDialectName } from '../sql-dialects';
  import { createChangeEmitter } from './changeEmitter';
  import type { IdeBreakpoint, IdeCollabPeer, IdeDiagnostic, IdeGutterItem, IdeInlineValue, IdePeerCursor } from '../api/types';
  import type * as CmIdeMod from './cm-ide-extensions';
  import type * as CmIdeDepsMod from './cm-ide-deps';
  import {
    applyLinePrefixSuffixSync, applySavedSelectionIfDefault, buildEditorFindProviderSpec,
    buildReadOnlyExtension, cancelPendingReveal, computeCursorChangeInfo, computeMinimalTextUpdate,
    createCompletionExtension, createCopyRecorder, createEditorStateCache, createIdeColdGutterPlaceholders, createPlainLineWatch,
    foldMarkerGutter, hasLongLine, langExtOf, langGutters,
    lightEditorTheme, parkEditorHistory, placeholderEditorTheme,
    replaceBufferContentSync, restoreOrCreateEditorState, revealEditorLine,
    securityFindingsKey, splitSelectionIntoLinesSync, type CursorChangeInfo, outsideText, runMarkField, setRunMark,
  } from './cm-editor-helpers';
  import { ideHistoryKey } from './cm-ide-drafts';
  import { isIdeManifestPath } from './cm-ide-manifest';
  import { ui } from '../stores/ui.svelte';
  import { canAutoFocus } from '../dialogFocus';
  import { keyContext } from '../keys';
  import { registerFindProvider } from '../findProviders';
  import { securityGutter, refreshSecurityGutter } from './cm-security-gutter';
  import { coverageGutter, refreshCoverageGutter, type CoverageLines } from './cm-coverage-gutter';
  const themeCompartment = new Compartment(), securityCompartment = new Compartment(), coverageCompartment = new Compartment();
  interface Props {
    path: string; content: string; root: string; language?: string; readOnly?: boolean;
    onchange?: (value: string) => void; completionSource?: CompletionSource | null; hover?: HoverTooltipSource | null;
    autoTriggerGate?: ((state: EditorState, pos: number) => boolean) | null;
    minimal?: boolean; onsubmit?: () => void; onselect?: (s: { text: string; cursor: number }) => void;
    gotoLine?: number | null; gotoCol?: number | null; findOwner?: boolean; placeholder?: string;
    wrap?: boolean; keepStates?: boolean; historyKey?: ((path: string) => { key: string; persist: boolean } | null) | null;
    oncopy?: ((text: string) => void) | null; lsp?: boolean; sqlDialect?: SqlDialectName; highlightLineLimit?: number;
    ideMode?: boolean; mdAssist?: boolean; connectionId?: string | null; projectFolders?: string[];
    savedContent?: string | null; gitBaseContent?: string | null;
    breakpoints?: IdeBreakpoint[]; breakpointsMuted?: boolean; blameByLine?: Record<number, string> | null;
    onToggleBreakpoint?: ((line: number) => void) | null; onEditBreakpoint?: ((line: number, event?: MouseEvent) => void) | null; onBreakpointsMoved?: ((path: string, moves: CmIdeMod.IdeBreakpointMove[]) => void) | null;
    gutterItems?: IdeGutterItem[]; onGutterAction?: ((item: IdeGutterItem, mode: 'run' | 'debug' | 'run_keep_tc') => void) | null;
    pausedLine?: number | null; executionLine?: number | null; inlineValues?: IdeInlineValue[]; selectedFrameLine?: number | null; onDebugHover?: ((expression: string) => Promise<string>) | null;
    peerCursors?: (IdePeerCursor | IdeCollabPeer)[]; keymapPreset?: 'jetbrains' | 'standard' | 'vim'; fontLigatures?: boolean; onSave?: (() => void) | null; onConsoleAction?: ((sel: CmIdeMod.IdeEditorSelectionRange) => void) | null;
    jumpToLine?: { line: number; column?: number | null; seq?: number } | number | null;
    onJumpConsumed?: ((seq: number) => void) | null;
    onCursorChange?: ((info: CursorChangeInfo) => void) | null;
    onDefinitionJump?: CmIdeMod.IdeEditorCallbacks['onDefinitionJump']; onImplementationJump?: CmIdeMod.IdeEditorCallbacks['onImplementationJump'];
    onFindUsages?: ((ctx: { line: number; column: number; symbol?: string }) => void) | null;
    onFileStructure?: (() => void) | null; onJumpSymbol?: ((delta: -1 | 1) => void) | null;
    onNavigateBack?: (() => void) | null; onNavigateForward?: (() => void) | null;
    onQuickFix?: CmIdeMod.IdeEditorCallbacks['onQuickFix'];
    onRenameSymbol?: ((ctx: { line: number; column: number; symbol: string; newName?: string }) => void) | null;
    onFormat?: (() => void) | null; onToggleBlame?: (() => void) | null;
    securityFindings?: readonly Pick<IdeDiagnostic, 'line' | 'message'>[]; coverage?: CoverageLines | null; onDiagnostics?: ((diags: IdeDiagnostic[]) => void) | null;
    onAgentAction?: ((mode: 'chat' | 'inline', sel: CmIdeMod.IdeEditorSelectionRange) => void) | null;
    onGoToLine?: (() => void) | null; onPasteFromHistory?: (() => void) | null;
    onOpenLocalHistory?: (() => void) | null; onOpenDepAnalyzer?: (() => void) | null;
    onOpenManifestIntention?: ((line: number, dep: CmIdeDepsMod.IdeDepItem | null) => void) | null;
    onManifestDepsUpdated?: ((items: CmIdeDepsMod.IdeDepItem[]) => void) | null; runMark?: { from: number; to: number } | null;
  }

  let {
    path, content, root, language, readOnly = true, onchange, completionSource = null, autoTriggerGate = null, hover = null,
    minimal = false, onsubmit, onselect, gotoLine = null, gotoCol = null, findOwner = true, placeholder = '',
    wrap = false, keepStates = false, historyKey = null, oncopy = null, lsp = false, sqlDialect = 'standard',
    highlightLineLimit = 0, ideMode = false, mdAssist = false, connectionId = null, projectFolders = [], savedContent = null, gitBaseContent = undefined,
    breakpoints = [], breakpointsMuted = false, blameByLine = null,
    onToggleBreakpoint = null, onEditBreakpoint = null, onBreakpointsMoved = null, gutterItems = [], onGutterAction = null, selectedFrameLine = null, onDebugHover = null,
    pausedLine = null, executionLine = null, inlineValues = [], peerCursors = [], keymapPreset = 'jetbrains', fontLigatures, jumpToLine = null, onJumpConsumed = null,
    onCursorChange = null, onDefinitionJump = null, onImplementationJump = null,
    onFindUsages = null, onFileStructure = null, onJumpSymbol = null, onNavigateBack = null, onNavigateForward = null,
    onQuickFix = null, onRenameSymbol = null, onFormat = null, onToggleBlame = null,
    securityFindings = [], coverage = null, onDiagnostics = null, onAgentAction = null, onGoToLine = null, onPasteFromHistory = null,
    onOpenLocalHistory = null, onOpenDepAnalyzer = null, onOpenManifestIntention = null, onManifestDepsUpdated = null, onSave = null, onConsoleAction = null, runMark = null,
  }: Props = $props();

  let idePrefs = $state<CmIdeThemeType.IdeEditorPreferences | null>(coreThemeMod ? coreThemeMod.readIdeEditorPreferences() : null);
  const effectivePausedLine = $derived(executionLine ?? pausedLine ?? null);
  const effectiveIdeScheme = $derived(
    coreThemeMod && idePrefs
      ? coreThemeMod.resolveEffectiveIdeScheme(idePrefs, ui.resolvedScheme)
      : (ui.resolvedScheme === 'dark' ? 'jetbrains-islands-dark' : 'jetbrains-islands-light'),
  );

  function themeExt(appScheme: 'light' | 'dark', plain = false): Extension {
    if (ideMode && coreThemeMod) {
      const prefs = idePrefs ?? coreThemeMod.readIdeEditorPreferences();
      const scheme = coreThemeMod.resolveEffectiveIdeScheme(prefs, appScheme);
      return coreThemeMod.createIdeSyntaxTheme({ dark: coreThemeMod.isDarkIdeScheme(scheme), plain, ideMode: true, scheme });
    }
    if (plain) return appScheme === 'dark' ? oneDarkTheme : lightEditorTheme;
    return appScheme === 'dark' ? oneDark : [lightEditorTheme, syntaxHighlighting(defaultHighlightStyle)];
  }

  let container: HTMLDivElement | undefined = $state();
  let view: EditorView | null = null;
  let detachScrollTracker: (() => void) | null = null;
  let lspCompartment = new Compartment(), ideBpCompartment = new Compartment(), indentCompartment = new Compartment();
  let ideCompartment = new Compartment(), ideDepsCompartment = new Compartment(), ariaCompartment = new Compartment();
  let readOnlyCompartment = new Compartment(), completionCompartment = new Compartment();
  let placeholderCompartment = new Compartment(), wrapCompartment = new Compartment(), langCompartment = new Compartment();
  let appliedReadOnly = true, appliedPlaceholder = '', appliedWrap = false, appliedLangReady = true;
  let appliedDialect: SqlDialectName = 'standard';
  let appliedLanguage: string | undefined = undefined;
  let appliedAriaLabel = '';
  let livePath = '', liveSavedContent: string | null = null;
  let pendingScrollTop: number | null = null;
  let historySaveTimer: ReturnType<typeof setTimeout> | null = null;

  const editorAriaLabel = (forPath: string, ro: boolean): string => {
    const base = forPath ? forPath.split('/').pop() || forPath : '';
    if (!base) return ro ? 'Code editor (read-only)' : 'Code editor';
    return ro ? `Code editor for ${base} (read-only)` : `Code editor for ${base}`;
  };
  const ariaExt = (label: string): Extension => EditorView.contentAttributes.of({ 'aria-label': label });
  const currentIndentKey = (forPath?: string): string =>
    minimal || !coreSmartMod ? 'none' : `${forPath ?? (livePath || path)}|${language ?? ''}|${(idePrefs ?? coreThemeMod?.readIdeEditorPreferences())?.tabSize ?? 4}`;

  const stateCache = createEditorStateCache();
  const wrapExt = (on: boolean): Extension => (on ? EditorView.lineWrapping : []);
  const placeholderExt = (text: string): Extension => (text ? cmPlaceholder(text) : []);
  const indentExt = (forPath?: string): Extension =>
    minimal || !coreSmartMod ? [] : coreSmartMod.createSmartIndentExtension(
      () => coreSmartMod!.resolveIndentUnit(forPath ?? (livePath || path), language, (idePrefs ?? coreThemeMod?.readIdeEditorPreferences())?.tabSize ?? 4),
      () => langExtOf(forPath ?? (livePath || path), language),
    );

  let ideMod: typeof CmIdeMod | null = getLoadedIdeMod();
  let ideMounted = false, appliedIdePath = '', appliedManifestDepsPath = '';
  let appliedKeymapPreset: 'jetbrains' | 'standard' | 'vim' = 'jetbrains';

  const ensureIdeMod = (): Promise<typeof CmIdeMod> =>
    ideMod ? Promise.resolve(ideMod) : ensureIdeExtensionsMod().then((m) => ((ideMod = m), m));

  function isIdeActive(): boolean {
    return Boolean(
      ideMode || savedContent != null || gitBaseContent != null || blameByLine != null || onAgentAction || breakpoints.length > 0 ||
      gutterItems.length > 0 || effectivePausedLine != null || inlineValues.length > 0 || peerCursors.length > 0 ||
      onToggleBreakpoint || onEditBreakpoint || onGutterAction || onDefinitionJump || onImplementationJump ||
      onFindUsages || onFileStructure || onQuickFix || onRenameSymbol || onFormat,
    );
  }

  const getIdeCallbacks = (): CmIdeMod.IdeEditorCallbacks & CmIdeMod.IdeDebugEditorCallbacks => ({
    onToggleBreakpoint, onEditBreakpoint, onGutterAction, onDefinitionJump, onImplementationJump,
    onFindUsages, onFileStructure, onJumpSymbol, onNavigateBack, onNavigateForward,
    onQuickFix, onRenameSymbol, onFormat, onToggleBlame, onDiagnostics, onAgentAction,
    onGoToLine, onPasteFromHistory, onBreakpointsMoved, onDebugHover, onSave, onConsoleAction,
  });

  const effectiveDiffBaseline = (): string | null =>
    gitBaseContent !== undefined ? gitBaseContent : savedContent;

  const effectiveDiffBaselineSource = (): 'git' | 'saved' =>
    gitBaseContent !== undefined ? 'git' : 'saved';

  const buildIdeOpts = (forPath?: string): CmIdeMod.CreateIdeExtensionsOptions => ({
    filePath: forPath ?? (livePath || path), language, root, connectionId, projectFolders,
    breakpoints, breakpointsMuted, gutterItems, pausedLine: effectivePausedLine, selectedFrameLine, inlineValues, peerCursors,
    diskSavedContent: savedContent, savedContent: effectiveDiffBaseline(), baselineSource: effectiveDiffBaselineSource(), blameByLine, keymapPreset, getCallbacks: getIdeCallbacks,
  });

  const coldGutters = createIdeColdGutterPlaceholders();
  const buildIdeBpExtIfLoaded = (forPath?: string, g = langGutters(forPath ?? (livePath || path), language)): Extension => [minimal ? [] : [
    !isIdeActive() ? [] : ideMod ? ideMod.createIdeGutterExtensions(buildIdeOpts(forPath)) : g.breakpoints || g.runOnly ? coldGutters.bp : [], ideMode && !g.fold ? [] : foldMarkerGutter()], ideMode && !g.lint ? [] : lintGutter()];

  function buildIdeExtIfLoaded(forPath?: string): Extension {
    if (!isIdeActive()) { ideMounted = false; return []; }
    if (!ideMod) { ideMounted = false; return coldGutters.diff; }
    const p = forPath ?? (livePath || path);
    ideMounted = true; appliedIdePath = p; appliedKeymapPreset = keymapPreset;
    return ideMod.createIdeExtensions(buildIdeOpts(p));
  }

  function mountIdeExtensions(target: EditorView, forPath?: string): void {
    if (!isIdeActive()) return;
    const p = forPath ?? (livePath || path);
    const apply = () => {
      if (view === target && isIdeActive() && (!ideMounted || appliedIdePath !== p)) {
        target.dispatch({ effects: [ideBpCompartment.reconfigure(buildIdeBpExtIfLoaded(p)), ideCompartment.reconfigure(buildIdeExtIfLoaded(p))] });
      }
    };
    if (ideMod) apply(); else void ensureIdeMod().then(apply);
    if (ideMode || appliedManifestDepsPath) {
      void import('./cm-editor-ondemand').then((m) => m.mountIdeManifestDeps({
        target, forPath: p, ideMode, appliedPath: appliedManifestDepsPath,
        setAppliedPath: (next) => { appliedManifestDepsPath = next; },
        isCurrent: () => view === target && livePath === p,
        ideDepsCompartment, root, connectionId, projectFolders,
        onApplyContent: (nextContent) => { applyAgentEdit(nextContent); },
        onOpenIntentionMenu: (ln, dep) => onOpenManifestIntention?.(ln, dep),
        onJumpLocation: (loc) => onDefinitionJump?.(loc),
        onAddAgentContext: () => { const r = getSelectionRange(); if (r) onAgentAction?.('chat', r); },
        onOpenLocalHistory: () => onOpenLocalHistory?.(),
        onOpenDepAnalyzer: () => onOpenDepAnalyzer?.(),
        onToggleBlame,
        onDepsUpdated: (items) => untrack(() => onManifestDepsUpdated?.(items)),
      }));
    }
  }

  const fallbackBpGutterExt = (): Extension =>
    coreHistMod && (ideMode || onToggleBreakpoint || onEditBreakpoint)
      ? coreHistMod.createFallbackBpGutterHandlers({
          isIdeMounted: () => ideMounted, getToggle: () => onToggleBreakpoint, getEdit: () => onEditBreakpoint,
        })
      : [];

  let appliedPlain = false, appliedThemeKey = '', ideSent: Record<string, unknown[]> | null = null; // ideSent: per prop effect, the values the state holds (set by createState and by each effect run)
  const idePropVals = (): Record<string, unknown[]> => ({ base: [savedContent, gitBaseContent], blame: [blameByLine], bp: [breakpoints, breakpointsMuted], gutter: [gutterItems], debug: [effectivePausedLine, selectedFrameLine, inlineValues], peers: [peerCursors] });
  const plainWatcher = createPlainLineWatch({
    getLimit: () => highlightLineLimit,
    isPlain: () => appliedPlain,
    setPlain: (target, on) => {
      if (on === appliedPlain) return;
      appliedPlain = on;
      queueMicrotask(() => {
        if (view === target) target.dispatch({ effects: themeCompartment.reconfigure(themeExt(untrack(() => ui.resolvedScheme), appliedPlain)) });
      });
    },
  });

  let sel: { from: number; to: number; startLine: number; endLine: number } | null = $state.raw(null);

  function emitSelection(state: EditorState): void {
    const { from, to, head } = state.selection.main;
    sel = from === to ? null : { from, to, startLine: state.doc.lineAt(from).number, endLine: state.doc.lineAt(to).number };
    if (onCursorChange) onCursorChange(computeCursorChangeInfo(state));
    if (!onselect) return;
    let text: string | undefined = from === to ? '' : undefined;
    onselect({ get text() { return (text ??= state.sliceDoc(from, to)); }, cursor: head });
  }

  const selectionListener = EditorView.updateListener.of((u) => {
    if (u.selectionSet || u.docChanged) {
      emitSelection(u.state);
      if (u.selectionSet && livePath && coreSmartMod) {
        const main = u.state.selection.main;
        coreSmartMod.saveIdeViewPosition(root, livePath, { anchor: main.anchor, head: main.head, scrollTop: u.view.scrollDOM.scrollTop });
      }
    }
  });
  let lastEmitted: string | null = null, lastEmittedDoc: Text | null = null;
  // Revision-identity caches (`I15`): skip rope flatten, long-line scans, and unchanged undo serialization on cached tab switches.
  // WeakMap keyed by CM6 Text rope so evicted/closed tabs never retain document ropes or saved strings outside the bounded stateCache LRU.
  const knownDocText = new WeakMap<Text, string>(), knownDocPlain = new WeakMap<Text, { limit: number; plain: boolean }>();
  let lastParkedRev = new WeakMap<Text, { path: string; saved: string | null | undefined }>();
  const changes = createChangeEmitter({
    threshold: 32 * 1024, delayMs: 120,
    read: () => { if (!view) return null; const d = view.state.doc, s = d.toString(); lastEmittedDoc = d; knownDocText.set(d, s); return s; },
    emit: (value) => { lastEmitted = value; onchange?.(value); },
  });
  const changeListener = EditorView.updateListener.of((u) => { if (u.docChanged && onchange) changes.changed(u.state.doc.length); });
  const changeFlushHandlers = EditorView.domEventHandlers({
    blur: () => { changes.flush(); parkLive(); return false; },
    keydown: (e) => { if ((e.metaKey || e.ctrlKey) && changes.pending) changes.flush(); return false; },
  });

  async function sendToAgent(): Promise<void> {
    if (!sel || !view) return;
    const name = path, lang = language, doc = view.state.doc, { startLine, endLine, from, to } = sel;
    const m = await import('./cm-editor-ondemand');
    await m.sendSelectionToAgentSession(name, lang, startLine, endLine, doc.sliceString(from, to), () => view?.state.doc === doc && name === path);
  }

  const cmLangFor = (filePath: string, hint?: string): Extension | null => cmLangNow(langExtOf(filePath, hint), appliedDialect);

  function ensureLang(filePath: string): void {
    if (appliedLangReady) return;
    const target = view;
    loadCmLang(langExtOf(filePath, language)).then(() => {
      if (!view || view !== target || livePath !== filePath || appliedLangReady) return;
      const langExt = cmLangFor(filePath, language);
      if (!langExt) return;
      appliedLangReady = true;
      view.dispatch({ effects: langCompartment.reconfigure(langExt) });
    }, () => {});
  }

  function handleLspJump(targetPath: string, line: number, column: number, absLivePath: string): void {
    if (targetPath === livePath || (absLivePath && targetPath === absLivePath)) revealLine(line, column);
    else onDefinitionJump?.({ path: targetPath, line, column });
  }

  let attachedLspRoot = '', attachedLspPath = '', lspAttachSeq = 0;

  async function attachLsp(editorView: EditorView, filePath: string, rootPath: string, connId?: string | null): Promise<void> {
    if (!rootPath && !connId) return;
    const seq = ++lspAttachSeq;
    const m = await import('./cm-editor-ondemand');
    lspLoader = m;
    if (view !== editorView || livePath !== filePath || seq !== lspAttachSeq) return;
    const curFolders = projectFolders;
    attachedLspPath = filePath;
    attachedLspRoot = m.resolveIdeLspModuleRoot(rootPath, filePath, curFolders);
    return m.attachCodeEditorLsp({
      editorView, filePath, rootPath, connId, projectFolders: curFolders, ideMode, language, lspCompartment,
      isCurrent: () => view === editorView && livePath === filePath && seq === lspAttachSeq,
      ensureIdeMod, onLocationJump: handleLspJump, onDiagnostics,
    });
  }

  function teardownEditor(): void {
    changes.cancel(); plainWatcher.cancel(); cancelPendingReveal(view);
    detachScrollTracker?.(); detachScrollTracker = null;
    ideMounted = false; appliedIdePath = ''; appliedManifestDepsPath = '';
    attachedLspRoot = ''; attachedLspPath = ''; ++lspAttachSeq;
    try { view?.destroy(); } catch { /* ignore */ }
    view = null;
    if (keyContext.openFind === openEditorSearch) keyContext.openFind = null;
  }

  const completionExt = (): Extension => createCompletionExtension(completionSource, autoTriggerGate, () => langExtOf(path, language));
  const submitKeymap = keymap.of([{ key: 'Mod-Enter', run: () => { if (!onsubmit) return false; changes.flush(); onsubmit(); return true; } }]);
  function openEditorSearch(): void { if (view) openSearchPanel(view); }

  export function openSearch(): void { openEditorSearch(); }
  export function focus(): void { view?.focus(); }
  export function goToLine(line: number, col?: number): void { revealLine(line, col); }

  export function insertText(text: string): void {
    if (!view || readOnly) return;
    view.dispatch(view.state.replaceSelection(text), { scrollIntoView: true, userEvent: 'input.paste' });
    changes.flush(); parkLive(); view.focus();
  }

  export function getSelectionRange(): CmIdeMod.IdeEditorSelectionRange | null {
    if (!view) return null;
    return ideMod ? ideMod.selectionOrCurrentLine(view.state) : (coreHistMod ? coreHistMod.fallbackSelectionRange(view.state) : null);
  }

  export function replaceBufferContent(nextContent: string, range?: { from: number; to: number }): boolean {
    if (!view) return false;
    if (replaceBufferContentSync(view, nextContent, range)) { changes.flush(); parkLive(); }
    return true;
  }

  export function applyAgentEdit(nextContent: string, range?: { from: number; to: number }): boolean {
    if (!view || readOnly) return false;
    return replaceBufferContent(nextContent, range);
  }

  export function applyQuickFixEdits(edits: CmIdeMod.IdeConcreteTextEdit[]): boolean {
    if (!view || readOnly || !edits.length) return false;
    let ok = true;
    if (ideMod) ok = ideMod.applyConcreteEditsToView(view, edits, livePath || path);
    else coreHistMod?.applyFallbackQuickFixEdits(view, edits);
    if (ok) { changes.flush(); parkLive(); view.focus(); }
    return ok;
  }

  export function getAvailableQuickFixes(line?: number, symbol?: string): {
    clientFixes: CmIdeMod.ClientDiagQuickFix[]; deterministicFixes: CmIdeMod.IdeQuickFixAction[]; docText: string;
  } {
    if (!view || !ideMod) return { clientFixes: [], deterministicFixes: [], docText: view?.state.doc.toString() ?? '' };
    const docText = view.state.doc.toString(), ln = line ?? view.state.doc.lineAt(view.state.selection.main.head).number;
    return {
      clientFixes: ideMod.getIdeQuickFixesAtLine(view.state, ln),
      deterministicFixes: ideMod.computeDeterministicQuickFixes(docText, livePath || path, language, ln, symbol, ideMod.lintMessagesAtLine(view.state, ln)),
      docText,
    };
  }

  export function applyClientDiagFix(fix: CmIdeMod.ClientDiagQuickFix): boolean {
    if (!view || readOnly || !ideMod) return false;
    ideMod.applyClientQuickFix(view, fix);
    changes.flush(); parkLive(); view.focus();
    return true;
  }

  export function applyPrefixSuffix(prefix: string, suffix: string): void {
    if (!view || readOnly) return;
    if (applyLinePrefixSuffixSync(view, prefix, suffix)) { changes.flush(); parkLive(); }
    view.focus();
  }

  export function splitSelectionToLines(): void {
    if (!view) return;
    splitSelectionIntoLinesSync(view);
    view.focus();
  }

  let skipDestroyPark = false;
  export function evictPaths(paths: Iterable<string> | 'all'): void {
    if (paths !== 'all') {
      for (const p of paths) {
        const kept = stateCache.keptStates.get(p);
        if (kept) lastParkedRev.delete(kept.state.doc);
        if (p === livePath && view) lastParkedRev.delete(view.state.doc);
      }
    }
    stateCache.evict(paths, historyKey);
    if (paths === 'all') {
      skipDestroyPark = true;
      lastParkedRev = new WeakMap();
      coreHistMod?.evictSingletonIdeState('all');
      coreHistMod?.forgetIdeUndoJournal('all');
      ideMod?.disposePooledLspClients({ forceAll: true });
      return;
    }
    for (const p of paths) {
      if (p === livePath) skipDestroyPark = true;
      coreHistMod?.evictSingletonIdeState([ideHistoryKey(p, connectionId)]);
      coreHistMod?.forgetIdeUndoJournal(ideHistoryKey(p, connectionId));
    }
  }

  export function notifyDidSave(): void {
    if (view && ideMod) ideMod.notifyLspDidSave(view);
    if (view && ideMode && !readOnly && livePath) {
      const d = view.state.doc;
      const savedDoc = knownDocText.get(d) ?? d.toString();
      knownDocText.set(d, savedDoc);
      liveSavedContent = savedDoc;
      coreHistMod?.persistIdeUndoJournal(ideHistoryKey(livePath, connectionId), view.state, savedDoc, view.scrollDOM.scrollTop);
      lastParkedRev.set(d, { path: livePath, saved: savedDoc });
    }
  }

  export function disposeLspClients(rootPath?: string): void { ideMod?.disposePooledLspClients({ rootPath, forceAll: true }); }
  export function lspRenameEdits(line: number, column: number, name: string) { return view && ideMod ? ideMod.queryPooledLspRename(view, line, column, name) : Promise.resolve(null); }
  export function lspReferences(line: number, column: number) { return view && ideMod ? ideMod.queryPooledLspReferences(view, line, column) : Promise.resolve(null); }
  export function lspSwitchSourceHeader() { return view && ideMod ? ideMod.queryPooledLspSwitchSourceHeader(view) : Promise.resolve(null); }
  export function lspQuickFixes(line: number) { const v = view; return v && ideMod ? import('./cm-editor-ondemand').then((m) => m.withEslintQuickFixes(v, line, ideMod!.queryPooledLspCodeActions(v, line))) : Promise.resolve(null); }
  export function reconnectLspClients(rootPath?: string): void {
    ideMod?.disposePooledLspClients({ rootPath, forceAll: true });
    if (!view || !isIdeActive() || !ideMod) return;
    const p = livePath || path, normFilter = rootPath ? rootPath.replace(/\\/g, '/').replace(/\/+$/, '') : '', normPath = p.replace(/\\/g, '/');
    if (normFilter && normPath !== normFilter && !normPath.startsWith(`${normFilter}/`)) return;
    view.dispatch({ effects: ideCompartment.reconfigure(buildIdeExtIfLoaded(p)) });
    if (!completionSource && lsp) void attachLsp(view, p, root, connectionId); // the LSP lives in lspCompartment: dial a fresh client
  }

  $effect(() => registerFindProvider(buildEditorFindProviderSpec(() => view)));

  const readOnlyExt = (ro: boolean, hk?: { key: string; persist: boolean } | null): Extension =>
    buildReadOnlyExtension(ro, ideMode, hk, splitSelectionToLines);

  function hasLongLineStr(text: string, limit: number): boolean {
    if (limit <= 0 || text.length <= limit) return false;
    for (let start = 0, len = text.length; start < len; ) {
      const nl = text.indexOf('\n', start), rawEnd = nl === -1 ? len : nl;
      const end = rawEnd > start && text.charCodeAt(rawEnd - 1) === 13 ? rawEnd - 1 : rawEnd;
      if (end - start > limit) {
        let s = start, cr = text.indexOf('\r', s);
        if (cr === -1 || cr >= end) return true;
        while (s < end) { const e = cr !== -1 && cr < end ? cr : end; if (e - s > limit) return true; s = e + 1; cr = s < end ? text.indexOf('\r', s) : -1; }
      }
      start = rawEnd + 1;
    }
    return false;
  }

  let appliedSecurityKey = '', appliedCoverage: CoverageLines | null = null;
  function createState(filePath: string, fileContent: string, initialLsp: Extension = []): EditorState {
    appliedDialect = sqlDialect; appliedReadOnly = readOnly; appliedSecurityKey = securityFindingsKey(securityFindings); appliedCoverage = coverage;
    const hk = readOnly ? null : (historyKey?.(filePath) ?? null), limit = highlightLineLimit, doc = null;
    appliedPlain = limit > 0 && hasLongLineStr(fileContent, limit);
    appliedLanguage = language; appliedThemeKey = untrack(() => `${ui.resolvedScheme}|${effectiveIdeScheme}`);
    appliedAriaLabel = editorAriaLabel(filePath, readOnly);
    const langExt = cmLangFor(filePath, language);
    appliedLangReady = langExt != null || !cmLangPending(langExtOf(filePath, language));

    const baseExtensions: Extension[] = [
      ariaCompartment.of(ariaExt(appliedAriaLabel)),
      ...(minimal ? [] : [lineNumbers()]), ideBpCompartment.of(buildIdeBpExtIfLoaded(filePath)), securityCompartment.of(securityGutter(securityFindings)), coverageCompartment.of(coverageGutter(coverage)), // an IDE file keeps the gutters its language uses
      indentOnInput(), indentCompartment.of(indentExt(filePath)), bracketMatching(),
      ideCompartment.of(buildIdeExtIfLoaded(filePath)),
      ideDepsCompartment.of(ideMode && isIdeManifestPath(filePath) ? coldGutters.deps : []),
      drawSelection(),
      readOnlyCompartment.of(readOnlyExt(readOnly, hk)), completionCompartment.of(completionExt()), ...(hover ? [hoverTooltip(hover)] : []),
      placeholderCompartment.of(placeholderExt((appliedPlaceholder = placeholder))),
      wrapCompartment.of(wrapExt((appliedWrap = wrap || Boolean(ideMode && idePrefs?.wordWrap)))),
      placeholderEditorTheme, search({ top: false }),
      themeCompartment.of(themeExt(ui.resolvedScheme, appliedPlain)),
      lspCompartment.of(initialLsp), selectionListener, changeListener, runMarkField,
      ...(limit > 0 ? [plainWatcher.extension] : []),
      changeFlushHandlers, submitKeymap,
      ...(findOwner
        ? [EditorView.domEventHandlers({
            focus: () => { keyContext.openFind = openEditorSearch; return false; },
            blur: () => { if (keyContext.openFind === openEditorSearch) keyContext.openFind = null; return false; },
          })]
        : []),
      Prec.highest(keymap.of([{ key: 'Mod-a', run: selectAll }])),
      keymap.of([...defaultKeymap, ...searchKeymap, ...lintKeymap, ...completionKeymap, ...foldKeymap]),
      langCompartment.of(langExt ?? []), fallbackBpGutterExt(),
      ...(hk || (ideMode && !readOnly) ? [historySaver] : []),
      ...(oncopy || ideMode ? [copyRecorder] : []),
    ];
    ideSent = ideMounted ? untrack(idePropVals) : null;

    let restoredDraftFlag = false;
    const restored = restoreOrCreateEditorState({
      filePath: ideHistoryKey(filePath, connectionId), fileContent, doc, savedContent, baseExtensions, ideMode, readOnly, hk, coreHistMod,
      onRestoredDraft: (draft) => { restoredDraftFlag = true; queueMicrotask(() => { lastEmitted = draft; onchange?.(draft); }); },
    });
    if (!restoredDraftFlag) {
      knownDocText.set(restored.state.doc, fileContent);
      knownDocPlain.set(restored.state.doc, { limit, plain: appliedPlain });
      if (savedContent === undefined || savedContent === fileContent) lastParkedRev.set(restored.state.doc, { path: filePath, saved: savedContent });
    }
    if (restored.scrollTop != null) pendingScrollTop = restored.scrollTop;
    return restored.state;
  }

  function parkHistory(forPath: string, state: EditorState, scrollTop: number, diskSaved?: string | null, force = false): void {
    const resolvedSaved = diskSaved !== undefined ? diskSaved : (forPath === livePath ? liveSavedContent : null);
    const prev = !force ? lastParkedRev.get(state.doc) : undefined;
    if (prev && prev.path === forPath && prev.saved === resolvedSaved) return;
    parkEditorHistory({ forPath: ideMode ? ideHistoryKey(forPath, connectionId) : forPath, state, scrollTop, readOnly, ideMode, diskSaved: resolvedSaved, langReady: appliedLangReady, language: appliedLanguage, coreHistMod, historyKey });
    if (forPath === livePath || stateCache.keptStates.has(forPath)) {
      lastParkedRev.set(state.doc, { path: forPath, saved: resolvedSaved });
    }
  }

  function parkLive(): void {
    if (historySaveTimer !== null) clearTimeout(historySaveTimer);
    historySaveTimer = null;
    if (!view) return; // Svelte drops the DOM before onDestroy: a detached scroller reads 0, so keep the tracked position
    const main = view.state.selection.main, top = view.scrollDOM.isConnected ? view.scrollDOM.scrollTop : (coreSmartMod?.getIdeViewPosition(root, livePath)?.scrollTop ?? 0);
    coreSmartMod?.saveIdeViewPosition(root, livePath, { anchor: main.anchor, head: main.head, scrollTop: top }, { immediate: true });
    parkHistory(livePath, view.state, top, liveSavedContent, true);
  }

  let pendingScrollRaf = 0;
  $effect(() => () => { if (pendingScrollRaf) { cancelAnimationFrame(pendingScrollRaf); pendingScrollRaf = 0; } });
  function applyPendingScroll(): void {
    const top = pendingScrollTop; pendingScrollTop = null;
    if (top == null || top <= 0) return;
    if (pendingScrollRaf) cancelAnimationFrame(pendingScrollRaf);
    pendingScrollRaf = requestAnimationFrame(() => { pendingScrollRaf = 0; if (!view) return; const maxScroll = Math.max(0, view.scrollDOM.scrollHeight - view.scrollDOM.clientHeight); view.scrollDOM.scrollTop = maxScroll > 0 ? Math.min(top, maxScroll) : top; });
  }

  let prevScrolledExecKey = '';
  function scrollToPausedLineIfNeeded(forPath: string): void {
    const p = effectivePausedLine;
    if (!view || p == null || p < 1 || view.state.doc.lines === 0) return;
    prevScrolledExecKey = `${forPath}:${p}`;
    const ln = Math.max(1, Math.min(view.state.doc.lines, p));
    view.dispatch({ effects: EditorView.scrollIntoView(view.state.doc.line(ln).from, { y: 'center' }) });
  }

  const historySaver = EditorView.updateListener.of((u) => {
    if (!u.docChanged) return;
    if (historySaveTimer !== null) clearTimeout(historySaveTimer);
    historySaveTimer = null;
    if (u.state.doc.length > PERSIST_MAX_BYTES) return;
    historySaveTimer = setTimeout(() => {
      historySaveTimer = null;
      if (view) parkHistory(livePath, view.state, view.scrollDOM.scrollTop, liveSavedContent);
    }, ideMode ? 600 : 1500);
  });

  const copyRecorder = createCopyRecorder((text) => {
    if (ideMode) coreHistMod?.recordIdeClipboardEntry(text, livePath || path);
    oncopy?.(text);
  });

  function buildEditor(el: HTMLDivElement, filePath: string, fileContent: string, rootPath: string, connId?: string | null): void {
    parkLive();
    stateCache.drainAndClear((p, st, evSaved) => parkHistory(p, st, 0, evSaved));
    lastParkedRev = new WeakMap();
    teardownEditor();
    lspCompartment = new Compartment(); ideBpCompartment = new Compartment(); indentCompartment = new Compartment();
    ideCompartment = new Compartment(); ideDepsCompartment = new Compartment(); ariaCompartment = new Compartment();
    readOnlyCompartment = new Compartment(); completionCompartment = new Compartment();
    placeholderCompartment = new Compartment(); wrapCompartment = new Compartment();
    langCompartment = new Compartment();
    sel = null; skipDestroyPark = false; livePath = filePath; liveSavedContent = savedContent;

    const savedPos = gotoLine == null ? (coreSmartMod?.getIdeViewPosition(rootPath, filePath) ?? null) : null;
    const initialLsp = ideMode && lsp && !completionSource && ideMod && lspLoader
      ? lspLoader.initialCodeEditorLsp(ideMod, { filePath, rootPath, connId, projectFolders, ideMode, language, onLocationJump: handleLspJump, onDiagnostics })
      : null;
    if (initialLsp) {
      attachedLspRoot = initialLsp.root;
      attachedLspPath = filePath;
    }
    let initialState = createState(filePath, fileContent, initialLsp?.extensions);
    if (savedPos) {
      if (pendingScrollTop == null) pendingScrollTop = savedPos.scrollTop;
      initialState = applySavedSelectionIfDefault(initialState, savedPos);
    }
    view = new EditorView({ state: initialState, parent: el });
    detachScrollTracker = coreSmartMod ? coreSmartMod.attachScrollPositionTracker(view, () => ({ root: rootPath, filePath: livePath })) : null;
    applyPendingScroll();
    ensureLang(filePath);
    mountIdeExtensions(view, filePath);
    if (!completionSource && lsp && !initialLsp) void attachLsp(view, filePath, rootPath, connId);
    if (gotoLine != null) revealLine(gotoLine, gotoCol);
    else scrollToPausedLineIfNeeded(filePath);
    const built = view;
    untrack(() => emitSelection(built.state));
  }

  function swapState(fromPath: string, toPath: string, toContent: string): void {
    if (!view) return;
    cancelPendingReveal(view);
    changes.flush();
    if (historySaveTimer !== null) clearTimeout(historySaveTimer);
    historySaveTimer = null;

    const prevScrollTop = view.scrollDOM.scrollTop, prevSel = view.state.selection.main, outgoingSaved = liveSavedContent;
    stateCache.saveLightMeta(fromPath, prevScrollTop, prevSel.anchor, prevSel.head);
    coreSmartMod?.saveIdeViewPosition(root, fromPath, { anchor: prevSel.anchor, head: prevSel.head, scrollTop: prevScrollTop }, { immediate: true });
    attachedLspRoot = ''; attachedLspPath = ''; appliedManifestDepsPath = ''; ++lspAttachSeq;
    const nextColdDeps = ideMode && isIdeManifestPath(toPath) ? coldGutters.deps : [];
    view.dispatch({ effects: [lspCompartment.reconfigure([]), ideDepsCompartment.reconfigure(nextColdDeps)] });

    parkHistory(fromPath, view.state, prevScrollTop, outgoingSaved);
    stateCache.stashOutgoing(fromPath, {
      state: view.state, scroll: view.scrollSnapshot(), chars: view.state.doc.length, dialect: appliedDialect, langReady: appliedLangReady, language: appliedLanguage, savedContent: outgoingSaved,
      meta: { readOnly: appliedReadOnly, placeholder: appliedPlaceholder, wrap: appliedWrap, themeKey: appliedThemeKey, plain: appliedPlain, completionSource: prevCompletion, securityKey: appliedSecurityKey, coverage: appliedCoverage, ideKeymapPreset: appliedKeymapPreset, indentKey: currentIndentKey(fromPath), ideMounted, ideProps: ideSent ? { ...ideSent } : null, ariaLabel: appliedAriaLabel },
    }, ideMode, (evPath, evState, evSaved) => { parkHistory(evPath, evState, 0, evSaved); lastParkedRev.delete(evState.doc); });

    skipDestroyPark = false; livePath = toPath; liveSavedContent = savedContent;
    const lspTarget = ideMode && lsp && !completionSource && ideMod && lspLoader ? { filePath: toPath, rootPath: root, connId: connectionId, projectFolders, ideMode, language, onLocationJump: handleLspJump, onDiagnostics } : null;
    const warmLsp = lspTarget ? lspLoader!.initialCodeEditorLsp(ideMod!, lspTarget) : null;
    const hasWarmLsp = Boolean(warmLsp || (lspTarget && lspLoader!.hasWarmCodeEditorLsp(ideMod!, lspTarget)));
    if (warmLsp) { attachedLspRoot = warmLsp.root; attachedLspPath = toPath; }
    const kept = stateCache.takeKept(toPath);
    if (!kept) {
      const st = createState(toPath, toContent, warmLsp?.extensions);
      const savedPos = coreSmartMod?.getIdeViewPosition(root, toPath) ?? stateCache.lightTabMeta.get(toPath) ?? null;
      if (savedPos && pendingScrollTop == null) pendingScrollTop = savedPos.scrollTop;
      view.setState(applySavedSelectionIfDefault(st, savedPos));
      applyPendingScroll(); ensureLang(toPath); mountIdeExtensions(view, toPath);
    } else {
      view.setState(kept.state); plainWatcher.cancel();
      const keptDoc = kept.state.doc, knownStr = knownDocText.get(keptDoc);
      let keptDocStr: string | null = null;
      const stale = knownStr !== undefined ? knownStr !== toContent : (keptDoc.length !== toContent.length || (keptDocStr = keptDoc.toString()) !== toContent);
      if (!stale && knownStr === undefined) knownDocText.set(keptDoc, toContent);
      let nextPlain = false;
      if (highlightLineLimit > 0) {
        if (stale) nextPlain = hasLongLineStr(toContent, highlightLineLimit);
        else {
          const kp = knownDocPlain.get(keptDoc);
          nextPlain = kp && kp.limit === highlightLineLimit ? kp.plain : hasLongLine(keptDoc, highlightLineLimit);
          if (!kp || kp.limit !== highlightLineLimit) knownDocPlain.set(keptDoc, { limit: highlightLineLimit, plain: nextPlain });
        }
      }
      const nextWrap = wrap || Boolean(ideMode && idePrefs?.wordWrap);
      const nextThemeKey = untrack(() => `${ui.resolvedScheme}|${effectiveIdeScheme}`);
      const nextSecurityKey = securityFindingsKey(securityFindings), nextIndentKey = currentIndentKey(toPath), nextAriaLabel = editorAriaLabel(toPath, readOnly);
      const km = kept.meta;
      appliedPlain = nextPlain; appliedReadOnly = readOnly; appliedPlaceholder = placeholder; appliedWrap = nextWrap; appliedThemeKey = nextThemeKey; appliedAriaLabel = nextAriaLabel;

      const effects: StateEffect<unknown>[] = [ideDepsCompartment.reconfigure(nextColdDeps), ...(warmLsp ? [lspCompartment.reconfigure(warmLsp.extensions)] : []), ...(!stale ? [kept.scroll] : [])];
      if (!km || km.readOnly !== readOnly) effects.push(readOnlyCompartment.reconfigure(readOnlyExt(readOnly, readOnly ? null : (historyKey?.(toPath) ?? null))));
      if (!km || km.ariaLabel !== nextAriaLabel) effects.push(ariaCompartment.reconfigure(ariaExt(nextAriaLabel)));
      if (!km || km.indentKey !== nextIndentKey) effects.push(indentCompartment.reconfigure(indentExt(toPath)));
      if (!km || km.completionSource !== completionSource) effects.push(completionCompartment.reconfigure(completionExt()));
      if (!km || km.placeholder !== placeholder) effects.push(placeholderCompartment.reconfigure(placeholderExt(placeholder)));
      if (!km || km.wrap !== nextWrap) effects.push(wrapCompartment.reconfigure(wrapExt(nextWrap)));
      if (!km || km.themeKey !== nextThemeKey || km.plain !== nextPlain) effects.push(themeCompartment.reconfigure(themeExt(ui.resolvedScheme, nextPlain)));
      effects.push(...keptDiagnosticsResetEffects(kept.state, { lsp, stale, hasWarmLsp }));
      if (ideMod && isIdeActive()) {
        if (!km || !km.ideMounted || km.ideKeymapPreset !== keymapPreset) {
          effects.push(ideBpCompartment.reconfigure(buildIdeBpExtIfLoaded(toPath)), ideCompartment.reconfigure(buildIdeExtIfLoaded(toPath)));
        } else {
          ideMounted = true; appliedIdePath = toPath; appliedKeymapPreset = keymapPreset; ideSent = km.ideProps ? { ...km.ideProps } : null;
        }
        if (!km || km.securityKey !== nextSecurityKey) { appliedSecurityKey = nextSecurityKey; effects.push(securityCompartment.reconfigure(securityGutter(securityFindings))); }
        if (!km || km.coverage !== coverage) { appliedCoverage = coverage; effects.push(coverageCompartment.reconfigure(coverageGutter(coverage))); }
      }
      appliedDialect = kept.dialect; appliedLangReady = kept.langReady; appliedLanguage = kept.language;
      if (sqlDialect !== kept.dialect || !kept.langReady || language !== kept.language) {
        appliedDialect = sqlDialect; appliedLanguage = language;
        const langExt = cmLangFor(toPath, language);
        appliedLangReady = langExt != null || !cmLangPending(langExtOf(toPath, language));
        effects.push(langCompartment.reconfigure(langExt ?? []));
      }
      if (stale) {
        const upd = computeMinimalTextUpdate(keptDocStr ?? keptDoc.toString(), toContent, kept.state.selection.main.anchor, kept.state.selection.main.head);
        view.dispatch({ effects, ...(upd ? { changes: { from: upd.from, to: upd.to, insert: upd.insert }, selection: EditorSelection.range(upd.anchor, upd.head), annotations: outsideText.of(true) } : {}) });
        knownDocText.set(view.state.doc, toContent);
        knownDocPlain.set(view.state.doc, { limit: highlightLineLimit, plain: nextPlain });
        pendingScrollTop = (coreSmartMod?.getIdeViewPosition(root, toPath) ?? stateCache.lightTabMeta.get(toPath))?.scrollTop ?? 0;
        applyPendingScroll();
      } else if (effects.length > 0) {
        view.dispatch({ effects });
      }
      ensureLang(toPath);
      mountIdeExtensions(view, toPath);
    }
    scrollToPausedLineIfNeeded(toPath);
    if (!completionSource && lsp && !warmLsp) void attachLsp(view, toPath, root, connectionId);
    prevCompletion = completionSource;
    emitSelection(view.state);
  }

  const revealLine = (line: number, col?: number | null): void => revealEditorLine(() => view, line, col, canAutoFocus);
  let prevPath = '', prevRoot = '', prevConnId: string | null = null, prevContent = '';

  $effect(() => {
    const el = container, curPath = path, curContent = content, curRoot = root, curConn = connectionId ?? null;
    if (!el) return;
    const contentEchoed = curContent === lastEmitted;
    if (view && keepStates && curPath !== prevPath && curRoot === prevRoot && curConn === prevConnId) {
      const fromPath = prevPath;
      prevPath = curPath; prevContent = curContent;
      untrack(() => swapState(fromPath, curPath, curContent));
    } else if (!view || curPath !== prevPath || curRoot !== prevRoot || curConn !== prevConnId) {
      prevPath = curPath; prevRoot = curRoot; prevConnId = curConn; prevContent = curContent;
      untrack(() => buildEditor(el, curPath, curContent, curRoot, curConn));
    } else if (curContent !== prevContent && !changes.pending) {
      prevContent = curContent;
      const curDoc = view.state.doc;
      if (contentEchoed && curDoc === lastEmittedDoc) return;
      let docStr: string | null = null;
      if (curDoc.length !== curContent.length || (docStr = curDoc.toString()) !== curContent) {
        const upd = computeMinimalTextUpdate(docStr ?? curDoc.toString(), curContent, view.state.selection.main.anchor, view.state.selection.main.head);
        if (upd) {
          view.dispatch({ changes: { from: upd.from, to: upd.to, insert: upd.insert }, selection: EditorSelection.range(upd.anchor, upd.head), annotations: outsideText.of(true) }); // outside text: breakpoints keep their lines
          knownDocText.set(view.state.doc, curContent);
        }
      } else {
        knownDocText.set(curDoc, curContent);
      }
    } else if (curContent !== prevContent) { prevContent = curContent; }
  });

  $effect(() => {
    if (!ideMode || typeof window === 'undefined') return;
    if (!idePrefs && coreThemeMod) idePrefs = coreThemeMod.readIdeEditorPreferences();
    const onPrefs = () => {
      if (coreThemeMod) idePrefs = coreThemeMod.readIdeEditorPreferences();
      if (!view) return;
      const effects: StateEffect<unknown>[] = [
        themeCompartment.reconfigure(themeExt(ui.resolvedScheme, appliedPlain)),
        indentCompartment.reconfigure(indentExt()),
        wrapCompartment.reconfigure(wrapExt((appliedWrap = wrap || Boolean(ideMode && idePrefs?.wordWrap)))),
      ];
      if (ideMod && ideMounted && isIdeActive()) effects.push(ideCompartment.reconfigure(buildIdeExtIfLoaded()));
      view.dispatch({ effects });
    };
    window.addEventListener('otto:ide-prefs-changed', onPrefs);
    return () => window.removeEventListener('otto:ide-prefs-changed', onPrefs);
  });

  function syncIdeEffect(key: string, needMount: boolean, makeEffect: (m: typeof CmIdeMod) => StateEffect<unknown> | StateEffect<unknown>[]): void {
    const vals = untrack(idePropVals)[key], held = ideSent?.[key]; // the caller's own reads are what it tracks
    untrack(() => {
      if (!view) return;
      if (ideSent) ideSent[key] = vals;
      if (!ideMounted && needMount) mountIdeExtensions(view);
      else if (ideMod && ideMounted && !held?.every((v, i) => v === vals[i])) view.dispatch({ effects: makeEffect(ideMod) });
    });
  }
  $effect(() => {
    const diskSaved = savedContent;
    const diffBase = gitBaseContent !== undefined ? gitBaseContent : diskSaved;
    const baseSrc: 'git' | 'saved' = gitBaseContent !== undefined ? 'git' : 'saved';
    if (livePath === path) liveSavedContent = diskSaved;
    syncIdeEffect('base', diffBase != null || diskSaved != null, (m) => [m.setSavedContentEffect.of(diffBase), m.setDiskSavedContentEffect.of(diskSaved), m.setBaselineSourceEffect.of(baseSrc)]);
  });
  $effect(() => { const v = blameByLine; syncIdeEffect('blame', v != null, (m) => m.setBlameLinesEffect.of(v)); });
  $effect(() => { const b = breakpoints, mu = breakpointsMuted; syncIdeEffect('bp', b.length > 0 || !!onToggleBreakpoint, (m) => m.setBreakpointsEffect.of({ breakpoints: b, muted: mu })); });
  $effect(() => { const items = securityFindings; untrack(() => { const key = securityFindingsKey(items); if (view && key !== appliedSecurityKey) { appliedSecurityKey = key; refreshSecurityGutter(view, securityCompartment, items); } }); });
  $effect(() => { const m = runMark; untrack(() => view?.dispatch({ effects: setRunMark.of(m) })); });
  $effect(() => { const lines = coverage; untrack(() => { if (view && lines !== appliedCoverage) { appliedCoverage = lines; refreshCoverageGutter(view, coverageCompartment, lines); } }); });
  $effect(() => { const v = gutterItems; syncIdeEffect('gutter', v.length > 0, (m) => m.setGutterItemsEffect.of(v)); });
  $effect(() => {
    const p = effectivePausedLine, sf = selectedFrameLine, iv = inlineValues, curPath = path;
    syncIdeEffect('debug', p != null || sf != null || iv.length > 0, (m) => m.setDebugDecorationsEffect.of({ pausedLine: p, selectedLine: sf, inlineValues: iv }));
    const execKey = p != null && p >= 1 ? `${curPath}:${p}` : '';
    if (!execKey) { prevScrolledExecKey = ''; return; }
    if (execKey === prevScrolledExecKey) return;
    untrack(() => { if (view && livePath === curPath) scrollToPausedLineIfNeeded(curPath); });
  });
  $effect(() => { const v = peerCursors; syncIdeEffect('peers', v.length > 0, (m) => m.setPeerCursorsEffect.of(v)); });
  $effect(() => {
    const preset = keymapPreset;
    if (!view || !ideMod || !ideMounted || preset === appliedKeymapPreset) return;
    appliedKeymapPreset = preset;
    untrack(() => { if (view) view.dispatch({ effects: ideCompartment.reconfigure(buildIdeExtIfLoaded()) }); });
  });
  $effect(() => {
    const folders = projectFolders, curRoot = root, curPath = path, curConn = connectionId ?? null;
    if (!view || !lsp || completionSource || !folders.length || (!curRoot && !curConn)) return;
    const target = view;
    void import('./cm-editor-ondemand').then((m) => {
      if (view !== target || livePath !== curPath) return;
      if (attachedLspPath === curPath && m.resolveIdeLspModuleRoot(curRoot, curPath, folders) !== attachedLspRoot) {
        if (ideMod && ideMounted && isIdeActive()) target.dispatch({ effects: ideCompartment.reconfigure(buildIdeExtIfLoaded(curPath)) });
        void attachLsp(target, curPath, curRoot, curConn);
      }
    });
  });
  let prevCompletion: CompletionSource | null = null;
  $effect(() => {
    const src = completionSource;
    if (!view || src === prevCompletion) return;
    prevCompletion = src; view.dispatch({ effects: completionCompartment.reconfigure(completionExt()) });
  });
  $effect(() => {
    const ro = readOnly;
    if (!view || ro === appliedReadOnly) return;
    appliedReadOnly = ro;
    const nextAria = editorAriaLabel(livePath || path, ro);
    appliedAriaLabel = nextAria;
    view.dispatch({ effects: [readOnlyCompartment.reconfigure(readOnlyExt(ro, ro ? null : untrack(() => historyKey?.(livePath) ?? null))), ariaCompartment.reconfigure(ariaExt(nextAria))] });
  });
  $effect(() => {
    const on = wrap || Boolean(ideMode && idePrefs?.wordWrap);
    if (!view || on === appliedWrap) return;
    appliedWrap = on; view.dispatch({ effects: wrapCompartment.reconfigure(wrapExt(on)) });
  });
  $effect(() => {
    const d = sqlDialect;
    if (!view || d === appliedDialect) return;
    appliedDialect = d;
    const langExt = untrack(() => cmLangFor(path, language));
    if (langExt) view.dispatch({ effects: langCompartment.reconfigure(langExt) });
  });
  $effect(() => {
    const l = language;
    if (!view || l === appliedLanguage) return;
    untrack(() => {
      if (!view) return;
      appliedLanguage = l;
      const langExt = cmLangFor(livePath, l);
      appliedLangReady = langExt != null || !cmLangPending(langExtOf(livePath, l));
      view.dispatch({ effects: [langCompartment.reconfigure(langExt ?? []), indentCompartment.reconfigure(indentExt(livePath)), ideBpCompartment.reconfigure(buildIdeBpExtIfLoaded(livePath))] });
      ensureLang(livePath);
    });
  });
  $effect(() => {
    const text = placeholder;
    if (!view || text === appliedPlaceholder) return;
    appliedPlaceholder = text; view.dispatch({ effects: placeholderCompartment.reconfigure(placeholderExt(text)) });
  });
  $effect(() => {
    const scheme = ui.resolvedScheme, key = `${scheme}|${effectiveIdeScheme}`; // a new view's first state has this theme
    if (view && key !== appliedThemeKey) { appliedThemeKey = key; view.dispatch({ effects: themeCompartment.reconfigure(themeExt(scheme, appliedPlain)) }); }
  });
  let prevGoto: string | null = null;
  $effect(() => {
    const line = gotoLine, col = gotoCol, key = `${line ?? ''}:${col ?? ''}`;
    if (!view || line == null || key === prevGoto) return;
    prevGoto = key; revealLine(line, col);
  });
  let prevJumpKey: string | null = null;
  $effect(() => {
    const j = jumpToLine;
    if (!view || j == null) return;
    const line = typeof j === 'number' ? j : j.line, col = typeof j === 'number' ? null : (j.column ?? null), seq = typeof j === 'number' ? undefined : j.seq;
    const key = `${line}:${col ?? ''}:${seq === undefined ? '' : String(seq)}`;
    if (key === prevJumpKey) return;
    prevJumpKey = key; untrack(() => { revealLine(line, col); if (seq !== undefined) onJumpConsumed?.(seq); });
  });

  // Seamless upgrade when registerIdeEditorCore() resolves after cold CodeEditor mount.
  const onCoreRegistered = (): void => {
    if (ideMode && coreThemeMod && !idePrefs) idePrefs = coreThemeMod.readIdeEditorPreferences();
    if (!view) return;
    const effects: StateEffect<unknown>[] = [indentCompartment.reconfigure(indentExt(livePath || path))];
    if (ideMode && coreThemeMod) {
      appliedThemeKey = untrack(() => `${ui.resolvedScheme}|${effectiveIdeScheme}`);
      effects.push(themeCompartment.reconfigure(themeExt(untrack(() => ui.resolvedScheme), appliedPlain)));
      const nextWrap = wrap || Boolean(idePrefs?.wordWrap);
      if (nextWrap !== appliedWrap) { appliedWrap = nextWrap; effects.push(wrapCompartment.reconfigure(wrapExt(nextWrap))); }
    }
    view.dispatch({ effects });
    if (!detachScrollTracker && coreSmartMod) {
      detachScrollTracker = coreSmartMod.attachScrollPositionTracker(view, () => ({ root, filePath: livePath }));
    }
  };
  coreReadyListeners.add(onCoreRegistered);

  const unregisterParker = registerLiveParker(() => { if (historySaveTimer !== null) parkLive(); });
  onDestroy(() => {
    coreReadyListeners.delete(onCoreRegistered);
    unregisterParker(); changes.flush();
    if (!skipDestroyPark) {
      parkLive();
      stateCache.drainAndClear((p, st, evSaved) => parkHistory(p, st, 0, evSaved));
    } else {
      if (historySaveTimer !== null) { clearTimeout(historySaveTimer); historySaveTimer = null; }
      stateCache.evict('all', historyKey);
    }
    lastParkedRev = new WeakMap();
    teardownEditor();
  });
</script>

<div class="code-editor-outer" class:is-ide={ideMode} class:is-md-assist={mdAssist} data-lang={language ?? ''}
  data-ide-scheme={ideMode ? effectiveIdeScheme : undefined}
  style:--ide-editor-fs={ideMode ? `${idePrefs?.fontSize ?? 13}px` : undefined}
  style:--ide-editor-lh={ideMode ? String(idePrefs?.lineHeight ?? 1.55) : undefined}
  style:--ide-editor-lig={ideMode ? ((fontLigatures ?? idePrefs?.fontLigatures ?? true) ? 'normal' : 'none') : undefined}>
  <div class="code-editor-wrap" dir="ltr" bind:this={container}></div>
  {#if sel && !ideMode && !onAgentAction}<button class="send-to-agent-btn" onclick={sendToAgent} type="button">Send to agent ↗</button>{/if}
</div>

<style>
  .code-editor-outer { position: relative; inline-size: 100%; block-size: 100%; }
  .code-editor-outer.is-ide { background: var(--syn-bg); color: var(--syn-fg); }
  .code-editor-wrap { inline-size: 100%; block-size: 100%; overflow: auto; }
  .send-to-agent-btn {
    position: absolute; inset-block-start: 6px; inset-inline-end: 10px; z-index: var(--z-sticky);
    padding: 2px 10px; font-size: var(--fs-xs); font-family: var(--font-ui); font-weight: 500;
    color: var(--accent-contrast); background: var(--accent-solid); border: none;
    border-radius: var(--radius-s); cursor: pointer; box-shadow: var(--glass-shadow);
    transition: background var(--dur-fast) var(--ease-out); white-space: nowrap; user-select: none;
  }
  .send-to-agent-btn:hover { background: color-mix(in srgb, var(--accent-solid) 88%, var(--text)); }
  .send-to-agent-btn:active { background: color-mix(in srgb, var(--accent-solid) 80%, var(--bg)); }
  .code-editor-wrap :global(.cm-editor) { block-size: 100%; font-family: var(--font-mono); font-size: calc(var(--fs-xs) * var(--editor-scale, 1)); line-height: 1.55; }
  .code-editor-outer.is-ide .code-editor-wrap :global(.cm-editor) { font-size: calc(var(--ide-editor-fs, var(--fs-xs)) * var(--editor-scale, 1)); line-height: var(--ide-editor-lh, 1.55); font-variant-ligatures: var(--ide-editor-lig, normal); background: var(--syn-bg); }
  .code-editor-wrap :global(.cm-scroller) { overflow: auto; }
  .code-editor-wrap :global(.cm-editor.cm-focused) { outline: none; }
  .code-editor-wrap:focus-within { box-shadow: inset 0 0 0 1px var(--accent-text); }
  .code-editor-outer.is-ide .code-editor-wrap:focus-within { box-shadow: none; }
</style>
