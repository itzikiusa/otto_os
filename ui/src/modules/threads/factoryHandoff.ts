// "Send to Factory" on the new-thread stage: the draft's text, attachments
// and folder open Factory's New work item dialog, where nothing starts until
// the person creates it. A flow's old slash shortcut (`/feat …`) picks that
// flow there. Loaded on demand (NewThreadStage).
import { listFlowPresets } from '../../lib/api/thread-flows';
import { appLive } from '../../lib/live';
import { router } from '../../lib/router.svelte';
import { factoryDraft, type FactoryDraft } from '../../lib/stores/factoryDraft.svelte';

export interface FlowShortcut {
  /** `/feat` */
  token: string;
  flowId: string;
  name: string;
}

let loaded: { workspaceId: string; flows: Promise<FlowShortcut[]> } | null = null;
// A flow added, edited or deleted (here, in Factory or on another device), or a
// gap in the event socket: the next ask reads the list again.
appLive.on(['resource_changed'], (ev) => { if (ev.kind === 'thread_flow_preset') loaded = null; });
appLive.onResync(() => { loaded = null; });

/** The workspace's flows with a slash shortcut; a failed load is retried on the next ask. */
export function flowShortcuts(workspaceId: string): Promise<FlowShortcut[]> {
  if (loaded?.workspaceId === workspaceId) return loaded.flows;
  const entry = {
    workspaceId,
    flows: listFlowPresets(workspaceId).then(({ presets }) =>
      // A workspace's own flow wins over a shared one with the same shortcut.
      [...presets].sort((a, b) => Number(a.workspace_id == null) - Number(b.workspace_id == null)).flatMap((p) => {
        const token = p.shortcut?.trim().toLowerCase();
        return token?.startsWith('/') ? [{ token, flowId: p.id, name: p.name }] : [];
      })),
  };
  loaded = entry;
  entry.flows.catch(() => { if (loaded === entry) loaded = null; });
  return entry.flows;
}

/** The flow whose shortcut opens the text (`/feat add x`), else null. */
export async function flowOfDraft(text: string, workspaceId: string): Promise<FlowShortcut | null> {
  const token = /^\s*(\/[\w-]+)(?=\s|$)/.exec(text)?.[1].toLowerCase();
  if (!token) return null;
  const flows = await flowShortcuts(workspaceId).catch(() => []);
  return flows.find((f) => f.token === token) ?? null;
}

export function sendToFactory(draft: Omit<FactoryDraft, 'flow_id'>, flow: FlowShortcut | null): void {
  factoryDraft.value = {
    ...draft,
    request: flow ? draft.request.trimStart().slice(flow.token.length).trim() : draft.request,
    ...(flow ? { flow_id: flow.flowId } : {}),
  };
  router.go('factory?new=1');
}
