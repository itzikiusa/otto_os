// The searchable pickers of the New work item page (repository, branch,
// flow): their rows, the words under a name, and arrow-key moves over the
// choosable rows. Import-free apart from types, so node:test covers it.
import type { FactoryRepo, FactoryRepoSource, FlowPreset } from '../../../lib/api/types';

export interface PickerRow<T = unknown> {
  id: string;
  /** Rows of one group sit together under this heading. */
  group: string;
  title: string;
  /** The dim second line (a path, a description). */
  detail?: string | null;
  /** Short words at the end of the row ("Last used"). */
  meta?: string | null;
  /** A path reads left to right and is cut at its start, not its end. */
  path?: boolean;
  icon?: string;
  value: T;
}

export const REPO_GROUPS: readonly { source: FactoryRepoSource; label: string }[] = [
  { source: 'workspace', label: 'This workspace' },
  { source: 'other_workspace', label: 'Other workspaces' },
  { source: 'disk', label: 'On this Mac' },
];

const tilde = (p: string): string => p.replace(/^\/(?:Users|home)\/[^/]+(?=\/|$)/, '~');

/** Rows in the daemon's order inside each group, groups in the fixed order. */
export function repoRows(repos: readonly FactoryRepo[]): PickerRow<FactoryRepo>[] {
  return REPO_GROUPS.flatMap(({ source, label }) =>
    repos
      .filter((r) => r.source === source)
      .map((r) => ({
        id: r.path,
        group: label,
        title: r.name,
        detail: tilde(r.path),
        path: true,
        meta: source === 'other_workspace' ? r.workspace_name : r.last_used_at ? 'Used before' : null,
        value: r,
      })),
  );
}

/** Built-in flows and the person's own. */
export function flowRows(presets: readonly FlowPreset[], q = ''): PickerRow<FlowPreset>[] {
  const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const hit = (p: FlowPreset): boolean => words.every((w) => `${p.name} ${p.description}`.toLowerCase().includes(w));
  const row = (p: FlowPreset, group: string): PickerRow<FlowPreset> => ({ id: p.id, group, title: p.name, detail: p.description, icon: p.icon, value: p });
  return [
    ...presets.filter((p) => !p.builtin && hit(p)).map((p) => row(p, 'Yours')),
    ...presets.filter((p) => p.builtin && hit(p)).map((p) => row(p, 'Built in')),
  ];
}

/** The next highlighted index for a key, or null when the key moves nothing. */
export function moveIndex(key: string, at: number, count: number, page = 8): number | null {
  if (!count) return null;
  switch (key) {
    case 'ArrowDown':
      return at >= count - 1 ? 0 : at + 1;
    case 'ArrowUp':
      return at <= 0 ? count - 1 : at - 1;
    case 'PageDown':
      return Math.min(count - 1, at + page);
    case 'PageUp':
      return Math.max(0, at - page);
    default:
      return null;
  }
}

/** Consecutive rows by group, each with the index of its first row. */
export function grouped<T>(rows: readonly PickerRow<T>[]): { label: string; start: number; rows: PickerRow<T>[] }[] {
  const out: { label: string; start: number; rows: PickerRow<T>[] }[] = [];
  rows.forEach((r, i) => {
    const last = out.at(-1);
    if (last && last.label === r.group) last.rows.push(r);
    else out.push({ label: r.group, start: i, rows: [r] });
  });
  return out;
}

/** A folder path's own name: `~/work/api/` → `api`. */
export const folderName = (path: string): string => path.replace(/\/+$/, '').split('/').pop() || path;

/** What the repository picker chose: a listed repository, or a browsed folder. */
export interface RepoChoice {
  /** The registered repository (its branches can be listed); null = a folder. */
  id: string | null;
  name: string;
  path: string;
  /** Registered in THIS workspace: sent as `repo_id`, everything else as `path`. */
  here: boolean;
}
