// Lazy helpers for selective whitespace-churn format preview (OT-16.13),
// stable search result reconciliation (OT-16.19), one-shot dependency tree
// exclusion (OT-16.20), and multi-file regex capture replace previews (OT-16.21).

import { confirmer } from '../../../lib/confirm.svelte';
import { diffLineArrays } from '../../../lib/lineDiff';
import { plural } from '../../../lib/plural';
import { toasts } from '../../../lib/toast.svelte';
import {
  applySelectiveFormatPreview,
  buildFormatPreviewWithChurnIsolation,
} from '../editor/ideFormattingAndText';
import {
  applyOneShotDependencyExclude,
  buildCaptureReplacePreview,
  buildMultiFileCapturePlan,
  CAPTURE_PREVIEW_PAGE_SIZE,
  createOneShotSearchExclude,
  extendMultiFileCapturePlan,
  reconcileStableSearchResults,
  stableSearchMatchKey,
  type MultiFileCaptureReplacePlan,
  type ReplaceTargetFile,
  type StabilizedSearchItem,
} from './ideSearchEnhanced';
export { CAPTURE_PREVIEW_PAGE_SIZE, buildMultiFileCapturePlan, extendMultiFileCapturePlan };
import type { IdeReplacePreviewItem, IdeSearchItem } from '../store/ideTypes';

let stableSearchSession: { key: string; items: StabilizedSearchItem[] } | null = null;

export function resetStableSearchSession(): void {
  stableSearchSession = null;
}

export function filterAndReconcileSearchItems(opts: {
  querySessionKey: string;
  rawItems: IdeSearchItem[];
  excludeDependencyTreesOnce?: boolean;
  caseSensitive?: boolean;
  regex?: boolean;
  selectedKey?: string | null;
}): { items: IdeSearchItem[]; activeSelectionKey: string | null; excludedCount: number } {
  if (stableSearchSession && stableSearchSession.key !== opts.querySessionKey) {
    stableSearchSession = null;
  }
  let working = opts.rawItems;
  let excludedCount = 0;
  if (opts.excludeDependencyTreesOnce) {
    const oneShot = createOneShotSearchExclude(true);
    const filtered = applyOneShotDependencyExclude(
      working,
      { excludePatterns: [], caseSensitive: Boolean(opts.caseSensitive), regex: Boolean(opts.regex) },
      oneShot,
    );
    working = filtered.kept;
    excludedCount = filtered.excludedCount;
  }

  const byKey = new Map<string, IdeSearchItem>();
  const incoming = working.map((it) => {
    const m = {
      path: it.path,
      line: it.line ?? 0,
      column: it.column ?? 0,
      matchText: it.kind === 'file' ? it.path : (it.preview ?? ''),
      linePreview: it.preview ?? '',
    };
    const k = stableSearchMatchKey(m);
    if (!byKey.has(k)) byKey.set(k, it);
    return m;
  });

  const prev = stableSearchSession?.key === opts.querySessionKey ? stableSearchSession.items : [];
  const reconciled = reconcileStableSearchResults({
    previous: prev,
    incoming,
    activeSelectionKey: opts.selectedKey ?? null,
  });
  stableSearchSession = { key: opts.querySessionKey, items: reconciled.items };

  const ordered: IdeSearchItem[] = [];
  for (const st of reconciled.items) {
    const original = byKey.get(st.stableKey);
    if (original) ordered.push(original);
  }
  return { items: ordered, activeSelectionKey: reconciled.activeSelectionKey, excludedCount };
}

export async function resolveSelectiveFormatText(opts: {
  path: string;
  savedContent: string;
  currentContent: string;
  formattedText: string;
  checkStillFresh: () => boolean;
}): Promise<{ apply: boolean; text: string }> {
  if (opts.savedContent === opts.currentContent) {
    return { apply: true, text: opts.formattedText };
  }
  const ops = diffLineArrays(
    opts.savedContent.replace(/\r\n?/g, '\n').split('\n'),
    opts.currentContent.replace(/\r\n?/g, '\n').split('\n'),
  );
  const touchedRanges: Array<{ startLine: number; endLine: number }> = [];
  let curNew = 1;
  for (const op of ops) {
    if (op.op === 'equal') curNew = op.newLineNo > 0 ? op.newLineNo + 1 : curNew + 1;
    else if (op.op === 'insert' && op.newLineNo > 0) {
      touchedRanges.push({ startLine: op.newLineNo, endLine: op.newLineNo });
      curNew = op.newLineNo + 1;
    } else if (op.op === 'delete') {
      touchedRanges.push({ startLine: Math.max(1, curNew - 1), endLine: Math.max(1, curNew) });
    }
  }
  if (touchedRanges.length === 0) return { apply: true, text: opts.formattedText };
  const plan = buildFormatPreviewWithChurnIsolation({
    path: opts.path,
    beforeText: opts.currentContent,
    formattedText: opts.formattedText,
    touchedRanges,
  });
  if (plan.unrelatedChurnCount === 0) return { apply: true, text: opts.formattedText };

  const choice = await confirmer.choose(
    `Formatting found ${plural(plan.structuralCount + plan.touchedWhitespaceCount, 'edited/structural hunk')} and ${plural(plan.unrelatedChurnCount, 'unrelated whitespace-only hunk')} outside your edits.`,
    {
      title: 'Format preview — isolate whitespace churn',
      options: [
        { label: 'Apply edited & structural only (preserve untouched whitespace)', value: 'isolated', kind: 'normal' },
        { label: 'Apply full format', value: 'full', kind: 'normal' },
      ],
    },
  );
  if (choice.value !== 'isolated' && choice.value !== 'full') return { apply: false, text: opts.currentContent };
  if (!opts.checkStillFresh()) {
    toasts.info('The file changed while previewing format. Format it again');
    return { apply: false, text: opts.currentContent };
  }
  if (choice.value === 'isolated') {
    const selective = applySelectiveFormatPreview(plan, { excludeUnrelatedChurn: true });
    if (!selective.applied || selective.text === opts.currentContent) {
      toasts.info('Preserved untouched whitespace; no structural changes remained');
      return { apply: false, text: opts.currentContent };
    }
    return { apply: true, text: selective.text };
  }
  return { apply: true, text: opts.formattedText };
}
