// Attachments, mockups, pre-analysis access gaps, scope estimates & release
// notes traceability helpers (OT-32.12, OT-32.13, OT-32.18, OT-32.23, OT-32.24).
// Strictly local/read-only: preserves local edits and sends zero external updates.

import { api } from '../../../lib/api/client';
import { safeJsonParseObject } from '../../../lib/safeJson';
import { classifyRequirementLifecycle, extractRequirements, significantTokens } from './storyQuality';
import type {
  AffectedMockupCriterion,
  AttachmentDriftItem,
  AttachmentSnapshot,
  MockupRevisionComparison,
  MockupRevisionSnapshot,
  ReleaseNoteOutcomeLink,
  ReleaseNotesTraceabilityReport,
  ReplacedAttachmentsReport,
  ScopeEstimateComparison,
  ScopeEstimateDriver,
  SourceAccessGap,
  SourceAccessPreflight,
  SourceDocumentRef,
} from './types';

// ---------------------------------------------------------------------------
// OT-32.12 — Mark attachments replaced since the latest analysis
// ---------------------------------------------------------------------------

export function detectReplacedAttachments(
  latestAnalysisAt: string | null | undefined,
  analyzedAttachments: AttachmentSnapshot[],
  currentAttachments: AttachmentSnapshot[],
): ReplacedAttachmentsReport {
  const analyzedByName = new Map(analyzedAttachments.map((a) => [a.filename.trim().toLowerCase(), a]));
  const currentByName = new Map(currentAttachments.map((a) => [a.filename.trim().toLowerCase(), a]));
  const items: AttachmentDriftItem[] = [];

  for (const [key, cur] of currentByName) {
    const prev = analyzedByName.get(key);
    if (prev) {
      const hashChanged = Boolean(prev.sha256 && cur.sha256 && prev.sha256 !== cur.sha256);
      const idChanged = prev.id !== cur.id;
      const sizeChanged = prev.size_bytes !== cur.size_bytes;
      const newerTs = Boolean(cur.updated_at && prev.updated_at && cur.updated_at > prev.updated_at);
      const revChanged = Boolean(prev.revision_label && cur.revision_label && prev.revision_label !== cur.revision_label);
      if (hashChanged || idChanged || sizeChanged || newerTs || revChanged) {
        items.push({
          filename: cur.filename,
          status: 'replaced_since_analysis',
          analyzed_id: prev.id,
          current_id: cur.id,
          analyzed_revision: prev.revision_label ?? undefined,
          current_revision: cur.revision_label ?? undefined,
          detail: `Replaced since latest analysis (${prev.revision_label ?? prev.id} → ${cur.revision_label ?? cur.id}).`,
        });
      } else {
        items.push({
          filename: cur.filename,
          status: 'unchanged',
          analyzed_id: prev.id,
          current_id: cur.id,
          analyzed_revision: prev.revision_label ?? undefined,
          current_revision: cur.revision_label ?? undefined,
          detail: 'Unchanged since latest analysis',
        });
      }
    } else {
      const addedAfter = !latestAnalysisAt || !cur.updated_at || cur.updated_at > latestAnalysisAt;
      items.push({
        filename: cur.filename,
        status: addedAfter ? 'added_since_analysis' : 'unchanged',
        current_id: cur.id,
        current_revision: cur.revision_label ?? undefined,
        detail: 'Added after the latest analysis snapshot',
      });
    }
  }

  for (const [key, prev] of analyzedByName) {
    if (!currentByName.has(key)) {
      items.push({
        filename: prev.filename,
        status: 'removed_since_analysis',
        analyzed_id: prev.id,
        analyzed_revision: prev.revision_label ?? undefined,
        detail: 'Removed since the latest analysis snapshot',
      });
    }
  }

  const replaced = items.filter((i) => i.status === 'replaced_since_analysis').length;
  const added = items.filter((i) => i.status === 'added_since_analysis').length;
  const removed = items.filter((i) => i.status === 'removed_since_analysis').length;

  return {
    latest_analysis_at: latestAnalysisAt ?? undefined,
    replaced_count: replaced,
    added_count: added,
    removed_count: removed,
    analysis_stale: replaced > 0 || added > 0 || removed > 0,
    items,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.13 — Compare mockup revisions beside affected acceptance criteria
// ---------------------------------------------------------------------------

export function compareMockupRevisionsWithCriteria(
  localDraftMd: string,
  base: MockupRevisionSnapshot,
  latest: MockupRevisionSnapshot,
): MockupRevisionComparison {
  const baseSet = new Set(base.elements.map((e) => e.trim().toLowerCase()));
  const latestSet = new Set(latest.elements.map((e) => e.trim().toLowerCase()));

  const addedElements = latest.elements.filter((e) => !baseSet.has(e.trim().toLowerCase()));
  const removedElements = base.elements.filter((e) => !latestSet.has(e.trim().toLowerCase()));
  const notesChanged = base.notes.trim() !== latest.notes.trim();
  const changed =
    base.sha256 !== latest.sha256 || addedElements.length > 0 || removedElements.length > 0 || notesChanged;

  const deltaTokens = new Set<string>(significantTokens(latest.name));
  for (const el of [...addedElements, ...removedElements]) {
    for (const t of significantTokens(el)) deltaTokens.add(t);
  }
  if (notesChanged) {
    for (const t of significantTokens(latest.notes)) deltaTokens.add(t);
  }

  const stem = (latest.name.split('.')[0] ?? latest.name).toLowerCase();
  const affected: AffectedMockupCriterion[] = [];
  let unaffected = 0;

  for (const req of extractRequirements(localDraftMd)) {
    const reqTokens = significantTokens(req.text);
    const matched = [...deltaTokens].filter((t) => reqTokens.has(t));
    if (stem && req.text.toLowerCase().includes(stem) && !matched.includes(stem)) matched.push(stem);
    if (matched.length > 0) {
      affected.push({
        criterion_id: req.id,
        criterion_text: req.text,
        matched_terms: matched,
        review_required: changed,
      });
    } else {
      unaffected++;
    }
  }

  return {
    mockup_name: latest.name,
    base_revision: base.revision,
    latest_revision: latest.revision,
    changed,
    added_elements: addedElements,
    removed_elements: removedElements,
    notes_changed: notesChanged,
    affected_criteria: affected,
    unaffected_criteria_count: unaffected,
    external_update_sent: false,
  };
}

export interface AttachmentRevisionInput {
  id: string;
  filename: string;
  kind?: string;
  sha256?: string | null;
  created_at?: string;
  updated_at?: string;
  meta_json?: string | null;
}

/** Normalize a mockup filename into its base family stem by stripping file
 *  extension and trailing revision suffixes (`-v1`, `_v2`, `-rev2`, `(2)`).
 *  Unrelated mockups produce distinct keys and never pair as revisions (OT-32.13). */
export function normalizeMockupFamily(filename: string): string {
  const base = (filename.split('/').pop() ?? filename).trim().toLowerCase();
  const dotIdx = base.lastIndexOf('.');
  let stem = dotIdx > 0 ? base.slice(0, dotIdx) : base;
  stem = stem.trim();
  while (true) {
    const verMatch = stem.match(/^(.+?)[-_. ](?:v\d+|rev\d+|final|draft|updated|latest|copy)$/);
    if (verMatch && verMatch[1].trim().length > 0) {
      stem = verMatch[1].trim();
      continue;
    }
    const parenMatch = stem.match(/^(.+?)\s*\(\d+\)$/);
    if (parenMatch && parenMatch[1].trim().length > 0) {
      stem = parenMatch[1].trim();
      continue;
    }
    break;
  }
  return stem;
}

function isMockupRevisionEntry(v: unknown): v is MockupRevisionSnapshot {
  if (!v || typeof v !== 'object') return false;
  const o = v as Record<string, unknown>;
  return (
    typeof o.name === 'string' &&
    typeof o.revision === 'string' &&
    typeof o.sha256 === 'string' &&
    Array.isArray(o.elements)
  );
}

function attachmentToSnapshot(a: AttachmentRevisionInput, revIndex: number): MockupRevisionSnapshot {
  const meta = a.meta_json ? safeJsonParseObject<Record<string, unknown>>(a.meta_json, {}) : {};
  const elements = Array.isArray(meta.elements)
    ? meta.elements.filter((x): x is string => typeof x === 'string' && x.trim().length > 0)
    : [];
  const notes =
    typeof meta.notes === 'string'
      ? meta.notes
      : typeof meta.summary === 'string'
        ? meta.summary
        : typeof meta.description === 'string'
          ? meta.description
          : a.filename;
  const revision =
    typeof meta.version === 'string'
      ? meta.version
      : typeof meta.revision === 'string'
        ? meta.revision
        : `v${revIndex + 1}`;
  return {
    name: a.filename,
    revision,
    sha256: a.sha256 ?? a.id,
    elements,
    notes,
  };
}

/** Select a true `(base, latest)` revision pair of the SAME mockup (OT-32.13):
 *  1. An attachment refined in-place carrying `meta_json.revision_history` with >= 2 entries.
 *  2. Multiple rows belonging to the SAME mockup family (`checkout-v1.html` / `checkout-v2.html`
 *     or matching `meta_json.mockup_group`).
 *  Two unrelated images (`login.png` and `settings.png`) return `null`. */
export function selectMockupRevisionPair(
  attachments: ReadonlyArray<AttachmentRevisionInput>,
): { base: MockupRevisionSnapshot; latest: MockupRevisionSnapshot } | null {
  const mockups = attachments
    .filter(
      (a) =>
        a.kind === 'mockup' ||
        a.kind === 'design' ||
        /\.(png|jpg|jpeg|svg|html|mmd|excalidraw)$/i.test(a.filename),
    )
    .sort((a, b) => (a.updated_at ?? a.created_at ?? '').localeCompare(b.updated_at ?? b.created_at ?? ''));

  // 1. Prefer the newest attachment with in-place retained revision history (>= 2).
  for (let i = mockups.length - 1; i >= 0; i--) {
    const att = mockups[i];
    if (!att.meta_json) continue;
    const meta = safeJsonParseObject<Record<string, unknown>>(att.meta_json, {});
    const rawHist = meta.revision_history;
    if (Array.isArray(rawHist)) {
      const hist = rawHist.filter(isMockupRevisionEntry);
      if (hist.length >= 2) {
        return {
          base: hist[hist.length - 2],
          latest: hist[hist.length - 1],
        };
      }
    }
  }

  // 2. Pair separate rows ONLY when they belong to the same mockup family.
  const families = new Map<string, AttachmentRevisionInput[]>();
  for (const att of mockups) {
    const meta = att.meta_json ? safeJsonParseObject<Record<string, unknown>>(att.meta_json, {}) : {};
    const explicitGroup =
      typeof meta.mockup_group === 'string' && meta.mockup_group.trim().length > 0
        ? meta.mockup_group.trim().toLowerCase()
        : '';
    const family = explicitGroup || normalizeMockupFamily(att.filename);
    if (!family) continue;
    const bucket = families.get(family) ?? [];
    bucket.push(att);
    families.set(family, bucket);
  }

  for (const rows of families.values()) {
    if (rows.length >= 2) {
      const sorted = [...rows].sort((a, b) =>
        (a.created_at ?? a.updated_at ?? '').localeCompare(b.created_at ?? b.updated_at ?? ''),
      );
      return {
        base: attachmentToSnapshot(sorted[0], 0),
        latest: attachmentToSnapshot(sorted[sorted.length - 1], sorted.length - 1),
      };
    }
  }

  return null;
}

// ---------------------------------------------------------------------------
// OT-32.18 — Show source document access gaps before analysis
// ---------------------------------------------------------------------------

export function checkSourceAccessGaps(sources: SourceDocumentRef[]): SourceAccessPreflight {
  const gaps: SourceAccessGap[] = [];
  let accessible = 0;

  for (const src of sources) {
    if (src.accessible) {
      accessible++;
      continue;
    }
    const lowerReason = (src.error_reason ?? '').toLowerCase();
    const isUnknown =
      src.checked === false ||
      (src.http_status === undefined &&
        /not been checked|unchecked|not verified|unknown/.test(lowerReason));
    let status = isUnknown ? 'unknown' : 'unavailable';
    let remediation = isUnknown
      ? 'Verify read access to this linked document before running analysis, or paste an approved excerpt locally.'
      : 'Check connectivity or attach a local copy so analysis agents can ground against it.';
    if (!isUnknown && src.http_status === 401) {
      status = 'unauthenticated';
      remediation = 'Reconnect the account token in Settings → Integrations before running analysis.';
    } else if (!isUnknown && src.http_status === 403) {
      status = 'permission_denied';
      remediation = 'Request read permission on the referenced page/project or paste an approved excerpt locally.';
    } else if (!isUnknown && src.http_status === 404) {
      status = 'not_found';
      remediation = 'Verify the link or attachment still exists; update or remove the stale reference.';
    }
    gaps.push({
      kind: src.kind,
      reference: src.reference,
      status,
      reason: src.error_reason ?? `Source ${src.reference} is not accessible (${status})`,
      impact_on_analysis: `Analysis agents cannot read ${src.kind} (${src.reference}); criteria citing it will be flagged as unverified assumptions.`,
      remediation,
    });
  }

  return {
    total_sources: sources.length,
    accessible_count: accessible,
    gap_count: gaps.length,
    ready_with_full_context: gaps.length === 0,
    gaps,
    external_update_sent: false,
  };
}

export function extractLinkedSourceRefs(bodyMd: string, primaryKey: string): SourceDocumentRef[] {
  const out: SourceDocumentRef[] = [];
  const seen = new Set<string>();
  if (primaryKey.trim()) seen.add(primaryKey.trim().toUpperCase());

  for (const line of bodyMd.split(/\r?\n/)) {
    for (const m of line.matchAll(/https?:\/\/[^\s)<>\]"']+/gi)) {
      const url = m[0].replace(/[.,;]+$/, '');
      const lower = url.toLowerCase();
      if (seen.has(lower)) continue;
      seen.add(lower);
      const kind =
        lower.includes('/wiki/') || lower.includes('confluence')
          ? 'confluence_page'
          : lower.includes('/browse/') || lower.includes('jira')
            ? 'jira_issue'
            : lower.includes('figma.com')
              ? 'figma_design'
              : 'linked_document';
      out.push({
        kind,
        reference: url,
        accessible: false,
        checked: false,
        error_reason: 'Access has not been checked yet before analysis',
      });
    }
    for (const m of line.matchAll(/\b(RFC-\d+)\b/gi)) {
      const ref = m[1].toUpperCase();
      if (seen.has(ref)) continue;
      seen.add(ref);
      out.push({
        kind: 'confluence_page',
        reference: ref,
        accessible: false,
        checked: false,
        error_reason: 'Access has not been checked yet before analysis',
      });
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-32.23 — Compare estimates before and after a scope revision
// ---------------------------------------------------------------------------

function parseEstimate(md: string): [number, string] | null {
  for (const line of md.split(/\r?\n/)) {
    const lower = line.toLowerCase();
    if (!/estimate|story point|points|effort|sizing/.test(lower)) continue;
    if (/size|t-shirt|sizing/.test(lower)) {
      const m = lower.match(/\b(xs|xl|s|m|l)\b/);
      if (m) {
        const pts: Record<string, number> = { xs: 1, s: 3, m: 5, l: 8, xl: 13 };
        return [pts[m[1]], 'points'];
      }
    }
    const numMatch = line.match(/(\d+(?:\.\d+)?)\s*(days?|d\b|hours?|hrs?|h\b|points?|pts?)?/i);
    if (numMatch) {
      const val = Number(numMatch[1]);
      const u = (numMatch[2] ?? '').toLowerCase();
      const unit = u.startsWith('d') ? 'days' : u.startsWith('h') ? 'hours' : 'points';
      return [val, unit];
    }
  }
  return null;
}

function isEstimateMetadataLine(text: string): boolean {
  const trimmed = text.trim();
  const lower = trimmed.toLowerCase();
  return /^(?:estimate|story points|points|effort|sizing|size):/.test(lower) && parseEstimate(trimmed) !== null;
}

export function compareScopeEstimates(
  baselineMd: string,
  revisedMd: string,
  baselineOverride?: number,
  revisedOverride?: number,
): ScopeEstimateComparison {
  const baseParsed = parseEstimate(baselineMd);
  const revParsed = parseEstimate(revisedMd);
  const unit = revParsed?.[1] ?? baseParsed?.[1] ?? 'points';
  const baseReqs = extractRequirements(baselineMd).filter((r) => !isEstimateMetadataLine(r.text));
  const revReqs = extractRequirements(revisedMd).filter((r) => !isEstimateMetadataLine(r.text));

  const baseline = baselineOverride ?? baseParsed?.[0] ?? Math.max(1, baseReqs.length);
  const revised = revisedOverride ?? revParsed?.[0] ?? Math.max(1, revReqs.length);

  const baseTexts = new Set(baseReqs.map((r) => r.text.trim().toLowerCase()));
  const revTexts = new Set(revReqs.map((r) => r.text.trim().toLowerCase()));
  const drivers: ScopeEstimateDriver[] = [];
  let added = 0;
  let removed = 0;

  for (const r of revReqs) {
    if (!baseTexts.has(r.text.trim().toLowerCase())) {
      added++;
      drivers.push({ change_kind: 'added', requirement_id: r.id, summary: r.text.slice(0, 120) });
    }
  }
  for (const r of baseReqs) {
    if (!revTexts.has(r.text.trim().toLowerCase())) {
      removed++;
      drivers.push({ change_kind: 'removed', requirement_id: r.id, summary: r.text.slice(0, 120) });
    }
  }

  const delta = revised - baseline;
  const deltaPct = baseline === 0 ? (delta > 0 ? 100 : 0) : Math.round((delta / baseline) * 1000) / 10;
  const direction = delta > 0 ? 'increased' : delta < 0 ? 'decreased' : 'unchanged';
  const risk = deltaPct >= 50 ? 'high' : deltaPct >= 20 ? 'medium' : 'low';

  return {
    unit,
    baseline_estimate: baseline,
    revised_estimate: revised,
    delta,
    delta_pct: deltaPct,
    direction,
    risk_level: risk,
    added_requirements: added,
    removed_requirements: removed,
    drivers,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.24 — Link release notes back to delivered issue outcomes
// ---------------------------------------------------------------------------

export function linkReleaseNotesToOutcomes(
  releaseNotesMd: string,
  storyKey: string,
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): ReleaseNotesTraceabilityReport {
  const lifecycle = classifyRequirementLifecycle(localDraftMd, remoteFixtureMd);
  // Require explicit completion/delivery evidence — NEVER promote unfinished
  // active work to delivered coverage (OT-32.24).
  const delivered = lifecycle.completed;
  const activeUnfinished = lifecycle.active;
  const notes = releaseNotesMd
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => /^[-*•]\s+/.test(l))
    .map((l) => l.replace(/^[-*•]\s+/, '').trim())
    .filter(Boolean);

  const links: ReleaseNoteOutcomeLink[] = [];
  const tentativeLinks: ReleaseNoteOutcomeLink[] = [];
  const unlinkedNotes: string[] = [];
  const withdrawnLeaks: string[] = [];
  const covered = new Set<string>();

  for (const note of notes) {
    const nTokens = significantTokens(note);
    const leaked = lifecycle.withdrawn.find((w) => {
      const wt = significantTokens(w.text);
      let ov = 0;
      for (const t of nTokens) if (wt.has(t)) ov++;
      return ov >= 2;
    });
    if (leaked) {
      withdrawnLeaks.push(`Release note “${note.slice(0, 80)}” appears to mention withdrawn requirement “${leaked.text.slice(0, 80)}”.`);
      continue;
    }

    const explicitKey = Boolean(storyKey && note.toUpperCase().includes(storyKey.toUpperCase()));
    let best: { outcome: (typeof delivered)[number]; ov: number } | null = null;
    for (const o of delivered) {
      const ot = significantTokens(o.text);
      let ov = 0;
      for (const t of nTokens) if (ot.has(t)) ov++;
      if (!best || ov > best.ov) best = { outcome: o, ov };
    }

    if (best && (best.ov >= 2 || (explicitKey && best.ov >= 1))) {
      covered.add(best.outcome.id);
      links.push({
        release_note: note,
        issue_key: storyKey,
        outcome_id: best.outcome.id,
        outcome_text: best.outcome.text,
        match_reason: explicitKey
          ? `Cites ${storyKey} and matches ${best.ov} delivered outcome term(s)`
          : `Matches ${best.ov} delivered outcome terms`,
      });
    } else {
      let bestActive: { outcome: (typeof activeUnfinished)[number]; ov: number } | null = null;
      for (const o of activeUnfinished) {
        const ot = significantTokens(o.text);
        let ov = 0;
        for (const t of nTokens) if (ot.has(t)) ov++;
        if (!bestActive || ov > bestActive.ov) bestActive = { outcome: o, ov };
      }
      if (bestActive && (bestActive.ov >= 2 || (explicitKey && bestActive.ov >= 1))) {
        tentativeLinks.push({
          release_note: note,
          issue_key: storyKey,
          outcome_id: bestActive.outcome.id,
          outcome_text: bestActive.outcome.text,
          match_reason: `Tentative match (${bestActive.ov} term(s)) against active unfinished requirement — no delivery evidence yet`,
        });
      } else {
        unlinkedNotes.push(note);
      }
    }
  }

  const undocumented = delivered
    .filter((o) => !covered.has(o.id))
    .map((o) => `${o.id}: ${o.text}`);

  return {
    story_key: storyKey,
    links,
    tentative_links: tentativeLinks,
    unlinked_notes: unlinkedNotes,
    undocumented_outcomes: undocumented,
    withdrawn_leaks: withdrawnLeaks,
    delivered_outcome_coverage_pct: delivered.length === 0 ? 0 : Math.floor((covered.size * 100) / delivered.length),
    external_update_sent: false,
  };
}

export function traceReleaseNotesRemote(
  storyId: string,
  body: { release_notes_md: string; local_draft_md?: string; remote_revision_md?: string },
): Promise<ReleaseNotesTraceabilityReport> {
  return api.post(`/product/stories/${encodeURIComponent(storyId)}/release-notes-trace`, body);
}
