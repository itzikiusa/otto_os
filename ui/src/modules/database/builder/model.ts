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
  /** "Use as a source": a statement kept verbatim as a derived table (never parsed). */
  sql?: string;
}

export type JoinType = 'INNER' | 'LEFT' | 'RIGHT' | 'FULL' | 'CROSS';

export interface JoinSpec {
  type: JoinType;
  table: SourceTable;
  /** Any predicate tree; null for CROSS and for USING. */
  on: CondGroup | null;
  /** `USING (a, b)`, generated back as USING. */
  using?: string[] | null;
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

// The design's Operand (3.1, stage 1): `target` is the left column operand,
// `value`/`value2` the typed value operands, `values` the IN list and `right` a
// column on the right of a comparison. Stage 2 adds sub-query operands.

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
  /** A comparison's right side is this column, not a value (`a.x >= b.y`). */
  right?: ColRef;
}

/** A predicate kept verbatim (`created_at > now() - interval 7 day`). */
export interface RawCondition {
  kind: 'raw';
  id: string;
  sql: string;
}

export interface CondGroup {
  kind: 'group';
  id: string;
  conj: 'AND' | 'OR';
  /** NOT ( … ). */
  not?: boolean;
  items: (Condition | RawCondition | CondGroup)[];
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
