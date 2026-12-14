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
