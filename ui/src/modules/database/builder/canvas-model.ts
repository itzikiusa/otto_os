// Bridges the builder's JOIN canvas (cards + drawn edges) and its clause
// model (model.ts). Pure; type-only imports, so node:test can load it.

import type {
  BuilderQuery,
  ColRef,
  CondGroup,
  Condition,
  Dialect,
  GroupItem,
  JoinSpec,
  JoinType,
  Op,
  OrderItem,
  RawCondition,
  SelectItem,
} from './model';

/** A table card on the canvas. `db` is the schema/database qualifier ('' =
 *  the connection's implicit one); `columns` come from its object detail. */
export interface CardTable {
  uid: string;
  db: string;
  table: string;
  alias: string;
  path: string;
  columns: { name: string; type: string }[] | null;
  pk: string[];
  fks: { columns: string[]; ref_table: string; ref_columns: string[] }[];
  x: number;
  y: number;
  /** How this card joins when no drawn edge ties it: CROSS, or a join whose
   *  ON (in `Clauses.joinOn`) pairs no columns. */
  joinType?: JoinType;
  /** "Use as a source": a statement kept verbatim as a derived table. */
  sql?: string;
  /** "Show selected only": the card lists its selected and joined columns (2.8). */
  selectedOnly?: boolean;
}

export interface CanvasEdge {
  id: string;
  fromUid: string;
  fromCol: string;
  toUid: string;
  toCol: string;
  type: JoinType;
  /** `from op to`; '=' when absent. */
  op?: Op;
  /** Written as USING (one name on both sides). */
  using?: boolean;
}

/** Everything the clause panel edits — the model minus FROM/JOIN (the canvas). */
export interface Clauses {
  distinct: boolean;
  select: SelectItem[];
  where: CondGroup;
  groupBy: GroupItem[];
  having: CondGroup;
  orderBy: OrderItem[];
  limit: number | null;
  offset: number | null;
  /** Extra ON conditions of a joined card (by uid), ANDed after its drawn pairs. */
  joinOn?: Record<string, CondGroup>;
}

/** What a query tab keeps of its canvas (QueryTab.builder): the cards, joins
 *  and clauses as drawn, the palette's database, and the tab text it matched
 *  (`sql` ≠ the tab's statement ⇒ stale; Visual re-reads the statement). */
export interface BuilderDoc {
  v: 1;
  tables: CardTable[];
  edges: CanvasEdge[];
  clauses: Clauses;
  db: string;
  sql: string;
}

/** LEFT ↔ RIGHT. */
export const flipJoin = (t: JoinType): JoinType => (t === 'LEFT' ? 'RIGHT' : t === 'RIGHT' ? 'LEFT' : t);

/**
 * Walk the edge graph from the base card (the first one) and emit JOINs in
 * reach order. Every edge between a newly reached card and the cards already
 * in scope becomes one ON condition, written as drawn (`from op to`), ANDed
 * with the card's extra conditions (`joinOn`). When the first tie points from
 * the new card back into scope, LEFT/RIGHT flip so the kept side stays the one
 * the user meant. Edges all marked USING (same name both sides, '=') are written
 * as USING. A card with no tie but a `joinType` or extra conditions joins once
 * the edges reach nothing more (CROSS when it has no condition).
 */
export function walkCanvas(
  tables: CardTable[],
  edges: CanvasEdge[],
  joinOn: Record<string, CondGroup> = {},
): { joins: JoinSpec[]; unreached: CardTable[] } {
  const base = tables[0];
  if (!base) return { joins: [], unreached: [] };
  const byUid = new Map(tables.map((t) => [t.uid, t]));
  const inScope = new Set([base.uid]);
  const joins: JoinSpec[] = [];
  const queue = [base.uid];
  const join = (t: CardTable): void => {
    inScope.add(t.uid);
    queue.push(t.uid);
    // All edges tying `t` to the tables already in scope.
    const ties = edges.filter(
      (x) =>
        (x.fromUid === t.uid && inScope.has(x.toUid) && x.toUid !== t.uid) ||
        (x.toUid === t.uid && inScope.has(x.fromUid) && x.fromUid !== t.uid),
    );
    const extra = joinOn[t.uid];
    const first = ties[0];
    let type: JoinType = first ? first.type : (t.joinType ?? 'INNER');
    if (first?.fromUid === t.uid) type = flipJoin(type);
    const table = { alias: t.alias, schema: t.db || null, table: t.table, ...(t.sql !== undefined ? { sql: t.sql } : {}) };
    if (type !== 'CROSS' && ties.length && !extra?.items.length && ties.every((x) => x.using && x.fromCol === x.toCol && (x.op ?? '=') === '=')) {
      joins.push({ type, table, on: null, using: ties.map((x) => x.fromCol) });
      return;
    }
    const pairs: Condition[] = ties.map((x) => ({
      kind: 'cond',
      id: x.id,
      target: { ref: { alias: (byUid.get(x.fromUid) as CardTable).alias, column: x.fromCol } },
      op: x.op ?? '=',
      right: { alias: (byUid.get(x.toUid) as CardTable).alias, column: x.toCol },
    }));
    const on: CondGroup | null = pairs.length
      ? { kind: 'group', id: `on-${t.uid}`, conj: 'AND', items: [...pairs, ...(extra?.items ?? [])] }
      : extra?.items.length ? extra : null;
    joins.push({ type: on ? (type === 'CROSS' ? 'INNER' : type) : 'CROSS', table, on });
  };
  const adj = new Map<string, string[]>();
  for (const e of edges) {
    let a = adj.get(e.fromUid);
    if (!a) { a = []; adj.set(e.fromUid, a); }
    a.push(e.toUid);
    let b = adj.get(e.toUid);
    if (!b) { b = []; adj.set(e.toUid, b); }
    b.push(e.fromUid);
  }
  let qHead = 0;
  for (;;) {
    while (qHead < queue.length) {
      const cur = queue[qHead++];
      for (const other of adj.get(cur) ?? []) {
        if (!inScope.has(other) && byUid.has(other)) join(byUid.get(other) as CardTable);
      }
    }
    const next = tables.find((t) => !inScope.has(t.uid) && (t.joinType || joinOn[t.uid]?.items.length));
    if (!next) break;
    join(next);
  }
  return { joins, unreached: tables.filter((t) => !inScope.has(t.uid)) };
}

/** FK joins to make at once when card `uid` is added: one per other card it
 *  has exactly one FK with. Two FKs to one table are ambiguous and stay
 *  suggestions. */
export function autoJoins(tables: CardTable[], edges: CanvasEdge[], uid: string): ReturnType<typeof fkSuggestions> {
  const mine = fkSuggestions(tables, edges).filter((s) => s.fromUid === uid || s.toUid === uid);
  const counts = new Map<string, number>();
  for (const s of mine) {
    const o = s.fromUid === uid ? s.toUid : s.fromUid;
    counts.set(o, (counts.get(o) ?? 0) + 1);
  }
  return mine.filter((s) => counts.get(s.fromUid === uid ? s.toUid : s.fromUid) === 1);
}

/** A join type change applies to every edge between the same two cards, so a
 *  composite key never shows LEFT on one badge and joins INNER (#163); an edge
 *  drawn the other way gets the mirrored type. */
export function setJoinType(edges: CanvasEdge[], id: string, type: JoinType): CanvasEdge[] {
  const e = edges.find((x) => x.id === id);
  if (!e) return edges;
  return edges.map((x) =>
    x.fromUid === e.fromUid && x.toUid === e.toUid ? { ...x, type } : x.fromUid === e.toUid && x.toUid === e.fromUid ? { ...x, type: flipJoin(type) } : x,
  );
}

/** The full builder model for the canvas + clauses. Clauses that reference a
 *  card not reached by a join are left out of the SQL (they'd name a table
 *  that isn't in FROM). */
export function toQuery(dialect: Dialect, tables: CardTable[], edges: CanvasEdge[], c: Clauses): BuilderQuery {
  const base = tables[0];
  const unreached = walkCanvas(tables, edges, c.joinOn).unreached;
  const out = new Set(unreached.map((t) => t.alias));
  const ok = (r: ColRef | null | undefined): boolean => !r || !out.has(r.alias);
  const types: Record<string, string> = {};
  for (const t of tables) for (const col of t.columns ?? []) types[`${t.alias}.${col.name}`] = col.type;
  const keepGroup = (g: CondGroup): CondGroup => ({
    ...g,
    items: g.items
      .filter((it) => it.kind !== 'cond' || (ok(it.target.ref) && ok(it.right)))
      .map((it) => (it.kind === 'group' ? keepGroup(it) : it)),
  });
  const joinOn = Object.fromEntries(Object.entries(c.joinOn ?? {}).map(([uid, g]) => [uid, keepGroup(g)]));
  const { joins } = walkCanvas(tables, edges, joinOn);
  return {
    dialect,
    distinct: c.distinct,
    from: base ? { alias: base.alias, schema: base.db || null, table: base.table, ...(base.sql !== undefined ? { sql: base.sql } : {}) } : null,
    joins,
    select: c.select.filter((s) => s.kind === 'expr' || ok(s.ref)),
    where: keepGroup(c.where),
    groupBy: c.groupBy.filter((g) => 'kind' in g || ok(g)),
    having: keepGroup(c.having),
    orderBy: c.orderBy.filter((o) => o.target.kind === 'select' || ok(o.target.ref)),
    limit: c.limit,
    offset: c.offset,
    types,
  };
}

function mapGroup(g: CondGroup, f: (r: ColRef) => ColRef | null): CondGroup {
  const items: (Condition | RawCondition | CondGroup)[] = [];
  for (const it of g.items) {
    if (it.kind === 'group') items.push(mapGroup(it, f));
    else if (it.kind === 'raw') items.push(it);
    else {
      const ref = f(it.target.ref);
      const right = it.right && f(it.right);
      if (ref && right !== null) items.push({ ...it, target: { ...it.target, ref }, ...(right ? { right } : {}) });
    }
  }
  return { ...g, items };
}

/** Apply `f` to every column ref in the clauses; `null` drops the node. */
export function mapRefs(c: Clauses, f: (r: ColRef) => ColRef | null): Clauses {
  const select: SelectItem[] = [];
  for (const s of c.select) {
    if (s.kind === 'expr') select.push(s);
    else if (s.kind === 'aggregate' && !s.ref) select.push(s);
    else {
      const ref = f(s.ref as ColRef);
      if (ref) select.push({ ...s, ref } as SelectItem);
    }
  }
  const selIds = new Set(select.map((s) => s.id));
  return {
    ...c,
    select,
    where: mapGroup(c.where, f),
    groupBy: c.groupBy.map((g) => ('kind' in g ? g : f(g))).filter((g): g is GroupItem => !!g),
    having: mapGroup(c.having, f),
    ...(c.joinOn ? { joinOn: Object.fromEntries(Object.entries(c.joinOn).map(([uid, g]) => [uid, mapGroup(g, f)])) } : {}),
    orderBy: c.orderBy.flatMap((o): OrderItem[] => {
      if (o.target.kind === 'select') return selIds.has(o.target.id) ? [o] : [];
      const ref = f(o.target.ref);
      return ref ? [{ ...o, target: { kind: 'column', ref } }] : [];
    }),
  };
}

/** `alias.column` (a column picker's option key) back to a ref. */
export function parseKey(k: string): ColRef {
  const i = k.indexOf('.');
  return { alias: k.slice(0, i), column: k.slice(i + 1) };
}

/** A card was renamed: every ref to its alias follows. */
export function renameAlias(c: Clauses, from: string, to: string): Clauses {
  return mapRefs(c, (r) => (r.alias === from ? { ...r, alias: to } : r));
}

/** A card was removed: drop everything that referenced it. */
export function dropAlias(c: Clauses, alias: string): Clauses {
  return mapRefs(c, (r) => (r.alias === alias ? null : r));
}

/** Derive a unique alias for `base` (`orders`, `orders_2`, …) — self-joins. */
export function uniqueAlias(base: string, taken: Set<string>): string {
  const root = base.replace(/[^A-Za-z0-9_]/g, '_') || 't';
  if (!taken.has(root)) return root;
  let i = 2;
  while (taken.has(`${root}_${i}`)) i += 1;
  return `${root}_${i}`;
}

/** FK-derived join suggestions between cards on the canvas that aren't
 *  joined yet — composite keys come back as one suggestion with every pair. */
export function fkSuggestions(
  tables: CardTable[],
  edges: CanvasEdge[],
): { fromUid: string; toUid: string; pairs: [string, string][]; label: string }[] {
  const out: { fromUid: string; toUid: string; pairs: [string, string][]; label: string }[] = [];
  const linked = (a: string, b: string): boolean =>
    edges.some((e) => (e.fromUid === a && e.toUid === b) || (e.fromUid === b && e.toUid === a));
  for (const t of tables) {
    for (const fk of t.fks) {
      const target = tables.find((x) => x.uid !== t.uid && x.table.toLowerCase() === fk.ref_table.toLowerCase());
      if (!target || linked(t.uid, target.uid)) continue;
      const pairs = fk.columns.map((c, i): [string, string] => [c, fk.ref_columns[i] ?? fk.ref_columns[0]]);
      if (!pairs.length) continue;
      out.push({
        fromUid: target.uid,
        toUid: t.uid,
        pairs: pairs.map(([a, b]) => [b, a]),
        label: `${t.alias}.${pairs.map((p) => p[0]).join('+')} → ${target.alias}.${pairs.map((p) => p[1]).join('+')}`,
      });
    }
  }
  return out;
}

/** Opening a statement: the canvas edges and extra ON conditions for its joins
 *  (`cards` = FROM then each joined table, in order). USING names a column of
 *  the tables already joined: the nearest one that has it. Top-level AND pairs
 *  between a card and one already joined become edges, as written; everything
 *  else stays an extra ON condition. A join with no edge keeps its type on the
 *  card (CROSS, or ON with no column pair). */
export function fromJoins(joins: JoinSpec[], cards: CardTable[], id: () => string): { cards: CardTable[]; edges: CanvasEdge[]; joinOn: Record<string, CondGroup> } {
  const uidOf = new Map(cards.map((c) => [c.alias, c.uid]));
  const out = cards.map((c) => ({ ...c }));
  const edges: CanvasEdge[] = [];
  const joinOn: Record<string, CondGroup> = {};
  for (const [k, j] of joins.entries()) {
    const card = out[k + 1];
    const earlier = new Set(out.slice(0, k + 1).map((c) => c.uid));
    const before = edges.length;
    if (j.using) {
      for (const col of j.using) {
        const other = out.slice(0, k + 1).reverse().find((c) => c.columns?.some((x) => x.name === col)) ?? out[k];
        edges.push({ id: id(), fromUid: other.uid, fromCol: col, toUid: card.uid, toCol: col, type: j.type, using: true });
      }
    } else if (j.on) {
      const extra: (Condition | RawCondition | CondGroup)[] = [];
      for (const it of j.on.conj === 'AND' && !j.on.not ? j.on.items : []) {
        const a = it.kind === 'cond' && it.right && !it.target.fn && CMP_OPS.includes(it.op) ? uidOf.get(it.target.ref.alias) : undefined;
        const b = it.kind === 'cond' && it.right ? uidOf.get(it.right.alias) : undefined;
        if (it.kind === 'cond' && it.right && a && b && (a === card.uid ? earlier.has(b) : b === card.uid && earlier.has(a))) {
          // walkCanvas flips LEFT/RIGHT for an edge drawn from the new card; pre-flip so it reads back as written.
          edges.push({ id: id(), fromUid: a, fromCol: it.target.ref.column, toUid: b, toCol: it.right.column, type: a === card.uid ? flipJoin(j.type) : j.type, ...(it.op !== '=' ? { op: it.op } : {}) });
        } else extra.push(it);
      }
      if (edges.length === before) joinOn[card.uid] = j.on;
      else if (extra.length) joinOn[card.uid] = { ...j.on, items: extra };
    }
    if (edges.length === before) card.joinType = j.type;
  }
  return { cards: out, edges, joinOn };
}
const CMP_OPS: Op[] = ['=', '!=', '<', '<=', '>', '>='];

/** "Use as FROM table" (#168): the card moves first; its extra ON conditions
 *  move to the old FROM card, which now joins in its place. */
export function asFrom(tables: CardTable[], joinOn: Record<string, CondGroup> | undefined, uid: string, gid: string): { tables: CardTable[]; joinOn: Record<string, CondGroup> | undefined } {
  const t = tables.find((x) => x.uid === uid);
  const old = tables[0];
  if (!t || !old) return { tables, joinOn };
  const next = [t, ...tables.filter((x) => x.uid !== uid)];
  const mine = joinOn?.[uid];
  if (!mine || !joinOn) return { tables: next, joinOn };
  const { [uid]: _, ...rest } = joinOn;
  const theirs = joinOn[old.uid];
  return { tables: next, joinOn: { ...rest, [old.uid]: theirs?.items.length ? { kind: 'group', id: gid, conj: 'AND', items: [theirs, mine] } : mine } };
}
