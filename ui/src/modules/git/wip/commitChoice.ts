// What the commit button does in each repository: commit, or commit and push.
// It commits until the person picks "Commit and push" from its arrow, and then
// keeps that for the repository until they pick "Commit only". The label is
// built here too, so the button always says what a click will do.
// unit-tested in unit/gitCommitChoice.test.ts.
import { plural } from '../../../lib/plural.ts';

const key = (repoId: string): string => `otto_commit_push:${repoId}`;

export function commitPushes(repoId: string): boolean {
  try {
    return localStorage.getItem(key(repoId)) === '1';
  } catch {
    return false; // storage is off: the button only commits
  }
}

export function rememberCommitPush(repoId: string, push: boolean): void {
  try {
    if (push) localStorage.setItem(key(repoId), '1');
    else localStorage.removeItem(key(repoId));
  } catch {
    /* storage is off: the choice lasts for this one commit */
  }
}

/** "Commit 2 files", "Commit 2 files and push", "Amend"… */
export function commitLabel(verb: 'Commit' | 'Amend', files: number, push: boolean): string {
  return `${verb}${files > 0 ? ` ${plural(files, 'file')}` : ''}${push ? ' and push' : ''}`;
}
