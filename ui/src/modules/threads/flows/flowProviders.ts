// Which agents and models a flow role can use: the person's installed agent
// providers and each one's live model catalog (/meta). An unset role runs the
// configured default agent on its FIRST (flagship) model — never a cheaper one.
import type { FlowRoleAssignment } from '../../../lib/api/types';
import { formatModelLabel, modelsForProvider } from '../../../lib/providerModels';
import { agentProviders, defaultAgentProvider, providerReadiness } from '../../../lib/providers';
import { auth } from '../../../lib/stores/auth.svelte';
import { harnessLabel } from '../threadsHelpers';

/** Installed agent providers (the saved one kept even when it went missing). */
export function flowProviders(current?: string | null): string[] {
  const list = agentProviders().filter((p) => providerReadiness(p).available);
  return current && !list.includes(current) ? [current, ...list] : list;
}

export function flowModels(provider: string): ReturnType<typeof modelsForProvider> {
  return modelsForProvider(provider, auth.meta);
}

/** What a role runs on: `Claude · Claude Opus` (defaults resolved). */
export function roleLabel(a: FlowRoleAssignment | null | undefined): string {
  const provider = a?.provider || defaultAgentProvider();
  const model = a?.model || flowModels(provider)[0]?.id || null;
  const m = model ? formatModelLabel(provider, model, auth.meta) : null;
  return m ? `${harnessLabel(provider)} · ${m}` : harnessLabel(provider);
}

/** A model id as people read it (`claude-opus-4-6` → `Claude Opus 4.6`). */
export function modelLabel(provider: string, model: string): string {
  return formatModelLabel(provider, model, auth.meta);
}

export { harnessLabel };
