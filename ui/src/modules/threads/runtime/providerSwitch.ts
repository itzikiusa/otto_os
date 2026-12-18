// "Continue with another provider": the thread's next message runs on
// another provider, handed the history (daemon runtime/fresh.rs, handoff.rs;
// after T3 Code's provider switch, MIT, Copyright (c) 2026 T3 Tools Inc.,
// apps/web/src/components/chat/V2LifecycleRow.tsx). Arming changes nothing
// until a message is accepted. Pure (unit/runtimeProviderSwitch.test.ts).
import type { ContextHandoff, RuntimeDraftContent } from '../../../lib/api/types.ts';
import { harnessLabel } from '../../../lib/providerRegistry.ts';

/** The picker's providers: the thread's own first, then every other one a
 *  thread can run on now (`switchable`: a structured, installed provider). */
export function switchTargets(home: string, all: readonly string[], switchable: (p: string) => boolean): string[] {
  return [home, ...all.filter((p) => p !== home && switchable(p))];
}

/** True when the draft carries an armed switch to a different provider or
 *  subscription account than the thread's current `(homeProvider, homeAccountId)`. */
export function hasArmedSwitch(
  draft: { provider?: string | null; accountId?: string | null },
  homeProvider: string,
  homeAccountId?: string | null,
): boolean {
  const toProvider = draft.provider?.trim() || null;
  if (toProvider && toProvider !== homeProvider) return true;
  if (draft.accountId !== undefined && draft.accountId !== null) {
    return draft.accountId !== (homeAccountId ?? '');
  }
  return false;
}

/** Arm (or, for the thread's own provider + account, disarm) a switch on the
 *  draft — the one way the model picker, account chip, and a usage limit's
 *  "Continue with" do it. Switching away starts on the target's default model
 *  until one is picked. */
export function armSwitch(
  draft: { provider: string | null; accountId?: string | null; model: string | null | undefined; effort: unknown },
  home: string,
  to: string,
  options?: { homeAccountId?: string | null; toAccountId?: string | null },
): void {
  const hasAccountOpt = options?.toAccountId !== undefined;
  const homeAcc = options?.homeAccountId ?? '';
  const targetAcc = hasAccountOpt ? (options.toAccountId ?? '') : '';
  const providerAway = to !== home;
  const accountAway = hasAccountOpt ? targetAcc !== homeAcc : false;
  const away = providerAway || accountAway;
  draft.provider = providerAway ? to : null;
  if ('accountId' in draft || hasAccountOpt) {
    if (!away) draft.accountId = null;
    else if (hasAccountOpt) draft.accountId = !providerAway || targetAcc !== '' ? targetAcc : null;
    else draft.accountId = null;
  }
  draft.model = away ? null : undefined;
  draft.effort = null;
}

/** The quiet line above the composer while a switch is armed. */
export function armedSwitchLine(to: string, accountLabel?: string | null): string {
  const base = `Next message continues on ${harnessLabel(to)}`;
  return accountLabel ? `${base} · ${accountLabel}` : base;
}

/** Resolve the parent provider and optional account label for an armed switch notice. */
export function armedSwitchLabel(
  draft: { provider?: string | null; accountId?: string | null },
  homeProvider: string,
  homeAccountId: string,
  parentOf: (slug: string) => string,
  accountName: (id: string) => string | undefined,
): { targetProvider: string; parent: string; accountLabel: string | null } {
  const targetProvider = draft.provider ?? homeProvider;
  const parent = parentOf(targetProvider);
  if (targetProvider !== parent) return { targetProvider, parent, accountLabel: targetProvider };
  const acc = draft.provider ? (draft.accountId ?? '') : (draft.accountId ?? homeAccountId);
  if (acc) return { targetProvider, parent, accountLabel: accountName(acc) ?? 'Named account' };
  return { targetProvider, parent, accountLabel: draft.accountId === '' ? 'Default login' : null };
}

/** What a send adds for an armed switch: the provider and/or subscription
 *  account, and the target's model (`null` = its default: none sent) and effort. */
export function switchPromptFields(
  sent: Pick<RuntimeDraftContent, 'provider' | 'account_id' | 'model' | 'effort'>,
  home: string,
  homeAccountId?: string | null,
): { provider?: string; account_id?: string; model?: string; effort?: string } {
  const to = sent.provider?.trim();
  const providerAway = !!to && to !== home;
  const hasAcc = sent.account_id !== undefined && sent.account_id !== null;
  const accountAway = hasAcc && sent.account_id !== (homeAccountId ?? '');
  if (!providerAway && !accountAway) return {};
  return {
    ...(providerAway ? { provider: to } : {}),
    ...(hasAcc && (accountAway || (providerAway && sent.account_id !== '')) ? { account_id: sent.account_id ?? '' } : {}),
    ...(sent.model ? { model: sent.model } : {}),
    ...(sent.effort ? { effort: sent.effort } : {}),
  };
}

/** The divider: "Context handoff · Claude Code → Codex" (or for a same-provider
 *  account switch, "Context handoff · Codex (Default login → Work)"). */
export function handoffTitle(h: ContextHandoff, accountLabel?: (id: string) => string | undefined): string {
  const fmtAcc = (id?: string) => (id ? accountLabel?.(id) ?? 'Named account' : 'Default login');
  if (h.from_provider === h.to_provider && (h.from_account_id || h.to_account_id)) {
    return `Context handoff · ${harnessLabel(h.to_provider)} (${fmtAcc(h.from_account_id)} → ${fmtAcc(h.to_account_id)})`;
  }
  const from = h.from_account_id ? `${harnessLabel(h.from_provider)} (${fmtAcc(h.from_account_id)})` : harnessLabel(h.from_provider);
  const to = h.to_account_id ? `${harnessLabel(h.to_provider)} (${fmtAcc(h.to_account_id)})` : harnessLabel(h.to_provider);
  return `Context handoff · ${from} → ${to}`;
}

/** What was handed over, in words (the divider's expanded line). */
export function handoffSummary(h: ContextHandoff): string {
  const n = (k: number, one: string, many: string): string => `${k} ${k === 1 ? one : many}`;
  if (h.turns === 0 && h.omitted_turns === 0) return 'Nothing to hand over yet: the thread had no messages.';
  const parts = [`${n(h.turns, 'turn', 'turns')} handed over`];
  if (h.omitted_turns > 0) parts.push(`${n(h.omitted_turns, 'earlier turn', 'earlier turns')} left out (still readable above)`);
  if (h.images_omitted > 0) parts.push(`${n(h.images_omitted, 'image', 'images')} not handed over`);
  return `${parts.join(' · ')}.`;
}
