import { getCollator } from '../../lib/intlCache.ts';
// Pure model of the Connections list (ConnectionsPage): one row shape for
// saved profiles and Kafka clusters, the words each row says, the search /
// filter, and the grouping into sections. No Svelte, no fetches — unit-tested
// in ui/unit/connectionRows.test.ts.

import type { BrokerCluster, Connection, ConnectionSection, Id } from '../../lib/api/types';
import type { ConnCheck } from '../../lib/stores/connectionList.svelte';
import { resourceWord, type StatusWord } from '../../lib/statusWords.ts';
import { connectionRoute, hostOf } from '../../lib/database/connectionTarget.ts';
import { KIND_LABEL } from '../../lib/database/kindLabel.ts';
import { addressMatches, bootstrapAddresses, connectionHops, sshHops } from './connectionEndpoints.ts';
import { fuzzyMatch } from '../../lib/commandSearch.ts';

export { KIND_LABEL, hostOf };

export type RowKind = Connection['kind'] | 'kafka';

/** The filter menu's kind order. */
export const DATABASE_KINDS: Connection['kind'][] = ['mysql', 'postgres', 'clickhouse', 'mongodb', 'redis'];
export const KIND_ORDER: RowKind[] = [...DATABASE_KINDS, 'ssh', 'kafka', 'custom'];

export interface ListItem {
  id: Id;
  name: string;
  kind: RowKind;
  /** "orders-db.internal:3306", "bastion → prod-mysql", "broker-1:9092". */
  host: string;
  database?: string;
  destination: string;
  via?: string;
  hops?: string[];
  addresses?: string[];
  sectionId: Id | null;
  environment: Connection['environment'];
  readOnly: boolean;
  lastOpened: string | null;
  conn?: Connection;
  cluster?: BrokerCluster;
}

export function fromConnection(c: Connection): ListItem {
  const { explorer, terminal } = connectionHops(c);
  const hops = [...new Set([...explorer, ...terminal])];
  const db = c.params?.database || c.params?.db;
  return {
    id: c.id,
    name: c.name,
    kind: c.kind,
    ...connectionRoute(c),
    hops, via: (explorer.length ? explorer : terminal).join(' → '),
    database: DATABASE_KINDS.includes(c.kind) && typeof db === 'string' ? db.trim() : '',
    sectionId: c.section_id,
    environment: c.environment,
    readOnly: c.read_only,
    lastOpened: c.last_opened_at ?? null,
    conn: c,
  };
}

export function fromCluster(cl: BrokerCluster): ListItem {
  const addresses = bootstrapAddresses(cl.bootstrap_servers);
  const host = addresses[0] ?? '';
  const hops = sshHops(cl.ssh);
  return {
    id: cl.id,
    name: cl.name,
    kind: 'kafka',
    host, destination: host, addresses, hops, via: hops.join(' → '),
    sectionId: cl.section_id ?? null,
    environment: cl.environment,
    readOnly: cl.read_only,
    lastOpened: null,
    cluster: cl,
  };
}

export interface SectionIndex {
  paths: Map<Id, string>;
  parents: Map<Id, Id | null>;
  known: Set<Id>;
}

/** Section nesting has no fixed depth. Stop only at the root, a missing parent or a cycle. */
function pathFromSection(byId: ReadonlyMap<Id, ConnectionSection>, id: Id): string {
  const parts: string[] = [];
  const seen = new Set<Id>();
  let cur = byId.get(id);
  while (cur && !seen.has(cur.id)) {
    seen.add(cur.id);
    parts.push(cur.name);
    cur = cur.parent_id ? byId.get(cur.parent_id) : undefined;
  }
  return parts.reverse().join(' / ');
}

/** Precompute section paths and parent pointers once outside per-item loops. */
export function buildSectionIndex(sections: readonly ConnectionSection[]): SectionIndex {
  const byId = new Map<Id, ConnectionSection>();
  const parents = new Map<Id, Id | null>();
  const known = new Set<Id>();
  for (const s of sections) {
    byId.set(s.id, s);
    parents.set(s.id, s.parent_id ?? null);
    known.add(s.id);
  }
  const paths = new Map<Id, string>();
  for (const s of sections) paths.set(s.id, pathFromSection(byId, s.id));
  return { paths, parents, known };
}

/** "PLATFORM / STG" — the folder path of a section id ('' when none/unknown). */
export function sectionPath(sections: readonly ConnectionSection[], id: Id | null): string {
  if (!id) return '';
  return pathFromSection(new Map(sections.map((s) => [s.id, s])), id);
}

const MIN = 60_000;

/** A check older than this is history, not a current verdict. */
export const CHECK_FRESH_MS = 30 * MIN;

const AUTH_RE = /access denied|authenticat|password|auth failed|not authori[sz]ed|permission denied \(publickey|login failed|sasl/i;

export interface RowWord extends StatusWord {
  /** "tunnel refused" — why it can't connect (line 3), else null. */
  reason: string | null;
  historical?: boolean;
  /** "14 ms" for a fresh good check, else null. */
  latency: string | null;
  /** Tooltip: what was observed and when. */
  tip: string;
}

/** The row's state word from the last known check and its age — never from
 *  a test fired because the list rendered. `ago` formats the check's time
 *  (the page passes the app's one relative-time formatter, lib/stores/now). */
export function rowWord(check: ConnCheck | undefined, now: number, ago: (at: number) => string): RowWord {
  if (!check) return { ...resourceWord(null), reason: null, latency: null, tip: 'Not checked yet — open it or use Test' };
  const age = Math.max(0, now - check.at);
  const when = ago(check.at);
  if (!check.ok) {
    const msg = (check.message ?? '').trim();
    if (age > CHECK_FRESH_MS) {
      const word = 'Last check failed ' + when.replace(/^(\d+)m ago$/, '$1 min ago');
      return { word, tone: '', historical: true, reason: shortReason(msg) ?? 'No reason supplied',
        latency: null, tip: word + ' · ' + (msg || 'No reason supplied') };
    }
    const state = AUTH_RE.test(msg) ? 'auth' : 'error';
    return { ...resourceWord(state), reason: shortReason(msg) ?? 'No reason supplied', latency: null, tip: `${msg || 'The server gave no reason'} (${when})` };
  }
  if (age > CHECK_FRESH_MS) return { ...resourceWord(null), reason: null, latency: null, tip: `Last checked ${when}` };
  const latency = check.latencyMs != null ? `${Math.round(check.latencyMs)} ms` : null;
  // Closed rows never claim green "Connected" from a past check — only an open,
  // live workbench session (liveRowWord) says "Connected".
  return { ...resourceWord('reachable'), reason: null, latency, tip: `Last checked ${when}${check.serverVersion ? ` · ${check.serverVersion}` : ''}` };
}

/** Row status word, preferring live open workbench state (ready DB, open
 *  Kafka cluster, active SSH tab) over a stale/missing last check. */
export function liveRowWord(
  live: 'connected' | 'connecting' | null,
  latencyMs: number | null | undefined,
  check: ConnCheck | undefined,
  now: number,
  ago: (at: number) => string,
): RowWord {
  if (live === 'connected') {
    const latency = latencyMs != null ? `${Math.round(latencyMs)} ms` : null;
    const ver = check?.ok && check.serverVersion ? ` · ${check.serverVersion}` : '';
    return { ...resourceWord('connected'), reason: null, latency, tip: `Open in workbench${ver}` };
  }
  if (live === 'connecting') {
    return { word: 'Connecting…', tone: '', reason: null, latency: null, tip: 'Connecting in workbench…' };
  }
  return rowWord(check, now, ago);
}

/** First clause of a driver error, short enough for line 3. */
export function shortReason(msg: string): string | null {
  const m = msg.replace(/\s+/g, ' ').trim();
  if (!m) return null;
  const first = m.split(/(?<=[a-z)])[.:;] |\n/i)[0] ?? m;
  return first.length > 60 ? `${first.slice(0, 57)}…` : first;
}

export interface ListFilter {
  q: string;
  /** 'all', a group (database or broker), or one kind. */
  kind: string;
  /** null = every section; '' = ungrouped only. */
  section: Id | null;
}

const SEP_RE = /[\s\-_/.,:|→]+/;
const BOUNDARY_CHARS = ' -_/.,:|→';

function normalizeSeps(s: string): string {
  return s.trim().toLowerCase().split(SEP_RE).filter(Boolean).join(' ');
}

function envAliases(env: Connection['environment']): string {
  if (env === 'prod') return 'prod production';
  if (env === 'staging') return 'staging stg';
  if (env === 'dev') return 'dev development';
  return '';
}

function isBoundary(text: string, idx: number): boolean {
  if (idx <= 0) return true;
  if (BOUNDARY_CHARS.includes(text[idx - 1])) return true;
  // CamelCase boundary (e.g. `ClickHouse` -> `H`).
  const prev = text[idx - 1];
  const cur = text[idx];
  return prev >= 'a' && prev <= 'z' && cur >= 'A' && cur <= 'Z';
}

function boundarySubstr(text: string, lower: string, tok: string): number {
  let pos = lower.indexOf(tok);
  while (pos !== -1) {
    if (isBoundary(text, pos)) return pos;
    pos = lower.indexOf(tok, pos + 1);
  }
  return -1;
}

/** Match short acronym/initial queries (e.g. `ch` → `ClickHouse`, `ap` → `ams - prod`). */
function initialsMatch(text: string, tok: string): number | null {
  if (tok.length < 2) return null;
  const starts: number[] = [];
  for (let i = 0; i < text.length; i++) {
    if (!BOUNDARY_CHARS.includes(text[i]) && isBoundary(text, i)) starts.push(i);
  }
  if (starts.length < tok.length) return null;
  let si = 0;
  let first = -1;
  let last = -1;
  for (let ti = 0; ti < tok.length; ti++) {
    const ch = tok[ti];
    let hit = -1;
    while (si < starts.length) {
      const idx = starts[si++];
      if (text[idx].toLowerCase() === ch) { hit = idx; break; }
    }
    if (hit < 0) return null;
    if (first < 0) first = hit;
    last = hit;
  }
  return 64 - (last - first) * 0.25;
}

function scoreTokenInField(text: string, tok: string, fuzzy: boolean): { score: number; pos: number } | null {
  if (!text) return null;
  const lower = text.toLowerCase();
  if (lower === tok) return { score: 120, pos: 0 };
  if (lower.startsWith(tok)) return { score: 100 - Math.min(20, (lower.length - tok.length) * 0.25), pos: 0 };
  const wb = boundarySubstr(text, lower, tok);
  if (wb >= 0) return { score: 86 - Math.min(18, wb * 0.15) - Math.min(10, (lower.length - tok.length) * 0.1), pos: wb };
  // A staging shortcut must not select an unrelated PostgreSQL host.
  if (/^(stg|staging|prod|production|dev|development)$/.test(tok)) return null;
  const sub = lower.indexOf(tok);
  if (sub >= 0) return { score: 70 - Math.min(18, sub * 0.15) - Math.min(10, (lower.length - tok.length) * 0.1), pos: sub };

  if (!fuzzy) return null;
  const init = initialsMatch(text, tok);
  if (init !== null) return { score: init, pos: 0 };

  // Compact fuzzy subsequence for 3+ char tokens (e.g. `prd` → `prod`, `amsprd` → `ams - prod`).
  if (tok.length >= 3) {
    const fm = fuzzyMatch(tok, text);
    if (fm && fm.indices.length === tok.length) {
      const first = fm.indices[0];
      const last = fm.indices[fm.indices.length - 1];
      const span = last - first + 1;
      const maxSpan = tok.length * 3 + 4;
      let hasRunOrBoundary = isBoundary(text, first);
      for (let i = 1; i < fm.indices.length && !hasRunOrBoundary; i++) {
        if (fm.indices[i] === fm.indices[i - 1] + 1 || isBoundary(text, fm.indices[i])) hasRunOrBoundary = true;
      }
      if (span <= maxSpan && hasRunOrBoundary) {
        return { score: 30 + Math.max(0, fm.score), pos: first };
      }
    }
  }
  return null;
}

/** Score how closely `item` matches `f`. Returns `null` when excluded by kind,
 *  section, or query; `0` when the query is empty; and a positive relevance
 *  score (higher = closer) when `f.q` is non-empty. */
export function scoreMatch(
  item: ListItem,
  f: ListFilter,
  sections: readonly ConnectionSection[],
  sectionIndex?: SectionIndex,
  fuzzy = true,
): number | null {
  return bestMatch(item, f, sections, sectionIndex, fuzzy)?.score ?? null;
}

// Score each bootstrap independently so terms cannot be stitched across
// brokers. Keep the original cluster object (and ID) for every action.
function bestMatch(
  item: ListItem, f: ListFilter, sections: readonly ConnectionSection[],
  sectionIndex?: SectionIndex, fuzzy = true,
): { item: ListItem; score: number } | null {
  let best: { item: ListItem; score: number } | null = null;
  const addresses = f.q.trim() && item.addresses?.length ? item.addresses : null;
  const exact = addresses ? new Set(f.q.trim().toLowerCase().split(/\s+/).filter(term =>
    addresses.some(host => addressMatches(host, term)))) : undefined;
  for (const host of addresses ?? [item.host]) {
    const candidate = host === item.host ? item : { ...item, host, destination: host };
    const score = scoreCandidate(candidate, f, sections, sectionIndex, fuzzy, exact);
    if (score !== null && (!best || score > best.score)) best = { item: candidate, score };
  }
  return best;
}

function scoreCandidate(
  item: ListItem, f: ListFilter, sections: readonly ConnectionSection[],
  sectionIndex: SectionIndex | undefined, fuzzy: boolean, exact?: Set<string>,
): number | null {
  if (f.kind === 'database') {
    if (item.kind === 'kafka' || !DATABASE_KINDS.includes(item.kind)) return null;
  } else if (f.kind !== 'all' && item.kind !== (f.kind === 'broker' ? 'kafka' : f.kind)) return null;
  const idx = sectionIndex ?? (f.section !== null || f.q.trim().length > 0 ? buildSectionIndex(sections) : null);
  if (f.section !== null) {
    if (f.section === '' ? !!item.sectionId && idx!.known.has(item.sectionId) : !inSectionIndex(item.sectionId, f.section, idx!.parents)) return null;
  }
  const raw = f.q.trim().toLowerCase();
  if (!raw) return 0;

  // A complete address is one term. Splitting its digits allows a
  // different host or a longer port to match across unrelated fields.
  const queryTokens: string[] = [];
  let address = false;
  for (const term of raw.split(/\s+/)) {
    if (item.cluster && /^:?\d+$/.test(term)) {
      if (!item.destination.endsWith(':' + term.replace(/^:/, ''))) return null;
      address = true;
    } else if (exact?.has(term)) {
      if (!addressMatches(item.destination, term)) return null;
      address = true;
    } else if (/^\[[^\]]+\]$/.test(term) || /^(?:[^:]+|\[.+\]):\d+$/.test(term) || /^(?:\d{1,3}\.){3}\d{1,3}$/.test(term)) {
      address = true;
      if (!addressMatches(item.destination, term) && !item.hops?.some(h => addressMatches(h, term, true))) return null;
    } else {
      queryTokens.push(...term.split(SEP_RE).filter(Boolean));
    }
  }
  if (!queryTokens.length) {
    if (address) return 100;
    queryTokens.push(raw);
  }

  const fields: { key: 'name' | 'section' | 'host' | 'database' | 'env' | 'kind'; text: string; weight: number }[] = [
    { key: 'name', text: item.name, weight: 1.0 },
    { key: 'section', text: item.sectionId ? (idx!.paths.get(item.sectionId) ?? '') : '', weight: 0.78 },
    { key: 'database', text: item.database ?? '', weight: 0.85 },
    { key: 'host', text: item.destination, weight: 0.72 },
    ...(item.hops ?? []).map(text => ({ key: 'host' as const, text, weight: 0.7 })),
    { key: 'env', text: envAliases(item.environment), weight: 0.65 },
    { key: 'kind', text: `${item.kind} ${KIND_LABEL[item.kind]}${item.kind === 'postgres' ? ' pg' : ''}`, weight: 0.6 },
  ];

  let total = 0;
  let allInName = true;
  const namePositions: number[] = [];

  for (const tok of queryTokens) {
    let best = -1;
    let nameHitPos = -1;
    for (const field of fields) {
      const hit = scoreTokenInField(field.text, tok, fuzzy);
      if (!hit) continue;
      const weighted = hit.score * field.weight;
      if (weighted > best) best = weighted;
      if (field.key === 'name') nameHitPos = hit.pos;
    }
    if (best < 0) return null;
    total += best;
    if (nameHitPos >= 0) namePositions.push(nameHitPos);
    else allInName = false;
  }

  // Whole-query closeness bonuses on `name`.
  const nameLower = item.name.toLowerCase();
  const normName = normalizeSeps(item.name);
  const normQuery = normalizeSeps(raw);
  if (nameLower === raw) total += 80;
  else if (normQuery && normName === normQuery) total += 65;
  else if (normQuery && normName.startsWith(normQuery)) total += 35;

  if (allInName) {
    total += 30;
    if (namePositions.length > 1) {
      let inOrder = true;
      for (let i = 1; i < namePositions.length; i++) {
        if (namePositions[i] < namePositions[i - 1]) { inOrder = false; break; }
      }
      if (inOrder) total += 15;
    }
  }
  total += Math.max(0, 10 - item.name.length * 0.15);
  return total;
}

export function matches(item: ListItem, f: ListFilter, sections: readonly ConnectionSection[]): boolean {
  return scoreMatch(item, f, sections) !== null;
}

/** Filter and rank connections by fuzzy closeness (closest match first, then
 *  connected-first on ties, then alphabetical). */
export function rankItems(
  items: readonly ListItem[],
  f: ListFilter,
  sections: readonly ConnectionSection[],
  isConnected?: (item: ListItem) => boolean,
): ListItem[] {
  const idx = buildSectionIndex(sections);
  const scored: { item: ListItem; score: number }[] = [];
  // A common folder like "Platform / Services" can fuzzy-match "ams"
  // on every row. Only offer subsequences if direct matches are exhausted.
  for (const fuzzy of [false, true]) {
    for (const item of items) {
      const hit = bestMatch(item, f, sections, idx, fuzzy);
      if (hit) scored.push(hit);
    }
    if (scored.length || !f.q.trim()) break;
  }
  scored.sort((a, b) => {
    if (b.score !== a.score) return b.score - a.score;
    if (isConnected) {
      const connDiff = (isConnected(a.item) ? 0 : 1) - (isConnected(b.item) ? 0 : 1);
      if (connDiff !== 0) return connDiff;
    }
    return byName(a.item, b.item);
  });
  return scored.map((x) => x.item);
}

/** Whether `id` is `target` or nested under it. */
function inSectionIndex(id: Id | null, target: Id, parents: Map<Id, Id | null>): boolean {
  const seen = new Set<Id>();
  for (let cur = id; cur && !seen.has(cur); cur = parents.get(cur) ?? null) {
    if (cur === target) return true;
    seen.add(cur);
  }
  return false;
}

export interface ListGroup {
  key: string;
  /** "PLATFORM / STG", "Ungrouped" — null when there is only one
   *  plain group (no sections at all): no heading then. */
  label: string | null;
  items: ListItem[];
  /** The section behind a group (its ⋯ menu), null for Ungrouped. */
  section: ConnectionSection | null;
  /** Keep a section with only pins manageable without calling it empty. */
  allPinned?: boolean;
}

const SECTION_COLLATOR = getCollator();

const byName = (a: ListItem, b: ListItem): number => SECTION_COLLATOR.compare(a.name, b.name);

/** Sections in tree order (parents before children, by position then name). */
export function orderedSections(sections: readonly ConnectionSection[]): ConnectionSection[] {
  const byParent = new Map<Id | null, ConnectionSection[]>();
  for (let i = 0; i < sections.length; i++) {
    const s = sections[i];
    const parent = s.parent_id ?? null;
    const bucket = byParent.get(parent);
    if (bucket) bucket.push(s);
    else byParent.set(parent, [s]);
  }
  const out: ConnectionSection[] = [];
  const walk = (parent: Id | null): void => {
    const kids = byParent.get(parent);
    if (!kids) return;
    kids.sort((a, b) => a.position - b.position || SECTION_COLLATOR.compare(a.name, b.name));
    for (let i = 0; i < kids.length; i++) {
      const s = kids[i];
      out.push(s);
      walk(s.id);
    }
  };
  walk(null);
  return out;
}

/**
 * The list's groups: one per section (tree order, the path as its heading),
 * then "Ungrouped". With no sections at all it is one heading-less group.
 * Empty sections are listed too (so they can be renamed or deleted) unless a
 * search or filter is narrowing the list.
 *
 * When `isConnected` is provided, connected rows sort FIRST within every group
 * (alphabetical among connected, then alphabetical among non-connected), and
 * groups with at least one connected row sort FIRST (preserving tree order
 * within connected groups, then tree order within non-connected groups).
 */
export function groupItems(
  items: readonly ListItem[],
  sections: readonly ConnectionSection[],
  narrowed: boolean,
  isConnected?: (item: ListItem) => boolean,
  isPinned: (item: ListItem) => boolean = (item) => !!item.conn?.pinned,
): ListGroup[] {
  const sortItems = (list: ListItem[]): ListItem[] => {
    if (!isConnected) return list.sort(byName);
    return list.sort((a, b) => (isConnected(a) ? 0 : 1) - (isConnected(b) ? 0 : 1) || byName(a, b));
  };
  const pins = items.filter(isPinned);
  const regular = pins.length ? items.filter(item => !isPinned(item)) : items;
  const first: ListGroup[] = pins.length
    ? [{ key: 'pinned', label: 'Pinned', items: pins.sort(byName), section: null }]
    : [];
  const groups: ListGroup[] = [];
  if (sections.length === 0) {
    if (regular.length) groups.push({ key: 'all', label: pins.length ? 'Other connections' : null, items: sortItems([...regular]), section: null });
    return [...first, ...groups];
  }
  const idx = buildSectionIndex(sections);
  const bySection = new Map<Id, ListItem[]>();
  const looseList: ListItem[] = [];
  const pinnedSections = new Set(pins.map(item => item.sectionId));
  for (const item of regular) {
    if (!item.sectionId || !idx.known.has(item.sectionId)) {
      looseList.push(item);
    } else {
      let bucket = bySection.get(item.sectionId);
      if (!bucket) {
        bucket = [];
        bySection.set(item.sectionId, bucket);
      }
      bucket.push(item);
    }
  }
  for (const s of orderedSections(sections)) {
    const inIt = sortItems(bySection.get(s.id) ?? []);
    if (inIt.length === 0 && narrowed) continue;
    groups.push({ key: s.id, label: idx.paths.get(s.id) ?? s.name, items: inIt, section: s, allPinned: !inIt.length && pinnedSections.has(s.id) });
  }
  if (looseList.length > 0) groups.push({ key: 'ungrouped', label: 'Ungrouped', items: sortItems(looseList), section: null });
  if (!isConnected) return [...first, ...groups];
  const active: ListGroup[] = [];
  const rest: ListGroup[] = [];
  for (const g of groups) (g.items.some(isConnected) ? active : rest).push(g);
  return [...first, ...active, ...rest];
}

export type LibraryView = 'library' | 'pinned' | 'recent';
export type DirectoryColumn = 'name' | 'kind' | 'destination' | 'environment' | 'session';
export type DirectoryOrder = { column: DirectoryColumn; descending: boolean; sessions?: ReadonlyMap<string, string> };

const DIR_COLLATOR = getCollator(undefined, { numeric: true });

// A saved profile stays in its folder, even after pinning or opening.
// Recent uses an ID snapshot taken at entry so opening a tab never moves
// the item under the pointer on return. Always resolve against current access.
export function recentIds(items: readonly ListItem[]): string[] {
  const dec: { item: ListItem; ts: number }[] = [];
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (it.lastOpened) dec.push({ item: it, ts: Date.parse(it.lastOpened) });
  }
  dec.sort((a, b) => b.ts - a.ts || byName(a.item, b.item));
  return dec.map((d) => d.item.id);
}

export function directoryGroups(
  items: ListItem[], sections: ConnectionSection[], view: LibraryView, narrowed: boolean,
  searching: boolean, order: DirectoryOrder | null,
): ListGroup[] {
  const groups: ListGroup[] = searching || view !== 'library'
    ? [{ key: view, label: null, items, section: null }]
    : groupItems(items, sections, narrowed, undefined, () => false);
  if (!order) return groups;
  const dir = order.descending ? -1 : 1;
  const value = (item: ListItem) => order.column === 'session' ? order.sessions?.get(item.id) ?? 'zz'
    : order.column === 'kind' ? KIND_LABEL[item.kind] : item[order.column];
  return groups.map(g => {
    const dec = g.items.map((item) => ({ item, v: value(item) }));
    dec.sort((a, b) => dir * DIR_COLLATOR.compare(a.v, b.v) || byName(a.item, b.item));
    return { ...g, items: dec.map((d) => d.item) };
  });
}

/** Resolve the active search match by connection ID so reordering never silently shifts selection. */
export function resolveActiveSearchItem<T extends { id: string }>(
  items: readonly T[],
  activeId: string | null,
): T | null {
  if (items.length === 0) return null;
  if (activeId) {
    const hit = items.find((item) => item.id === activeId);
    if (hit) return hit;
  }
  return items[0];
}

/** Step keyboard selection to the next/previous item ID in `items`. */
export function stepSearchSelection<T extends { id: string }>(
  items: readonly T[],
  activeId: string | null,
  delta: 1 | -1,
): string | null {
  if (items.length === 0) return null;
  const active = resolveActiveSearchItem(items, activeId);
  const curIdx = active ? items.findIndex((item) => item.id === active.id) : 0;
  const baseIdx = curIdx >= 0 ? curIdx : 0;
  const nextIdx = (baseIdx + delta + items.length) % items.length;
  return items[nextIdx]?.id ?? null;
}

export const directoryColumns = [
    ['name', 'Connection'], ['kind', 'Engine'], ['destination', 'Destination'], ['environment', 'Environment'], ['session', 'Session'],
  ] as const;
