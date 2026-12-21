// A single FIFO across mounted Home tiles. Lowering the limit drains active
// refreshes naturally. An unmounted tile leaves the queue without running.
let limit = 3;
let active = 0;
const waiting: Array<() => void> = [];

export function refreshLimit() { return limit; }
export function setRefreshLimit(n: number) {
  limit = [1, 2, 3, 4, 8].includes(n) ? n : 3;
  pump();
}
function pump() {
  while (active < limit && waiting.length) waiting.shift()!();
}

export function refreshWidget<T>(task: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    function cancel() {
      const index = waiting.indexOf(start);
      if (index !== -1) waiting.splice(index, 1);
      reject(signal?.reason);
    }
    function start() {
      signal?.removeEventListener('abort', cancel);
      active++;
      void (async () => {
        try { resolve(await task()); }
        catch (err) { reject(err); }
        finally { active--; pump(); }
      })();
    }
    if (signal?.aborted) return cancel();
    signal?.addEventListener('abort', cancel, { once: true });
    waiting.push(start);
    pump();
  });
}
