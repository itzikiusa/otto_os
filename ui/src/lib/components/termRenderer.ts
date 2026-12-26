import type { Terminal } from '@xterm/xterm';

/** Escape hatch: `localStorage['otto.term.renderer'] = 'dom'` forces the
 *  DOM renderer everywhere (read once per load). */
export const FORCE_DOM_RENDERER = (() => {
  try {
    return globalThis.localStorage?.getItem('otto.term.renderer') === 'dom';
  } catch {
    return false;
  }
})();

// WebKit silently drops the oldest context above its per-window limit.
// Leave room for other canvases. With software rasterization, six streaming
// panes can instead starve the entire page. Use DOM while more than one pane is open.
export const MAX_WEBGL_TERMINALS = 8;

/** Unknown or private renderers retain the usual cap. */
export function gpuSlots(software: boolean | undefined, panes: number): number {
  return software && panes > 1 ? 0 : MAX_WEBGL_TERMINALS;
}

/** xterm adds its own WebGL canvas after the link overlay. Reuse that
 * context without creating another or keeping the device name. */
export function softwareRendering(root: HTMLElement | undefined): boolean {
  try {
    const gl = root?.querySelector<HTMLCanvasElement>('.xterm-screen > canvas:last-of-type')?.getContext('webgl2');
    const info = gl?.getExtension('WEBGL_debug_renderer_info');
    if (gl && info && /swiftshader|llvmpipe|softpipe|software rasterizer/i.test(gl.getParameter(info.UNMASKED_RENDERER_WEBGL))) return true;
  } catch {
    // Some webviews refuse the optional extension.
  }
  return false;
}

/** Dispose a WebGL addon and everything it holds. The addon (0.19) never stops
 *  its cursor-blink timer, so each disposed one stayed reachable for the life
 *  of the window with its canvases, glyph atlas, buffers and GL context: some
 *  3-5 MB here, and more in the GPU process, for every session switch. The
 *  context is also given back at once instead of at some later collection. */
export function disposeWebgl(addon: { dispose(): void }): void {
  const renderer = (addon as {
    _renderer?: { _gl?: Pick<WebGL2RenderingContext, 'getExtension'>; _cursorBlinkStateManager?: { dispose(): void } };
  })._renderer;
  try {
    renderer?._cursorBlinkStateManager?.dispose();
  } catch { /* private field moved */ }
  try {
    addon.dispose();
  } catch { /* already disposed */ }
  try {
    renderer?._gl?.getExtension('WEBGL_lose_context')?.loseContext();
  } catch { /* already lost */ }
}

// A web font finishing after fallback measurement can change both metrics
// and glyphs under the same atlas key. Never clearTextureAtlas() on just
// one renderer. xterm shares the texture but its cell coordinates are private.
export function watchTerminalFonts(current: () => Terminal | null, refit: () => void) {
  const fonts = globalThis.document?.fonts;
  if (!fonts?.addEventListener) return;
  const normalize = (name: string) => name.trim().toLowerCase().replace(/['"]/g, '');
  const loaded = (event: FontFaceSetLoadEvent) => {
    const term = current();
    const stack = term?.options.fontFamily?.split(',').map(normalize);
    if (!term || (event.fontfaces && !event.fontfaces.some(face => stack?.includes(normalize(face.family))))) return;
    try {
      const core = (term as unknown as { _core?: { _charSizeService?: { measure?: () => void } } })._core;
      core?._charSizeService?.measure?.();
    } catch { /* xterm private measurement hook unavailable */ }
    refit();
  };
  fonts.addEventListener('loadingdone', loaded);
  return () => fonts.removeEventListener('loadingdone', loaded);
}
