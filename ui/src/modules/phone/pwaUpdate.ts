import * as mobileUx from '../../lib/phone/mobileUx.ts';
import type { LocalWork } from '../../lib/pwaEdits.ts';

export function checkUpdate(work: LocalWork[], stored: mobileUx.LocalEditStatus[] = []) {
  const edits = work.map(({ label, dirty, saving, pending }, i) => ({
    label, id: String(i), saved: !(dirty || saving || pending), savedAtMs: null,
  }));
  const safety = mobileUx.evaluatePwaReplacementSafety([...edits, ...stored]);
  const saving = work.find(row => row.saving);
  const pending = work.find(row => row.pending);
  const summary = saving ? `Saving ${saving.label}… Wait for the save to finish.`
    : pending ? `${pending.label} in progress. Finish before reloading.`
    : safety.summary;
  return { safe: safety.safeToReplace, summary };
}

// Mobile shells with resumable drafts can additionally report persisted work.
// Keep the storage scan out of the live editor refresh loop.
export function storedWork(): mobileUx.LocalEditStatus[] {
  return mobileUx.collectPendingLocalEdits();
}

export function createUpdateReview(read: () => ReturnType<typeof checkUpdate>, reload: () => void) {
  let committed = false;
  return () => {
    // State may have changed between drawing the button and receiving a tap.
    const current = read();
    if (!committed && current.safe) {
      committed = true;
      reload();
    }
    return current;
  };
}
