// Reactive Svelte 5 bridge for Pass 5 IDE editing insights & diagnostics
// (OT-16.05 .. OT-16.25, OT-16.27): tracks live LSP restarts, remote FS vs
// analysis latency split, persistent named selections across renames, and
// modal state for inspecting SDK/toolchain/root/format/EOL/symlink insights.

import {
  IdeLatencySplitMonitor,
  LspRestartTracker,
  type LatencySplitReport,
  type LspRestartEventInput,
  type LspRestartExplanation,
} from './ideDiagnosticsAndNav';
import type { PastedIndentAnalysis } from './ideFormattingAndText';
import {
  createNamedSelection,
  readNamedSelections,
  rebindNamedSelectionsOnRename,
  writeNamedSelections,
  type NamedEditorSelection,
} from './ideSelectionsAndFolds';

export type EditingInsightsTab =
  | 'overview'
  | 'toolchain'
  | 'formatting'
  | 'selections'
  | 'runtime';

export interface LiveRootMismatchNotice {
  lang: string;
  filePath: string;
  activeLspRoot: string;
  expectedProjectRoot: string;
  mismatchKind: string;
  reason: string;
}

const restartTracker = new LspRestartTracker();
const latencyMonitor = new IdeLatencySplitMonitor();

class IdeEditingInsightsState {
  modalOpen = $state(false);
  activeTab = $state<EditingInsightsTab>('overview');
  restarts = $state.raw<LspRestartExplanation[]>([]);
  latency = $state.raw<LatencySplitReport>(latencyMonitor.report());
  namedSelections = $state.raw<NamedEditorSelection[]>(readNamedSelections());
  rootMismatch = $state.raw<LiveRootMismatchNotice | null>(null);
  pastedMixedIndent = $state.raw<{ path: string; analysis: PastedIndentAnalysis; expectedDocumentText: string } | null>(null);
  scratchPromotePath = $state<string | null>(null);

  open(tab: EditingInsightsTab = 'overview'): void {
    this.activeTab = tab;
    this.namedSelections = readNamedSelections();
    this.latency = latencyMonitor.report();
    this.restarts = restartTracker.list(20);
    this.modalOpen = true;
  }

  close(): void {
    this.modalOpen = false;
  }

  openScratchPromote(scratchPath: string): void {
    this.scratchPromotePath = scratchPath;
  }

  closeScratchPromote(): void {
    this.scratchPromotePath = null;
  }

  setRootMismatch(notice: LiveRootMismatchNotice | null): void {
    const cur = this.rootMismatch;
    if (cur === null && notice === null) return;
    if (
      cur &&
      notice &&
      cur.lang === notice.lang &&
      cur.filePath === notice.filePath &&
      cur.activeLspRoot === notice.activeLspRoot &&
      cur.expectedProjectRoot === notice.expectedProjectRoot &&
      cur.mismatchKind === notice.mismatchKind &&
      cur.reason === notice.reason
    ) {
      return;
    }
    this.rootMismatch = notice;
  }

  recordPastedMixedIndent(path: string, analysis: PastedIndentAnalysis, expectedDocumentText: string): void {
    this.pastedMixedIndent = analysis.hasMixedIndentation
      ? { path, analysis, expectedDocumentText }
      : null;
  }

  dismissPastedMixedIndent(): void {
    this.pastedMixedIndent = null;
  }

  recordLspRestart(input: LspRestartEventInput): LspRestartExplanation {
    const entry = restartTracker.record(input);
    this.restarts = restartTracker.list(20);
    return entry;
  }

  recordLspTransportStatus(opts: {
    lang: string;
    serverName: string;
    rootPath: string;
    state: 'connecting' | 'ready' | 'reconnecting' | 'lost';
    reason?: string | null;
    timestampMs?: number;
  }): LspRestartExplanation | null {
    const entry = restartTracker.recordTransportStatus(opts);
    this.restarts = restartTracker.list(20);
    return entry;
  }

  latestRestartFor(lang?: string, rootPath?: string): LspRestartExplanation | null {
    return restartTracker.latestFor(lang, rootPath);
  }

  recordRemoteFsSample(op: 'stat' | 'read' | 'write' | 'listdir' | 'watch', durationMs: number, path?: string): void {
    latencyMonitor.recordRemoteFs(op, durationMs, path);
    this.latency = latencyMonitor.report();
  }

  recordAnalysisSample(
    op: 'diagnostics' | 'completion' | 'hover' | 'indexing' | 'semantic_tokens',
    durationMs: number,
    path?: string,
  ): void {
    latencyMonitor.recordAnalysis(op, durationMs, path);
    this.latency = latencyMonitor.report();
  }

  saveNamedSelection(opts: {
    name: string;
    path: string;
    documentText: string;
    fromLine: number;
    fromCol: number;
    toLine: number;
    toCol: number;
    selectedText: string;
  }): NamedEditorSelection {
    const created = createNamedSelection(opts);
    const next = [...this.namedSelections, created];
    this.namedSelections = next;
    writeNamedSelections(next);
    return created;
  }

  removeNamedSelection(id: string): void {
    const next = this.namedSelections.filter((s) => s.id !== id);
    this.namedSelections = next;
    writeNamedSelections(next);
  }

  rebindSelectionsOnRename(oldPath: string, newPath: string): number {
    const res = rebindNamedSelectionsOnRename({
      selections: this.namedSelections,
      oldPath,
      newPath,
    });
    if (res.reboundCount > 0) {
      this.namedSelections = res.updatedSelections;
      writeNamedSelections(res.updatedSelections);
    }
    return res.reboundCount;
  }
}

export const ideEditingInsights = new IdeEditingInsightsState();
