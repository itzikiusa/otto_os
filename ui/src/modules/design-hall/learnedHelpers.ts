import { getDateTimeFormat } from '../../lib/intlCache.ts';
// Pure constants, selection lookup, filtering, and formatting helpers for LearnedPage.
import type { DesignLearnedResp, DesignSignal, Memory } from '../../lib/api/types';
import type { LearnedTab } from './model';
import { editHeadline } from './assist/model';

export const LEARNED_TABS: { id: LearnedTab; label: string }[] = [
  { id: 'pending', label: 'Proposed' },
  { id: 'rules', label: 'Active' },
];

export const LEARNED_PAGES: Partial<Record<LearnedTab, string>> = {
  memory: 'Design memory',
  signals: 'Signals',
  settings: 'Learning settings',
};

export const SIGNAL_KINDS = [
  'variant_accepted',
  'variant_rejected',
  'variant_chosen',
  'agent_draft',
  'edit_after_draft',
  'a11y_fix',
  'critique_finding',
  'brand_correction',
  'review_comment',
  'rule_feedback',
  'status_change',
  'shipped',
  'restored',
  'reference_added',
  'forked',
] as const;

export type SignalKindFilter = '' | (typeof SIGNAL_KINDS)[number];

export interface LearnedSelection {
  title: string;
  rationale: string;
  evidence: string[];
}

export function resolveLearnedSelection(
  learned: DesignLearnedResp | null,
  tab: LearnedTab,
  selectedKey: string | null,
): LearnedSelection | null {
  if (!learned || !selectedKey) return null;
  if (tab === 'pending') {
    const e = learned.pending.find((x) => x.edit_id === selectedKey);
    if (e) return { title: editHeadline(e), rationale: e.rationale, evidence: e.evidence };
    const c = learned.candidates.find((x) => x.key === selectedKey);
    if (c) return { title: c.rule, rationale: c.rationale, evidence: c.signal_ids };
  }
  if (tab === 'rules') {
    const r = learned.active.find((x) => x.key === selectedKey);
    if (r) {
      const e = learned.history.find((h) => h.edit_id === r.edit_id);
      return { title: r.rule, rationale: e?.rationale ?? '', evidence: r.evidence.length ? r.evidence : (e?.evidence ?? []) };
    }
    const h = learned.history.find((x) => x.edit_id === selectedKey);
    if (h) return { title: editHeadline(h), rationale: h.rationale, evidence: h.evidence };
  }
  return null;
}

const memoryHayCache = new WeakMap<Memory, string>();
const SIGNAL_TODAY_TIME_FMT = getDateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
const SIGNAL_OTHER_DATE_FMT = getDateTimeFormat(undefined, { month: 'short', day: 'numeric' });
const LEARNED_FULL_TIME_FMT = getDateTimeFormat(undefined, {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
});

export function filterMemories(memories: Memory[] | null, query: string): Memory[] {
  const q = query.trim().toLowerCase();
  const list = memories ?? [];
  if (!q) return list;
  return list.filter((m) => {
    let hay = memoryHayCache.get(m);
    if (hay === undefined) {
      hay = `${m.title} ${m.body} ${m.kind} ${m.tags.join(' ')}`.toLowerCase();
      memoryHayCache.set(m, hay);
    }
    return hay.includes(q);
  });
}

export function signalActorLabel(s: DesignSignal, meId: string | undefined): string {
  if (s.actor_kind === 'agent') return 'Otto';
  if (s.actor_kind === 'system') return 'System';
  return s.actor_id && s.actor_id === meId ? 'You' : 'Teammate';
}

export function signalWhenLabel(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  if (d.toDateString() === new Date().toDateString()) {
    return `Today ${SIGNAL_TODAY_TIME_FMT.format(d)}`;
  }
  return SIGNAL_OTHER_DATE_FMT.format(d);
}

export function learnedFullTime(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : LEARNED_FULL_TIME_FMT.format(d);
}
