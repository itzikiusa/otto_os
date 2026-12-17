// Pure matching rules for the two command surfaces. Only named sources
// consume an in: prefix. Ordinary command and Ask Otto input stays intact.
import type { SearchHit } from './api/types';
import type { Command } from './commands.svelte';
import type { EditorSnapshot } from './taskTargets.svelte';
import type { TaskLink } from './workspaceTasks';
import { rankCommands, type FrecencyMap, type Ranked } from './commandSearch.ts';

const sources = {
  conversation: 'session', file: 'file', symbol: 'symbol', pr: 'pr',
  issue: 'story', build: 'build', query: 'query', api: 'api_request',
  vault: 'vault_note', memory: 'memory', repo: 'repo', workflow: 'workflow',
  broker: 'broker_cluster', canvas: 'canvas', git: 'git',
} as const;
type Source = keyof typeof sources;
export type Artifact = { source: Source; key: string; temporary?: boolean; available?: () => boolean };
export const sourceHint = 'Filter with in:file report. Choose a source from ' + Object.keys(sources).join(', ') + '.';
export function artifactQuery(input: string) {
  const raw = input.trim();
  const m = /^in:([a-z]+)(?:\s+(.+))?$/i.exec(raw);
  const name = m?.[1].toLowerCase();
  const source = name && Object.hasOwn(sources, name) ? name as Source : null;
  const help = raw.toLowerCase() === 'in:';
  const term = source ? (m![2] ?? '').trim() : raw;
  const remote = help || source && ['file','symbol','conversation','pr','build','query','git'].includes(source) ? '' : term;
  const exact = /^(?:[a-z][a-z0-9_]*-\d+|#\d+)$/i.test(term);
  return { term, source, exact, help, remote };
}
export function threadQuery(input: string): string | null {
  const q = artifactQuery(input);
  return q.help || q.source && q.source !== 'conversation' ? null : q.term;
}

export type ArtifactQuery = ReturnType<typeof artifactQuery>;

export function linkedArtifact(link: TaskLink, identity: string): Artifact {
  switch (link.kind) {
    case 'product': return { source: 'issue', key: 'story:' + link.id };
    case 'api': return { source: 'api', key: 'api_request:' + link.id };
    case 'agents': case 'threads': return { source: 'conversation', key: 'session:' + link.id };
    case 'git': return { source: link.tab === 'pr' ? 'pr' : 'git', key: identity };
    case 'database': return { source: 'query', key: identity };
    case 'ci': return { source: 'build', key: identity };
    case 'ide': return { source: 'file', key: identity };
  }
}

export function target(cmd: Command): Artifact | null {
  if (cmd.artifact) return cmd.artifact;
  if (cmd.id.startsWith('repo.')) return { source: 'repo', key: 'repo:' + cmd.id.slice(5) };
  if (cmd.id.startsWith('session.')) return { source: 'conversation', key: 'session:' + cmd.id.slice(8) };
  if (cmd.id.startsWith('thread:')) return { source: 'conversation', key: 'session:' + cmd.id.slice(7) };
  return null;
}

const EXACT_KEY_RE_CACHE = new Map<string, RegExp>();
const EXACT_KEY_RE_CAP = 64;

// Issue keys can appear as keywords on the linked artifacts. A fuzzy
// subsequence or prefix of another key must not create a relationship.
function exactKey(q: ArtifactQuery): RegExp | null {
  if (!q.exact) return null;
  let re = EXACT_KEY_RE_CACHE.get(q.term);
  if (!re) {
    re = new RegExp('(?:^|[^a-z0-9_])' + q.term + '(?![a-z0-9_])', 'i');
    if (EXACT_KEY_RE_CACHE.size >= EXACT_KEY_RE_CAP) {
      const oldest = EXACT_KEY_RE_CACHE.keys().next().value;
      if (oldest !== undefined) EXACT_KEY_RE_CACHE.delete(oldest);
    }
    EXACT_KEY_RE_CACHE.set(q.term, re);
  }
  return re;
}

export function rankedArtifacts(
  commands: readonly Command[], threads: readonly Command[], q: ArtifactQuery,
  usage: FrecencyMap, now: number, limit: number,
) {
  const keys = new Set<string>();
  const rows: Ranked<Command>[] = [];
  // For a shared issue, let the first result from each source through
  // before filling the rest of the page with a long run of similar files.
  const first = new Set<Source>();
  const deferred: Ranked<Command>[] = [];
  const exact = exactKey(q);
  const eligible = (cmd: Command) => {
    const item = target(cmd);
    if (q.source && item?.source !== q.source) return false;
    return !exact || !item || exact.test(cmd.title + ' ' + (cmd.keywords ?? ''));
  };
  function add(row: Ranked<Command>) {
    const item = target(row.cmd);
    if (item) {
      if (keys.has(item.key) || item.available?.() === false) return;
      keys.add(item.key);
      if (exact && !q.source) {
        if (first.has(item.source)) { deferred.push(row); return; }
        first.add(item.source);
      }
    }
    rows.push(row);
  }
  if (!q.help) {
    for (const cmd of threads) if (eligible(cmd)) add({ cmd, score: 0, indices: [] });
    if (q.source) {
      // Keep all matching identities for the remaining count and remote
      // deduplication, but rank and highlight only one page of unique rows.
      const pinned = new Set(keys);
      const page = rankCommands(commands, q.term, usage, now, Math.max(1, limit - rows.length), cmd => {
        const item = target(cmd);
        if (!item || item.source !== q.source || pinned.has(item.key) || item.available?.() === false) return null;
        if (exact && !exact.test(cmd.title + ' ' + (cmd.keywords ?? ''))) return null;
        keys.add(item.key);
        return item.key;
      });
      return { visible: rows.concat(page).slice(0, limit), more: Math.max(0, keys.size - limit), keys };
    }
    const pool = q.exact ? commands.filter(eligible) : commands;
    for (const row of rankCommands(pool, q.term, usage, now, q.exact ? Infinity : limit)) add(row);
  }
  for (const row of deferred) rows.push(row);
  const take = q.source || q.exact ? limit : rows.length;
  return { visible: rows.slice(0, take), more: Math.max(0, rows.length - take), keys };
}

export function uniqueHits(hits: readonly SearchHit[], q: ArtifactQuery) {
  const seen = new Set<string>();
  const exact = exactKey(q);
  return hits.filter(hit => {
    if (q.help || q.source && sources[q.source] !== hit.kind) return false;
    const key = hit.kind + ':' + hit.id;
    if (seen.has(key)) return false;
    // Vault and memory may match body text that never enters this UI.
    // Reject an explicitly mismatched issue key without discarding those.
    if (exact && !exact.test(hit.title)) {
      const other = q.term.startsWith('#') ? /#\d+/ : /[a-z][a-z0-9_]*-\d+/i;
      if (other.test(hit.title)) return false;
    }
    seen.add(key);
    return true;
  });
}

// Preserve the original hit for its explicit actions. A search preview
// needs only the request method, never the saved URL or query parameters.
export function preview(hit: SearchHit): string | undefined {
  return hit.kind === 'api_request' ? hit.subtitle?.match(/^(GET|POST|PUT|DELETE|HEAD|OPTIONS|PATCH|GRPC)\b/i)?.[0] : hit.subtitle;
}

/** Temporary command IDs contain no file paths or symbols. An outline
 *  might contain private signatures, so only the name and line are shown. */
export function editorArtifacts(snapshot: EditorSnapshot | undefined, source: Source | null): Command[] {
  if (!snapshot) return [];
  const rows: Command[] = [];
  for (const f of snapshot.files) {
    const key = JSON.stringify(['ide', f.project, f.root, f.file]);
    if (source !== 'symbol') rows.push({
      id: 'editor-file.' + rows.length, title: 'Open ' + f.label, group: 'Files',
      artifact: { source: 'file', key, temporary: true }, run: () => snapshot.open(f),
    });
    if (source === 'file') continue;
    const queue = [...(snapshot.symbols[f.file] ?? [])];
    for (const sym of queue) {
      if (sym.children) for (const child of sym.children) queue.push(child);
      if (!sym.name.trim() || !Number.isSafeInteger(sym.line) || sym.line < 1) continue;
      rows.push({
        id: 'editor-symbol.' + rows.length, title: sym.name, group: 'Symbols',
        detail: f.label + ':' + sym.line, keywords: f.label,
        artifact: { source: 'symbol', key: JSON.stringify([key, sym.line, sym.name]), temporary: true },
        run: () => snapshot.open(f, sym.line),
      });
    }
  }
  return rows;
}
