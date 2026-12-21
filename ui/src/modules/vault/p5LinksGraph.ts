// Vault Pass 5 — Link refactoring, ambiguous wikilink disambiguation,
// orphan readership classification, move cluster impact, and relationship-
// filtered graph expansion (OT-31.04, OT-31.05, OT-31.06, OT-31.16, OT-31.17).

export interface VaultNoteSnapshot {
  path: string;
  title?: string;
  content: string;
  project?: string;
  frontmatter?: Record<string, unknown>;
}

export interface ParsedLinkRef {
  rawTarget: string;
  kind: 'wiki' | 'md' | 'embed';
  anchor?: string;
  alias?: string;
  line: number;
  context: string;
}

export interface AffectedBacklinkPreview {
  sourcePath: string;
  sourceTitle: string;
  rawTarget: string;
  currentResolved: string | null;
  proposedTarget: string;
  newResolved: string | null;
  kind: 'wiki' | 'md' | 'embed';
  missingTarget: boolean;
  context: string;
}

export interface FolderMovePreview {
  from: string;
  to: string;
  movedNotes: Array<{ from: string; to: string }>;
  affectedBacklinks: AffectedBacklinkPreview[];
  internalRewrites: AffectedBacklinkPreview[];
  missingTargets: string[];
}

export interface AmbiguousCandidate {
  path: string;
  project: string;
  qualifiedWikilink: string;
  rankScore: number;
  reason: string;
}

export interface AmbiguousWikilink {
  srcPath: string;
  rawTarget: string;
  candidates: AmbiguousCandidate[];
}

export interface OrphanReadershipEntry {
  path: string;
  title: string;
  totalReads: number;
  recentReads: number;
  lastReadAt: string | null;
  archiveCaution: boolean;
  recommendation: string;
}

export interface DisconnectedClusterReport {
  from: string;
  to: string;
  componentsBefore: number;
  componentsAfter: number;
  newlyDisconnectedClusters: string[][];
  brokenEdges: Array<{ from: string; target: string }>;
}

export type RelationshipKind =
  | 'wiki'
  | 'md'
  | 'embed'
  | 'supersedes'
  | 'incident'
  | 'source'
  | 'tag';

export interface TypedGraphEdge {
  from: string;
  to: string;
  relationship: RelationshipKind;
  resolved: boolean;
}

export interface GraphExpandResult {
  focusPath: string;
  depth: number;
  allowedRelationships: RelationshipKind[];
  nodes: string[];
  edges: TypedGraphEdge[];
}

export function stripMdExt(path: string): string {
  return path.replace(/\.md$/i, '');
}

export function normalizeVaultPath(dir: string, rel: string): string | null {
  const parts = dir ? dir.split('/').filter(Boolean) : [];
  for (const seg of rel.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (parts.length === 0) return null;
      parts.pop();
    } else {
      parts.push(seg);
    }
  }
  return parts.join('/');
}

function relativePathBetween(srcFile: string, dstFile: string): string {
  const srcParts = srcFile.split('/').slice(0, -1).filter(Boolean);
  const dstParts = dstFile.split('/').filter(Boolean);
  let common = 0;
  while (common < srcParts.length && common < dstParts.length && srcParts[common] === dstParts[common]) {
    common++;
  }
  const ups = Array<string>(srcParts.length - common).fill('..');
  return [...ups, ...dstParts.slice(common)].join('/');
}

/** Extract markdown links, wikilinks, and embeds outside fenced code blocks. */
export function extractLinksFromMarkdown(raw: string): ParsedLinkRef[] {
  const links: ParsedLinkRef[] = [];
  let inFence = false;
  const lines = raw.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trimStart();
    if (/^(?:```|~~~)/.test(trimmed)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    // Strip inline code spans for link extraction.
    const clean = line.replace(/`[^`]*`/g, '');
    for (const m of clean.matchAll(/(!?)\[\[([^\]]+)\]\]/g)) {
      const embed = m[1] === '!';
      const inner = m[2];
      const [targetAndAnchor, alias] = inner.split('|');
      const [rawTarget, anchor] = targetAndAnchor.split('#');
      if (rawTarget.trim()) {
        links.push({
          rawTarget: rawTarget.trim(),
          kind: embed ? 'embed' : 'wiki',
          anchor: anchor?.trim() || undefined,
          alias: alias?.trim() || undefined,
          line: i + 1,
          context: line.trim().slice(0, 160),
        });
      }
    }
    for (const m of clean.matchAll(/(!?)\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
      const embed = m[1] === '!';
      const rawUrl = m[3].trim();
      if (/^(?:https?:|mailto:|data:|#)/i.test(rawUrl)) continue;
      const [rawTarget, anchor] = rawUrl.split('#');
      if (rawTarget) {
        links.push({
          rawTarget,
          kind: embed ? 'embed' : 'md',
          anchor: anchor || undefined,
          alias: m[2] || undefined,
          line: i + 1,
          context: line.trim().slice(0, 160),
        });
      }
    }
  }
  return links;
}

/** Resolve a link target against `allPaths` using Obsidian shortest-path semantics. */
export function resolveVaultLink(srcPath: string, rawTarget: string, allPaths: readonly string[]): string | null {
  const clean = rawTarget.trim();
  if (!clean) return null;
  const byLower = new Map<string, string>();
  const byBase = new Map<string, string[]>();
  for (const p of allPaths) {
    const lower = p.toLowerCase();
    byLower.set(lower, p);
    const base = lower.split('/').pop() ?? lower;
    const arr = byBase.get(base) ?? [];
    arr.push(p);
    byBase.set(base, arr);
  }

  const base = clean.split('/').pop() ?? clean;
  const candidates = /\.md$/i.test(base)
    ? [clean]
    : base.includes('.')
      ? [clean, `${clean}.md`]
      : [`${clean}.md`, clean];
  const srcDir = srcPath.includes('/') ? srcPath.slice(0, srcPath.lastIndexOf('/')) : '';

  for (const cand of candidates) {
    if (cand.startsWith('/')) {
      const hit = byLower.get(cand.slice(1).toLowerCase());
      if (hit) return hit;
      continue;
    }
    const joined = normalizeVaultPath(srcDir, cand);
    if (joined) {
      const hit = byLower.get(joined.toLowerCase());
      if (hit) return hit;
    }
    const rootHit = byLower.get(cand.toLowerCase());
    if (rootHit) return rootHit;
    if (!cand.includes('/')) {
      const matches = byBase.get(cand.toLowerCase()) ?? [];
      if (matches.length === 1) return matches[0];
    }
  }
  return null;
}

function computeResolvingTarget(
  kind: 'wiki' | 'embed' | 'md',
  rawTarget: string,
  srcPath: string,
  desiredDst: string,
  allAfter: readonly string[],
): string {
  const styled =
    kind === 'md'
      ? rawTarget.startsWith('/')
        ? `/${desiredDst}`
        : relativePathBetween(srcPath, desiredDst)
      : rawTarget.startsWith('/')
        ? `/${stripMdExt(desiredDst)}`
        : rawTarget.includes('/')
          ? stripMdExt(desiredDst)
          : stripMdExt(desiredDst.split('/').pop() ?? desiredDst);
  if (resolveVaultLink(srcPath, styled, allAfter) === desiredDst) return styled;
  const full = kind === 'md' ? desiredDst : stripMdExt(desiredDst);
  if (resolveVaultLink(srcPath, full, allAfter) === desiredDst) return full;
  const abs = `/${full}`;
  if (resolveVaultLink(srcPath, abs, allAfter) === desiredDst) return abs;
  return styled;
}

/** OT-31.04 — Preview all backlinks and internal rewrites affected by moving a folder/note. */
export function previewFolderMove(
  notes: readonly VaultNoteSnapshot[],
  from: string,
  to: string,
): FolderMovePreview {
  const fromClean = from.replace(/^\/+|\/+$/g, '');
  const toClean = to.replace(/^\/+|\/+$/g, '');
  const allBefore = notes.map((n) => n.path);
  const movedMap = new Map<string, string>();
  const isSingleFile = allBefore.includes(fromClean);
  if (isSingleFile) {
    movedMap.set(fromClean, toClean);
  } else {
    const prefix = `${fromClean}/`;
    for (const p of allBefore) {
      if (p.startsWith(prefix)) {
        movedMap.set(p, `${toClean}/${p.slice(prefix.length)}`);
      }
    }
  }
  const allAfter = allBefore.map((p) => movedMap.get(p) ?? p);
  const affectedBacklinks: AffectedBacklinkPreview[] = [];
  const internalRewrites: AffectedBacklinkPreview[] = [];
  const missingSet = new Set<string>();

  for (const note of notes) {
    const isMovedSrc = movedMap.has(note.path);
    const links = extractLinksFromMarkdown(note.content);
    for (const link of links) {
      const curResolved = resolveVaultLink(note.path, link.rawTarget, allBefore);
      if (!isMovedSrc) {
        const newDst = curResolved ? movedMap.get(curResolved) : undefined;
        if (newDst) {
          const proposed = computeResolvingTarget(link.kind, link.rawTarget, note.path, newDst, allAfter);
          const newRes = resolveVaultLink(note.path, proposed, allAfter);
          const missing = newRes !== newDst;
          if (missing) missingSet.add(link.rawTarget);
          affectedBacklinks.push({
            sourcePath: note.path,
            sourceTitle: note.title ?? note.path,
            rawTarget: link.rawTarget,
            currentResolved: curResolved,
            proposedTarget: proposed,
            newResolved: newRes,
            kind: link.kind,
            missingTarget: missing,
            context: link.context,
          });
        }
      } else {
        const newSrc = movedMap.get(note.path)!;
        const desiredDst = curResolved ? (movedMap.get(curResolved) ?? curResolved) : null;
        if (!desiredDst) {
          missingSet.add(link.rawTarget);
          internalRewrites.push({
            sourcePath: note.path,
            sourceTitle: note.title ?? note.path,
            rawTarget: link.rawTarget,
            currentResolved: null,
            proposedTarget: link.rawTarget,
            newResolved: null,
            kind: link.kind,
            missingTarget: true,
            context: link.context,
          });
        } else if (resolveVaultLink(newSrc, link.rawTarget, allAfter) !== desiredDst) {
          const proposed = computeResolvingTarget(link.kind, link.rawTarget, newSrc, desiredDst, allAfter);
          const newRes = resolveVaultLink(newSrc, proposed, allAfter);
          const missing = newRes !== desiredDst;
          if (missing) missingSet.add(link.rawTarget);
          internalRewrites.push({
            sourcePath: note.path,
            sourceTitle: note.title ?? note.path,
            rawTarget: link.rawTarget,
            currentResolved: curResolved,
            proposedTarget: proposed,
            newResolved: newRes,
            kind: link.kind,
            missingTarget: missing,
            context: link.context,
          });
        }
      }
    }
  }

  return {
    from: fromClean,
    to: toClean,
    movedNotes: Array.from(movedMap.entries()).map(([f, t]) => ({ from: f, to: t })),
    affectedBacklinks,
    internalRewrites,
    missingTargets: Array.from(missingSet).sort(),
  };
}

/** OT-31.05 — Rank ambiguous wikilink candidates by project affinity. */
export function rankAmbiguousCandidates(
  srcPath: string,
  rawTarget: string,
  notes: readonly VaultNoteSnapshot[],
): AmbiguousCandidate[] {
  const clean = rawTarget.trim().split('#')[0]?.trim() ?? '';
  if (!clean || clean.includes('/')) return [];
  const wantBase = /\.md$/i.test(clean) ? clean.toLowerCase() : `${clean.toLowerCase()}.md`;
  const matching = notes.filter((n) => (n.path.split('/').pop() ?? n.path).toLowerCase() === wantBase);
  if (matching.length < 2) return [];

  const srcNote = notes.find((n) => n.path === srcPath);
  const srcDir = srcPath.includes('/') ? srcPath.slice(0, srcPath.lastIndexOf('/')) : '';
  const srcTop = srcPath.includes('/') ? srcPath.split('/')[0].toLowerCase() : '';
  const srcProject = (srcNote?.project ?? srcTop).toLowerCase();
  const srcSegs = srcDir.split('/').filter(Boolean);

  const ranked = matching.map((cand) => {
    const candDir = cand.path.includes('/') ? cand.path.slice(0, cand.path.lastIndexOf('/')) : '';
    const candTop = cand.path.includes('/') ? cand.path.split('/')[0] : 'root';
    const candProject = cand.project || candTop;
    const candSegs = candDir.split('/').filter(Boolean);
    let shared = 0;
    while (shared < srcSegs.length && shared < candSegs.length && srcSegs[shared].toLowerCase() === candSegs[shared].toLowerCase()) {
      shared++;
    }
    let score = 0;
    const reasons: string[] = [];
    if (srcDir && candDir.toLowerCase() === srcDir.toLowerCase()) {
      score += 100;
      reasons.push('same folder');
    }
    if (srcProject && candProject.toLowerCase() === srcProject) {
      score += 75;
      reasons.push(`same project (${candProject})`);
    } else if (srcTop && candTop.toLowerCase() === srcTop) {
      score += 60;
      reasons.push(`same top-level folder (${candTop})`);
    }
    if (shared > 0) {
      score += shared * 15;
      reasons.push(`${shared} shared folder level(s)`);
    }
    score -= candSegs.length;
    const stem = stripMdExt(cand.path);
    const label = stripMdExt(clean);
    return {
      path: cand.path,
      project: candProject,
      qualifiedWikilink: stem.toLowerCase() === label.toLowerCase() ? `[[${stem}]]` : `[[${stem}|${label}]]`,
      rankScore: score,
      reason: reasons.length ? reasons.join(', ') : 'other project',
    };
  });

  ranked.sort((a, b) => b.rankScore - a.rankScore || a.path.localeCompare(b.path));
  return ranked;
}

/** OT-31.05 — Rewrite a specific ambiguous wikilink in markdown content to a qualified target. */
export function rewriteQualifiedWikilink(
  content: string,
  rawTarget: string,
  chosenPath: string,
  preserveAlias = false,
): { updated: string; rewrittenCount: number } {
  const targetLc = rawTarget.trim().toLowerCase();
  const stem = stripMdExt(chosenPath);
  let rewrittenCount = 0;
  let inFence = false;
  const outLines = content.split(/\r?\n/).map((line) => {
    if (/^\s*(?:```|~~~)/.test(line)) {
      inFence = !inFence;
      return line;
    }
    if (inFence) return line;
    return line.replace(/(!?)\[\[([^\]]+)\]\]/g, (full, bang: string, inner: string) => {
      const [targetAndAnchor, alias] = inner.split('|');
      const [target, anchor] = targetAndAnchor.split('#');
      if (target.trim().toLowerCase() !== targetLc) return full;
      rewrittenCount++;
      const anchorPart = anchor ? `#${anchor}` : '';
      const aliasPart = alias ? `|${alias}` : preserveAlias ? `|${stripMdExt(rawTarget.trim())}` : '';
      return `${bang}[[${stem}${anchorPart}${aliasPart}]]`;
    });
  });
  return { updated: outLines.join('\n'), rewrittenCount };
}

/** OT-31.06 — Classify orphan notes with recent readership before archiving. */
export function classifyOrphansWithReadership(
  notes: readonly VaultNoteSnapshot[],
  readLog: ReadonlyArray<{ path: string; readAt: string }>,
  recentDays = 30,
  nowMs = Date.now(),
): OrphanReadershipEntry[] {
  const allPaths = notes.map((n) => n.path);
  const incoming = new Set<string>();
  for (const n of notes) {
    for (const l of extractLinksFromMarkdown(n.content)) {
      const dst = resolveVaultLink(n.path, l.rawTarget, allPaths);
      if (dst && dst !== n.path) incoming.add(dst);
    }
  }
  const cutoffMs = nowMs - recentDays * 86_400_000;
  const out: OrphanReadershipEntry[] = [];
  for (const n of notes) {
    if (incoming.has(n.path)) continue;
    const reads = readLog.filter((r) => r.path === n.path);
    const recent = reads.filter((r) => Date.parse(r.readAt) >= cutoffMs);
    const lastReadAt = reads
      .map((r) => r.readAt)
      .sort()
      .at(-1) ?? null;
    const archiveCaution = recent.length > 0;
    out.push({
      path: n.path,
      title: n.title ?? n.path,
      totalReads: reads.length,
      recentReads: recent.length,
      lastReadAt,
      archiveCaution,
      recommendation: archiveCaution
        ? `Review before archiving: read ${recent.length} time(s) in the last ${recentDays}d`
        : `No reads in the last ${recentDays}d — safe candidate to archive`,
    });
  }
  out.sort((a, b) => b.recentReads - a.recentReads || b.totalReads - a.totalReads || a.path.localeCompare(b.path));
  return out;
}

function connectedComponents(nodes: readonly string[], edges: ReadonlyArray<[string, string]>): string[][] {
  const adj = new Map<string, string[]>();
  for (const n of nodes) adj.set(n, []);
  for (const [a, b] of edges) {
    if (a === b || !adj.has(a) || !adj.has(b)) continue;
    adj.get(a)!.push(b);
    adj.get(b)!.push(a);
  }
  const seen = new Set<string>();
  const comps: string[][] = [];
  for (const start of [...nodes].sort()) {
    if (seen.has(start)) continue;
    seen.add(start);
    const comp: string[] = [];
    const queue = [start];
    while (queue.length) {
      const u = queue.shift()!;
      comp.push(u);
      for (const v of adj.get(u) ?? []) {
        if (!seen.has(v)) {
          seen.add(v);
          queue.push(v);
        }
      }
    }
    comp.sort();
    comps.push(comp);
  }
  return comps.sort((a, b) => b.length - a.length || a[0].localeCompare(b[0]));
}

/** OT-31.16 — Detect graph clusters disconnected by moving a note or folder. */
export function detectDisconnectedClustersAfterMove(
  notes: readonly VaultNoteSnapshot[],
  from: string,
  to: string,
  rewriteLinks = false,
): DisconnectedClusterReport {
  const allBefore = notes.map((n) => n.path);
  const movedMap = new Map<string, string>();
  if (allBefore.includes(from)) {
    movedMap.set(from, to);
  } else {
    const pfx = `${from.replace(/\/+$/, '')}/`;
    for (const p of allBefore) {
      if (p.startsWith(pfx)) movedMap.set(p, `${to.replace(/\/+$/, '')}/${p.slice(pfx.length)}`);
    }
  }
  const beforeEdges: Array<[string, string]> = [];
  const afterNodes = allBefore.map((p) => movedMap.get(p) ?? p);
  const afterEdges: Array<[string, string]> = [];
  const brokenEdges: Array<{ from: string; target: string }> = [];

  for (const n of notes) {
    const newSrc = movedMap.get(n.path) ?? n.path;
    for (const l of extractLinksFromMarkdown(n.content)) {
      const dstBefore = resolveVaultLink(n.path, l.rawTarget, allBefore);
      if (dstBefore) beforeEdges.push([n.path, dstBefore]);
      if (rewriteLinks && dstBefore) {
        afterEdges.push([newSrc, movedMap.get(dstBefore) ?? dstBefore]);
      } else {
        const dstAfter = resolveVaultLink(newSrc, l.rawTarget, afterNodes);
        if (dstAfter) afterEdges.push([newSrc, dstAfter]);
        else brokenEdges.push({ from: newSrc, target: l.rawTarget });
      }
    }
  }

  const compsBefore = connectedComponents(allBefore, beforeEdges);
  const compsAfter = connectedComponents(afterNodes, afterEdges);
  const beforeId = new Map<string, number>();
  compsBefore.forEach((c, idx) => c.forEach((n) => beforeId.set(movedMap.get(n) ?? n, idx)));
  const grouped = new Map<number, string[][]>();
  for (const c of compsAfter) {
    const orig = beforeId.get(c[0]);
    if (orig !== undefined) {
      const arr = grouped.get(orig) ?? [];
      arr.push(c);
      grouped.set(orig, arr);
    }
  }
  const newlyDisconnected: string[][] = [];
  for (const parts of grouped.values()) {
    if (parts.length > 1) newlyDisconnected.push(...parts);
  }
  return {
    from,
    to,
    componentsBefore: compsBefore.length,
    componentsAfter: compsAfter.length,
    newlyDisconnectedClusters: newlyDisconnected,
    brokenEdges,
  };
}

/** OT-31.17 — Expand a local graph from `focusPath` restricted to allowed relationship types. */
export function expandGraphByRelationship(
  notes: readonly VaultNoteSnapshot[],
  focusPath: string,
  depth = 1,
  allowedRelationships: readonly RelationshipKind[] = [],
): GraphExpandResult {
  const allPaths = notes.map((n) => n.path);
  const allEdges: TypedGraphEdge[] = [];
  const parseFmTarget = (val: unknown): string[] => {
    const items = Array.isArray(val) ? val : val ? [val] : [];
    return items.flatMap((it) => {
      const s = typeof it === 'string' ? it : typeof it === 'object' && it && 'resource' in it ? String((it as { resource: unknown }).resource) : '';
      const clean = s.trim().replace(/^\[\[|\]\]$/g, '').split('|')[0]?.split('#')[0]?.trim() ?? '';
      return clean ? [clean] : [];
    });
  };

  for (const n of notes) {
    for (const l of extractLinksFromMarkdown(n.content)) {
      const dst = resolveVaultLink(n.path, l.rawTarget, allPaths);
      allEdges.push({
        from: n.path,
        to: dst ?? `missing:${l.rawTarget}`,
        relationship: l.kind,
        resolved: Boolean(dst),
      });
    }
    const fm = n.frontmatter ?? {};
    for (const t of [...parseFmTarget(fm.superseded_by), ...parseFmTarget(fm.supersedes)]) {
      const dst = resolveVaultLink(n.path, t, allPaths);
      if (dst) allEdges.push({ from: n.path, to: dst, relationship: 'supersedes', resolved: true });
    }
    for (const t of [...parseFmTarget(fm.runbook_step), ...parseFmTarget(fm.incidents)]) {
      const dst = resolveVaultLink(n.path, t, allPaths);
      if (dst) allEdges.push({ from: n.path, to: dst, relationship: 'incident', resolved: true });
    }
    for (const t of parseFmTarget(fm.sources)) {
      const dst = resolveVaultLink(n.path, t, allPaths);
      allEdges.push({ from: n.path, to: dst ?? `source:${t}`, relationship: 'source', resolved: true });
    }
    if (Array.isArray(fm.tags)) {
      for (const t of fm.tags) {
        if (typeof t === 'string' && t.trim()) {
          allEdges.push({ from: n.path, to: `tag:${t.trim().replace(/^#/, '')}`, relationship: 'tag', resolved: true });
        }
      }
    }
  }

  const allowSet = new Set(allowedRelationships);
  const visited = new Set<string>([focusPath]);
  let frontier = [focusPath];
  const kept: TypedGraphEdge[] = [];
  const edgeKeys = new Set<string>();

  for (let d = 0; d < Math.max(1, Math.min(4, depth)); d++) {
    const fset = new Set(frontier);
    const next: string[] = [];
    for (const e of allEdges) {
      if (allowSet.size > 0 && !allowSet.has(e.relationship)) continue;
      const hitFrom = fset.has(e.from);
      const hitTo = fset.has(e.to);
      if (!hitFrom && !hitTo) continue;
      const k = `${e.from}|${e.to}|${e.relationship}`;
      if (!edgeKeys.has(k)) {
        edgeKeys.add(k);
        kept.push(e);
      }
      if (hitFrom && !visited.has(e.to)) {
        visited.add(e.to);
        next.push(e.to);
      }
      if (hitTo && !visited.has(e.from)) {
        visited.add(e.from);
        next.push(e.from);
      }
    }
    frontier = next;
    if (!frontier.length) break;
  }

  return {
    focusPath,
    depth,
    allowedRelationships: [...allowedRelationships],
    nodes: Array.from(visited).sort(),
    edges: kept,
  };
}
