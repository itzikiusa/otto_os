/** Runs a page's own scripts inside a sandboxed preview frame:
 *  `<iframe sandbox="allow-scripts" use:isolatedPage={{ page }}>`.
 *
 *  Not `srcdoc`: such a frame inherits the app's Content-Security-Policy, which
 *  allows only Otto's own scripts, so a page's inline scripts never run in the
 *  real app (they do on the Vite dev server, which sends no policy). The preview
 *  asset has a policy of its own: inline scripts, no network, an opaque origin.
 *  The page is handed over once, through a private port; it never enters a URL
 *  or storage. Key the frame on the page: new text needs a new frame. */
export interface IsolatedPage {
  page: string;
  /** The preview didn't start. By default the frame itself says so. */
  onfail?: () => void;
}

const START_MS = 12_000;
const FAILED = '<!doctype html><meta name="color-scheme" content="light"><p style="font:14px system-ui;padding:16px">The preview didn’t start. Reopen the file to try again.</p>';

export function isolatedPage(node: HTMLIFrameElement, { page, onfail }: IsolatedPage): { destroy: () => void } {
  const key = crypto.getRandomValues(new Uint32Array(4)).join('-');
  const timeout = setTimeout(() => {
    dispose();
    if (onfail) onfail();
    else node.srcdoc = FAILED;
  }, START_MS);
  function dispose(): void {
    clearTimeout(timeout);
    window.removeEventListener('message', receive);
  }
  function receive(e: MessageEvent): void {
    if (e.source !== node.contentWindow || e.origin !== 'null' || e.data?.previewReady !== key || !e.ports[0]) return;
    dispose();
    e.ports[0].postMessage(page);
    e.ports[0].close();
  }
  window.addEventListener('message', receive);
  const origin = location.protocol === 'tauri:' ? 'otto-preview://localhost' : '';
  node.src = `${origin}/file-preview.html#${key}`;
  return { destroy: dispose };
}
