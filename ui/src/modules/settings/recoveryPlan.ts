import type { RestorePreview, StateArchive } from '../../lib/api/types';

export interface Selection {
  from: string;
  to: string;
  copies: Record<number, string> | null;
}
type Row = Record<string, unknown>;
const pathFields = new Set(['root_path', 'path', 'repo_path', 'cwd', 'working_directory', 'worktree_path', 'project_path', 'key_path']);
const userHome = /^\/Users\/[a-zA-Z0-9_-][a-zA-Z0-9._-]*$/;
const docExt = /\.(md|txt|csv|json|jsonl|d2|mmd|png|jpe?g|webp|pdf|log)$/i;

export function canCopy(file: StateArchive['files'][number]) {
  return !['data-ide-plugins', 'data-design/blobs'].includes(file.root) && docExt.test(file.path);
}

/** Select the exact input for preview AND apply. Never change source rows. */
export function prepareArchive(source: StateArchive, selection: Selection) {
  const { copies, from, to } = selection;
  if (copies) {
    const names = new Set<string>();
    const files = Object.entries(copies).map(([index, entered]) => {
      const original = source.files[Number(index)];
      const name = entered.trim().normalize('NFC');
      if (!original || !canCopy(original) || !name || name.startsWith('.') || /[\\/:\u0000-\u001f]/u.test(name)
          || name.split('.').pop()?.toLowerCase() !== original.path.split('.').pop()?.toLowerCase()
          || !docExt.test(name) || new TextEncoder().encode(name).length > 255) {
        throw new Error('Use a single filename with its original extension.');
      }
      if (names.has(name.toLowerCase())) throw new Error('Give each copy a different name.');
      names.add(name.toLowerCase());
      return { ...original, root: 'data-library', path: 'Recovered/' + name };
    });
    if (!files.length) throw new Error('Select one or more documents to recover.');
    return { ...source, records: {}, roots: [{ id: 'data-library', kind: 'data', owner_id: 'library' }], files,
      reconnect: [], excluded: ['All saved records and unselected files. Copies go to library/Recovered.'] };
  }
  if (!from && !to) return source;
  if (!userHome.test(from) || !userHome.test(to) || from === to) {
    throw new Error('Enter two different Mac home folders such as /Users/alex and /Users/sam.');
  }
  let changed = 0;
  const records = Object.fromEntries(Object.entries(source.records).map(([table, rows]) => [table, rows.map(row => {
    let next = row;
    for (const [field, value] of Object.entries(row)) {
      if (table === 'vaults' || !pathFields.has(field) || typeof value !== 'string'
          || !(value === from || value.startsWith(from + '/'))) continue;
      if (value.split('/').some(s => s === '..' || s === '.')) throw new Error('A path contains a relative component. Review it before remapping.');
      next = { ...next, [field]: to + value.slice(from.length) };
      changed++;
    }
    return next;
  })]));
  if (!changed) throw new Error('No eligible saved paths start in this home folder.');
  return { ...source, records };
}

/** Resolve through the installed schema, including composite foreign keys.
 * Start at workspace-scoped rows and walk outward once per row. A cycle
 * cannot duplicate an item, and direct workspace ownership always wins. */
export function dependencies(a: StateArchive, relationships: RestorePreview['dependencies'] = []) {
  const workspaces = new Map((a.records.workspaces ?? []).map(w => [String(w.id), String(w.name)]));
  const children = new Map<Row, { row: Row; table: string }[]>();
  const paths = new Map<Row, { workspace: string; label: string }>();
  const queue: Row[] = [];
  for (const [table, rows] of Object.entries(a.records)) {
    for (const row of rows) {
      const id = table === 'workspaces' ? row.id : row.workspace_id ?? row.ws_id;
      if (id == null) continue;
      paths.set(row, { workspace: String(id), label: table });
      queue.push(row);
    }
  }
  for (const { parent, child, keys } of relationships) {
    const index = new Map<string, Row>();
    const key = (row: Row, side: 0 | 1) => {
      const values = keys.map(pair => row[pair[side]]);
      return values.some(value => value == null) ? null : JSON.stringify(values);
    };
    for (const row of a.records[parent] ?? []) {
      const value = key(row, 1);
      if (value != null) index.set(value, row);
    }
    for (const row of a.records[child] ?? []) {
      if (paths.has(row)) continue;
      const value = key(row, 0);
      const owner = value && index.get(value);
      if (!owner) continue;
      const list = children.get(owner) ?? [];
      list.push({ row, table: child });
      children.set(owner, list);
    }
  }
  for (let i = 0; i < queue.length; i++) {
    const parent = paths.get(queue[i])!;
    for (const { row, table } of children.get(queue[i]) ?? []) {
      if (paths.has(row)) continue;
      const prefix = parent.label.length > 240 ? '…' + parent.label.slice(-200) : parent.label;
      paths.set(row, { workspace: parent.workspace, label: prefix + ' → ' + table });
      queue.push(row);
    }
  }
  const groups = new Map<string | undefined, Map<string, number>>();
  for (const [table, rows] of Object.entries(a.records)) {
    for (const row of rows) {
      const path = paths.get(row);
      const group = groups.get(path?.workspace) ?? new Map<string, number>();
      const label = path?.label ?? table;
      group.set(label, (group.get(label) ?? 0) + 1);
      groups.set(path?.workspace, group);
    }
  }
  const duplicate = new Set<string>();
  const seen = new Set<string>();
  for (const name of workspaces.values()) {
    if (seen.has(name)) duplicate.add(name);
    seen.add(name);
  }
  return Array.from(groups, ([id, counts]) => {
    const title = id == null ? 'Global or unassigned' : workspaces.get(id) ?? 'Referenced workspace ' + id;
    const name = id != null && duplicate.has(title) ? title + ' · ' + id : title;
    return { name, counts: Array.from(counts).sort(([x], [y]) => x.localeCompare(y)) };
  });
}

const bindingTables = new Set([
  'connections', 'git_accounts', 'issue_accounts', 'aws_accounts', 'web_logins',
  'jenkins_controllers', 'argocd_connections', 'security_auth_profiles', 'mcp_servers',
]);

export function recoveryTasks(a: StateArchive) {
  const tasks = new Map<string, { owner: string; text: string; binding?: string }>();
  for (const text of a.reconnect) {
    const match = /^([a-z_]+)\/"([^"]+)":/.exec(text);
    const owner = match?.[1] ?? 'Other accounts';
    // Only the direct credential notice denotes a stored reference. An MCP
    // environment or header review can coexist with that notice for the same ID.
    const binding = match && bindingTables.has(owner) && text === match[0] + ' reconnect credentials'
      ? owner + '/' + match[2] : undefined;
    tasks.set(binding ?? text, { owner: owner.replaceAll('_', ' '), text, binding });
  }
  if (a.records.workspaces?.length) tasks.set('paths', { owner: 'Workspaces', text: 'Check repository folders on this Mac.' });
  if (a.records.scheduled_tasks?.length) tasks.set('schedules', { owner: 'Scheduled tasks', text: 'Check destinations and permissions before enabling tasks.' });
  return Array.from(tasks.values()).sort((x, y) => x.owner.localeCompare(y.owner));
}
