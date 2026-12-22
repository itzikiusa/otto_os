// The feature route tables, merged (architecture-2-04). `lib/events.svelte.ts`
// adds the bus routes (its in-file buses) and falls back to `ws.applyEvent`
// for a type no table lists — the `LIVE_ONLY_EVENTS` below, which reach their
// consumers through `liveEvents` subscribers only.
import type { EventRoutes, EventType } from './types';
import { shellRoutes } from './shell';
import { apiClientRoutes } from './apiClient';
import { productRoutes } from './product';
import { databaseRoutes } from './database';
import { canvasRoutes } from './canvas';
import { automationRoutes } from './automation';
import { browserRoutes } from './browser';
import { personalAgentsRoutes } from './personalAgents';
import { cloudRoutes } from './cloud';

import { usageStore, databaseStore, personalAgentsStore } from './stores';

export type { EventOf, EventRoutes, EventType } from './types';
export { usageStore, databaseStore, personalAgentsStore };
export { resyncAutomation } from './automation';
export { resyncCloud } from './cloud';

export const featureRoutes: EventRoutes = {
  ...shellRoutes,
  ...apiClientRoutes,
  ...productRoutes,
  ...databaseRoutes,
  ...canvasRoutes,
  ...automationRoutes,
  ...browserRoutes,
  ...personalAgentsRoutes,
  ...cloudRoutes,
  usage_metrics_tick: () => usageStore.peek()?.applyMetricsTick(),
};

/** Event types with no store route: their consumers subscribe through
 *  `liveEvents.on(types, fn)` (liveQuery views, pages). Listing one here is a
 *  decision, not a default — `unit/eventRoutes.test.ts` fails on a type that
 *  is neither routed nor listed. */
export const LIVE_ONLY_EVENTS: readonly EventType[] = [
  'design_source_changed',
  'improvement_run_started',
  'improvement_run_finished',
  'improvement_edit_applied',
  'improvement_approval_pending',
  'insight_ready',
  'personal_agent_activity',
  'browser_live_session_updated',
  'skill_review_updated',
  'mcp_approval_changed',
  'resource_access_changed',
  'connections_changed',
  // Every list follows it through `syncResource` (lib/resourceSync.ts).
  'resource_changed',
  'ide_fs_changed',
  'ide_db_watch_checkpoint',
  // Threads' flow store patches its snapshots itself (modules/factory/flows).
  'thread_flow_updated',
  // The Factory store refetches the item and its row itself (modules/factory/factoryStore.svelte.ts).
  'factory_item_updated',
  // Open review panels and the findings board (modules/git/reviewLive.svelte.ts, FindingsBoard.svelte).
  'review_changed',
  'finding_updated',
  'finding_action_started',
];
