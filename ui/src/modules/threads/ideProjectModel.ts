import { safeJsonParseArray } from '../../lib/safeJson.ts';
import { getCollator } from '../../lib/intlCache.ts';
import { labelProjectFolders } from '../../shell/remoteWorkspaceLabels.ts';
// Pure IDE project discovery, canonical path matching, alias table building,
// and thread-to-IDE-project grouping for the Threads sidebar and `@` completion.
// Zero Svelte/DOM runtime imports so `node --test` runs directly against it.

import type { Session } from '../../lib/api/types';
import {
  basenameOfProjectPath,
  IDE_OPEN_HANDOFF_KEY,
  IDE_OPEN_THREAD_EVENT,
  IDE_PROJECTS_CHANGED_EVENT,
  LS_IDE_PROJECTS,
  normalizeProjectPath,
  parseNamedIdeProjectsJson,
} from '../../lib/ideProjectsModel.ts';

const IDE_PROJ_COLLATOR = getCollator();
export const IDE_NAMED_PROJECTS_KEY = LS_IDE_PROJECTS;
export const IDE_LAST_ROOT_KEY = 'otto.ide.lastRoot';
export const IDE_ROOTS_KEY_PREFIX = 'otto.ide.roots:local:';
export { IDE_OPEN_HANDOFF_KEY, IDE_OPEN_THREAD_EVENT, IDE_PROJECTS_CHANGED_EVENT };
export const IDE_CONTEXT_CHANGED_EVENT = 'otto:ide-context-changed';

export interface NamedIdeProjectRecord {
  id: string;
  name: string;
  primary_root: string;
  folders: string[];
  pinned?: boolean;
}

export interface NamedIdeProjectInput {
  id: string;
  name: string;
  primaryRoot?: string;
  primary_root?: string;
  folders: readonly string[];
  pinned?: boolean;
}

export interface IdeSidebarProject {
  id: string;
  name: string;
  metaLabel: string | null;
  primaryRoot: string;
  folders: string[];
  pinned: boolean;
}

export interface IdeProjectGroup {
  project: IdeSidebarProject;
  items: Session[];
}

export interface IdeOpenTabSnapshot {
  path: string;
  name: string;
}

export interface IdeLiveContextSnapshot {
  root: string;
  additionalRoots: string[];
  activePath: string | null;
  openTabs: IdeOpenTabSnapshot[];
}

export function trimTrailingSlashes(path: string): string {
  const trimmed = path.trim();
  if (!trimmed || trimmed === '/') return trimmed;
  return trimmed.replace(/\/+$/, '');
}

/** Normalize macOS `/private/var` & `/private/tmp` symlinks + trailing slashes. */
export function canonicalIdePath(raw: string | null | undefined): string {
  return normalizeProjectPath(raw ?? '');
}

export function basenameOfPath(raw: string): string {
  return basenameOfProjectPath(raw);
}

export function isSameOrSubpath(candidate: string | null | undefined, root: string | null | undefined): boolean {
  const c = canonicalIdePath(candidate);
  const r = canonicalIdePath(root);
  if (!c || !r || r === '~') return false;
  return c === r || c.startsWith(`${r}/`);
}

export function parseNamedIdeProjects(raw: string | null | undefined): NamedIdeProjectRecord[] {
  return parseNamedIdeProjectsJson(raw).map((proj) => ({
    id: proj.id,
    name: proj.name,
    primary_root: proj.primaryRoot,
    folders: proj.folders,
    pinned: proj.pinned,
  }));
}

export function parseSavedAdditionalRoots(raw: string | null | undefined): string[] {
  if (!raw) return [];
  try {
    const parsed = safeJsonParseArray<unknown>(raw, []);
    if (parsed.length === 0) return [];
    const out: string[] = [];
    const seen = new Set<string>();
    for (let i = 0; i < parsed.length; i++) {
      if (typeof parsed[i] !== 'string') continue;
      const clean = trimTrailingSlashes(parsed[i] as string);
      if (!clean || clean === '~') continue;
      const canon = canonicalIdePath(clean);
      if (!seen.has(canon)) {
        seen.add(canon);
        out.push(clean);
      }
    }
    return out;
  } catch {
    return [];
  }
}

export interface DiscoverIdeProjectsInput {
  namedProjects?: readonly NamedIdeProjectInput[];
  lastRoot?: string | null;
  additionalRootsByPrimary?: Readonly<Record<string, readonly string[]>>;
  liveContext?: IdeLiveContextSnapshot | null;
  sessions?: readonly Session[];
}

export function discoverIdeProjects(input: DiscoverIdeProjectsInput): IdeSidebarProject[] {
  const out: IdeSidebarProject[] = [];
  const indexById = new Map<string, number>();
  const indexByRoot = new Map<string, number>();
  const foldersCanonByIdx: Set<string>[] = [];
  const claimedRoots = new Set<string>();

  const registerProject = (proj: {
    id: string;
    name: string;
    primaryRoot: string;
    folders: readonly string[];
    pinned: boolean;
  }): void => {
    const primaryRoot = trimTrailingSlashes(proj.primaryRoot);
    if (!primaryRoot || primaryRoot === '~') return;
    const primaryCanon = canonicalIdePath(primaryRoot);
    const folders: string[] = [];
    const seenFolders = new Set<string>();
    const addFolder = (f: string): void => {
      const clean = trimTrailingSlashes(f);
      if (!clean || clean === '~') return;
      const canon = canonicalIdePath(clean);
      if (!seenFolders.has(canon)) {
        seenFolders.add(canon);
        folders.push(clean);
      }
    };
    addFolder(primaryRoot);
    for (let i = 0; i < proj.folders.length; i++) addFolder(proj.folders[i]);
    const extra = input.additionalRootsByPrimary?.[primaryRoot] ?? input.additionalRootsByPrimary?.[primaryCanon] ?? [];
    for (let i = 0; i < extra.length; i++) addFolder(extra[i]);
    if (input.liveContext && canonicalIdePath(input.liveContext.root) === primaryCanon) {
      for (let i = 0; i < input.liveContext.additionalRoots.length; i++) {
        addFolder(input.liveContext.additionalRoots[i]);
      }
    }

    const existingIdx = indexById.get(proj.id) ?? indexByRoot.get(primaryCanon) ?? -1;
    if (existingIdx >= 0) {
      const existing = out[existingIdx];
      const existingCanon = foldersCanonByIdx[existingIdx];
      const mergedFolders = [...existing.folders];
      for (let i = 0; i < folders.length; i++) {
        const canon = canonicalIdePath(folders[i]);
        if (!existingCanon.has(canon)) {
          existingCanon.add(canon);
          mergedFolders.push(folders[i]);
        }
        claimedRoots.add(canon);
      }
      out[existingIdx] = {
        ...existing,
        folders: mergedFolders,
        metaLabel: mergedFolders.length > 1 ? `${mergedFolders.length} repos` : null,
        pinned: existing.pinned || proj.pinned,
      };
      return;
    }

    for (const canon of seenFolders) claimedRoots.add(canon);
    const nextIdx = out.length;
    indexById.set(proj.id, nextIdx);
    indexByRoot.set(primaryCanon, nextIdx);
    foldersCanonByIdx.push(seenFolders);
    out.push({
      id: proj.id,
      name: proj.name || basenameOfPath(primaryRoot) || primaryRoot,
      metaLabel: folders.length > 1 ? `${folders.length} repos` : null,
      primaryRoot,
      folders,
      pinned: proj.pinned,
    });
  };

  for (const np of input.namedProjects ?? []) {
    registerProject({
      id: np.id,
      name: np.name,
      primaryRoot: np.primaryRoot ?? np.primary_root ?? '',
      folders: np.folders,
      pinned: np.pinned === true,
    });
  }

  const candidateRoots: Array<{ root: string; extra: readonly string[] }> = [];
  if (input.liveContext?.root) {
    candidateRoots.push({ root: input.liveContext.root, extra: input.liveContext.additionalRoots });
  }
  if (input.lastRoot) {
    candidateRoots.push({ root: input.lastRoot, extra: [] });
  }
  if (input.additionalRootsByPrimary) {
    for (const [primary, extra] of Object.entries(input.additionalRootsByPrimary)) {
      candidateRoots.push({ root: primary, extra });
    }
  }
  for (const s of input.sessions ?? []) {
    const metaRoot = typeof s.meta?.ide_root === 'string' ? s.meta.ide_root : null;
    if (metaRoot) candidateRoots.push({ root: metaRoot, extra: [] });
    else if (s.meta?.surface === 'ide' && s.cwd) candidateRoots.push({ root: s.cwd, extra: [] });
  }

  for (const cand of candidateRoots) {
    const clean = trimTrailingSlashes(cand.root);
    if (!clean || clean === '~') continue;
    const canon = canonicalIdePath(clean);
    if (claimedRoots.has(canon)) continue;
    registerProject({
      id: `ide-root:${canon}`,
      name: basenameOfPath(clean) || clean,
      primaryRoot: clean,
      folders: [clean, ...cand.extra],
      pinned: false,
    });
  }

  return out.sort((a, b) => {
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
    return IDE_PROJ_COLLATOR.compare(a.name, b.name) || IDE_PROJ_COLLATOR.compare(a.id, b.id);
  });
}

/** Find the best matching IDE project for a session (preferring explicit meta id, then deepest matching folder). */
export function matchSessionToIdeProject(
  session: Pick<Session, 'cwd' | 'meta'>,
  projects: readonly IdeSidebarProject[],
): IdeSidebarProject | null {
  if (projects.length === 0) return null;
  const metaProjId = typeof session.meta?.ide_project_id === 'string' ? session.meta.ide_project_id : null;
  if (metaProjId) {
    const byId = projects.find((p) => p.id === metaProjId);
    if (byId) return byId;
  }
  const cwd = session.cwd ?? (typeof session.meta?.ide_root === 'string' ? session.meta.ide_root : null);
  if (!cwd) return null;

  let best: IdeSidebarProject | null = null;
  let bestDepth = -1;
  for (let i = 0; i < projects.length; i++) {
    const proj = projects[i];
    for (let j = 0; j < proj.folders.length; j++) {
      const folder = proj.folders[j];
      if (isSameOrSubpath(cwd, folder)) {
        const depth = canonicalIdePath(folder).length;
        if (depth > bestDepth) {
          best = proj;
          bestDepth = depth;
        }
      }
    }
  }
  return best;
}

export function groupThreadsByIdeProject(
  projects: readonly IdeSidebarProject[],
  sessions: readonly Session[],
): { groups: IdeProjectGroup[]; matchedSessionIds: Set<string> } {
  const byProjectId = new Map<string, Session[]>();
  for (let i = 0; i < projects.length; i++) byProjectId.set(projects[i].id, []);
  const matchedSessionIds = new Set<string>();

  for (let i = 0; i < sessions.length; i++) {
    const s = sessions[i];
    const proj = matchSessionToIdeProject(s, projects);
    if (!proj) continue;
    byProjectId.get(proj.id)?.push(s);
    matchedSessionIds.add(s.id);
  }

  const labels = labelProjectFolders(projects.map(p => ({ cwd: p.primaryRoot, label: p.name })));
  return {
    groups: projects.map((project, i) => ({
      project: labels[i].label === project.name ? project : { ...project, name: labels[i].label },
      items: byProjectId.get(project.id) ?? [],
    })),
    matchedSessionIds,
  };
}

/** Build `@<alias>/...` map across IDE projects, git repos, and workspaces. */
export function buildIdePathAliases(opts: {
  projects?: readonly IdeSidebarProject[];
  repos?: readonly { name?: string; path: string }[];
  workspaces?: readonly { name?: string; root_path?: string | null }[];
}): Record<string, string> {
  const aliases: Record<string, string> = {};
  const put = (alias: string | undefined | null, targetPath: string | undefined | null): void => {
    const cleanTarget = trimTrailingSlashes(targetPath ?? '');
    const cleanAlias = (alias ?? '').trim().replace(/^@+/, '').replace(/\/+$/, '');
    if (!cleanAlias || !cleanTarget || cleanTarget === '~' || /\s/.test(cleanAlias)) return;
    if (!aliases[cleanAlias]) aliases[cleanAlias] = cleanTarget;
  };

  for (const proj of opts.projects ?? []) {
    put(proj.name, proj.primaryRoot);
    put(basenameOfPath(proj.primaryRoot), proj.primaryRoot);
    for (let i = 0; i < proj.folders.length; i++) {
      put(basenameOfPath(proj.folders[i]), proj.folders[i]);
    }
  }
  for (const repo of opts.repos ?? []) {
    put(repo.name, repo.path);
    put(basenameOfPath(repo.path), repo.path);
  }
  for (const w of opts.workspaces ?? []) {
    if (w.root_path) {
      put(w.name, w.root_path);
      put(basenameOfPath(w.root_path), w.root_path);
    }
  }
  return aliases;
}
