// Deep-link turn-focus controller for ConversationView (OT-05.30).
// Consumes pending turn-focus requests (e.g. from SharedEdits), loads earlier
// transcript pages when needed, unfolds work steps, and focuses the turn DOM row.
import { tick } from 'svelte';
import type { Conversation } from '../../../lib/stores/transcript.svelte';
import type { RenderItem } from './format';
import {
  consumeTurnFocus,
  peekTurnFocus,
  resolveTurnFocusTarget,
  subscribeTurnFocus,
  type TurnFocusRequest,
} from '../turnFocus';

export interface ConversationTurnFocusHost {
  readonly sessionId: string;
  readonly conv: Conversation;
  readonly listEl: HTMLDivElement | null;
  allGroups(): RenderItem[];
  reveal(turnIndex: number, renderId: string): void;
  release(): void;
  loadEarlier(): void;
}

function focusTurnElement(listEl: HTMLDivElement | null, renderId: string): void {
  const el = listEl?.querySelector<HTMLElement>(`[data-turn-id="${CSS.escape(renderId)}"]`);
  if (!el) return;
  el.scrollIntoView({ block: 'center' });
  if (!el.hasAttribute('tabindex')) el.setAttribute('tabindex', '-1');
  el.focus({ preventScroll: true });
}

export function conversationTurnFocus(host: ConversationTurnFocusHost): {
  readonly focusedId: string | null;
  clear(): void;
} {
  let focusedId = $state<string | null>(null);
  let pendingReq = $state.raw<TurnFocusRequest | null>(null);
  let pagesTried = 0;
  let nonceTried = 0;

  $effect(() => {
    const sid = host.sessionId;
    focusedId = null;
    pendingReq = sid ? peekTurnFocus(sid) : null;
    return subscribeTurnFocus((req) => {
      if (req.sessionId === sid) pendingReq = req;
    });
  });

  $effect(() => {
    const sid = host.sessionId;
    const req = pendingReq;
    const conv = host.conv;
    const turns = conv.turns;
    const meta = conv.transcript;
    const isLoading = conv.loading;
    const isLoadingEarlier = conv.loadingEarlier;
    if (!sid || !req || req.sessionId !== sid) return;
    if (nonceTried !== req.nonce) {
      nonceTried = req.nonce;
      pagesTried = 0;
    }
    const target = resolveTurnFocusTarget(turns, host.allGroups(), req.turnId);
    if (target) {
      consumeTurnFocus(sid, req.nonce);
      pendingReq = null;
      focusedId = target.renderId;
      host.reveal(target.turnIndex, target.renderId);
      void tick().then(() => {
        focusTurnElement(host.listEl, target.renderId);
        host.release();
      });
      return;
    }
    if (meta?.has_earlier && !isLoading && !isLoadingEarlier && pagesTried < 5) {
      pagesTried++;
      host.loadEarlier();
      return;
    }
    if (meta && !isLoading && !meta.has_earlier) {
      consumeTurnFocus(sid, req.nonce);
      pendingReq = null;
    }
  });

  return {
    get focusedId() { return focusedId; },
    clear() { focusedId = null; },
  };
}
