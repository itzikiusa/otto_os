// Menu-bar (tray) glyph status driven from the primary app window so the
// hidden tray popover WebView does not need to be spawned at boot. The desktop
// shell's `tray_set_status` Tauri command (apps/desktop/src-tauri/src/tray.rs)
// honours only the primary app window (single writer, like `set_badge_count`),
// so secondary windows may call this freely; outside Tauri it is a no-op.
// Kept free of Svelte imports so node:test can cover count derivation and
// debouncing directly (unit/trayStatus.test.ts).

import type { Notice } from './api/types';

export interface TrayStatusCounts {
  running: number;
  needsYou: number;
}

export type TrayStatusSink = (running: number, needsYou: number) => void | Promise<void>;

type TrayNotice = Pick<Notice, 'read' | 'kind' | 'severity' | 'source_key'> & Partial<Pick<Notice, 'id' | 'created_at'>>;

/** A reconnect can replay a wait with another notice ID. Share the
 *  newest revision between the popover and the menu glyph. Other alerts
 *  are independent even when they have the same title or source. */
export function trayNotices<T extends TrayNotice>(input: readonly T[]): T[] {
  const rows = new Map<string | number, T>();
  for (const n of input) {
    const key = n.kind === 'session' && /^session:.+:waiting$/.test(n.source_key ?? '')
      ? n.source_key!
      : n.id ? 'notice:' + n.id : rows.size;
    const prev = rows.get(key);
    if (!prev || (Date.parse(n.created_at ?? '') || 0) > (Date.parse(prev.created_at ?? '') || 0)) {
      rows.set(key, n);
    }
  }
  return [...rows.values()];
}

/** Tauri sink: lazily imports the invoke bridge; failures are swallowed (an
 *  older shell or plain browser must never break the page). */
export const tauriTrayStatusSink: TrayStatusSink = async (running, needsYou) => {
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('tray_set_status', { running, needsYou });
  } catch {
    /* not the desktop shell, or an older one */
  }
};

/**
 * Derive the menu-bar icon counts from the primary window's live stores:
 *  - `running`: foreground working sessions + working threads;
 *  - `needsYou`: pending MCP approvals + unread `:waiting` session notices +
 *    unread non-info alert notices (matching TrayPage.svelte's Needs you list).
 */
export function trayStatusCounts(input: {
  running: number;
  notices: readonly TrayNotice[];
  approvalsCount: number;
}): TrayStatusCounts {
  let noticeNeeds = 0;
  for (const n of trayNotices(input.notices)) {
    if (n.read) continue;
    const isWaiting = n.kind === 'session' && (n.source_key ?? '').endsWith(':waiting');
    if (isWaiting || n.severity !== 'info') noticeNeeds += 1;
  }
  return {
    running: Math.max(0, Math.floor(input.running)),
    needsYou: Math.max(0, Math.floor(input.approvalsCount)) + noticeNeeds,
  };
}

/**
 * A debounced, deduplicating tray-status writer: bursts of store updates
 * collapse into one write `delayMs` later, and a write only happens when
 * `(running, needsYou)` differs from the last pair SENT. `flush(r, n)` writes
 * immediately (sign-out / teardown → 0, 0).
 */
export function trayStatusWriter(sink: TrayStatusSink, delayMs = 250) {
  let sentRunning: number | null = null;
  let sentNeedsYou: number | null = null;
  let pending: TrayStatusCounts | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const clamp = (n: number) => Math.max(0, Math.floor(n));
  const write = (r: number, n: number) => {
    if (r === sentRunning && n === sentNeedsYou) return;
    sentRunning = r;
    sentNeedsYou = n;
    void sink(r, n);
  };
  return {
    set(running: number, needsYou: number): void {
      pending = { running: clamp(running), needsYou: clamp(needsYou) };
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        if (pending !== null) write(pending.running, pending.needsYou);
        pending = null;
      }, delayMs);
    },
    flush(running: number, needsYou: number): void {
      if (timer) clearTimeout(timer);
      timer = null;
      pending = null;
      write(clamp(running), clamp(needsYou));
    },
  };
}
