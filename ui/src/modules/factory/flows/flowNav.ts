// Jump from a run to an agent's own conversation in Threads. The Threads
// route resolves it: a closed thread, one of another workspace, a deleted one.
import { openInThreads } from '../../../lib/runtimeThreadPort';

export function openFlowThread(sessionId: string): void {
  openInThreads(encodeURIComponent(sessionId));
}
