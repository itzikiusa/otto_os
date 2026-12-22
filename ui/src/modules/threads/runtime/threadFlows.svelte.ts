// A running thread's flow shortcuts (its host's `factory` commands): the rows of
// the `/` popup's "Send to Factory" group, and the way there. Choosing one opens
// Factory's New work item with the draft; sending `/feat add x` asks first.
import { untrack } from 'svelte';
import type { ProviderCommand } from '../../../lib/api/types';
import type { RuntimeHostCommands } from '../../../lib/runtimeThreadPort';
import type { ComposerSlashCommand } from '../../../lib/slashActions';
import type { RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
import { assembleComposerMessage } from './composerContext';
import { flowRows, opensFlow } from './hostCommands';

interface Thread {
  id: () => string;
  draft: RuntimeComposerDraft;
  host: () => RuntimeHostCommands | undefined;
  /** The agent's own commands: one of the same name stays the agent's. */
  agent: () => readonly ProviderCommand[];
}

/** Call during the component's init. */
export function threadFlows({ id, draft, host, agent }: Thread) {
  const rows: readonly ComposerSlashCommand[] = $derived(flowRows(host()?.factory?.commands(id()) ?? [], agent()));
  $effect(() => {
    if (draft.text.startsWith('/')) untrack(() => host()?.factory?.load(id()));
  });
  return {
    get rows() { return rows; },
    opens: (text: string): boolean => opensFlow(text, rows),
    /** `ask`: it was sent as a message; `asTyped` sends it here after all. */
    async take(text: string, ask: boolean, asTyped?: () => void): Promise<void> {
      const to = await host()?.factory?.take(id(), { request: assembleComposerMessage(text, draft.context), attachments: draft.images }, ask);
      if (to === 'factory') draft.text = '';
      else if (to === 'thread') asTyped?.();
    },
  };
}
