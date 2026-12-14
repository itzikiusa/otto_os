import { lsGet, lsRemove, lsSet } from '../../../lib/storage';

/** Who is looking at which project. A missing user or workspace stores nothing. */
export interface SelectedReportScope {
  user: string | null | undefined;
  workspace: string | null | undefined;
  project: string | null | undefined;
}

export const SELECTED_REPORT_PREFIX = 'otto.security.selectedReport.v1.';
const MAX_ID = 256;

// The saved-report ID a person last picked on a project's Security page, kept
// across a reload. Only that ID is stored, never a report, filter or finding.
// The key carries the user, workspace and project, so a pick never follows a
// person into another account, workspace or project.
export function selectedReportKey(scope: SelectedReportScope): string | null {
  const { user, workspace, project } = scope;
  if (!user || !workspace || !project) return null;
  return SELECTED_REPORT_PREFIX + JSON.stringify([user, workspace, project]);
}

function cleanId(value: unknown): string | null {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_ID && value.trim() === value ? value : null;
}

/** The stored pick, or null when there is none or it is unreadable. */
export function readSelectedReport(scope: SelectedReportScope): string | null {
  const key = selectedReportKey(scope);
  return key ? cleanId(lsGet(key)) : null;
}

/** Remember an explicit pick. An empty or invalid ID clears the pick. */
export function rememberSelectedReport(scope: SelectedReportScope, id: string): void {
  const key = selectedReportKey(scope);
  if (!key) return;
  const clean = cleanId(id);
  if (clean) lsSet(key, clean);
  else lsRemove(key);
}

export function forgetSelectedReport(scope: SelectedReportScope): void {
  const key = selectedReportKey(scope);
  if (key) lsRemove(key);
}

/** The stored pick if that report is still in the loaded history. A pick that
 *  is no longer there is cleared, so the page opens on the newest report. */
export function restoreSelectedReport(scope: SelectedReportScope, history: readonly { id: string }[]): string | null {
  const id = readSelectedReport(scope);
  if (!id) {
    // Drop an unreadable value too, so it cannot linger under this key.
    const key = selectedReportKey(scope);
    if (key && lsGet(key) !== null) lsRemove(key);
    return null;
  }
  if (history.some((scan) => scan.id === id)) return id;
  forgetSelectedReport(scope);
  return null;
}
