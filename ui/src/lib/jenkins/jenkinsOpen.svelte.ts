// Open the CI page on a Jenkins build another module started (the IDE's
// "Try on controller (Replay)…"): the console picks the request up — also
// when the page is already mounted — selects the job and follows the queue
// item until the build has a number, or opens the build right away.

import type { JenkinsController } from '../api/types';
import { taskTargets } from '../taskTargets.svelte';
import { router } from '../router.svelte';
import { rememberSelection } from '../lastSelection';

export interface JenkinsOpenRequest {
  controller: string;
  job: string;
  /** Inspect a job whose submission may never have reached the queue. */
  inspectOnly?: boolean;
  queue_id?: number;
  number?: number;
  /** Base build number when following an accepted Replay without an immediate build/queue id. */
  replay_base?: number;
  /** Earliest build number the accepted Replay can receive (`nextBuildNumber` before POST). */
  next_build_number?: number;
}

class JenkinsOpen {
  pending = $state<JenkinsOpenRequest | null>(null);

  registerBuild(read: () => { ctrl: JenkinsController; job: string | null; number?: number | null }) {
    const capture: NonNullable<typeof taskTargets.ci> = (workspace) => {
      const { ctrl, job, number } = read();
      if (!job || !number || (ctrl.workspace_id && ctrl.workspace_id !== workspace)) return null;
      return { kind: 'ci', controller: ctrl.id, job, number, label: ctrl.name + ' · ' + job + ' #' + number };
    };
    taskTargets.ci = capture;
    return () => { if (taskTargets.ci === capture) delete taskTargets.ci; };
  }

  open(req: JenkinsOpenRequest): void {
    this.select(req);
    router.go('ci');
  }

  /** For callers that already navigated through the shell's leave guard. */
  select(req: JenkinsOpenRequest): void {
    rememberSelection('ci.connection', req.controller);
    rememberSelection(`jenkins.job.${req.controller}`, req.job);
    this.pending = req;
  }

  /** The console of `controller` takes the request (once). */
  take(controller: string): JenkinsOpenRequest | null {
    const p = this.pending;
    if (!p || p.controller !== controller) return null;
    this.pending = null;
    return p;
  }
}

export const jenkinsOpen = new JenkinsOpen();
