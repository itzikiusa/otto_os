// Reactive native-webview credential matching & login-form polling extracted
// from BrowserView.svelte so the view stays concise and workspace-contained.
import { untrack } from 'svelte';
import { pollWhileVisible } from '../../lib/poll';
import { ws } from '../../lib/stores/workspace.svelte';
import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
import * as browserApi from '../../lib/api/browser';
import type { BrowserCredential, BrowserTab } from '../../lib/api/types';
import { ctxMenu } from '../../lib/contextmenu.svelte';
import { fillAllowedForUrl, hostOf, matchDomain } from './autofill';
import { runLiveAutofill } from './autofillRunner';

export function useLiveCredentials(getActiveLive: () => BrowserTab | null) {
  let credentials: BrowserCredential[] = $state.raw([]);
  let hasLoginForm = $state(false);
  let filling = $state(false);

  $effect(() => {
    const id = ws.currentId;
    credentials = [];
    if (!id || !nativeBrowserAvailable) return;
    let aborted = false;
    void browserApi
      .listCredentials(id)
      .then((c) => {
        if (!aborted && ws.currentId === id) credentials = c;
      })
      .catch(() => {
        if (!aborted && ws.currentId === id) credentials = [];
      });
    return () => {
      aborted = true;
    };
  });

  const matchedCredentials = $derived.by(() => {
    const tab = getActiveLive();
    if (!tab) return [] as BrowserCredential[];
    const host = hostOf(tab.url);
    if (!host || !fillAllowedForUrl(tab.url)) return [] as BrowserCredential[];
    return credentials.filter((c) => matchDomain(host, c.domain));
  });
  const matchedCredential = $derived(matchedCredentials[0] ?? null);

  $effect(() => {
    if (!nativeBrowserAvailable) return;
    const cred = matchedCredential;
    const active = getActiveLive();
    if (!cred || !active) {
      hasLoginForm = false;
      return;
    }
    const id = active.id;
    let stopped = false;
    const check = async (): Promise<void> => {
      const raw = await nativeBrowser.eval(
        id,
        'window.__ottoOverlay && window.__ottoOverlay.hasLoginForm ? window.__ottoOverlay.hasLoginForm() : false',
      );
      if (!stopped) hasLoginForm = raw === 'true';
    };
    const p = pollWhileVisible(() => untrack(() => check()), { ms: 1000, maxBackoff: 4 });
    return () => {
      stopped = true;
      p.stop();
    };
  });

  const canAutofill = $derived(!!getActiveLive() && matchedCredentials.length > 0 && hasLoginForm);

  async function autofill(cred: BrowserCredential): Promise<void> {
    if (filling) return;
    filling = true;
    try {
      await runLiveAutofill(cred, getActiveLive);
    } finally {
      filling = false;
    }
  }

  function onAutofillClick(anchor: HTMLElement): void {
    if (matchedCredentials.length === 0 || filling) return;
    if (matchedCredentials.length === 1) {
      void autofill(matchedCredentials[0]);
      return;
    }
    ctxMenu.showAt(
      anchor,
      matchedCredentials.map((c) => ({
        label: `${c.username} (${c.domain})`,
        icon: 'key',
        action: () => void autofill(c),
      })),
    );
  }

  function reload(): void {
    const id = ws.currentId;
    if (!id) return;
    void browserApi
      .listCredentials(id)
      .then((c) => {
        if (ws.currentId === id) credentials = c;
      })
      .catch(() => {});
  }

  return {
    get matchedCredentials() {
      return matchedCredentials;
    },
    get matchedCredential() {
      return matchedCredential;
    },
    get canAutofill() {
      return canAutofill;
    },
    get filling() {
      return filling;
    },
    onAutofillClick,
    reload,
  };
}
