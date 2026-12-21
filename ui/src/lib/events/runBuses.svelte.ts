import type { NodeRunState, RunOverview } from '../api/types';

export class ImprovementUpdateBus {
  tick: number = $state(0);
  apply(): void { this.tick += 1; }
}
export const improvementBus = new ImprovementUpdateBus();

export class WorkflowRunBus {
  tick: number = $state(0);
  runId: string = $state('');
  workspaceId: string = $state('');
  status: string = $state('');
  nodeId: string | null = $state(null);
  rev: number = $state(0);
  node: NodeRunState | null = $state.raw(null);
  waitingApproval: boolean = $state(false);
  overview: RunOverview | null = $state.raw(null);
  apply(ev: { workspace_id: string; run_id: string; status: string; node_id?: string | null; rev?: number; node?: NodeRunState | null; waiting_approval?: boolean; overview?: RunOverview | null }): void {
    this.workspaceId = ev.workspace_id; this.runId = ev.run_id; this.status = ev.status;
    this.nodeId = ev.node_id ?? null; this.rev = ev.rev ?? 0; this.node = ev.node ?? null;
    this.waitingApproval = ev.waiting_approval ?? false; this.overview = ev.overview ?? null;
    this.tick += 1;
    // OT-38.01 / OT-38.19: register active workflow runs as live quit/update work
    // items at their source and clear them automatically upon completion.
    if (typeof window !== 'undefined' && ev.run_id) {
      const work = (window as {
        __OTTO_WORK__?: {
          register?: (item: Record<string, unknown>) => Promise<unknown>;
          clear?: (id: string) => Promise<unknown>;
        };
      }).__OTTO_WORK__;
      const workId = `workflow:${ev.run_id}`;
      const active = ev.status === 'running' || ev.status === 'pending' || ev.status === 'writing';
      if (active) {
        void work?.register?.({
          id: workId,
          kind: 'workflow_write',
          label: `Workflow run ${ev.run_id}`,
          disposition: 'uncheckpointed_write',
          checkpointed: false,
          detail: ev.node_id ? `node ${ev.node_id}` : ev.status,
        })?.catch(() => {});
      } else {
        void work?.clear?.(workId)?.catch(() => {});
      }
    }
  }
}
export const workflowRunBus = new WorkflowRunBus();

export class SkillEvalBus {
  tick: number = $state(0);
  runId: string = $state('');
  workspaceId: string = $state('');
  status: string = $state('');
  apply(workspaceId: string, runId: string, status: string): void {
    this.workspaceId = workspaceId; this.runId = runId; this.status = status; this.tick += 1;
  }
}
export const skillEvalBus = new SkillEvalBus();

export class SkillReviewBus {
  tick: number = $state(0);
  reviewId: string = $state('');
  workspaceId: string = $state('');
  status: string = $state('');
  apply(workspaceId: string, reviewId: string, status: string): void {
    this.workspaceId = workspaceId; this.reviewId = reviewId; this.status = status; this.tick += 1;
  }
}
export const skillReviewBus = new SkillReviewBus();

export class ReviewBus {
  tick: number = $state(0);
  reviewId: string = $state('');
  workspaceId: string = $state('');
  status: string = $state('');
  apply(workspaceId: string, reviewId: string, status: string): void {
    this.workspaceId = workspaceId; this.reviewId = reviewId; this.status = status; this.tick += 1;
  }
}
export const reviewBus = new ReviewBus();

export class FindingBus {
  tick: number = $state(0);
  reviewId: string = $state('');
  workspaceId: string = $state('');
  status: string = $state('');
  action: string = $state('');
  sessionId: string | null = $state(null);
  apply(workspaceId: string, reviewId: string, status: string, action: string, sessionId?: string | null): void {
    this.workspaceId = workspaceId; this.reviewId = reviewId; this.status = status;
    this.action = action; this.sessionId = sessionId ?? null; this.tick += 1;
  }
}
export const findingBus = new FindingBus();
