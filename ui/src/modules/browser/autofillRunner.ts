import { safeJsonParse } from '../../lib/safeJson.ts';
// Browser live-tab autofill & overlay-drain runners extracted from BrowserView
// so the main view stays below its LOC ratchet and cleanly separated.
import * as browserApi from '../../lib/api/browser';
import type { BrowserCredential, BrowserTab } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
import { browser } from '../../lib/stores/browser.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { buildFillScript, fillResult, fillTargetOk } from './autofill';
import overlaySrc from './overlay.js?raw';

export async function injectLiveOverlay(id: string, restorePicking: boolean): Promise<void> {
  if (!nativeBrowserAvailable) return;
  await nativeBrowser.eval(id, overlaySrc);
  if (restorePicking) {
    void nativeBrowser.eval(id, 'window.__ottoOverlay && window.__ottoOverlay.setPicking(true)');
  }
}

export async function runLiveAutofill(
  cred: BrowserCredential,
  getActiveLive: () => BrowserTab | null,
): Promise<void> {
  const tab = getActiveLive();
  if (!tab || !cred) return;
  const ok = await confirmer.ask(
    `Fill the saved credentials for "${cred.username}" on ${cred.domain} into this page? Nothing is submitted automatically — review it before you sign in.`,
    { title: 'Autofill credentials', confirmLabel: 'Fill', danger: false },
  );
  if (!ok) return;
  try {
    // Reveal is Edit-gated and returns the plaintext password ONLY to this
    // call — never stored beyond this local scope or logged.
    const { password } = await browserApi.revealCredential(cred.id);
    // Re-check AFTER both awaits (S18-04): the tab may have redirected meanwhile.
    const now = getActiveLive();
    if (now?.id !== tab.id || !fillTargetOk(now.url, cred.domain)) {
      toasts.warn('Not filled', `This tab left ${cred.domain} — nothing was filled.`);
      return;
    }
    const js = buildFillScript(cred.domain, cred.username, password);
    const outcome = fillResult(await nativeBrowser.eval(tab.id, js));
    if (outcome === 'origin-changed') {
      toasts.warn('Not filled', `This tab left ${cred.domain} — nothing was filled.`);
    } else if (outcome === 'no-password-field') {
      toasts.warn('Nothing to fill', 'The page no longer has a password field.');
    } else {
      toasts.success('Autofilled', `${cred.username} · ${cred.domain} — review before submitting`);
    }
  } catch (e) {
    toastError('Couldn’t fill the login', e);
  }
}

import { saveAnnotationFrameMeta } from './annotationTools';

export interface LiveSelectorMatchStat {
  count: number;
  previews: string[];
  firstTag: string | null;
  firstText: string | null;
}

export interface DrainedOverlayPick {
  selector: string;
  outerHtml: string;
  text: string;
  inFrame?: boolean;
  inaccessibleFrame?: boolean;
  frameUrl?: string;
  frameName?: string;
}

export interface OverlayDrainResult {
  url: string;
  matches: Record<string, LiveSelectorMatchStat>;
}

export async function drainOverlayTick(id: string, url: string): Promise<OverlayDrainResult | null> {
  const highlights = browser.annotations
    .filter((a) => a.url === url)
    .map((a) => ({ selector: a.selector, color: a.color || 'yellow' }));
  const arg = JSON.stringify(JSON.stringify(highlights));
  const raw = await nativeBrowser.eval(
    id,
    `window.__ottoOverlay && (window.__ottoOverlay.tickWithStats ? window.__ottoOverlay.tickWithStats(${arg}) : { url: location.href, picks: window.__ottoOverlay.tick(${arg}), matches: {} })`,
  );
  if (!raw) return null;
  let drained: DrainedOverlayPick[] = [];
  let matches: Record<string, LiveSelectorMatchStat> = {};
  let observedUrl = url;
  try {
    const parsed: unknown = safeJsonParse<unknown>(raw, null);
    if (Array.isArray(parsed)) {
      drained = parsed as DrainedOverlayPick[];
    } else if (parsed && typeof parsed === 'object') {
      const obj = parsed as {
        url?: string;
        picks?: DrainedOverlayPick[];
        matches?: Record<string, LiveSelectorMatchStat>;
      };
      if (typeof obj.url === 'string' && obj.url) observedUrl = obj.url;
      if (Array.isArray(obj.picks)) drained = obj.picks;
      if (obj.matches && typeof obj.matches === 'object') matches = obj.matches;
    } else {
      return null;
    }
  } catch {
    return null;
  }
  for (const m of drained) {
    if (m.inaccessibleFrame) {
      const frameHint = m.frameUrl || m.frameName || 'cross-origin iframe';
      toasts.warn(
        'Cross-origin frame cannot be inspected inside',
        `Saved frame reference for ${frameHint} — browser security blocks reading elements inside cross-origin frames.`,
      );
    }
    try {
      const created = await browser.createAnnotation({
        url,
        selector: m.selector,
        excerpt: (m.outerHtml || '').slice(0, 2000),
        text: (m.text || (m.inaccessibleFrame ? `Cross-origin frame (${m.frameUrl || m.frameName || 'iframe'})` : '')).slice(0, 2000),
        comment: '',
      });
      if (created && (m.inFrame || m.frameUrl || m.frameName || m.inaccessibleFrame)) {
        saveAnnotationFrameMeta(created.workspace_id, created.id, {
          frameUrl: m.frameUrl,
          frameName: m.frameName,
          inaccessible: m.inaccessibleFrame,
        });
      }
    } catch (e) {
      toastError('Couldn’t save mark', e);
    }
  }
  return { url: observedUrl, matches };
}
