// "What would run now", kept in step with a form: asks the daemon's preview
// 250 ms after the last change; an older answer never replaces a newer one,
// and the last good answer stays on screen while the next one loads. With
// changes made for the item it also asks for the same item WITHOUT them:
// what each Reset returns to.
import { untrack } from 'svelte';
import { previewFactoryItem } from '../../../lib/api/factory';
import type { FactoryPreview, FactoryPreviewReq } from '../../../lib/api/types';
import { latestOnly } from '../../../lib/latest';
import { loadErrorText } from '../../../lib/loadError';

export interface PreviewState {
  readonly preview: FactoryPreview | null;
  /** The same item with nothing changed for it. */
  readonly base: FactoryPreview | null;
  readonly loading: boolean;
  readonly error: string | null;
  retry(): void;
}

/** Call during a component's init. `req` null = nothing to ask about yet. */
export function usePreview(workspaceId: () => string, req: () => FactoryPreviewReq | null): PreviewState {
  let preview = $state.raw<FactoryPreview | null>(null);
  let base = $state.raw<FactoryPreview | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let again = $state(0);
  const loads = latestOnly();
  const key = $derived(JSON.stringify([workspaceId(), req()]));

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
        const [p, b] = await Promise.all([previewFactoryItem(wid, r, t.signal), own ? previewFactoryItem(wid, plain, t.signal) : null]);
        if (!t.current) return;
        preview = p;
        base = b ?? p;
        error = null;
      } catch (e) {
        if (t.current) error = loadErrorText(e);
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
    retry() { again += 1; },
  };
}
