// Focus → My work: issues as project → (parent group | top-level issue) →
// children. Pure, so a re-read with the same issues draws the same tree.
import type { MyWorkIssue } from '../../lib/api/types';

export interface WorkNode {
  issue: MyWorkIssue;
  children: WorkNode[];
}
export interface ParentGroup {
  key: string;
  summary: string;
  type: string;
  /** True when the parent itself is one of MY issues (renders as a node). */
  children: WorkNode[];
}
export interface ProjectGroup {
  key: string;
  name: string;
  groups: ParentGroup[];
  loose: WorkNode[];
}

export function workTree(work: readonly MyWorkIssue[]): ProjectGroup[] {
  const byKey = new Map<string, WorkNode>();
  for (const w of work) byKey.set(w.key, { issue: w, children: [] });

  const projs = new Map<string, ProjectGroup>();
  const projOf = (w: MyWorkIssue): ProjectGroup => {
    let p = projs.get(w.project_key);
    if (!p) {
      p = { key: w.project_key, name: w.project_name, groups: [], loose: [] };
      projs.set(w.project_key, p);
    }
    return p;
  };

  for (const w of work) {
    const node = byKey.get(w.key)!;
    if (w.parent_key && byKey.has(w.parent_key)) {
      // Parent is also mine → nest directly under it.
      byKey.get(w.parent_key)!.children.push(node);
      continue;
    }
    const proj = projOf(w);
    if (w.parent_key) {
      // Parent exists but isn't mine → synthetic group header (epic/story).
      let g = proj.groups.find((g) => g.key === w.parent_key);
      if (!g) {
        g = {
          key: w.parent_key,
          summary: w.parent_summary ?? w.parent_key,
          type: w.parent_type ?? '',
          children: [],
        };
        proj.groups.push(g);
      }
      g.children.push(node);
    } else {
      proj.loose.push(node);
    }
  }
  return [...projs.values()];
}
