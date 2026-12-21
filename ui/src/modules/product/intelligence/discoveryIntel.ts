// Discovery, Q&A, stakeholder-review diff, discussion synthesis & redaction
// helpers (OT-32.04, OT-32.08, OT-32.14, OT-32.19, OT-32.22).
// Strictly local/read-only: preserves local edits and sends zero external updates.

import { api } from '../../../lib/api/client';
import { significantTokens } from './storyQuality';
import type {
  AnswerQuestionLink,
  DiscoveryAnswerLinkReport,
  DiscoveryMessage,
  DiscussionPoint,
  DiscussionSummaryReport,
  GroupedOpenQuestions,
  OwnedOpenQuestion,
  QuestionOwnerGroup,
  QuestionSnapshot,
  RedactedDiscoveryPreview,
  RedactionSpan,
  SectionChangeKind,
  SectionReviewDelta,
  StakeholderReviewDiffReport,
} from './types';

// ---------------------------------------------------------------------------
// OT-32.04 — Link discovery answers to the questions they resolved
// ---------------------------------------------------------------------------

export function linkDiscoveryAnswers(
  questions: QuestionSnapshot[],
  messages: DiscoveryMessage[],
): DiscoveryAnswerLinkReport {
  const links: AnswerQuestionLink[] = [];
  const linked = new Set<string>();

  questions.forEach((q, idx) => {
    const qTokens = significantTokens(q.text);
    const qTag = `q${idx + 1}`;
    const hasLocal = Boolean(q.answer && q.answer.trim().length > 0);
    let best: { msg: DiscoveryMessage; score: number; reason: string; conf: string } | null = null;

    for (const msg of messages) {
      const lower = msg.body.toLowerCase();
      const explicitId =
        lower.includes(q.id.toLowerCase()) ||
        lower.includes(`${qTag}:`) ||
        lower.includes(`[${qTag}]`) ||
        lower.includes(`re: ${qTag}`);
      const mTokens = significantTokens(msg.body);
      let overlap = 0;
      for (const t of qTokens) if (mTokens.has(t)) overlap++;

      const looksLikeAnswer =
        explicitId ||
        /answer|decided|confirmed|yes,|no,|we will|let’s|let's|resolved/.test(lower) ||
        !msg.body.trim().endsWith('?');
      if (!looksLikeAnswer) continue;

      const score = explicitId ? 100 + overlap : overlap >= 2 ? overlap * 10 : 0;
      if (score === 0) continue;
      const reason = explicitId
        ? `Explicitly references ${q.id} / ${qTag.toUpperCase()}`
        : `Matches ${overlap} shared subject terms`;
      const conf = explicitId || overlap >= 4 ? 'high' : 'medium';
      if (!best || score > best.score) best = { msg, score, reason, conf };
    }

    if (best) {
      linked.add(q.id);
      links.push({
        question_id: q.id,
        question_text: q.text,
        answer_source_id: best.msg.id,
        answer_source_kind: best.msg.source_kind,
        answer_author: best.msg.author,
        answer_timestamp: best.msg.created_at,
        answer_excerpt: best.msg.body.trim().slice(0, 180),
        match_reason: best.reason,
        confidence: best.conf,
        local_answer_preserved: hasLocal,
      });
    } else if (hasLocal) {
      linked.add(q.id);
      links.push({
        question_id: q.id,
        question_text: q.text,
        answer_source_id: `local:${q.id}`,
        answer_source_kind: 'local_draft_answer',
        answer_author: 'Local draft',
        answer_timestamp: '',
        answer_excerpt: (q.answer ?? '').trim().slice(0, 180),
        match_reason: 'Local answer recorded on question',
        confidence: 'high',
        local_answer_preserved: true,
      });
    }
  });

  const unresolved = questions
    .filter((q) => !linked.has(q.id) && q.status.toLowerCase() !== 'answered')
    .map((q) => q.id);

  return {
    total_questions: questions.length,
    linked_count: links.length,
    unresolved_question_ids: unresolved,
    links,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.14 — Group open questions by product, design and engineering owner
// ---------------------------------------------------------------------------

function classifyQuestionOwner(q: QuestionSnapshot): [QuestionOwnerGroup, string] {
  const cat = (q.category ?? '').toLowerCase();
  const combined = `${cat} ${q.text.toLowerCase()} ${(q.rationale ?? '').toLowerCase()}`;
  if (/design|ux|ui/.test(cat)) return ['design', 'Explicit design/UX category'];
  if (/eng|tech|backend|frontend|infra|security|api/.test(cat)) return ['engineering', 'Explicit engineering/technical category'];
  if (/product|business|pm|scope/.test(cat)) return ['product', 'Explicit product/scope category'];

  const designKw = ['mockup', 'wireframe', 'figma', 'layout', 'modal', 'drawer', 'tooltip', 'spacing', 'responsive', 'mobile', 'rtl', 'accessibility', 'a11y', 'contrast', 'icon', 'visual', 'empty state', 'button', 'copy', 'label', 'ux', 'ui', 'screen'];
  const engKw = ['api', 'endpoint', 'schema', 'database', 'migration', 'sqlite', 'postgres', 'redis', 'latency', 'timeout', 'retry', 'webhook', 'auth', 'token', 'rbac', 'encrypt', 'cache', 'rate limit', 'throughput', 'concurrency', 'idempotent', 'queue', 'sdk', 'telemetry', 'backfill', 'index', 'pagination', 'payload', 'status code'];
  const prodKw = ['scope', 'priority', 'pricing', 'tier', 'plan', 'billing', 'sla', 'policy', 'compliance', 'legal', 'rollout', 'launch', 'metric', 'kpi', 'persona', 'customer', 'segment', 'quota', 'retention', 'entitlement', 'workflow', 'approval', 'business rule'];

  const d = designKw.filter((k) => combined.includes(k)).length;
  const e = engKw.filter((k) => combined.includes(k)).length;
  const p = prodKw.filter((k) => combined.includes(k)).length;

  if (d > e && d >= p && d > 0) return ['design', 'Matched UX/mockup/interface terminology'];
  if (e >= d && e > p && e > 0) return ['engineering', 'Matched API/data/architecture terminology'];
  return ['product', 'Matched product policy/scope terminology'];
}

export function groupOpenQuestionsByOwner(questions: QuestionSnapshot[]): GroupedOpenQuestions {
  const product: OwnedOpenQuestion[] = [];
  const design: OwnedOpenQuestion[] = [];
  const engineering: OwnedOpenQuestion[] = [];

  for (const q of questions) {
    if (['answered', 'dismissed', 'resolved', 'closed'].includes(q.status.trim().toLowerCase())) continue;
    const [owner, reason] = classifyQuestionOwner(q);
    const item: OwnedOpenQuestion = {
      id: q.id,
      text: q.text,
      owner,
      owner_reason: reason,
      category: q.category ?? null,
      status: q.status,
    };
    if (owner === 'product') product.push(item);
    else if (owner === 'design') design.push(item);
    else engineering.push(item);
  }

  return {
    total_open: product.length + design.length + engineering.length,
    product,
    design,
    engineering,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.08 — Track which story sections changed since stakeholder review
// ---------------------------------------------------------------------------

function splitSections(md: string): [string, string][] {
  const out: [string, string[]][] = [];
  let heading = 'Overview';
  let lines: string[] = [];
  for (const line of md.split(/\r?\n/)) {
    const t = line.trim();
    if (t.startsWith('#')) {
      const h = t.replace(/^#+\s*/, '').trim();
      if (h) {
        if (lines.length || out.length) out.push([heading, lines]);
        heading = h;
        lines = [];
        continue;
      }
    }
    lines.push(line);
  }
  if (lines.length || !out.length) out.push([heading, lines]);
  return out.map(([h, ls]) => [h, ls.join('\n').trim()]);
}

const normSec = (s: string) => s.replace(/\s+/g, ' ').trim();

export function trackSectionChangesSinceReview(
  reviewedLabel: string,
  reviewedBodyMd: string,
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): StakeholderReviewDiffReport {
  const revSecs = splitSections(reviewedBodyMd);
  const locSecs = splitSections(localDraftMd);
  const remSecs = remoteFixtureMd ? splitSections(remoteFixtureMd) : [];

  const order: string[] = [];
  const pushHeading = (h: string) => {
    if (!order.some((x) => x.toLowerCase() === h.toLowerCase())) order.push(h);
  };
  for (const [h] of revSecs) pushHeading(h);
  for (const [h] of locSecs) pushHeading(h);
  for (const [h] of remSecs) pushHeading(h);

  const findBody = (list: [string, string][], h: string): string | null =>
    list.find(([x]) => x.toLowerCase() === h.toLowerCase())?.[1] ?? null;

  const sections: SectionReviewDelta[] = order.map((heading) => {
    const r = findBody(revSecs, heading);
    const l = findBody(locSecs, heading);
    const rem = remoteFixtureMd ? findBody(remSecs, heading) : null;
    const rn = r !== null ? normSec(r) : '';
    const ln = l !== null ? normSec(l) : '';
    const remn = rem !== null ? normSec(rem) : null;
    const locChanged = r !== null && l !== null && rn !== ln;
    const remChanged = r !== null && remn !== null && remn !== rn;

    let status: SectionChangeKind = 'unchanged';
    if (r === null && l !== null) status = 'added_locally';
    else if (r === null && rem !== null) status = 'added_remotely';
    else if (r !== null && l === null) status = 'removed';
    else if (locChanged && remChanged) status = 'modified_both';
    else if (locChanged) status = 'modified_locally';
    else if (remChanged) status = 'modified_remotely';

    return {
      heading,
      status,
      needs_re_review: status !== 'unchanged',
      reviewed_excerpt: (r ?? '').slice(0, 140),
      local_excerpt: (l ?? '').slice(0, 140),
      remote_excerpt: rem !== null ? rem.slice(0, 140) : undefined,
    };
  });

  const changed = sections.filter((s) => s.needs_re_review).length;
  return {
    reviewed_label: reviewedLabel,
    total_sections: sections.length,
    changed_section_count: changed,
    unchanged_section_count: sections.length - changed,
    sections,
    preserved_local_md: localDraftMd,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.19 — Summarize a long discussion by agreed and contested points
// ---------------------------------------------------------------------------

export function summarizeDiscussionPoints(messages: DiscoveryMessage[]): DiscussionSummaryReport {
  const agreeMarkers = ['agreed', 'agree', 'confirmed', 'approved', 'decided', 'consensus', '+1', 'lgtm', 'let’s go with', 'sounds good', 'aligned', 'settled'];
  const contestMarkers = ['disagree', 'however', 'concern', 'pushback', 'object', 'instead', 'alternatively', 'blocked', 'risk', 'cannot support', 'not convinced', 'wait,', 'conflict'];

  const agreed: DiscussionPoint[] = [];
  const contested: DiscussionPoint[] = [];
  const openPoints: DiscussionPoint[] = [];

  for (const msg of messages) {
    const lower = msg.body.toLowerCase();
    const isContested = contestMarkers.some((m) => lower.includes(m)) || lower.includes("won't work") || lower.includes('won’t work');
    const isAgreed = agreeMarkers.some((m) => lower.includes(m)) || lower.includes("let's go with");
    const topic = (msg.body.split(/[.\n]/)[0] ?? msg.body).trim().slice(0, 88);
    const stance = `${msg.author}: ${msg.body.trim().slice(0, 140)}`;

    if (isContested) {
      const mTokens = significantTokens(msg.body);
      const existing = contested.find((p) => {
        const pt = significantTokens(p.summary);
        let ov = 0;
        for (const t of mTokens) if (pt.has(t)) ov++;
        return ov >= 2;
      });
      if (existing) {
        if (!existing.participants.includes(msg.author)) existing.participants.push(msg.author);
        existing.message_ids.push(msg.id);
        existing.stances.push(stance);
      } else {
        contested.push({
          id: `contested-${contested.length + 1}`,
          topic,
          summary: msg.body.trim().slice(0, 180),
          participants: [msg.author],
          message_ids: [msg.id],
          stances: [stance],
        });
      }
    } else if (isAgreed) {
      agreed.push({
        id: `agreed-${agreed.length + 1}`,
        topic,
        summary: msg.body.trim().slice(0, 180),
        participants: [msg.author],
        message_ids: [msg.id],
        stances: [stance],
      });
    } else if (msg.body.includes('?')) {
      openPoints.push({
        id: `open-${openPoints.length + 1}`,
        topic,
        summary: msg.body.trim().slice(0, 180),
        participants: [msg.author],
        message_ids: [msg.id],
        stances: [],
      });
    }
  }

  return {
    message_count: messages.length,
    agreed,
    contested,
    open_points: openPoints,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.22 — Offer a redacted context preview before delegating discovery
// ---------------------------------------------------------------------------

export function buildRedactedDiscoveryPreview(
  localDraftMd: string,
  extraSections: { title: string; body: string }[] = [],
  customTerms: string[] = [],
): RedactedDiscoveryPreview {
  const counters = new Map<string, number>();
  const spans: RedactionSpan[] = [];

  const nextPh = (kind: string, section: string): string => {
    const n = (counters.get(kind) ?? 0) + 1;
    counters.set(kind, n);
    const placeholder = `[REDACTED:${kind}#${n}]`;
    spans.push({ kind, placeholder, count: 1, section });
    return placeholder;
  };

  const redactBlock = (input: string, section: string): string => {
    let out = input;
    for (const term of customTerms) {
      const t = term.trim();
      if (!t) continue;
      const re = new RegExp(t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi');
      out = out.replace(re, () => nextPh('CUSTOM', section));
    }
    return out
      .split(/\r?\n/)
      .map((line) =>
        line
          .split(' ')
          .map((rawWord) => {
            // Strip surrounding punctuation AND Markdown formatting delimiters
            // (backticks, emphasis, brackets) while preserving them in output.
            const core = rawWord.replace(/^[,;)("'<>`*_~[\].:]+|[,;)("'<>`*_~[\].:]+$/g, '');
            if (!core) return rawWord;
            const lower = core.toLowerCase();
            let ph: string | null = null;
            if (!lower.startsWith('http') && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(core)) {
              ph = nextPh('EMAIL', section);
            } else if (/^(?:sk-|pk_live_|sk_live_|ghp_|gho_|xoxb-|xoxp-|akia|eyj|token=|api_key=|apikey=|secret=|password=)/.test(lower) && core.length >= 10) {
              ph = nextPh('SECRET_TOKEN', section);
            } else if (/^https?:\/\//.test(lower) && /(?:token=|key=|secret=|sig=|@)/.test(lower)) {
              ph = nextPh('URL_SECRET', section);
            } else if (/\.(?:internal|corp|local)(?:\/|$)/.test(lower)) {
              ph = nextPh('INTERNAL_HOST', section);
            } else if (core.startsWith('+') && core.replace(/\D/g, '').length >= 10 && core.replace(/\D/g, '').length <= 15) {
              ph = nextPh('PHONE', section);
            }
            return ph ? rawWord.replace(core, ph) : rawWord;
          })
          .join(' '),
      )
      .join('\n');
  };

  const parts = [redactBlock(localDraftMd, 'story_draft')];
  for (const sec of extraSections) {
    if (!sec.body.trim()) continue;
    parts.push(`\n## ${sec.title}\n${redactBlock(sec.body, sec.title)}`);
  }

  return {
    redacted_markdown: parts.join('\n'),
    total_redactions: spans.length,
    redactions: spans,
    original_draft_preserved: true,
    external_update_sent: false,
  };
}

export function fetchRedactedDiscoveryPreview(
  storyId: string,
  body: { draft_md?: string; custom_terms?: string[] } = {},
): Promise<RedactedDiscoveryPreview> {
  return api.post(`/product/stories/${encodeURIComponent(storyId)}/redacted-preview`, body);
}
