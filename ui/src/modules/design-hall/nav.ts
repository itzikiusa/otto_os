// Design Hall navigation helpers — the few places the Hall hands off to other
// modules (Product story → Design tab, a session) and the one door other
// modules use to open a Canvas scene, which now lives in the Hall as a mirror.

import { router } from '../../lib/router.svelte';
import { routeAllowed } from '../../lib/sidebar';
import { auth } from '../../lib/stores/auth.svelte';
import { findSceneHallCopy } from './sceneMirror';
export { findSceneHallCopy };
import type { DesignArtifact } from '../../lib/api/types';
import { opensInHall, syncErrorOf } from './mirrorSync';

export function openArtifact(id: string): void {
  router.go(`design/a/${encodeURIComponent(id)}`);
}

/** Open a product story on its Design tab (the story's designs grid). */
export function openStoryInProduct(storyId: string): void {
  // Preserve a saved link even if the optional plugin is off. The route
  // gate checks activation and access before loading any story code.
  router.go(`product/${encodeURIComponent(storyId)}/designs`);
}

export function canOpenProduct(): boolean {
  return routeAllowed('product', (f) => auth.can(f, 'view'));
}

/** The old Canvas editor on one board (`#/canvas/<id>/editor`, CanvasRedirect). */
export function canvasEditorRoute(sceneId: string): string {
  return `canvas/${encodeURIComponent(sceneId)}/editor`;
}

/**
 * Open a Canvas scene where it lives now: its Design Hall copy — unless there
 * is none (it never reached the Hall) or the copy is a mirror that is behind
 * the board (`meta.sync_error`); then the board opens in the kept Canvas
 * editor, which says why. Never a dead end. `replace` swaps the current
 * history entry.
 */
export async function openSceneInHall(sceneId: string, opts: { replace?: boolean } = {}): Promise<void> {
  const go = (path: string) => (opts.replace ? router.replace(path) : router.go(path));
  const copy = await findSceneHallCopy(sceneId);
  go(opensInHall(copy) ? `design/a/${encodeURIComponent(copy.id)}` : canvasEditorRoute(sceneId));
}

/** Where an imported artifact's original lives, if it can be opened. A Canvas
 *  scene's mirror IS where it opens, so it only has an origin when the copy is
 *  behind the board (`meta.sync_error`): then the board opens in the Canvas
 *  editor. A story attachment opens on its story. */
export function originOf(a: DesignArtifact): { label: string; open: () => void } | null {
  if (a.source_kind === 'canvas_scene' && a.source_id && syncErrorOf(a)) {
    const sceneId = a.source_id;
    return { label: 'Open the board', open: () => router.go(canvasEditorRoute(sceneId)) };
  }
  if (a.source_kind === 'product_attachment' && canOpenProduct()) {
    const imported = (a.meta?.imported_from ?? {}) as Record<string, unknown>;
    const storyId = typeof imported.story_id === 'string' ? imported.story_id : null;
    if (storyId) return { label: 'Open in Product', open: () => openStoryInProduct(storyId) };
  }
  return null;
}
