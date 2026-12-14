import type { ProviderTurn, TurnItem } from '../api/types';

// The overview reads loaded projections without importing the runtime
// client or starting a subscription for each session in the workspace.
export const loadedEdits = $state<{
  events?: (id: string) => { items: readonly TurnItem[]; turns: readonly ProviderTurn[]; lastSequence: number } | undefined;
  runtime?: (id: string) => readonly TurnItem[] | undefined;
}>({});
