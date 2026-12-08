// The visual query builder's model: the types the canvas, the clause panel,
// the generator and the parser share (visual-builder.md 3.1, stage-1 subset),
// plus the constructors for an empty query. Pure and dependency-free.

export type Dialect = 'mysql' | 'postgres' | 'clickhouse';

export type AggFn =
  | 'COUNT'
  | 'COUNT_DISTINCT'
  | 'SUM'
  | 'AVG'
  | 'MIN'
  | 'MAX'
  | 'GROUP_CONCAT'
  | 'STRING_AGG'
  | 'groupArray'
  | 'uniq';

/** `column === '*'` only with COUNT. `alias` is the table alias in FROM/JOIN. */
export interface ColRef {
  alias: string;
  column: string;
}

export interface SourceTable {
  alias: string;
  schema?: string | null;
  table: string;
}

export type JoinType = 'INNER' | 'LEFT' | 'RIGHT' | 'FULL';

export interface JoinSpec {
  type: JoinType;
  table: SourceTable;
  /** Equality pairs, ANDed. `left` is on an already-joined table. */
  on: { left: ColRef; right: ColRef }[];
}

export type SelectItem =
  | { kind: 'column'; id: string; ref: ColRef; as?: string }
  | { kind: 'aggregate'; id: string; fn: AggFn; ref: ColRef | null; as?: string }
  | { kind: 'expr'; id: string; sql: string; as?: string };

export type Op =
  | '='
  | '!='
  | '<'
  | '<='
  | '>'
  | '>='
  | 'CONTAINS'
  | 'NOT_CONTAINS'
  | 'STARTS_WITH'
  | 'ENDS_WITH'
  | 'LIKE'
  | 'NOT_LIKE'
  | 'IN'
  | 'NOT_IN'
  | 'BETWEEN'
  | 'NOT_BETWEEN'
  | 'IS_NULL'
  | 'IS_NOT_NULL'
  | 'IS_TRUE'
  | 'IS_FALSE';

/** A predicate's left-hand side: a column, or (HAVING) an aggregate of one. */
export interface CondTarget {
  ref: ColRef;
  fn?: AggFn | null;
}

export interface Condition {
  kind: 'cond';
  id: string;
  target: CondTarget;
  op: Op;
  value?: string;
  /** Upper bound for BETWEEN. */
  value2?: string;
  /** Items for IN / NOT IN. */
  values?: string[];
}

export interface CondGroup {
  kind: 'group';
  id: string;
  conj: 'AND' | 'OR';
  items: (Condition | CondGroup)[];
}

export type OrderTarget = { kind: 'column'; ref: ColRef } | { kind: 'select'; id: string };

export interface OrderItem {
  id: string;
  target: OrderTarget;
  dir: 'ASC' | 'DESC';
  nulls: 'default' | 'first' | 'last';
}

/** A GROUP BY item: a column, or the n-th output column as written (`GROUP BY 1`). */
export type GroupItem = ColRef | { kind: 'ordinal'; n: number };

export interface BuilderQuery {
  dialect: Dialect;
  distinct: boolean;
  from: SourceTable | null;
  joins: JoinSpec[];
  select: SelectItem[];
  where: CondGroup;
  groupBy: GroupItem[];
  having: CondGroup;
  orderBy: OrderItem[];
  limit: number | null;
  offset: number | null;
  /** `alias.column` → engine type, for value typing and operator choice. */
  types?: Record<string, string>;
}

let seq = 0;
/** Monotonic id for model nodes (unique within a session). */
export function nid(prefix = 'n'): string {
  seq += 1;
  return `${prefix}${seq}`;
}

export function emptyGroup(conj: 'AND' | 'OR' = 'AND'): CondGroup {
  return { kind: 'group', id: nid('g'), conj, items: [] };
}

export function emptyQuery(dialect: Dialect): BuilderQuery {
  return {
    dialect,
    distinct: false,
    from: null,
    joins: [],
    select: [],
    where: emptyGroup(),
    groupBy: [],
    having: emptyGroup(),
    orderBy: [],
    limit: 100,
    offset: null,
  };
}
