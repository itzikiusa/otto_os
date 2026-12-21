/** OKF 0.2 advisory metadata. These are declarations in a file, never proof of
 * identity or permission to execute an attester. Unknown fields stay untouched. */
const mapping = (value: unknown): Record<string, unknown> => value !== null && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
const text = (value: unknown): string => typeof value === 'string' ? value.trim() : '';
const instant = (value: unknown): number | null => {
  const raw = text(value);
  const parts = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:Z|[+-](\d{2}):(\d{2}))$/i.exec(raw);
  if (!parts) return null;
  const [year, month, day, hour, minute, second, offsetHour, offsetMinute] = parts.slice(1).map((v) => Number(v ?? 0));
  const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  if (month < 1 || month > 12 || day < 1 || day > days[month - 1] || hour > 23 || minute > 59 || second > 59 || offsetHour > 23 || offsetMinute > 59) return null;
  const n = Date.parse(raw); return Number.isFinite(n) ? n : null;
};
export function okfMetadata(value: unknown, now = Date.now()) {
  const fm = mapping(value);
  const generated = mapping(fm.generated);
  const generatedAt = Object.hasOwn(fm, 'generated') ? text(generated.at) : text(fm.timestamp);
  const generation = instant(generatedAt);
  const rawVerified = Array.isArray(fm.verified) ? fm.verified : fm.verified == null ? [] : [fm.verified];
  const verified = rawVerified.flatMap((raw) => {
    const event = mapping(raw), by = text(event.by), at = text(event.at), time = instant(at);
    const scope = text(event.scope) || text(event.section) || text(event.heading);
    return by && time !== null ? [{ by, at, time, scope }] : [];
  });
  const tier = verified.some((v) => v.by.startsWith('human:') && v.by.length > 6) ? 'Declared human review'
    : verified.length ? 'Declared machine verification' : 'Unverified';
  const latest = verified.reduce<number | null>((n, v) => n === null || v.time > n ? v.time : n, null);
  const staleAt = text(fm.stale_after), deadline = instant(staleAt);
  const sources = (Array.isArray(fm.sources) ? fm.sources : []).flatMap((raw) => {
    if (typeof raw === 'string' && raw.trim()) {
      return [{ resource: raw.trim(), title: '', id: '', author: '', modified: '', section: '', claim: '', revision: '' }];
    }
    const source = mapping(raw), resource = text(source.resource) || text(source.path);
    return resource ? [{
      resource,
      title: text(source.title),
      id: text(source.id),
      author: text(source.author),
      modified: text(source.last_modified),
      section: text(source.section) || text(source.heading) || text(source.anchor),
      claim: text(source.claim),
      revision: text(source.revision) || text(source.commit) || text(source.sha),
    }] : [];
  });
  return {
    tier, verified, generatedAt, generatedBy: text(generated.by), sources,
    status: text(fm.status) || 'stable', staleAt, stale: deadline !== null && now >= deadline,
    invalidDeadline: fm.stale_after != null && deadline === null,
    changedSinceVerification: generation !== null && latest !== null && generation > latest,
    attestedComputation: text(fm.type).toLowerCase() === 'attested computation',
  };
}

export interface ClaimImpactItem {
  heading: string | null;
  paragraphIndex: number;
  excerpt: string;
  matchedPaths: string[];
  reason: string;
}

export interface NoteClaimImpact {
  affectedClaims: ClaimImpactItem[];
  unaffectedVerifiedSections: string[];
}

function normalizeRepoPath(raw: string): string {
  let s = raw.trim().replace(/\\/g, '/');
  s = s.replace(/^(?:file:\/\/|repo:\/\/|repo:)/i, '');
  const hashIdx = s.indexOf('#');
  if (hashIdx >= 0) s = s.slice(0, hashIdx);
  s = s.replace(/:[0-9]+(?:-[0-9]+)?$/, '');
  return s.replace(/^(?:\.\/|\/)+/, '').trim();
}

export function sourceMatchesChangedPath(resource: string, changedPath: string): boolean {
  const trimmed = resource.trim();
  if (/^(?:https?|otto):\/\//i.test(trimmed)) return false;
  const res = normalizeRepoPath(trimmed);
  const ch = normalizeRepoPath(changedPath);
  if (!res || !ch) return false;
  if (res === ch) return true;
  const dir = res.replace(/\/+$/, '');
  if (dir && ch.startsWith(`${dir}/`)) return true;
  if ((res.includes('/') || res.includes('.')) && ch.endsWith(`/${res}`)) return true;
  return false;
}

/** Client-side mirror of OT-31.01 paragraph-level claim attribution for
 *  highlighting affected claims while keeping unrelated verified examples current. */
export function traceImpactedClaims(
  rawNote: string,
  frontmatter: unknown,
  changedPaths: readonly string[],
  changedSymbols: readonly string[] = [],
): NoteClaimImpact {
  const meta = okfMetadata(frontmatter);
  const body = rawNote.replace(/^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)\r?\n?/, '');
  const paragraphs: { heading: string | null; index: number; text: string; isExample: boolean }[] = [];
  let heading: string | null = null;
  let buf: string[] = [];
  let inFence = false;
  let hasFence = false;

  const flush = () => {
    const joined = buf.join('\n').trim();
    buf = [];
    const fenceUsed = hasFence;
    hasFence = false;
    if (!joined) return;
    paragraphs.push({
      heading,
      index: paragraphs.length,
      text: joined,
      isExample: fenceUsed || (heading?.toLowerCase().includes('example') ?? false),
    });
  };

  for (const line of body.split(/\r?\n/)) {
    const t = line.trimStart();
    if (/^(?:```|~~~)/.test(t)) {
      inFence = !inFence;
      hasFence = true;
      buf.push(line);
      continue;
    }
    if (!inFence) {
      const hm = /^#{1,6}\s+(.+)$/.exec(t);
      if (hm) {
        flush();
        heading = hm[1].trim();
        continue;
      }
      if (!t) {
        flush();
        continue;
      }
    }
    buf.push(line);
  }
  flush();

  const normPaths = changedPaths.map(normalizeRepoPath).filter(Boolean);
  const matchedSectionSources = meta.sources
    .map((src) => ({
      src,
      hits: normPaths.filter((cp) => sourceMatchesChangedPath(src.resource, cp)),
    }))
    .filter((item) => item.hits.length > 0);

  const affectedClaims: ClaimImpactItem[] = [];
  const affectedIdx = new Set<number>();

  for (const p of paragraphs) {
    const hits = new Set<string>();
    const reasons: string[] = [];
    for (const item of matchedSectionSources) {
      if (item.src.section && p.heading && item.src.section.toLowerCase() === p.heading.toLowerCase()) {
        item.hits.forEach((h) => hits.add(h));
        if (!reasons.includes('section-scoped source match')) reasons.push('section-scoped source match');
      }
    }
    for (const cp of normPaths) {
      if (p.text.includes(cp)) {
        hits.add(cp);
        if (!reasons.includes('paragraph source reference')) reasons.push('paragraph source reference');
      }
    }
    for (const sym of changedSymbols) {
      if (sym && p.text.toLowerCase().includes(sym.toLowerCase())) {
        normPaths.forEach((cp) => hits.add(cp));
        if (!reasons.includes('endpoint/symbol mention')) reasons.push('endpoint/symbol mention');
      }
    }
    if (reasons.length > 0) {
      affectedIdx.add(p.index);
      affectedClaims.push({
        heading: p.heading,
        paragraphIndex: p.index,
        excerpt: p.text.replace(/\s+/g, ' ').slice(0, 180),
        matchedPaths: Array.from(hits),
        reason: reasons.join('; '),
      });
    }
  }

  const affectedHeadings = new Set<string>();
  for (const p of paragraphs) {
    if (affectedIdx.has(p.index) && p.heading) {
      affectedHeadings.add(p.heading.trim().toLowerCase());
    }
  }

  const unaffected = new Set<string>();
  if (meta.verified.length > 0) {
    for (const p of paragraphs) {
      if (affectedIdx.has(p.index)) continue;
      if (p.heading && affectedHeadings.has(p.heading.trim().toLowerCase())) continue;
      const covered = meta.verified.some((v) => {
        const sc = v.scope?.trim();
        if (!sc) return true;
        return Boolean(p.heading && p.heading.trim().toLowerCase() === sc.toLowerCase());
      });
      if (!covered) continue;
      unaffected.add(p.heading ?? `Paragraph ${p.index + 1}`);
    }
  }
  return { affectedClaims, unaffectedVerifiedSections: Array.from(unaffected) };
}
