// Open the CI page on a Jenkins build another module started (the IDE's
// "Try on controller (Replay)…"): the console picks the request up — also
// when the page is already mounted — selects the job and follows the queue
// item until the build has a number, or opens the build right away.

import { router } from '../router.svelte';
import { rememberSelection } from '../lastSelection';

export interface JenkinsOpenRequest {
  controller: string;
  job: string;
  queue_id?: number;
  number?: number;
  /** Base build number when following an accepted Replay without an immediate build/queue id. */
  replay_base?: number;
  /** Earliest build number the accepted Replay can receive (`nextBuildNumber` before POST). */
  next_build_number?: number;
}

class JenkinsOpen {
  pending = $state<JenkinsOpenRequest | null>(null);

  open(req: JenkinsOpenRequest): void {
    rememberSelection('ci.connection', req.controller);
    rememberSelection(`jenkins.job.${req.controller}`, req.job);
    this.pending = req;
    router.go('ci');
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
