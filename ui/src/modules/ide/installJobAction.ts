// What an SDK install row offers. A running install cannot be stopped — the
// daemon has no cancel route — so the row says so instead of offering a
// Cancel that always fails; a failed one can be re-run.

/** The running row's note. */
export const INSTALL_NOT_CANCELABLE = 'Installing… this cannot be canceled';

export function installJobAction(job: { status: string }): 'note' | 'retry' | null {
  if (job.status === 'running') return 'note';
  if (job.status === 'error') return 'retry';
  return null;
}
