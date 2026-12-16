// Resolve board links without loading the full Product store on the redirect route.
import { listArtifacts } from '../../lib/api/design';
import { syncErrorOf, type SceneHallCopy } from './mirrorSync';

/** Where the live sync lands a scene: polled this often, this many times
 *  (the sync runs ~1.5 s after the last change, so ~3 s covers a fresh one). */
const MIRROR_POLL_MS = 750;
const MIRROR_POLLS = 4;

/** The Hall artifact that mirrors a Canvas scene, or null when there is none
 *  yet. A 403/404 is a definite "no" (no Design Hall access / old daemon). */
async function sceneMirror(sceneId: string): Promise<SceneHallCopy | null | 'unavailable'> {
  try {
    const rows = await listArtifacts({ source_kind: 'canvas_scene', source_id: sceneId, include_archived: true, limit: 1 });
    const a = rows[0];
    return a ? { id: a.id, adopted: a.meta?.adopted === true, behind: syncErrorOf(a)?.reason ?? null } : null;
  } catch (e) {
    const status = (e as { status?: number }).status;
    return status === 403 || status === 404 || status === 405 ? 'unavailable' : null;
  }
}

/**
 * A Canvas scene's Hall copy (`source_kind=canvas_scene&source_id=<id>`). A
 * scene made a moment ago may not be mirrored yet, so this waits briefly for
 * the live sync (`polls` lookups). Null: still no copy — the daemon could not
 * make one (too large with its images, an image missing) or is slow.
 */
export async function findSceneHallCopy(sceneId: string, polls = MIRROR_POLLS): Promise<SceneHallCopy | null | 'unavailable'> {
  let hit: SceneHallCopy | null | 'unavailable' = null;
  for (let i = 0; i < polls; i++) {
    hit = await sceneMirror(sceneId);
    if (hit) return hit;
    if (i < polls - 1) await new Promise((r) => setTimeout(r, MIRROR_POLL_MS));
  }
  return hit;
}
