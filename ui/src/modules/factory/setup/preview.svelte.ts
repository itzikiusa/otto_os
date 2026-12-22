// "What would run now", kept in step with a form: asks the daemon's preview
// 250 ms after the last change; an older answer never replaces a newer one,
// and the last good answer stays on screen while the next one loads. With
// changes made for the item it also asks for the same item WITHOUT them:
// what each Reset returns to. A folder or a base branch that does not exist is
// `wrong`: named with its field, not as a failed question.
import { untrack } from 'svelte';
import { api } from '../../../lib/api/client';
import { previewFactoryItem } from '../../../lib/api/factory';
import type { FactoryPreview, FactoryPreviewReq } from '../../../lib/api/types';
import { latestOnly } from '../../../lib/latest';
import { loadErrorText } from '../../../lib/loadError';
import { folderGone, placeProblem, type PlaceProblem } from './placeCheck';

export interface PreviewState {
  readonly preview: FactoryPreview | null;
  /** The same item with nothing changed for it. */
  readonly base: FactoryPreview | null;
  readonly loading: boolean;
  readonly error: string | null;
  /** The folder or the base branch can't be used. */
  readonly wrong: PlaceProblem | null;
  /** After a refused create: whether the folder or the branch was why. */
  check(): Promise<boolean>;
  retry(): void;
}

/** Call during a component's init. `req` null = nothing to ask about yet;
 *  `folder` is the chosen place's own, looked at first. */
export function usePreview(workspaceId: () => string, req: () => FactoryPreviewReq | null, folder: () => string | null = () => null): PreviewState {
  let preview = $state.raw<FactoryPreview | null>(null);
  let base = $state.raw<FactoryPreview | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let wrong = $state.raw<PlaceProblem | null>(null);
  let again = $state(0);
  const loads = latestOnly();
  const key = $derived(JSON.stringify([workspaceId(), req()]));

  const missing = async (): Promise<PlaceProblem | null> => {
    const at = folder();
    return at ? folderGone(at, (url) => api.get(url)) : null;
  };

  $effect(() => {
    void again;
    void key;
    const [wid, r] = untrack(() => [workspaceId(), req()] as const);
    if (!r) {
      loading = false;
      return;
    }
    const t = loads.begin();
    loading = true;
    const timer = setTimeout(async () => {
      try {
        const { config, ...plain } = r;
        const own = !!config && Object.keys(config).length > 0;
        const gone = await missing();
        if (!t.current) return;
        if (gone) {
          wrong = gone;
          error = null;
          return;
        }
        const [p, b] = await Promise.all([previewFactoryItem(wid, r, t.signal), own ? previewFactoryItem(wid, plain, t.signal) : null]);
        if (!t.current) return;
        preview = p;
        base = b ?? p;
        error = null;
        wrong = null;
      } catch (e) {
        const why = t.current ? await placeProblem(r, (q) => previewFactoryItem(wid, q, t.signal)) : null;
        if (!t.current) return;
        wrong = why;
        error = why ? null : loadErrorText(e);
      } finally {
        if (t.current) loading = false;
      }
    }, 250);
    return () => {
      clearTimeout(timer);
      loads.cancel();
    };
  });

  return {
    get preview() { return preview; },
    get base() { return base; },
    get loading() { return loading; },
    get error() { return error; },
    get wrong() { return wrong; },
    async check() {
      const [wid, r] = [workspaceId(), req()];
      wrong = (await missing()) ?? (r ? await placeProblem(r, (q) => previewFactoryItem(wid, q)) : null);
      return !!wrong;
    },
    retry() { again += 1; },
  };
}
