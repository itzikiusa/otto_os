/** Refresh only visible branches. Results are new nodes; stale work never mutates
 * the tree currently on screen. At most four directory requests run together. */
export interface RefreshNode<E> {
  entry: E; depth: number; open: boolean; loaded: boolean; loading: boolean;
  children: RefreshNode<E>[];
}

export async function refreshVisibleTree<E extends {path: string; kind: string}>(
  previous: RefreshNode<E>[],
  load: (path: string) => Promise<E[]>,
  current: () => boolean = () => true,
  path = '', depth = 0,
): Promise<RefreshNode<E>[]> {
  let result: RefreshNode<E>[] = [];
  type Job = { previous: RefreshNode<E>[]; path: string; depth: number; assign: (nodes: RefreshNode<E>[]) => void };
  let level: Job[] = [{previous, path, depth, assign: nodes => { result = nodes; }}];
  while (level.length && current()) {
    const next: Job[] = [];
    for (let i = 0; i < level.length && current(); i += 4) {
      await Promise.all(level.slice(i, i + 4).map(async job => {
        const entries = await load(job.path);
        if (!current()) return;
        const old = new Map(job.previous.map(node => [node.entry.path, node]));
        const nodes: RefreshNode<E>[] = entries.map(entry => {
          const prior = old.get(entry.path);
          return prior ? {...prior, entry, depth: job.depth, loading: false}
            : {entry, depth: job.depth, open: false, loaded: false, loading: false, children: []};
        });
        job.assign(nodes);
        for (const node of nodes) {
          if (node.entry.kind !== 'dir') continue;
          if (node.open) {
            next.push({previous: node.children, path: node.entry.path, depth: node.depth + 1,
              assign: children => {node.children = children; node.loaded = true;}});
          } else node.loaded = false;
        }
      }));
    }
    level = next;
  }
  return result;
}

/** Look up a node by its exact entry path in a plain `$state.raw` tree. */
export function findTreeNode<E extends { path: string; kind: string }>(
  nodes: RefreshNode<E>[],
  targetPath: string,
): RefreshNode<E> | null {
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    if (n.entry.path === targetPath) return n;
    if (n.entry.kind === 'dir' && n.children.length > 0 && targetPath.startsWith(`${n.entry.path}/`)) {
      return findTreeNode(n.children, targetPath);
    }
  }
  return null;
}

/** Structural path-copying patch of one node in a `$state.raw` tree (copies only ancestors). */
export function patchTreeNode<E extends { path: string; kind: string }>(
  nodes: RefreshNode<E>[],
  targetPath: string,
  patch: Partial<RefreshNode<E>>,
): RefreshNode<E>[] {
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    if (n.entry.path === targetPath) {
      const next = nodes.slice();
      next[i] = { ...n, ...patch };
      return next;
    }
    if (n.entry.kind === 'dir' && n.children.length > 0 && targetPath.startsWith(`${n.entry.path}/`)) {
      const nextChildren = patchTreeNode(n.children, targetPath, patch);
      if (nextChildren === n.children) return nodes;
      const next = nodes.slice();
      next[i] = { ...n, children: nextChildren };
      return next;
    }
  }
  return nodes;
}

/** Immutable collapse-all: reuses already-closed subtrees without copying. */
export function collapseAllNodes<E extends { path: string; kind: string }>(
  nodes: RefreshNode<E>[],
): RefreshNode<E>[] {
  let changed = false;
  const out = nodes.map((n) => {
    const nextChildren = n.children.length > 0 ? collapseAllNodes(n.children) : n.children;
    if (!n.open && nextChildren === n.children) return n;
    changed = true;
    return { ...n, open: false, children: nextChildren };
  });
  return changed ? out : nodes;
}

/** Immutable open + populate along an ancestor directory chain (`dirs` ordered shallow→deep). */
export function revealTreeNodes<E extends { path: string; kind: string }>(
  nodes: RefreshNode<E>[],
  dirs: string[],
  fetched: Map<string, E[]>,
  depthIndex = 0,
): RefreshNode<E>[] {
  if (depthIndex >= dirs.length) return nodes;
  const dirPath = dirs[depthIndex];
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    if (n.entry.kind !== 'dir' || n.entry.path !== dirPath) continue;
    let children = n.children;
    let loaded = n.loaded;
    if (!loaded) {
      const entries = fetched.get(dirPath);
      if (entries) {
        children = entries.map((entry) => ({
          entry,
          depth: n.depth + 1,
          open: false,
          loaded: false,
          loading: false,
          children: [],
        }));
        loaded = true;
      }
    }
    if (loaded) children = revealTreeNodes(children, dirs, fetched, depthIndex + 1);
    const next = nodes.slice();
    next[i] = { ...n, open: true, loaded, children };
    return next;
  }
  return nodes;
}
