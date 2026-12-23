// Some pages follow an older event of their own beside `resource_changed`
// (`product_changed` from an agent run, `design_source_changed` from a canvas
// save…). `cueSource` turns those into cues of a resource kind, so ONE
// `syncResource` debounces them together and applies the same rules to all:
// caught up after a reconnect, held while the page or window is hidden.
//
//   useResourceSync({
//     kinds: ['product_story'],
//     source: cueSource({ product_changed: 'product_story' }),
//     refetch: () => product.syncOpen(),
//   });

import { appLive, type LiveEvent, type LiveSource } from './live';
import type { LiveResourceKind } from './api/types';

/** The kind an event stands for, or a function choosing it (null: not ours). */
export type CueRule = LiveResourceKind | ((ev: LiveEvent) => LiveResourceKind | null);

/** `source` with each event type in `rules` also delivered as an `updated`
 *  cue. Such a cue names no object: the events it stands for never say one was
 *  deleted, and the reader refetches either way. */
export function cueSource(rules: Record<string, CueRule>, source: LiveSource = appLive): LiveSource {
  return {
    on(types, fn) {
      const offs = [source.on(types, fn)];
      if (types.includes('resource_changed')) {
        offs.push(source.on(Object.keys(rules), (ev) => {
          const rule = rules[ev.type];
          const kind = typeof rule === 'function' ? rule(ev) : rule;
          if (!kind) return;
          fn({
            type: 'resource_changed',
            kind,
            op: 'updated',
            ...(typeof ev.workspace_id === 'string' ? { workspace_id: ev.workspace_id } : {}),
          });
        }));
      }
      return () => { for (const off of offs) off(); };
    },
    onResync: (fn) => source.onResync(fn),
    onConnection: (fn) => source.onConnection(fn),
    connected: () => source.connected(),
  };
}
