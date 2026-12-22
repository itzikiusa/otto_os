// What Factory can do with a folder a person names: the same verdict in the
// repository search and in Browse…. /fs/stat says what is there; the
// preview says what a run may do in it, so "not allowed" and "not in Git"
// come from the daemon's own rules, not from a copy of them here.
import type { FactoryPreview, FactoryPreviewReq } from '../../../lib/api/types';
import { checkPath, pathProblem, reasonOf, sentence } from '../../../lib/folderPath.ts';

export interface PlaceCheck {
  /** The canonical path (the typed one when nothing is there). */
  path: string;
  usable: boolean;
  /** git: its own repository · inside: part of one · holds: repositories lie in it · plain: outside Git. */
  kind: 'git' | 'inside' | 'holds' | 'plain' | 'missing' | 'file' | 'denied' | 'failed';
  /** What that means, in a sentence. */
  words: string;
}

export const PLAIN_FOLDER = 'Not a Git repository. You can still use it: agents change its files directly, with no branch, no diff and no pull request.';
const USABLE = { git: 'A Git repository.', inside: 'Inside a Git repository. The run works on that repository.', plain: PLAIN_FOLDER } as const;

/** A preview's place is a folder outside Git (no repository in it either). */
export const outsideGit = (p: Pick<FactoryPreview, 'limits'> | null | undefined): boolean => p?.limits.worktrees === 0;
const holdsRepos = (p: Pick<FactoryPreview, 'warnings'>): string | undefined => p.warnings.find((w) => w.startsWith('This folder is not a Git repository but holds'));

export interface PlaceDeps {
  get: (url: string) => Promise<unknown>;
  preview: (req: FactoryPreviewReq) => Promise<FactoryPreview>;
}
export async function checkPlace(path: string, deps: PlaceDeps): Promise<PlaceCheck> {
  const at = await checkPath(path, deps.get);
  if (at.state !== 'folder') return { path: at.state === 'file' ? at.path : path, usable: false, kind: at.state, words: pathProblem(at) ?? '' };
  const as = (kind: 'git' | 'inside' | 'plain'): PlaceCheck => ({ path: at.path, usable: true, kind, words: USABLE[kind] });
  try {
    const p = await deps.preview({ kind: 'feature', path: at.path });
    const holds = holdsRepos(p);
    if (holds) return { path: at.path, usable: true, kind: 'holds', words: sentence(holds) };
    return as(outsideGit(p) ? 'plain' : at.git ? 'git' : 'inside');
  } catch (e) {
    const status = (e as { status?: unknown } | null)?.status;
    const reason = reasonOf(e);
    if (status === 403) return { path: at.path, usable: false, kind: 'denied', words: `Not allowed: ${sentence(reason)}` };
    if (status === 400) return { path: at.path, usable: false, kind: 'denied', words: `This folder can’t be used: ${sentence(reason)}` };
    // The question failed, not the folder: creating the item still checks it.
    return as(at.git ? 'git' : 'plain');
  }
}
