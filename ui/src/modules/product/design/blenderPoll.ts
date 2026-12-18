import type { BlenderJob } from '../types';

export const BLENDER_POLL_INTERVAL_MS = 1500;
export const BLENDER_MAX_POLLS = 240;

function abortableDelay(ms: number, signal: AbortSignal): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false);
  return new Promise((resolve) => {
    const onAbort = () => {
      clearTimeout(t);
      resolve(false);
    };
    const t = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve(true);
    }, ms);
    signal.addEventListener('abort', onAbort, { once: true });
  });
}

export async function pollBlenderJob(
  id: string,
  fetchJob: (id: string) => Promise<BlenderJob>,
  onUpdate: (job: BlenderJob) => void,
  signal: AbortSignal,
  opts: { intervalMs?: number; maxPolls?: number } = {},
): Promise<BlenderJob | null> {
  const intervalMs = opts.intervalMs ?? BLENDER_POLL_INTERVAL_MS;
  const maxPolls = opts.maxPolls ?? BLENDER_MAX_POLLS;
  let job = await fetchJob(id);
  if (signal.aborted) return null;
  onUpdate(job);
  let polls = 0;
  while ((job.status === 'queued' || job.status === 'running') && polls < maxPolls) {
    if (!(await abortableDelay(intervalMs, signal))) return null;
    polls += 1;
    job = await fetchJob(id);
    if (signal.aborted) return null;
    onUpdate(job);
  }
  return job;
}
