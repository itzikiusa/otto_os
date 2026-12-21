// Pure turn-target resolution & DOM focus helpers for structured runtime
// threads (OT-05.30). Shared between RuntimeThread (runtimeTurnFocus.svelte.ts)
// and unit tests.
import { normalizeTurnId } from '../../../lib/turnFocus.ts';
import { workRowEntries, type TimelineRow } from './timeline.ts';

export interface RuntimeTurnFocusTarget {
  rowIndex: number;
  rowKind: 'work' | 'message';
  rowKey: string;
  selector: string;
  /** Optional inner item selector inside a work row (e.g. approval or edit item). */
  itemSelector?: string | null;
  /** `fold:<row.id>` key used by `RuntimeWorkFold` via `ROW_CHOICES` when the target is a work row. */
  workFoldKey: string | null;
  /** Matching item/group IDs inside a work row so folded steps stay expanded. */
  workItemIds: string[];
}

function escapeAttrValue(value: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return CSS.escape(value);
  }
  return value.replace(/["\\]/g, '\\$&');
}

function entryMatchesTarget(
  e: ReturnType<typeof workRowEntries>[number],
  clean: string,
): boolean {
  return (
    e.item.turn_id === clean ||
    e.item.id === clean ||
    e.approval?.id === clean ||
    e.approval?.request_id === clean
  );
}

/** Resolve a requested structured `turnId` or item/approval/edit ID against
 *  `TimelineRow[]`. Prefers an exact item/approval ID match (including inside
 *  folded work rows), then a work row containing a turn's `file_change`, then
 *  any work row for that turn, then any message row belonging to that turn. */
export function resolveRuntimeTurnFocusTarget(
  rows: readonly TimelineRow[],
  turnId: string | null | undefined,
): RuntimeTurnFocusTarget | null {
  const clean = normalizeTurnId(turnId);
  if (!clean) return null;

  let anyWork: RuntimeTurnFocusTarget | null = null;
  let anyMsg: RuntimeTurnFocusTarget | null = null;

  for (let i = 0; i < rows.length; i++) {
    const r = rows[i];
    if (r.kind === 'work') {
      const entries = workRowEntries(r);
      const matching = entries.filter((e) => entryMatchesTarget(e, clean));
      if (matching.length === 0) continue;
      const workItemIds: string[] = [];
      let exactItemId: string | null = null;
      let exactApprovalId: string | null = null;
      for (const part of r.parts) {
        if (part.kind === 'item') {
          if (entryMatchesTarget(part.entry, clean)) {
            workItemIds.push(part.entry.item.id);
            if (part.entry.item.id === clean) exactItemId = part.entry.item.id;
            if (part.entry.approval?.id === clean || part.entry.approval?.request_id === clean) {
              exactApprovalId = part.entry.approval.id;
              exactItemId ??= part.entry.item.id;
            }
          }
        } else if (part.entries.some((e) => entryMatchesTarget(e, clean))) {
          workItemIds.push(part.id);
          for (const e of part.entries) {
            if (entryMatchesTarget(e, clean)) {
              workItemIds.push(e.item.id);
              if (e.item.id === clean) exactItemId = e.item.id;
              if (e.approval?.id === clean || e.approval?.request_id === clean) {
                exactApprovalId = e.approval.id;
                exactItemId ??= e.item.id;
              }
            }
          }
        }
      }
      const itemSelector = exactApprovalId
        ? `[data-rt-approval="${escapeAttrValue(exactApprovalId)}"], [data-rt-item="${escapeAttrValue(exactApprovalId)}"], [data-rt-item="${escapeAttrValue(exactItemId ?? exactApprovalId)}"]`
        : exactItemId
          ? `[data-rt-item="${escapeAttrValue(exactItemId)}"]`
          : null;
      const target: RuntimeTurnFocusTarget = {
        rowIndex: i,
        rowKind: 'work',
        rowKey: r.id,
        selector: `[data-rt-work="${escapeAttrValue(r.id)}"]`,
        itemSelector,
        workFoldKey: `fold:${r.id}`,
        workItemIds,
      };
      if (exactItemId || exactApprovalId) return target;
      if (matching.some((e) => e.item.type === 'file_change')) {
        return target;
      }
      anyWork ??= target;
    } else if (r.kind === 'message') {
      if (r.item.id === clean) {
        return {
          rowIndex: i,
          rowKind: 'message',
          rowKey: r.item.id,
          selector: `[data-rt-msg="${escapeAttrValue(r.item.id)}"]`,
          itemSelector: null,
          workFoldKey: null,
          workItemIds: [],
        };
      }
      if (r.item.turn_id === clean) {
        anyMsg ??= {
          rowIndex: i,
          rowKind: 'message',
          rowKey: r.item.id,
          selector: `[data-rt-msg="${escapeAttrValue(r.item.id)}"]`,
          itemSelector: null,
          workFoldKey: null,
          workItemIds: [],
        };
      }
    }
  }

  return anyWork ?? anyMsg;
}

/** Expand any folded work details on the target element, scroll it into view,
 *  mark it as focused (`data-turn-focused="true"`), and move keyboard focus to it. */
export function focusRuntimeTurnElement(
  streamEl: HTMLElement | null,
  target: RuntimeTurnFocusTarget,
): HTMLElement | null {
  if (!streamEl) return null;
  const prev = streamEl.querySelectorAll?.<HTMLElement>('[data-turn-focused="true"]');
  if (prev) {
    for (const node of prev) {
      delete node.dataset.turnFocused;
    }
  }
  const rowEl = streamEl.querySelector<HTMLElement>(target.selector);
  if (!rowEl) return null;
  if (target.rowKind === 'work') {
    const foldDetails = rowEl.querySelectorAll?.<HTMLDetailsElement>('details.rf, details.rt-earlier');
    if (foldDetails) {
      for (const d of foldDetails) {
        if (!d.open) d.open = true;
      }
    }
  }
  const el = (target.itemSelector ? rowEl.querySelector<HTMLElement>(target.itemSelector) : null) ?? rowEl;
  if (el.dataset) el.dataset.turnFocused = 'true';
  el.scrollIntoView?.({ block: 'center' });
  if (!el.hasAttribute?.('tabindex')) el.setAttribute?.('tabindex', '-1');
  el.focus?.({ preventScroll: true });
  return el;
}

/** Expand folded work state and center the timeline window for any message,
 *  work, approval, or edit item ID (shared by minimap decisions & plan jumps). */
export function applyRuntimeRowReveal(params: {
  rows: readonly TimelineRow[];
  targetId: string | null | undefined;
  rowChoices?: Map<string, boolean> | null;
  center: (rowIndex: number) => void;
  releaseBottom?: () => void;
}): RuntimeTurnFocusTarget | null {
  params.releaseBottom?.();
  const target = resolveRuntimeTurnFocusTarget(params.rows, params.targetId);
  if (!target) {
    params.center(-1);
    return null;
  }
  if (params.rowChoices) {
    if (target.workFoldKey) params.rowChoices.set(target.workFoldKey, true);
    for (const id of target.workItemIds) params.rowChoices.set(id, true);
  }
  params.center(target.rowIndex);
  return target;
}
