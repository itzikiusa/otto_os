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

/** What is wrong with where an item would work, and the field that says so. */
export interface PlaceProblem {
  field: 'repo' | 'base';
  words: string;
}
/** The chosen folder is gone, or was never one. Not being allowed to look at
 *  it is no answer: the preview says whether it may be used. */
export async function folderGone(folder: string, get: PlaceDeps['get']): Promise<PlaceProblem | null> {
  const at = await checkPath(folder, get);
  if (at.state === 'missing') return { field: 'repo', words: 'This folder does not exist. Choose another one.' };
  return at.state === 'file' ? { field: 'repo', words: 'This is a file, not a folder. Choose another one.' } : null;
}
const refused = (e: unknown): boolean => [400, 403, 404].includes((e as { status?: number } | null)?.status ?? 0);
const said = (e: unknown): string => sentence(reasonOf(e).replace(/^./, (c) => c.toUpperCase()));
/** After a refused preview (or create): is it the folder, or the branch? The
 *  same question asked with less in it finds out. null = neither. */
export async function placeProblem(req: FactoryPreviewReq, preview: PlaceDeps['preview']): Promise<PlaceProblem | null> {
  const place = req.repo_id ? { repo_id: req.repo_id } : req.path ? { path: req.path } : null;
  if (!place) return null;
  try {
    await preview({ kind: req.kind, ...place });
  } catch (e) {
    return refused(e) ? { field: 'repo', words: said(e) } : null;
  }
  if (!req.base_branch) return null;
  try {
    await preview({ kind: req.kind, ...place, base_branch: req.base_branch });
  } catch (e) {
    return refused(e) ? { field: 'base', words: said(e) } : null;
  }
  return null;
}
