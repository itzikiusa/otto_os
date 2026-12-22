// "Send to Factory" from a composer: the draft's text, attachments and folder
// open Factory's New work item dialog, where nothing starts until the person
// creates it. A flow's slash shortcut (`/feat …`) picks that flow there; the
// `/` popup lists the shortcuts, so they can be found.
import { listFlowPresets } from '../../lib/api/thread-flows';
import { confirmer } from '../../lib/confirm.svelte';
import { appLive } from '../../lib/live';
import { router } from '../../lib/router.svelte';
import { parseInteractiveSlashInput, type ComposerSlashCommand } from '../../lib/slashActions';
import { factoryDraft, type FactoryDraft } from '../../lib/stores/factoryDraft.svelte';

export interface FlowShortcut {
  /** `/feat` */
  token: string;
  flowId: string;
  name: string;
  description: string;
}

/** The leading `/word` of a draft, else null. */
const tokenOf = (text: string): string | null => /^\s*(\/[\w-]+)(?=\s|$)/.exec(text)?.[1].toLowerCase() ?? null;

/** One list per workspace, shared by every composer and read again when a flow changes. */
class FlowShortcuts {
  private held = $state.raw<{ workspaceId: string; flows: FlowShortcut[]; commands: ComposerSlashCommand[] } | null>(null);
  private reading: { workspaceId: string; flows: Promise<FlowShortcut[]> } | null = null;

  /** The rows of the `/` popup; [] until `load` answered. */
  commands(workspaceId: string | null | undefined): ComposerSlashCommand[] {
    return this.held && this.held.workspaceId === workspaceId ? this.held.commands : [];
  }

  /** The flow whose shortcut opens the text (`/feat add x`), as far as the list is known. */
  match(text: string, workspaceId: string | null | undefined): FlowShortcut | null {
    const token = tokenOf(text);
    return (token && this.held?.workspaceId === workspaceId && this.held?.flows.find((f) => f.token === token)) || null;
  }

  /** The workspace's flows with a slash shortcut; a failed load is retried on the next ask. */
  load(workspaceId: string): Promise<FlowShortcut[]> {
    if (this.reading?.workspaceId === workspaceId) return this.reading.flows;
    const entry = { workspaceId, flows: listFlowPresets(workspaceId).then(({ presets }) => {
      const flows = new Map<string, FlowShortcut>();
      // A workspace's own flow wins over a shared one with the same shortcut; Otto's own commands win over both.
      for (const p of [...presets].sort((a, b) => Number(a.workspace_id == null) - Number(b.workspace_id == null))) {
        const token = p.shortcut?.trim().toLowerCase() ?? '';
        if (tokenOf(token) !== token || flows.has(token) || parseInteractiveSlashInput(token)) continue;
        flows.set(token, { token, flowId: p.id, name: p.name, description: p.description ?? '' });
      }
      const list = [...flows.values()];
      if (this.reading === entry) {
        this.held = { workspaceId, flows: list, commands: list.map((f): ComposerSlashCommand => ({
          name: f.token.slice(1), description: f.description ? `${f.name} · ${f.description}` : f.name, source: 'flow', group: 'Send to Factory',
        })) };
      }
      return list;
    }) };
    this.reading = entry;
    entry.flows.catch(() => { if (this.reading === entry) this.reading = null; });
    return entry.flows;
  }

  /** A flow was added, edited or deleted (here, in Factory, on another device). */
  changed(): void {
    const workspaceId = this.reading?.workspaceId;
    this.reading = null;
    if (workspaceId) void this.load(workspaceId).catch(() => {});
  }
}

export const flowShortcuts = new FlowShortcuts();
appLive.on(['resource_changed'], (ev) => { if (ev.kind === 'thread_flow_preset') flowShortcuts.changed(); });
appLive.onResync(() => flowShortcuts.changed());

/** The flow whose shortcut opens the text, asking the daemon when needed. */
export async function flowOfDraft(text: string, workspaceId: string): Promise<FlowShortcut | null> {
  const token = tokenOf(text);
  if (!token) return null;
  const flows = await flowShortcuts.load(workspaceId).catch(() => []);
  return flows.find((f) => f.token === token) ?? null;
}

/** A message that opens with a flow's shortcut: to Factory, or as typed? null = neither. */
export async function askFactory(flow: FlowShortcut, thread: { label: string; message: string }): Promise<'factory' | 'thread' | null> {
  const { value } = await confirmer.choose(`${flow.token} runs the ${flow.name} flow, which lives in Factory now. ${thread.message}`, {
    title: `Send to Factory with ${flow.name}?`,
    options: [{ label: thread.label, value: 'thread', kind: 'normal' }, { label: 'Send to Factory', value: 'factory', kind: 'primary' }],
  });
  return value === 'factory' || value === 'thread' ? value : null;
}

export function sendToFactory(draft: Omit<FactoryDraft, 'flow_id'>, flow: FlowShortcut | null): void {
  factoryDraft.value = {
    ...draft,
    request: flow ? draft.request.trimStart().slice(flow.token.length).trim() : draft.request,
    ...(flow ? { flow_id: flow.flowId } : {}),
  };
  router.go('factory?new=1');
}
