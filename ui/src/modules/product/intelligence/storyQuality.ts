// Story quality, consistency & domain intelligence helpers (OT-32.05, OT-32.06,
// OT-32.15, OT-32.16, OT-32.17, OT-32.20, OT-32.21).
// Strictly local/read-only: preserves local draft edits and sends zero external updates.

import {
  checkAndRestoreTerminology,
  checkStoryTerminologyRemote,
  classifyRequirementLifecycle,
  extractCandidateTerms,
} from './terminologyLifecycle';
import type {
  DeliverySplitReport,
  LinkedStoryDoc,
  MissingNegativeCase,
  MutuallyExclusivePair,
  NegativeTestGapReport,
  NumericLimitConflict,
  SplitUnitSuggestion,
  UndefinedDomainTerm,
} from './types';

export { checkAndRestoreTerminology, checkStoryTerminologyRemote, classifyRequirementLifecycle };

const STOP_WORDS = new Set([
  'the', 'and', 'for', 'with', 'that', 'this', 'from', 'into', 'when', 'then', 'given',
  'must', 'should', 'will', 'shall', 'user', 'users', 'system', 'story', 'after', 'before',
  'have', 'has', 'are', 'was', 'were', 'not', 'but', 'all', 'any', 'can', 'may', 'only',
  'without', 'within', 'each', 'every', 'upon', 'also', 'than', 'over', 'under',
]);

export function significantTokens(text: string): Set<string> {
  const out = new Set<string>();
  for (const raw of text.toLowerCase().split(/[^a-z0-9_]+/)) {
    if (raw.length >= 3 && !STOP_WORDS.has(raw) && !/^\d+$/.test(raw)) {
      out.add(raw);
    }
  }
  return out;
}

export interface ExtractedRequirement {
  id: string;
  explicitId: string | null;
  section: string;
  text: string;
}

export function extractRequirements(md: string): ExtractedRequirement[] {
  const out: ExtractedRequirement[] = [];
  let section = 'Overview';
  let seq = 1;
  for (const raw of md.split(/\r?\n/)) {
    const trimmed = raw.trim();
    if (!trimmed) continue;
    if (trimmed.startsWith('#')) {
      section = trimmed.replace(/^#+\s*/, '').trim() || section;
      continue;
    }
    const bullet = trimmed.replace(/^(?:[-*•]|\d+\.)\s+(?:\[[ xX]\]\s+)?/, '');
    const isBullet = bullet !== trimmed;
    const idMatch = bullet.match(/^((?:AC|REQ|FR|NFR|RULE|EX)-\d+)\b[:\s-]*/i);
    if (!isBullet && !idMatch) continue;
    if (bullet.length < 8) continue;
    const explicitId = idMatch ? idMatch[1].toUpperCase() : null;
    out.push({
      id: explicitId ?? `SEC-${seq++}`,
      explicitId,
      section,
      text: bullet,
    });
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-32.05 — Highlight mutually exclusive acceptance examples
// ---------------------------------------------------------------------------

const OPPOSING_POLARITIES: [string[], string[], string][] = [
  [
    ['allow', 'allowed', 'permit', 'permitted', 'accept', 'accepted', 'grant', 'succeed', 'succeeds', '200', '201', '204'],
    ['deny', 'denied', 'reject', 'rejected', 'block', 'blocked', 'forbid', 'forbidden', 'refuse', 'fail', 'fails', '400', '401', '403', '422'],
    'allow_vs_deny',
  ],
  [
    ['must', 'required', 'require', 'mandatory', 'always', 'enforce'],
    ['must not', 'never', 'optional', 'skip', 'skipped', 'omit', 'prohibited', 'forbidden'],
    'mandatory_vs_prohibited',
  ],
  [
    ['enable', 'enabled', 'show', 'visible', 'display', 'open', 'active'],
    ['disable', 'disabled', 'hide', 'hidden', 'suppress', 'close', 'closed', 'inactive'],
    'enabled_vs_disabled',
  ],
  [
    ['synchronous', 'sync', 'immediate', 'immediately', 'inline', 'blocking'],
    ['asynchronous', 'async', 'background', 'queued', 'deferred', 'eventually'],
    'sync_vs_async',
  ],
  [
    ['auto', 'automatically', 'automatic'],
    ['manual', 'manually', 'explicit approval', 'require approval', 'confirm'],
    'automatic_vs_manual',
  ],
];

function containsPhrase(lower: string, phrase: string): boolean {
  if (phrase.includes(' ')) return lower.includes(phrase);
  return lower.split(/[^a-z0-9_]+/).includes(phrase);
}

function subjectTokens(text: string): Set<string> {
  const out = new Set<string>();
  for (const t of significantTokens(text)) {
    out.add(t.length >= 5 && t.endsWith('s') && !t.endsWith('ss') ? t.slice(0, -1) : t);
  }
  return out;
}

function polarityFlags(lower: string, pos: string[], neg: string[]): [boolean, boolean] {
  let masked = lower;
  let hasNeg = false;
  const sortedNeg = [...neg].sort((a, b) => b.length - a.length);
  for (const n of sortedNeg) {
    if (containsPhrase(masked, n)) {
      hasNeg = true;
      if (n.includes(' ')) {
        masked = masked.split(n).join(' ');
      }
    }
  }
  for (const p of pos) {
    for (const prefix of ['not ', 'never ', 'no longer ', 'cannot ', 'can not ']) {
      const negated = `${prefix}${p}`;
      if (masked.includes(negated)) {
        hasNeg = true;
        masked = masked.split(negated).join(' ');
      }
    }
  }
  const hasPos = pos.some((p) => containsPhrase(masked, p));
  return [hasPos, hasNeg];
}

export function findMutuallyExclusiveExamples(
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): MutuallyExclusivePair[] {
  const items: { id: string; text: string; source: string; tokens: Set<string> }[] = [];
  const pushFrom = (md: string, source: string) => {
    const reqs = extractRequirements(md);
    const seen = new Set(items.map((x) => x.text.trim().toLowerCase()));
    for (const r of reqs) {
      const key = r.text.trim().toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      items.push({ id: r.id, text: r.text, source, tokens: subjectTokens(r.text) });
    }
  };
  pushFrom(localDraftMd, 'local_draft');
  if (remoteFixtureMd) pushFrom(remoteFixtureMd, 'remote_revision');

  const polarityWords = new Set(OPPOSING_POLARITIES.flatMap(([p, n]) => [...p, ...n]));
  const pairs: MutuallyExclusivePair[] = [];
  const seen = new Set<string>();

  for (let i = 0; i < items.length; i++) {
    for (let j = i + 1; j < items.length; j++) {
      const a = items[i];
      const b = items[j];
      const shared = [...a.tokens].filter((t) => b.tokens.has(t) && !polarityWords.has(t));
      if (shared.length < 2) continue;
      const la = a.text.toLowerCase();
      const lb = b.text.toLowerCase();
      for (const [pos, neg, axis] of OPPOSING_POLARITIES) {
        const [aPos, aNeg] = polarityFlags(la, pos, neg);
        const [bPos, bNeg] = polarityFlags(lb, pos, neg);
        if ((aPos && !aNeg && bNeg && !bPos) || (aNeg && !aPos && bPos && !bNeg)) {
          const k = `${a.id}|${b.id}|${axis}`;
          if (!seen.has(k)) {
            seen.add(k);
            pairs.push({
              id: `excl-${pairs.length + 1}`,
              example_a_id: a.id,
              example_a_text: a.text,
              example_a_source: a.source,
              example_b_id: b.id,
              example_b_text: b.text,
              example_b_source: b.source,
              conflict_axis: axis,
              shared_subject_tokens: shared,
              explanation: `${a.id} (${a.source}) and ${b.id} (${b.source}) share [${shared.slice(0, 4).join(', ')}] with opposing outcomes (${axis}).`,
            });
          }
          break;
        }
      }
    }
  }
  return pairs;
}

// ---------------------------------------------------------------------------
// OT-32.06 — Identify undefined domain terms across linked stories
// ---------------------------------------------------------------------------

function collectDefinedTerms(docs: LinkedStoryDoc[], glossary: string[]): Set<string> {
  const defined = new Set(glossary.map((g) => g.trim().toLowerCase()).filter(Boolean));
  for (const doc of docs) {
    let inGlossary = false;
    for (const raw of doc.body_md.split(/\r?\n/)) {
      const trimmed = raw.trim();
      if (trimmed.startsWith('#')) {
        const h = trimmed.replace(/^#+\s*/, '').toLowerCase();
        inGlossary = /glossary|definition|terminology|vocabulary/.test(h);
        continue;
      }
      const clean = trimmed.replace(/^[-*•]\s+/, '');
      if (inGlossary) {
        const m = clean.match(/^[*`"']?([^:—-]{2,48})[*`"']?\s*(?:—|:|-)\s+(.{6,})/);
        if (m) defined.add(m[1].trim().toLowerCase());
      } else {
        const inlineDef = clean.match(/([A-Za-z][A-Za-z0-9 ]{1,36})\s+(?:means|refers to|is defined as|stands for)\s+.{6,}/i);
        if (inlineDef) defined.add(inlineDef[1].trim().toLowerCase());
        const parenDef = clean.match(/\b([A-Z]{2,6})\s+\([A-Za-z]+\s+[A-Za-z]+[^)]*\)/);
        if (parenDef) defined.add(parenDef[1].trim().toLowerCase());
      }
    }
  }
  return defined;
}

export function findUndefinedDomainTerms(
  primary: LinkedStoryDoc,
  linkedStories: LinkedStoryDoc[],
  knownGlossary: string[] = [],
): UndefinedDomainTerm[] {
  const docs = [primary, ...linkedStories];
  const defined = collectDefinedTerms(docs, knownGlossary);
  const map = new Map<string, { display: string; stories: Set<string>; occurrences: { story_key: string; excerpt: string }[] }>();

  for (const doc of docs) {
    for (const raw of doc.body_md.split(/\r?\n/)) {
      const trimmed = raw.trim();
      if (!trimmed || trimmed.startsWith('#')) continue;
      for (const term of extractCandidateTerms(trimmed)) {
        const norm = term.toLowerCase();
        if (defined.has(norm)) continue;
        let entry = map.get(norm);
        if (!entry) {
          entry = { display: term, stories: new Set(), occurrences: [] };
          map.set(norm, entry);
        }
        entry.stories.add(doc.key);
        if (entry.occurrences.length < 6) {
          entry.occurrences.push({ story_key: doc.key, excerpt: trimmed.slice(0, 120) });
        }
      }
    }
  }

  return [...map.values()]
    .filter((e) => e.stories.size >= 2 || (linkedStories.length === 0 && e.occurrences.length >= 2))
    .map((e) => ({
      term: e.display,
      story_count: e.stories.size,
      occurrence_count: e.occurrences.length,
      occurrences: e.occurrences,
      suggested_action: `Add a shared definition for “${e.display}” in the Glossary or workspace Learnings.`,
    }))
    .sort((a, b) => b.story_count - a.story_count || b.occurrence_count - a.occurrence_count || a.term.localeCompare(b.term));
}

// ---------------------------------------------------------------------------
// OT-32.15 — Suggest splitting independent outcomes into smaller delivery units
// ---------------------------------------------------------------------------

export function suggestDeliverySplits(
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): DeliverySplitReport {
  const reqs = extractRequirements(localDraftMd);
  if (remoteFixtureMd) {
    const existing = new Set(reqs.map((r) => r.text.trim().toLowerCase()));
    for (const r of extractRequirements(remoteFixtureMd)) {
      if (!existing.has(r.text.trim().toLowerCase())) reqs.push(r);
    }
  }
  const n = reqs.length;
  if (n < 2) {
    return {
      should_split: false,
      total_outcomes: n,
      independent_cluster_count: n,
      suggestions: [],
      preserved_local_md: localDraftMd,
      external_update_sent: false,
    };
  }
  const tokenSets = reqs.map((r) => significantTokens(r.text));
  const parent = Array.from({ length: n }, (_, i) => i);
  const find = (x: number): number => {
    while (parent[x] !== x) {
      parent[x] = parent[parent[x]];
      x = parent[x];
    }
    return x;
  };
  const hasExactCriterionRef = (text: string, id: string): boolean => {
    const up = id.toUpperCase();
    return text
      .split(/[^A-Za-z0-9-]+/)
      .some((tok) => tok.replace(/^-+|-+$/g, '').toUpperCase() === up);
  };
  for (let i = 0; i < n; i++) {
    for (let j = i + 1; j < n; j++) {
      let shared = 0;
      for (const t of tokenSets[i]) if (tokenSets[j].has(t)) shared++;
      const crossRef =
        (reqs[i].explicitId !== null && hasExactCriterionRef(reqs[j].text, reqs[i].explicitId!)) ||
        (reqs[j].explicitId !== null && hasExactCriterionRef(reqs[i].text, reqs[j].explicitId!));
      if (shared >= 2 || crossRef) {
        const ri = find(i);
        const rj = find(j);
        if (ri !== rj) parent[rj] = ri;
      }
    }
  }
  const groups = new Map<number, number[]>();
  for (let i = 0; i < n; i++) {
    const r = find(i);
    const list = groups.get(r) ?? [];
    list.push(i);
    groups.set(r, list);
  }
  const shouldSplit = groups.size >= 2 && n >= 3;
  const suggestions: SplitUnitSuggestion[] = [];
  let idx = 1;
  for (const members of groups.values()) {
    const first = reqs[members[0]];
    const lead = first.text.split(/\s+/).slice(0, 8).join(' ');
    suggestions.push({
      id: `split-${idx}`,
      title: `Slice ${idx}: ${lead}`,
      outcome_summary: first.text,
      criteria_ids: members.map((m) => reqs[m].id),
      rationale: `${members.length} independent outcome(s) with no cross-dependencies on other slices; can ship and verify separately.`,
      estimated_share_pct: Math.max(1, Math.floor((members.length * 100) / n)),
    });
    idx++;
  }
  return {
    should_split: shouldSplit,
    total_outcomes: n,
    independent_cluster_count: groups.size,
    suggestions: shouldSplit ? suggestions : [],
    preserved_local_md: localDraftMd,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.16 — Expose negative cases absent from an existing test plan
// ---------------------------------------------------------------------------

const NEGATIVE_RULES = [
  {
    category: 'unauthorized_access',
    triggers: ['role', 'admin', 'permission', 'auth', 'token', 'owner', 'rbac', 'viewer', 'editor'],
    covered: ['unauthorized', 'forbidden', '403', '401', 'permission denied', 'unauthenticated', 'denied'],
    title: 'Reject unauthorized caller without required permission',
    expected: 'Returns 401/403 and leaves state unchanged',
    priority: 'high',
  },
  {
    category: 'limit_exceeded',
    triggers: ['max', 'maximum', 'at most', 'up to', 'limit', 'cap', 'quota', 'threshold', 'mb', 'rate'],
    covered: ['exceed', 'over limit', 'too large', '413', '429', 'quota', 'boundary', 'overflow'],
    title: 'Reject payload or request exceeding stated numeric limit',
    expected: 'Returns validation/rate-limit error (400/413/429) with actionable guidance',
    priority: 'high',
  },
  {
    category: 'invalid_or_empty_input',
    triggers: ['input', 'field', 'email', 'form', 'csv', 'json', 'upload', 'import', 'create', 'submit'],
    covered: ['invalid', 'malformed', 'empty', 'missing field', 'bad request', '400', 'null', 'corrupt'],
    title: 'Reject malformed, missing, or empty required input',
    expected: 'Fails fast with clear field-level validation error',
    priority: 'high',
  },
  {
    category: 'upstream_timeout_or_failure',
    triggers: ['webhook', 'api', 'sync', 'jira', 'confluence', 'stripe', 'external', 'remote', 'provider', 'retry'],
    covered: ['timeout', '502', '503', 'network', 'unreachable', 'offline', 'upstream error', 'outage'],
    title: 'Handle upstream timeout or 5xx failure without corrupting local edits',
    expected: 'Preserves local state, surfaces retryable error, sends no partial external mutation',
    priority: 'high',
  },
  {
    category: 'duplicate_or_concurrent_conflict',
    triggers: ['publish', 'checkout', 'payment', 'submit', 'order', 'merge', 'concurrent', 'idempoten', 'revision'],
    covered: ['duplicate', 'conflict', '409', 'concurrent', 'race', 'stale', 'idempotent', 'double'],
    title: 'Reject or safely reconcile duplicate / stale-revision concurrent updates',
    expected: 'Detects stale base (409) or enforces idempotency without double-processing',
    priority: 'medium',
  },
  {
    category: 'expired_or_revoked_state',
    triggers: ['session', 'token', 'link', 'invite', 'lock', 'expire', 'ttl', 'window', 'cancel', 'revoke'],
    covered: ['expired', 'revoked', 'cancelled', 'invalidated', 'stale token'],
    title: 'Reject expired or revoked credentials/links cleanly',
    expected: 'Refuses execution and prompts safe re-authentication or refresh',
    priority: 'medium',
  },
];

export function findMissingNegativeTestCases(
  localDraftMd: string,
  existingTestTitles: string[],
  remoteFixtureMd?: string | null,
): NegativeTestGapReport {
  const combined = remoteFixtureMd ? `${localDraftMd}\n${remoteFixtureMd}` : localDraftMd;
  const reqs = extractRequirements(combined);
  const combinedLower = combined.toLowerCase();
  const testsLower = existingTestTitles.map((t) => t.toLowerCase());
  const existingNegativeCount = testsLower.filter((t) =>
    /reject|fail|invalid|error|denied|401|403|400|409|429|timeout|empty|missing|expired|exceed|conflict|negative/.test(t),
  ).length;

  const missing: MissingNegativeCase[] = [];
  for (const rule of NEGATIVE_RULES) {
    const reqRef =
      reqs.find((r) => rule.triggers.some((k) => r.text.toLowerCase().includes(k)))?.id ??
      (rule.triggers.some((k) => combinedLower.includes(k)) ? 'story' : null);
    if (!reqRef) continue;
    const isCovered = testsLower.some((t) => rule.covered.some((k) => t.includes(k)));
    if (!isCovered) {
      missing.push({
        id: `neg-${missing.length + 1}`,
        category: rule.category,
        requirement_ref: reqRef,
        suggested_title: rule.title,
        expected_rejection: rule.expected,
        priority: rule.priority,
      });
    }
  }

  return {
    existing_case_count: existingTestTitles.length,
    existing_negative_count: existingNegativeCount,
    missing_count: missing.length,
    missing_cases: missing,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.17 — Detect examples inconsistent with stated numeric limits
// ---------------------------------------------------------------------------

function normalizeUnit(raw: string): [string, number, string] | null {
  const u = raw.replace(/[^a-zA-Z0-9%]/g, '').toLowerCase();
  if (['b', 'byte', 'bytes'].includes(u)) return ['size', 1, 'bytes'];
  if (u === 'kb') return ['size', 1024, 'bytes'];
  if (u === 'mb') return ['size', 1024 * 1024, 'bytes'];
  if (u === 'gb') return ['size', 1024 * 1024 * 1024, 'bytes'];
  if (['ms', 'millisecond', 'milliseconds'].includes(u)) return ['duration', 1, 'ms'];
  if (['s', 'sec', 'secs', 'second', 'seconds'].includes(u)) return ['duration', 1000, 'ms'];
  if (['min', 'mins', 'minute', 'minutes'].includes(u)) return ['duration', 60_000, 'ms'];
  if (['h', 'hr', 'hrs', 'hour', 'hours'].includes(u)) return ['duration', 3_600_000, 'ms'];
  if (['d', 'day', 'days'].includes(u)) return ['duration', 86_400_000, 'ms'];
  if (['char', 'chars', 'character', 'characters'].includes(u)) return ['chars', 1, 'chars'];
  if (['file', 'files'].includes(u)) return ['files', 1, 'files'];
  if (['row', 'rows'].includes(u)) return ['rows', 1, 'rows'];
  if (['record', 'records'].includes(u)) return ['records', 1, 'records'];
  if (['item', 'items'].includes(u)) return ['items', 1, 'items'];
  if (['attempt', 'attempts', 'retry', 'retries'].includes(u)) return ['attempts', 1, 'attempts'];
  if (['%', 'percent', 'pct'].includes(u)) return ['percent', 1, '%'];
  return null;
}

function parseNumberUnitPairs(line: string): { num: number; unit: string; family: string; norm: number; canon: string }[] {
  const out: { num: number; unit: string; family: string; norm: number; canon: string }[] = [];
  const words = line.split(/\s+/);
  for (let i = 0; i < words.length; i++) {
    const cleaned = words[i].replace(/^[(),.;:"'`]+|[(),.;:"'`]+$/g, '');
    const m = cleaned.match(/^(\d[\d,]*(?:\.\d+)?)([a-zA-Z%]*)$/);
    if (!m) continue;
    const num = Number(m[1].replace(/,/g, ''));
    if (!Number.isFinite(num)) continue;
    if (m[2]) {
      const n = normalizeUnit(m[2]);
      if (n) {
        out.push({ num, unit: m[2], family: n[0], norm: num * n[1], canon: n[2] });
        continue;
      }
    }
    if (i + 1 < words.length) {
      const n = normalizeUnit(words[i + 1]);
      if (n) {
        out.push({
          num,
          unit: words[i + 1].replace(/[^a-zA-Z0-9%]/g, ''),
          family: n[0],
          norm: num * n[1],
          canon: n[2],
        });
      }
    }
  }
  return out;
}

export function detectNumericLimitConflicts(
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): NumericLimitConflict[] {
  const lines = localDraftMd.split(/\r?\n/);
  if (remoteFixtureMd) {
    const existing = new Set(lines.map((l) => l.trim()));
    for (const l of remoteFixtureMd.split(/\r?\n/)) {
      if (!existing.has(l.trim())) lines.push(l);
    }
  }

  const limits: {
    kind: 'max' | 'min' | 'range';
    valA: number;
    valB?: number;
    family: string;
    canon: string;
    unit: string;
    line: string;
    tokens: Set<string>;
  }[] = [];

  for (const raw of lines) {
    const lower = raw.toLowerCase();
    const pairs = parseNumberUnitPairs(raw);
    if (!pairs.length) continue;
    const isMax = /at most|maximum|max |up to |<=|≤|no more than|limit of|capped at|must not exceed/.test(lower);
    const isMin = /at least|minimum|min |>=|≥|no fewer than|no less than/.test(lower);
    const isBetween = lower.includes('between ') && pairs.length >= 2 && pairs[0].family === pairs[1].family;
    if (isBetween) {
      limits.push({
        kind: 'range',
        valA: Math.min(pairs[0].norm, pairs[1].norm),
        valB: Math.max(pairs[0].norm, pairs[1].norm),
        family: pairs[0].family,
        canon: pairs[0].canon,
        unit: pairs[0].unit,
        line: raw.trim(),
        tokens: significantTokens(raw),
      });
    } else if (isMax) {
      limits.push({
        kind: 'max',
        valA: pairs[0].norm,
        family: pairs[0].family,
        canon: pairs[0].canon,
        unit: pairs[0].unit,
        line: raw.trim(),
        tokens: significantTokens(raw),
      });
    } else if (isMin) {
      limits.push({
        kind: 'min',
        valA: pairs[0].norm,
        family: pairs[0].family,
        canon: pairs[0].canon,
        unit: pairs[0].unit,
        line: raw.trim(),
        tokens: significantTokens(raw),
      });
    }
  }

  const conflicts: NumericLimitConflict[] = [];
  const seen = new Set<string>();
  for (const raw of lines) {
    const lower = raw.toLowerCase();
    const isExample = /example|e\.g\.|given |when |scenario|uploads |sends |succeeds|accepted|valid /.test(lower);
    const isNegative = /reject|fail|error|413|400|429|denied|blocked|too large|invalid/.test(lower);
    if (!isExample || isNegative) continue;
    const exPairs = parseNumberUnitPairs(raw);
    if (!exPairs.length) continue;
    const exTokens = significantTokens(raw);
    for (const lim of limits) {
      if (lim.line === raw.trim()) continue;
      for (const p of exPairs) {
        if (p.family !== lim.family) continue;
        let shared = 0;
        for (const t of lim.tokens) if (exTokens.has(t)) shared++;
        if (shared === 0 && limits.length > 1) continue;
        const violates =
          (lim.kind === 'max' && p.norm > lim.valA) ||
          (lim.kind === 'min' && p.norm < lim.valA) ||
          (lim.kind === 'range' && (p.norm < lim.valA || (lim.valB !== undefined && p.norm > lim.valB)));
        if (violates) {
          const k = `${lim.line}|${raw.trim()}|${p.num}`;
          if (!seen.has(k)) {
            seen.add(k);
            conflicts.push({
              id: `num-${conflicts.length + 1}`,
              bound_kind: lim.kind,
              limit_value: lim.valA,
              upper_value: lim.valB,
              unit: lim.unit,
              limit_line: lim.line,
              observed_value: p.num,
              observed_unit: p.unit,
              example_line: raw.trim(),
              explanation: `Positive example uses ${p.num} ${p.unit}, violating stated ${lim.kind} limit in “${lim.line}”.`,
            });
          }
        }
      }
    }
  }
  return conflicts;
}
