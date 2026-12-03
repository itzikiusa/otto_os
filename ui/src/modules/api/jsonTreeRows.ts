// Pure flattened JSON-tree row builder with ONE shared global rendered-row
// budget across all open branches, so broad search matches cannot bypass the
// per-branch cap and mount thousands of DOM nodes.

export const JSON_TREE_BRANCH_PAGE = 200;
export const JSON_TREE_ROW_BUDGET = 400;

export type FlatJsonRow =
  | {
      kind: 'container';
      id: string;
      path: string;
      key: string | number | null;
      depth: number;
      open: boolean;
      isArray: boolean;
      previewText: string;
      value: unknown;
      hit: boolean;
    }
  | {
      kind: 'leaf';
      id: string;
      path: string;
      key: string | number | null;
      depth: number;
      valueKind: string;
      displayValue: string;
      value: unknown;
      hit: boolean;
    }
  | {
      kind: 'more-branch';
      id: string;
      path: string;
      depth: number;
      remaining: number;
      nextBatch: number;
    }
  | {
      kind: 'close';
      id: string;
      depth: number;
      isArray: boolean;
    };

export interface FlattenTreeResult {
  rows: FlatJsonRow[];
  /** True when the global rendered-row budget cut off remaining expanded nodes. */
  budgetCapped: boolean;
}

function valueKind(v: unknown): string {
  return v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v;
}

export function flattenJsonTree(opts: {
  value: unknown;
  isOpen: (path: string, depth: number) => boolean;
  hits: ReadonlySet<string>;
  shown: Readonly<Record<string, number>>;
  childPath: (parent: string, key: string | number) => string;
  preview: (value: unknown) => string;
  rowBudget?: number;
  branchPage?: number;
}): FlattenTreeResult {
  const maxRows = Math.max(1, opts.rowBudget ?? JSON_TREE_ROW_BUDGET);
  const page = Math.max(1, opts.branchPage ?? JSON_TREE_BRANCH_PAGE);
  const { childPath, preview } = opts;
  const rows: FlatJsonRow[] = [];
  let budgetCapped = false;

  const visit = (v: unknown, path: string, key: string | number | null, depth: number): boolean => {
    if (rows.length >= maxRows) {
      budgetCapped = true;
      return false;
    }
    const isContainer = v !== null && typeof v === 'object';
    if (!isContainer) {
      rows.push({
        kind: 'leaf',
        id: path,
        path,
        key,
        depth,
        valueKind: valueKind(v),
        displayValue: typeof v === 'string' ? JSON.stringify(v) : String(v),
        value: v,
        hit: opts.hits.has(path),
      });
      return true;
    }
    const open = opts.isOpen(path, depth);
    const isArray = Array.isArray(v);
    rows.push({
      kind: 'container',
      id: path,
      path,
      key,
      depth,
      open,
      isArray,
      previewText: open ? '' : preview(v),
      value: v,
      hit: opts.hits.has(path),
    });
    if (!open) return true;

    const limit = opts.shown[path] ?? page;
    if (isArray) {
      const total = v.length;
      const end = Math.min(total, limit);
      for (let i = 0; i < end; i++) {
        if (!visit(v[i], childPath(path, i), i, depth + 1)) return false;
      }
      if (total > limit) {
        if (rows.length >= maxRows) {
          budgetCapped = true;
          return false;
        }
        rows.push({
          kind: 'more-branch',
          id: `${path}#more`,
          path,
          depth: depth + 1,
          remaining: total - limit,
          nextBatch: Math.min(page, total - limit),
        });
      }
    } else {
      const obj = v as Record<string, unknown>;
      const keys = Object.keys(obj);
      const total = keys.length;
      const end = Math.min(total, limit);
      for (let i = 0; i < end; i++) {
        const k = keys[i];
        if (!visit(obj[k], childPath(path, k), k, depth + 1)) return false;
      }
      if (total > limit) {
        if (rows.length >= maxRows) {
          budgetCapped = true;
          return false;
        }
        rows.push({
          kind: 'more-branch',
          id: `${path}#more`,
          path,
          depth: depth + 1,
          remaining: total - limit,
          nextBatch: Math.min(page, total - limit),
        });
      }
    }
    if (rows.length < maxRows) {
      rows.push({ kind: 'close', id: `${path}#close`, depth, isArray });
    }
    return true;
  };

  visit(opts.value, '$', null, 0);
  return { rows, budgetCapped };
}
