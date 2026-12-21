// A view announces a display title, never its route or a callable command.
// Requests only ask that specific, still-mounted view to bring itself forward.
// Changing route, workspace or account replaces the instance and its channel.
import type { Command } from '../lib/commands.svelte.ts';
import { newId } from '../lib/id.ts';

type Location = {
  label: string;
  title: string;
  focus: () => Promise<void>;
};

export function windowLocations(options: Location & {
  user: string;
  workspace: string | null;
  side?: Location;
  offer: (commands: Command[]) => () => void;
  unavailable: () => void;
}) {
  const id = newId();
  const views = new Map<string, Location>([[id, options]]);
  if (options.side) views.set(newId(), options.side);
  const channel = new BroadcastChannel('otto.windows.' + JSON.stringify([options.user, options.workspace]));
  const peers = new Map<string, Command>();
  const pending = new Map<string, ReturnType<typeof setTimeout>>();
  let unregister: (() => void) | undefined;
  let closed = false;
  const send = (data: object, source = id) => {
    if (!closed) channel.postMessage({ ...data, id: source });
  };
  function publish() {
    unregister?.();
    unregister = options.offer([...peers.values()]);
  }
  function show(target: string) {
    if (closed || pending.has(target) || !peers.has(target)) return;
    pending.set(target, setTimeout(() => {
      pending.delete(target);
      peers.delete(target);
      publish();
      options.unavailable();
    }, 2500));
    send({ type: 'focus', target });
  }
  channel.onmessage = ({ data }) => {
    if (!data || typeof data.id !== 'string' || !/^[a-f0-9-]{36}$/.test(data.id)) return;
    switch (data.type) {
      case 'query':
        for (const [source, view] of views) {
          send({ type: 'offer', target: data.id, title: view.title.slice(0, 256), label: view.label.slice(0, 100) }, source);
        }
        break;
      case 'offer':
        if (data.target !== id || typeof data.title !== 'string' || typeof data.label !== 'string' || peers.size >= 48) return;
        peers.set(data.id, {
          id: 'window.' + data.id, group: 'Window', detail: data.label.slice(0, 100),
          title: 'Show ' + data.title.slice(0, 256), keywords: 'open document locate focus window ' + data.label.slice(0, 100),
          run: () => show(data.id),
        });
        publish();
        break;
      case 'focus':
        void views.get(data.target)?.focus().then(() => send({ type: 'focused', target: data.id }, data.target), () => {});
        break;
      case 'focused':
        if (data.target === id) {
          clearTimeout(pending.get(data.id));
          pending.delete(data.id);
        }
        break;
      case 'gone':
        if (peers.delete(data.id)) publish();
    }
  };
  function refresh() {
    peers.clear();
    publish();
    send({ type: 'query' });
  }
  function stop() {
    for (const source of views.keys()) send({ type: 'gone' }, source);
    closed = true;
    pending.forEach(timer => clearTimeout(timer));
    unregister?.();
    channel.close();
  }
  return { refresh, stop };
}
