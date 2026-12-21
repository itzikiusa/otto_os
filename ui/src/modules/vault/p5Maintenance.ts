// Vault Pass 5 — Template upgrades keeping handwritten annotations, automatic
// frontmatter repair preview, reviewer disagreements by document, and single-
// section documentation retry (OT-31.14, OT-31.15, OT-31.21, OT-31.22).

export interface PreservedAnnotation {
  id: string;
  section: string | null;
  content: string;
  placement: string;
}

export interface TemplateUpgradeResult {
  upgradedContent: string;
  preservedAnnotations: PreservedAnnotation[];
}

export interface FrontmatterRepairChange {
  field: string;
  action: string;
  before: string | null;
  after: string;
  reason: string;
}

export interface FrontmatterRepairPreview {
  path: string;
  needsRepair: boolean;
  changes: FrontmatterRepairChange[];
  repairedContent: string;
  bodyIntact: boolean;
}

export interface ReviewerDisagreement {
  id: string;
  path: string;
  section: string | null;
  reviewers: string[];
  summary: string;
  source: 'frontmatter' | 'inline' | 'callout' | 'conflict_queue';
  resolved: boolean;
}

export interface DocumentDisagreements {
  path: string;
  title: string;
  openCount: number;
  items: ReviewerDisagreement[];
}

export interface RetrySectionResult {
  updatedContent: string;
  untouchedSections: string[];
  sectionReplaced: boolean;
  error?: string;
}

export interface NoteSectionDescriptor {
  index: number;
  level: number;
  heading: string;
  ancestryPath: string;
  occurrence: number;
  selector: string;
}

function splitFrontmatter(raw: string): { yaml: string | null; prefix: string; body: string } {
  const m = /^---\r?\n([\s\S]*?)\r?\n(?:\.\.\.|---)(?:\r?\n|$)/.exec(raw);
  if (!m) return { yaml: null, prefix: '', body: raw };
  return { yaml: m[1], prefix: m[0], body: raw.slice(m[0].length) };
}

interface FenceState {
  ch: string;
  len: number;
}

function updateFence(trimmed: string, cur: FenceState | null): { next: FenceState | null; toggled: boolean } {
  if (cur) {
    const re = cur.ch === '`' ? /^(`{3,})\s*$/ : /^(~{3,})\s*$/;
    const m = re.exec(trimmed);
    if (m && m[1].length >= cur.len) return { next: null, toggled: true };
    return { next: cur, toggled: false };
  }
  const open = /^(`{3,}|~{3,})/.exec(trimmed);
  if (open) return { next: { ch: open[1][0], len: open[1].length }, toggled: true };
  return { next: null, toggled: false };
}

function parseCommentAttrs(inner: string): Array<[string, string]> {
  const out: Array<[string, string]> = [];
  const re = /([A-Za-z_][A-Za-z0-9_-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s->]+))/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(inner)) !== null) {
    out.push([m[1].toLowerCase(), m[2] ?? m[3] ?? m[4] ?? '']);
  }
  return out;
}

/** List all Markdown sections outside fenced code blocks with unambiguous heading paths. */
export function listNoteSections(raw: string): NoteSectionDescriptor[] {
  const { body } = splitFrontmatter(raw);
  const lines = body.split(/\r?\n/);
  const stack: Array<{ level: number; text: string }> = [];
  const pathCounts = new Map<string, number>();
  const rawSections: Array<{ level: number; heading: string; ancestryPath: string; occurrence: number }> = [];
  let fence: FenceState | null = null;

  for (const line of lines) {
    const trimmed = line.trim();
    const f = updateFence(trimmed, fence);
    fence = f.next;
    if (f.toggled || fence) continue;
    const hm = /^(#{1,6})\s+(.+)$/.exec(trimmed);
    if (!hm) continue;
    const level = hm[1].length;
    const heading = hm[2].trim();
    while (stack.length > 0 && stack[stack.length - 1].level >= level) stack.pop();
    stack.push({ level, text: heading });
    const ancestryPath = stack.map((s) => s.text).join(' > ');
    const key = ancestryPath.toLowerCase();
    const occurrence = (pathCounts.get(key) ?? 0) + 1;
    pathCounts.set(key, occurrence);
    rawSections.push({ level, heading, ancestryPath, occurrence });
  }

  return rawSections.map((s, index) => {
    const total = pathCounts.get(s.ancestryPath.toLowerCase()) ?? 1;
    return {
      index,
      level: s.level,
      heading: s.heading,
      ancestryPath: s.ancestryPath,
      occurrence: s.occurrence,
      selector: total > 1 ? `${s.ancestryPath}#${s.occurrence}` : s.ancestryPath,
    };
  });
}

/** Build the exact `retrySection` request payload for a chosen UI selector
 * (OT-31.22): sends the unsuffixed `ancestryPath` paired with `section_index`
 * when matched in `sections`, so repeated headings under the same parent
 * (e.g. `# API` with two `## Response` sections) target the exact occurrence. */
export function buildRetrySectionPayload(
  path: string,
  selector: string,
  replacementBody: string,
  sections: readonly NoteSectionDescriptor[],
  ifHash?: string,
): {
  path: string;
  heading: string;
  replacement_body: string;
  if_hash?: string;
  section_index?: number;
} {
  const chosen = sections.find((s) => s.selector === selector);
  return {
    path,
    heading: chosen ? chosen.ancestryPath : selector,
    replacement_body: replacementBody,
    if_hash: ifHash,
    section_index: chosen?.index,
  };
}

/** OT-31.14 — Extract handwritten annotations (fenced comments, callouts, or dedicated sections). */
export function extractHandwrittenAnnotations(raw: string): PreservedAnnotation[] {
  const { body } = splitFrontmatter(raw);
  const lines = body.split(/\r?\n/);
  const out: PreservedAnnotation[] = [];
  let currentSection: string | null = null;
  let fence: FenceState | null = null;
  let seq = 0;

  for (let i = 0; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    const f = updateFence(trimmed, fence);
    fence = f.next;
    if (f.toggled || fence) continue;

    const hm = /^(#{1,6})\s+(.+)$/.exec(trimmed);
    if (hm) {
      const level = hm[1].length;
      const heading = hm[2].trim();
      const lower = heading.toLowerCase();
      if (lower === 'handwritten annotations' || lower === 'author notes') {
        const start = i + 1;
        i++;
        let innerFence: FenceState | null = null;
        while (i < lines.length) {
          const t = lines[i].trim();
          const inf = updateFence(t, innerFence);
          innerFence = inf.next;
          if (!inf.toggled && !innerFence) {
            const nextH = /^(#{1,6})\s+/.exec(t);
            if (nextH && nextH[1].length <= level) {
              i--;
              break;
            }
          }
          i++;
        }
        const block = lines.slice(start, i + 1).join('\n').trim();
        if (block) {
          seq++;
          out.push({ id: `section-${seq}`, section: heading, content: block, placement: 'section' });
        }
        continue;
      }
      currentSection = heading;
      continue;
    }

    const lower = trimmed.toLowerCase();
    if (lower.startsWith('<!-- otto:annotation:start')) {
      const idMatch = /<!--\s*otto:annotation:start\s*([^\s->]*)/i.exec(trimmed);
      const start = i;
      while (i + 1 < lines.length && !lines[i].toLowerCase().includes('<!-- otto:annotation:end')) {
        i++;
      }
      seq++;
      out.push({
        id: idMatch?.[1] || `annotation-${seq}`,
        section: currentSection,
        content: lines.slice(start, i + 1).join('\n'),
        placement: 'inline',
      });
      continue;
    }

    if (lower.startsWith('> [!annotation]') || lower.startsWith('> [!handwritten]')) {
      const start = i;
      while (i + 1 < lines.length && lines[i + 1].trimStart().startsWith('>')) {
        i++;
      }
      seq++;
      out.push({
        id: `callout-${seq}`,
        section: currentSection,
        content: lines.slice(start, i + 1).join('\n'),
        placement: 'callout',
      });
    }
  }
  return out;
}

/** OT-31.14 — Upgrade a note's template while preserving all handwritten annotations. */
export function upgradeNoteKeepingAnnotations(
  existingRaw: string,
  newTemplate: string,
): TemplateUpgradeResult {
  const annotations = extractHandwrittenAnnotations(existingRaw);
  if (annotations.length === 0) {
    return { upgradedContent: newTemplate, preservedAnnotations: [] };
  }
  const { prefix, body } = splitFrontmatter(newTemplate);
  const blocks: Array<{ heading: string | null; lines: string[] }> = [];
  let curHeading: string | null = null;
  let curLines: string[] = [];
  let tplFence: FenceState | null = null;

  for (const line of body.split(/\r?\n/)) {
    const trimmed = line.trim();
    const f = updateFence(trimmed, tplFence);
    tplFence = f.next;
    const hm = !f.toggled && !tplFence ? /^(#{1,6})\s+(.+)$/.exec(line.trimStart()) : null;
    if (hm) {
      if (curHeading !== null || curLines.length > 0) {
        blocks.push({ heading: curHeading, lines: curLines });
      }
      curHeading = hm[2].trim();
      curLines = [line];
    } else {
      curLines.push(line);
    }
  }
  if (curHeading !== null || curLines.length > 0) {
    blocks.push({ heading: curHeading, lines: curLines });
  }

  const fallback: PreservedAnnotation[] = [];
  for (const ann of annotations) {
    const target = ann.section
      ? blocks.find((b) => b.heading?.toLowerCase() === ann.section!.toLowerCase())
      : undefined;
    if (target) {
      if (target.lines.at(-1)?.trim()) target.lines.push('');
      target.lines.push(ann.content);
      ann.placement = `matched-section:${ann.section}`;
    } else {
      ann.placement = 'preserved-section';
      fallback.push(ann);
    }
  }

  let rebuilt = prefix + blocks.map((b) => b.lines.join('\n')).join('\n\n').replace(/\n*$/, '\n');
  if (fallback.length > 0) {
    rebuilt += `\n## Handwritten Annotations\n\n${fallback.map((a) => a.content).join('\n\n')}\n`;
  }
  return { upgradedContent: rebuilt, preservedAnnotations: annotations };
}

/** OT-31.15 — Preview automatic frontmatter repairs without mutating the note body,
 *  respecting OKF reserved-note rules (E3: directory index.md & log.md stay free of
 *  frontmatter; root index.md may only carry okf_version). */
export function previewFrontmatterRepairs(
  path: string,
  raw: string,
  nowIso = new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'),
): FrontmatterRepairPreview {
  const { yaml, body } = splitFrontmatter(raw);
  const cleanPath = path.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '');
  const base = (cleanPath.split('/').pop() ?? cleanPath).toLowerCase();
  const isIndex = base === 'index.md';
  const isLog = base === 'log.md';
  const isRootIndex = isIndex && !cleanPath.includes('/');

  if (isIndex || isLog) {
    if (yaml === null) {
      return { path, needsRepair: false, changes: [], repairedContent: raw, bodyIntact: true };
    }
    if (isRootIndex) {
      const pairs = yaml
        .split(/\r?\n/)
        .map((l) => /^([A-Za-z0-9_-]+)\s*:\s*(.*)$/.exec(l))
        .filter((m): m is RegExpExecArray => Boolean(m));
      const onlyOkf = pairs.length > 0 && pairs.every((m) => m[1] === 'okf_version');
      if (onlyOkf) {
        return { path, needsRepair: false, changes: [], repairedContent: raw, bodyIntact: true };
      }
      const okfLine = pairs.find((m) => m[1] === 'okf_version');
      if (okfLine) {
        return {
          path,
          needsRepair: true,
          changes: [{
            field: 'frontmatter',
            action: 'restrict_root_index',
            before: yaml.trim().slice(0, 120),
            after: 'okf_version only',
            reason: 'root index.md frontmatter may only carry okf_version (E3)',
          }],
          repairedContent: `---\nokf_version: ${okfLine[2].trim()}\n---\n${body}`,
          bodyIntact: true,
        };
      }
      return {
        path,
        needsRepair: true,
        changes: [{
          field: 'frontmatter',
          action: 'remove_block',
          before: yaml.trim().slice(0, 120),
          after: '(removed)',
          reason: 'root index.md frontmatter may only carry okf_version (E3)',
        }],
        repairedContent: body,
        bodyIntact: true,
      };
    }
    return {
      path,
      needsRepair: true,
      changes: [{
        field: 'frontmatter',
        action: 'remove_block',
        before: yaml.trim().slice(0, 120),
        after: '(removed)',
        reason: isIndex ? 'directory index.md must not have frontmatter (E3)' : 'log.md must not have frontmatter (E3)',
      }],
      repairedContent: body,
      bodyIntact: true,
    };
  }

  const changes: FrontmatterRepairChange[] = [];
  const entries = new Map<string, string>();
  const extraLines: string[] = [];

  if (yaml === null) {
    changes.push({
      field: 'frontmatter',
      action: 'add_block',
      before: null,
      after: '--- YAML frontmatter ---',
      reason: 'OKF notes require a YAML frontmatter header (E1)',
    });
  } else {
    for (const line of yaml.split(/\r?\n/)) {
      const m = /^([A-Za-z0-9_-]+)\s*:\s*(.*)$/.exec(line);
      if (m) {
        entries.set(m[1], m[2].trim());
      } else if (line.trim()) {
        extraLines.push(line);
      }
    }
  }

  const hasNonEmpty = (k: string) => Boolean(entries.get(k)?.replace(/^["']|["']$/g, '').trim());
  if (!hasNonEmpty('type')) {
    const lower = path.toLowerCase();
    const inferred = lower.includes('runbook') ? 'Runbook' : lower.includes('adr') || lower.includes('decision') ? 'Decision' : 'Concept';
    entries.set('type', inferred);
    changes.push({
      field: 'type',
      action: 'add',
      before: null,
      after: inferred,
      reason: 'missing required OKF `type` field (E2)',
    });
  }
  if (!hasNonEmpty('title')) {
    const h1 = /^#\s+(.+)$/m.exec(body)?.[1]?.trim();
    const fallback = (path.split('/').pop() ?? path).replace(/\.md$/i, '');
    const title = h1 || fallback;
    entries.set('title', title);
    changes.push({
      field: 'title',
      action: 'add',
      before: null,
      after: title,
      reason: 'missing recommended `title` field (W1)',
    });
  }
  if (!hasNonEmpty('description')) {
    const firstLine = body
      .split(/\r?\n/)
      .map((l) => l.trim())
      .find((l) => l && !l.startsWith('#') && !l.startsWith('```')) ?? 'Document summary';
    const desc = firstLine.slice(0, 120);
    entries.set('description', desc);
    changes.push({
      field: 'description',
      action: 'add',
      before: null,
      after: desc,
      reason: 'missing recommended `description` field (W1)',
    });
  }
  const hasGenAt = yaml ? /\bgenerated\s*:[\s\S]*?\bat\s*:\s*\S+/m.test(yaml) : false;
  if (!hasGenAt && !hasNonEmpty('timestamp')) {
    entries.set('timestamp', `"${nowIso}"`);
    changes.push({
      field: 'timestamp',
      action: 'add',
      before: null,
      after: nowIso,
      reason: 'missing content-change timestamp (W3)',
    });
  }
  const rawStatus = entries.get('status')?.replace(/^["']|["']$/g, '').trim();
  if (rawStatus && !['draft', 'stable', 'deprecated'].includes(rawStatus.toLowerCase())) {
    const lc = rawStatus.toLowerCase();
    const fixed = ['active', 'published', 'current'].includes(lc)
      ? 'stable'
      : ['archived', 'obsolete', 'superseded'].includes(lc)
        ? 'deprecated'
        : 'draft';
    entries.set('status', fixed);
    changes.push({
      field: 'status',
      action: 'normalize',
      before: rawStatus,
      after: fixed,
      reason: 'normalized lifecycle `status` to OKF taxonomy (draft|stable|deprecated)',
    });
  }

  const needsRepair = changes.length > 0;
  const fmLines = [...Array.from(entries.entries()).map(([k, v]) => `${k}: ${v}`), ...extraLines];
  const repairedContent = needsRepair ? `---\n${fmLines.join('\n')}\n---\n${body}` : raw;
  const afterBody = splitFrontmatter(repairedContent).body;
  return {
    path,
    needsRepair,
    changes,
    repairedContent,
    bodyIntact: afterBody === body,
  };
}

/** OT-31.21 — Collect outstanding (unresolved) reviewer disagreements grouped by document. */
export function collectReviewerDisagreements(
  notes: ReadonlyArray<{ path: string; title: string; content: string; frontmatter?: Record<string, unknown> }>,
  openConflicts: ReadonlyArray<{ id: string; path: string; author: string; conflictingSections: string[]; resolved?: boolean }> = [],
): DocumentDisagreements[] {
  const byDoc: DocumentDisagreements[] = [];
  for (const n of notes) {
    const items: ReviewerDisagreement[] = [];
    let seq = 0;
    const fm = n.frontmatter ?? {};
    for (const key of ['review_disagreements', 'disagreements', 'reviews'] as const) {
      const list = fm[key];
      if (!Array.isArray(list)) continue;
      for (const rawItem of list) {
        if (!rawItem || typeof rawItem !== 'object') continue;
        const obj = rawItem as Record<string, unknown>;
        const status = String(obj.status ?? 'open').toLowerCase();
        const resolved = typeof obj.resolved === 'boolean' ? obj.resolved : ['resolved', 'closed', 'agreed'].includes(status);
        const kind = String(obj.kind ?? 'disagreement').toLowerCase();
        if (key === 'reviews' && kind !== 'disagreement' && status !== 'disputed') continue;
        if (resolved) continue;
        seq++;
        const reviewers = Array.isArray(obj.reviewers)
          ? obj.reviewers.map(String)
          : obj.reviewer
            ? [String(obj.reviewer)]
            : [];
        items.push({
          id: typeof obj.id === 'string' ? obj.id : `fm-${seq}`,
          path: n.path,
          section: typeof obj.section === 'string' ? obj.section : typeof obj.heading === 'string' ? obj.heading : null,
          reviewers,
          summary: String(obj.summary ?? obj.claim ?? obj.note ?? 'Unresolved reviewer disagreement'),
          source: 'frontmatter',
          resolved: false,
        });
      }
    }

    const { body } = splitFrontmatter(n.content);
    let curHeading: string | null = null;
    let fence: FenceState | null = null;
    for (const line of body.split(/\r?\n/)) {
      const t = line.trim();
      const f = updateFence(t, fence);
      fence = f.next;
      if (f.toggled || fence) continue;
      const hm = /^#{1,6}\s+(.+)$/.exec(t);
      if (hm) curHeading = hm[1].trim();
      const lc = t.toLowerCase();
      const startPos = lc.indexOf('<!-- review:disagreement');
      if (startPos >= 0) {
        const after = t.slice(startPos + 4);
        const endPos = after.indexOf('-->');
        const inner = (endPos >= 0 ? after.slice(0, endPos) : after).trim();
        const attrs = parseCommentAttrs(inner);
        const isResolved = attrs.some(([k, v]) => {
          const vl = v.trim().toLowerCase();
          return (
            (k === 'status' && ['resolved', 'closed', 'agreed'].includes(vl)) ||
            (k === 'resolved' && ['true', 'yes', '1'].includes(vl))
          );
        });
        if (isResolved) continue;
        seq++;
        const reviewers: string[] = [];
        for (const [k, v] of attrs) {
          if (k === 'reviewer' || k === 'reviewers') {
            reviewers.push(...v.split(',').map((s) => s.trim()).filter(Boolean));
          }
        }
        items.push({
          id: `inline-${seq}`,
          path: n.path,
          section: curHeading,
          reviewers,
          summary: inner,
          source: 'inline',
          resolved: false,
        });
      } else if (lc.startsWith('> [!disagreement]') || lc.startsWith('> [!review-disagreement]')) {
        seq++;
        items.push({
          id: `callout-${seq}`,
          path: n.path,
          section: curHeading,
          reviewers: [],
          summary: t.split(']').slice(1).join(']').trim() || 'Reviewer disagreement',
          source: 'callout',
          resolved: false,
        });
      }
    }

    for (const c of openConflicts) {
      if (!c.resolved && c.path === n.path) {
        items.push({
          id: c.id,
          path: n.path,
          section: c.conflictingSections[0] ?? null,
          reviewers: ['external', c.author],
          summary: `Conflicting edits in sections: ${c.conflictingSections.join(', ')}`,
          source: 'conflict_queue',
          resolved: false,
        });
      }
    }

    if (items.length > 0) {
      byDoc.push({ path: n.path, title: n.title, openCount: items.length, items });
    }
  }
  byDoc.sort((a, b) => b.openCount - a.openCount || a.path.localeCompare(b.path));
  return byDoc;
}

/** OT-31.22 — Retry/replace documentation for one unambiguous failed section while keeping every other section byte-identical. */
export function retryFailedSection(
  raw: string,
  targetHeading: string,
  replacementBody: string,
  sectionIndex?: number,
): RetrySectionResult {
  const { prefix, body } = splitFrontmatter(raw);
  const rawLines = body.match(/[^\n]*\n|[^\n]+/g) ?? [];
  const stack: Array<{ level: number; text: string }> = [];
  const pathCounts = new Map<string, number>();
  const sections: Array<{
    lineIdx: number;
    endIdx: number;
    level: number;
    heading: string;
    ancestryPath: string;
    occurrence: number;
  }> = [];
  let fence: FenceState | null = null;

  for (let i = 0; i < rawLines.length; i++) {
    const trimmed = rawLines[i].trim();
    const f = updateFence(trimmed, fence);
    fence = f.next;
    if (f.toggled || fence) continue;
    const hm = /^(#{1,6})\s+(.+)$/.exec(trimmed);
    if (!hm) continue;
    const level = hm[1].length;
    const heading = hm[2].trim();
    while (stack.length > 0 && stack[stack.length - 1].level >= level) stack.pop();
    stack.push({ level, text: heading });
    const ancestryPath = stack.map((s) => s.text).join(' > ');
    const occ = (pathCounts.get(ancestryPath.toLowerCase()) ?? 0) + 1;
    pathCounts.set(ancestryPath.toLowerCase(), occ);
    sections.push({ lineIdx: i, endIdx: rawLines.length, level, heading, ancestryPath, occurrence: occ });
  }

  for (let i = 0; i < sections.length; i++) {
    for (let j = i + 1; j < sections.length; j++) {
      if (sections[j].level <= sections[i].level) {
        sections[i].endIdx = sections[j].lineIdx;
        break;
      }
    }
  }

  const targetTrim = targetHeading.trim();
  const normPath = (s: string) =>
    s
      .split('>')
      .map((p) => p.trim())
      .filter(Boolean)
      .join(' > ')
      .toLowerCase();

  let chosenIdx = -1;
  if (typeof sectionIndex === 'number') {
    if (sectionIndex < 0 || sectionIndex >= sections.length) {
      return {
        updatedContent: raw,
        untouchedSections: sections.map((s) => s.heading),
        sectionReplaced: false,
        error: `sectionIndex ${sectionIndex} out of range`,
      };
    }
    chosenIdx = sectionIndex;
  } else {
    const occMatch = /^(.+?)#(\d+)$/.exec(targetTrim);
    const baseQuery = occMatch ? occMatch[1].trim() : targetTrim;
    const wantOcc = occMatch ? Number(occMatch[2]) : null;
    const wantNorm = normPath(baseQuery);
    const isPath = baseQuery.includes('>');
    const matches = sections
      .map((s, idx) => ({ s, idx }))
      .filter(({ s }) => {
        const textMatch = isPath
          ? normPath(s.ancestryPath) === wantNorm
          : s.heading.toLowerCase() === wantNorm || normPath(s.ancestryPath) === wantNorm;
        return textMatch && (wantOcc === null || s.occurrence === wantOcc);
      });

    if (matches.length === 0 && wantOcc !== null && wantOcc >= 1) {
      const bare = sections
        .map((s, idx) => ({ s, idx }))
        .filter(({ s }) => s.heading.toLowerCase() === wantNorm);
      if (bare[wantOcc - 1]) chosenIdx = bare[wantOcc - 1].idx;
    } else if (matches.length === 1) {
      chosenIdx = matches[0].idx;
    } else if (matches.length > 1) {
      return {
        updatedContent: raw,
        untouchedSections: sections.map((s) => s.heading),
        sectionReplaced: false,
        error: `ambiguous section heading "${targetHeading}" matches multiple sections (${matches.map((m) => m.s.ancestryPath).join(', ')})`,
      };
    }
  }

  if (chosenIdx < 0) {
    return {
      updatedContent: raw,
      untouchedSections: sections.map((s) => s.heading),
      sectionReplaced: false,
      error: `section heading "${targetHeading}" not found`,
    };
  }

  const chosen = sections[chosenIdx];
  const untouchedSections = sections.filter((_, idx) => idx !== chosenIdx).map((s) => s.heading);
  const cleanRep = replacementBody.replace(/^\n+|\n+$/g, '');
  let out = prefix + rawLines.slice(0, chosen.lineIdx).join('');
  out += rawLines[chosen.lineIdx];
  if (!rawLines[chosen.lineIdx].endsWith('\n')) out += '\n';
  if (cleanRep) out += `${cleanRep}\n`;
  if (chosen.endIdx < rawLines.length) {
    if (!out.endsWith('\n\n')) out += '\n';
    out += rawLines.slice(chosen.endIdx).join('');
  }
  return {
    updatedContent: out,
    untouchedSections,
    sectionReplaced: true,
  };
}
