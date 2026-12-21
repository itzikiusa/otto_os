import { safeJsonParseResult } from '../../lib/safeJson.ts';
import type { ObjectDetail, DbGraphEdge, DbSchemaGraph } from '../../lib/api/types';

export function metadata(detail: ObjectDetail) {
  const items = new Map<string,string>();
  for (const col of detail.columns) {
    items.set('Column ' + col.name, [col.data_type, col.nullable ? 'nullable' : 'required', col.default == null ? 'no default' : 'default ' + col.default, col.extra].filter(Boolean).join(' · '));
    if (col.collation) items.set('Collation ' + col.name, col.collation);
  }
  items.set('Primary key', detail.primary_key.join(', ') || 'None');
  for (const index of detail.indexes) items.set('Index ' + index.name, [index.unique ? 'unique' : 'nonunique', index.method, index.columns.join(', ')].filter(Boolean).join(' · '));
  for (const fk of detail.foreign_keys) items.set('Reference ' + fk.name, fk.columns.join(', ') + ' → ' + [fk.ref_schema, fk.ref_table].filter(Boolean).join('.') + ' (' + fk.ref_columns.join(', ') + ')');
  return items;
}

export function metadataDiff(left: Map<string,string>, right: Map<string,string>) {
  return [...new Set([...left.keys(),...right.keys()])].filter(k => left.get(k) !== right.get(k))
    .map(k => ({ field:k, before:left.get(k) ?? 'Missing', after:right.get(k) ?? 'Missing' }));
}

export function filterIndexes(detail: ObjectDetail, field: string) {
  return detail.indexes.filter(i => i.columns[0] === field).map(i => i.name);
}

type Position = { x:number; y:number };
export type DiagramLayout = { positions:[string,Position][]; relationships:string[] };
function edgeIdentity(e: DbGraphEdge) {
  return JSON.stringify([e.from_table,e.from_columns,e.to_schema,e.to_table,e.to_columns]);
}

export function diagramLayout(graph: DbSchemaGraph, positions: Map<string,Position>): DiagramLayout {
  return { positions:[...positions], relationships:graph.edges.map(edgeIdentity) };
}

export function readLayout(graph: DbSchemaGraph, raw: string | null) {
  const positions = new Map<string,Position>();
  const removed:string[] = [];
  if (!raw) return { positions, removed };
  try {
    const parsed = safeJsonParseResult<DiagramLayout>(raw);
    if (!parsed.ok) return { positions, removed };
    const stored = parsed.value;
    const ids = new Set(graph.tables.map(t => t.id));
    for (const [id,p] of stored.positions) {
      if (ids.has(id) && Number.isFinite(p?.x) && Number.isFinite(p?.y) && Math.abs(p.x) < 1e6 && Math.abs(p.y) < 1e6) positions.set(id,p);
    }
    if (!graph.truncated && graph.relationships) {
      const current = new Set(graph.edges.map(edgeIdentity));
      for (const key of stored.relationships) if (!current.has(key)) {
        const edge = safeJsonParseResult<[string, string[], string, string, string[]]>(key);
        if (!edge.ok) continue;
        const [from,cols,schema,to,target] = edge.value;
        removed.push(from + ' (' + cols.join(', ') + ') → ' + schema + '.' + to + ' (' + target.join(', ') + ')');
      }
    }
  } catch { return {positions:new Map<string,Position>(), removed:[] as string[]}; }
  return {positions,removed};
}
