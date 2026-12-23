import type { BriefingSnapshots } from '../src/modules/home/briefing/sources.ts';

/** An empty, healthy briefing (the shape of `emptySnapshots` in sources.ts,
 *  whose imports need a browser). */
export function emptySnapshots(): BriefingSnapshots {
  return {
    approvals: { status: 'ok', data: [] },
    notices: { status: 'ok', data: [] },
    scheduled: { status: 'ok', data: [] },
    agents: { status: 'ok', data: [] },
    reviews: { status: 'ok', data: { repos: [], prs: [], localReviews: [] } },
    builds: { status: 'ok', data: { controllers: [], pins: [] } },
    receipts: [],
    incidents: { status: 'ok', data: [] },
    insights: { status: 'ok', data: [] },
    usage: { status: 'ok', data: { status: null, limits: null } },
  };
}
