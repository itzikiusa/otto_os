import { createScriptWorker } from './scriptWorkerFactory';
import { assertScriptPayload, type ScriptInput, type ScriptOutput } from './scriptProtocol';

export const SCRIPT_DEADLINE_MS = 5000;

/** Single warm idle worker reused across sequential interactive script runs
 *  (discarded and recreated on any timeout, abort, or worker error). */
let warmWorker: Worker | null = null;

/** Run a script in a dedicated Worker; never falls back to UI JS.
 *  When `opts.reuse` is true, keeps one warm idle worker across clean runs so
 *  back-to-back pre/post scripts skip Worker bootstrap overhead. */
export function runScript(
  input: ScriptInput,
  signal?: AbortSignal,
  deadlineMs = SCRIPT_DEADLINE_MS,
  opts?: { reuse?: boolean },
): Promise<ScriptOutput> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) { reject(new DOMException('Script canceled', 'AbortError')); return; }
    try { assertScriptPayload(input); } catch (e) { reject(e); return; }
    const reuse = opts?.reuse === true;
    let worker: Worker;
    try {
      if (reuse && warmWorker) {
        worker = warmWorker;
        warmWorker = null;
      } else {
        worker = createScriptWorker();
      }
    } catch (e) { reject(e); return; }
    let settled = false;
    let timer: ReturnType<typeof setTimeout>;
    const finish = (error?: unknown, result?: ScriptOutput) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
      worker.onmessage = null; worker.onerror = null; worker.onmessageerror = null;
      if (error === undefined && reuse && warmWorker === null) {
        warmWorker = worker;
      } else {
        worker.terminate();
      }
      if (error !== undefined) reject(error); else resolve(result!);
    };
    const abort = () => finish(new DOMException('Script canceled', 'AbortError'));
    worker.onmessage = (event: MessageEvent<ScriptOutput & { error?: string }>) => {
      try {
        const result = event.data;
        if (result?.error) throw new Error(result.error);
        if (!result?.run || !Array.isArray(result.run.logs) || !Array.isArray(result.run.tests) || !result.vars) throw new Error('Invalid script worker result.');
        assertScriptPayload(result);
        finish(undefined, result);
      } catch (e) { finish(e); }
    };
    worker.onerror = (event) => { event.preventDefault(); finish(new Error(event.message || 'Script worker failed.')); };
    worker.onmessageerror = () => finish(new Error('Couldn’t decode the script worker message.'));
    signal?.addEventListener('abort', abort, { once: true });
    timer = setTimeout(() => finish(new Error('Script timed out after 5 seconds.')), deadlineMs);
    if (signal?.aborted) { abort(); return; }
    try { worker.postMessage(input); } catch (e) { finish(e); }
  });
}
