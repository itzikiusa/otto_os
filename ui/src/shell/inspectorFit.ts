import { PANE_MIN_PX } from '../lib/sidePane.ts';
import { RIGHT_MIN, RIGHT_MAX } from '../lib/workspaceLooks.ts';

const editors = new Set(['ide', 'git', 'threads', 'api', 'database', 'vault']);

export function inspectorFit(page: string, width: number, compact: boolean, split: boolean) {
  const minimum = editors.has(page) ? 520 : PANE_MIN_PX;
  return {
    overlay: compact || (width > 0 && width < minimum + RIGHT_MIN),
    maxWidth: Math.max(RIGHT_MIN, Math.min(RIGHT_MAX, width - minimum, split ? Math.floor(width * 0.6) : RIGHT_MAX)),
  };
}

/** A reader deliberately opened over the editor survives resizes. On the
 * first transition from inline to overlay, the editor keeps the space. */
export function preserveReader(previous: string | undefined, route: string, wasOverlay: boolean, overlay: boolean) {
  return previous === route && wasOverlay && overlay;
}
