// Port for the Browser module's view, for features that host it inside their
// own chrome (Threads' inspector tab). lib/ never imports modules/, and one
// feature never reaches into another, so the shell binds the loader at boot
// (shell/installShell.svelte.ts) and hosts load it through here.
import type { Component } from 'svelte';

export interface BrowserDraftTarget {
  threadId: string;
  title: string;
  workspaceId: string | null;
}

export interface BrowserAskDraftPayload {
  targetThreadId: string;
  targetWorkspaceId: string | null;
  url: string;
  title?: string;
  question: string;
  excerpt?: string;
  marks?: readonly { id?: string; selector?: string; excerpt?: string; text?: string; comment?: string }[];
  pageText?: string;
}

type BrowserViewModule = {
  default: Component<{
    embedded?: boolean;
    targetSessionId?: string | null;
    draftTarget?: BrowserDraftTarget | null;
    onattachdraft?: (payload: BrowserAskDraftPayload) => boolean;
  }>;
};
let loader: (() => Promise<BrowserViewModule>) | null = null;

export function registerBrowserView(load: () => Promise<BrowserViewModule>): void {
  loader = load;
}

export function loadBrowserView(): Promise<BrowserViewModule> {
  if (!loader) return Promise.reject(new Error('The browser isn’t available in this window'));
  return loader();
}
