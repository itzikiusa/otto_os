// Which agents and models a flow role can use: the person's installed agent
// providers that run as structured threads (a flow's workers are runtime
// threads) and each one's live model catalog (/meta). An unset role runs the
// default agent — resolved like the daemon does (workspace default → global
// default → claude → any) — on its FIRST (flagship) model, never a cheaper one.
import type { FlowRoleAssignment } from '../../../lib/api/types';
import { effortsForModel, formatEffortLabel, formatModelLabel, modelsForProvider } from '../../../lib/providerModels';
import { agentProviders, defaultAgentProvider, displayProvider, harnessLabel, isRuntimeProvider, providerReadiness } from '../../../lib/providers';
import { auth } from '../../../lib/stores/auth.svelte';
import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';

const usable = (p: string): boolean => isRuntimeProvider(p, auth.meta) && providerReadiness(p).available;

/** Installed, enabled structured agents (the saved one kept even when it went
 *  missing). Before /meta has loaded nothing is known yet: every registered agent. */
export function flowProviders(current?: string | null): string[] {
  const all = agentProviders();
  const ok = all.filter(usable);
  const list = ok.length > 0 ? ok : all;
  return current && !list.includes(current) ? [current, ...list] : list;
}

/** What an unset role runs on — the daemon's order (otto-flows executor `resolve`). */
export function flowDefaultProvider(): string {
  const wsDefault = ws.current?.settings?.default_provider;
  const order = [typeof wsDefault === 'string' ? wsDefault.trim() : '', (auth.meta?.default_provider ?? '').trim(), 'claude', ...agentProviders()];
  return order.find((p) => p && usable(p)) ?? defaultAgentProvider();
}

export function flowModels(provider: string): ReturnType<typeof modelsForProvider> {
  return modelsForProvider(provider, auth.meta);
}

/** The effort levels `provider`'s model takes (empty: it has no effort knob). */
export function flowEfforts(provider: string, model: string | null): string[] {
  return effortsForModel(provider, model, auth.meta);
}

export { formatEffortLabel as effortLabel };

/** An agent by name; one set up as another account of an agent says so:
 *  `Claude Code, account claude-work`. */
export function agentLabel(provider: string): string {
  const parent = displayProvider(provider, auth.meta);
  return parent === provider ? harnessLabel(provider) : `${harnessLabel(parent)}, account ${provider}`;
}

/** What a role runs on: `Claude · Claude Opus` (defaults resolved). */
export function roleLabel(a: FlowRoleAssignment | null | undefined): string {
  const provider = a?.provider || flowDefaultProvider();
  const model = a?.model || flowModels(provider)[0]?.id || null;
  const m = model ? formatModelLabel(provider, model, auth.meta) : null;
  const own = a?.account_id ? `account ${providerAccounts().find((x) => x.id === a.account_id)?.label ?? 'of another person'}` : null;
  return [agentLabel(provider), m, own].filter(Boolean).join(' · ');
}

/** A model id as people read it (`claude-opus-4-6` → `Claude Opus 4.6`). */
export function modelLabel(provider: string, model: string): string {
  return formatModelLabel(provider, model, auth.meta);
}

export { harnessLabel };
