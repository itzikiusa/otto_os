// The person may be writing for the next provider while the previous one
// is still answering. Never reuse that process's options for a handoff.
import type { ProviderSession, RuntimeSession } from '../../../lib/api/types';
import { capsOf, runtimeBaselineCaps, takesFile, type TakesCaps } from '../../../lib/providerRegistry.ts';
import type { ComposerSlashCommand } from '../../../lib/slashActions';

/** A late report from the old account must not describe the new agent. */
export function sameAgent(
  provider: string,
  process: ProviderSession | null | undefined,
  session: RuntimeSession | null | undefined,
): process is ProviderSession {
  return !!process && (!process.provider || (process.provider_slug || process.provider) === provider) &&
    (process.account_id === undefined || (process.account_id ?? '') === (session?.meta?.account_id ?? ''));
}

export function targetCaps(
  provider: string,
  switched: boolean,
  process: ProviderSession | null | undefined,
  session: RuntimeSession | null | undefined,
  meta: Parameters<typeof runtimeBaselineCaps>[1],
): TakesCaps {
  const baseline = runtimeBaselineCaps(provider, meta);
  if (switched) return capsOf(null, baseline);
  const live = sameAgent(provider, process, session);
  return capsOf((live ? process.capabilities : undefined) ?? session?.capabilities, baseline);
}

/** Keep the draft and require an explicit choice. A switch must never
 *  send a Plan request as a write-capable task, or silently omit a file. */
export function sendBlock(
  agent: string,
  caps: TakesCaps,
  plan: boolean,
  attachments: readonly { name: string; mime: string }[],
): string | null {
  if (plan && !caps.plan) return `${agent} doesn’t support Plan mode. Choose another agent or leave Plan.`;
  const file = attachments.find((f) => !takesFile(caps, { type: f.mime }));
  return file ? `${agent} can’t take ${file.name || 'this file'}. Choose another agent or remove the attachment.` : null;
}

/** A runtime's execution mode and tool permissions are separate. None of
 *  these commands may silently grant broader file or command access. */
export function runtimeModeCommands(
  commands: readonly ComposerSlashCommand[],
  plan: boolean,
  access: boolean,
): ComposerSlashCommand[] {
  return commands.flatMap((c) => {
    if (c.name === 'plan') return plan ? [c] : [];
    if (c.name === 'code') return plan ? [{ ...c, description: 'Leave Plan and keep the same tool permissions' }] : [];
    if (c.name === 'mode' || c.name === 'permissions') {
      return access ? [{ ...c, description: 'Choose when the agent asks permission for tools' }] : [];
    }
    return [c];
  });
}
