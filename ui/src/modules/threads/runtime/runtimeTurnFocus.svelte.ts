// Deep-link turn-focus controller for structured RuntimeThread views (OT-05.30).
// Consumes pending turn-focus requests (e.g. from SharedEdits), loads earlier
// history pages when needed, expands the work fold & timeline window range,
// and focuses the requested runtime turn DOM element.
import { tick } from 'svelte';
import {
  consumeTurnFocus,
  peekTurnFocus,
  subscribeTurnFocus,
  type TurnFocusRequest,
} from '../../../lib/turnFocus';
import type { RuntimeProjection } from './projection';
import type { TimelineRow } from './timeline';
import {
  focusRuntimeTurnElement,
  resolveRuntimeTurnFocusTarget,
  type RuntimeTurnFocusTarget,
} from './runtimeTurnFocus';

export interface RuntimeTurnFocusHost {
  readonly sessionId: string;
  readonly projection: Pick<RuntimeProjection, 'hasOlder'> | null;
  readonly rows: readonly TimelineRow[];
  readonly loadingOlder: boolean;
  readonly streamEl: HTMLElement | null;
  rowChoices?: () => Map<string, boolean>;
  reveal(rowIndex: number, target: RuntimeTurnFocusTarget): void;
  loadOlder(): void;
}

export function runtimeTurnFocus(host: RuntimeTurnFocusHost): {
  readonly focusedRowKey: string | null;
  clear(): void;
} {
  let focusedRowKey = $state<string | null>(null);
  let pendingReq = $state.raw<TurnFocusRequest | null>(null);
  let pagesTried = 0;
  let nonceTried = 0;

  $effect(() => {
    const sid = host.sessionId;
    focusedRowKey = null;
    pendingReq = sid ? peekTurnFocus(sid) : null;
    return subscribeTurnFocus((req) => {
      if (req.sessionId === sid) pendingReq = req;
    });
  });

  $effect(() => {
    const sid = host.sessionId;
    const req = pendingReq;
    const proj = host.projection;
    const rows = host.rows;
    const loadingOlder = host.loadingOlder;
    if (!sid || !req || req.sessionId !== sid || !proj) return;

    if (nonceTried !== req.nonce) {
      nonceTried = req.nonce;
      pagesTried = 0;
    }

    const target = resolveRuntimeTurnFocusTarget(rows, req.turnId);
    if (target) {
      consumeTurnFocus(sid, req.nonce);
      pendingReq = null;
      focusedRowKey = target.rowKey;
      const choices = host.rowChoices?.();
      if (choices) {
        if (target.workFoldKey) choices.set(target.workFoldKey, true);
        for (const id of target.workItemIds) choices.set(id, true);
      }
      host.reveal(target.rowIndex, target);
      void tick().then(() => {
        focusRuntimeTurnElement(host.streamEl, target);
      });
      return;
    }

    if (proj.hasOlder && !loadingOlder && pagesTried < 5) {
      pagesTried++;
      host.loadOlder();
      return;
    }

    if (!proj.hasOlder && !loadingOlder) {
      // Turn ID does not exist in this thread: consume and keep session-only fallback.
      consumeTurnFocus(sid, req.nonce);
      pendingReq = null;
    }
  });

  return {
    get focusedRowKey() { return focusedRowKey; },
    clear() { focusedRowKey = null; },
  };
}
