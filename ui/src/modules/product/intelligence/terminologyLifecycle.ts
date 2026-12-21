// User-authored terminology preservation (OT-32.20) & requirement lifecycle
// classification distinguishing withdrawn vs completed items (OT-32.21).
// Strictly local/read-only: preserves local draft edits and sends zero external updates.

import { api } from '../../../lib/api/client';
import type {
  ClassifiedRequirement,
  RequirementLifecycleReport,
  RequirementLifecycleState,
  TerminologyDrift,
  TerminologyPreservationResult,
} from './types';

const COMMON_ACRONYMS = new Set([
  'API', 'URL', 'URI', 'HTTP', 'HTTPS', 'JSON', 'HTML', 'CSS', 'SQL', 'CSV', 'PDF', 'UI', 'UX',
  'ID', 'IDS', 'UUID', 'REST', 'GRPC', 'JWT', 'TLS', 'SSL', 'SSH', 'CLI', 'SDK', 'PR', 'QA',
  'OK', 'AM', 'PM', 'UTC', 'GMT', 'RFC', 'AC', 'FR', 'NFR', 'REQ', 'TC', 'US', 'TODO', 'NOTE',
  'WIP', 'MVP', 'FAQ', 'MB', 'KB', 'GB', 'MS', 'CPU', 'RAM', 'IOS', 'OS',
]);

const SKIP_TITLE_STARTERS = new Set([
  'When', 'Given', 'Then', 'After', 'Before', 'If', 'The', 'This', 'That', 'Must', 'Should',
  'Acceptance', 'Criteria', 'Summary', 'Overview', 'Section', 'Story', 'Notes', 'Example',
  'User', 'Admin', 'System', 'Ensure', 'Verify', 'Check',
]);

export function extractCandidateTerms(line: string): string[] {
  const out: string[] = [];
  for (const m of line.matchAll(/`([^`]{3,40})`/g)) {
    const t = m[1].trim();
    if (!/[/(]=?/.test(t) && /[A-Za-z]/.test(t)) out.push(t);
  }
  for (const tok of line.split(/[^A-Za-z0-9-]+/)) {
    if (!tok.includes('-') && /^[A-Z]{3,6}$/.test(tok) && !COMMON_ACRONYMS.has(tok)) {
      out.push(tok);
    }
  }
  const words = line
    .split(/\s+/)
    .map((w) => w.replace(/^[^A-Za-z0-9-]+|[^A-Za-z0-9-]+$/g, ''))
    .filter(Boolean);
  const isTitle = (w: string) => /^[A-Z][a-z]{2,}$/.test(w) && !SKIP_TITLE_STARTERS.has(w);
  for (let i = 0; i + 1 < words.length; i++) {
    if (isTitle(words[i]) && isTitle(words[i + 1])) {
      out.push(`${words[i]} ${words[i + 1]}`);
      i += 1;
    }
  }
  return out;
}

const SYNONYM_DRIFTS: [string, string[]][] = [
  ['Workspace Member', ['Team User', 'Organization User', 'Account User']],
  ['Settlement Window', ['Payout Period', 'Transfer Window', 'Clearing Period']],
  ['Merchant Account', ['Vendor Profile', 'Seller Account', 'Store Profile']],
  ['Escrow Ledger', ['Holding Account', 'Reserve Ledger']],
  ['Approval Gate', ['Review Step', 'Sign-off Check']],
  ['Story Draft', ['Ticket Proposal', 'Issue Draft']],
  ['Risk Tier', ['Risk Level', 'Trust Level']],
];

function replaceAllCaseInsensitive(text: string, needle: string, replacement: string): [string, number] {
  if (!needle) return [text, 0];
  const escaped = needle.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const re = new RegExp(escaped, 'gi');
  let count = 0;
  const out = text.replace(re, () => {
    count++;
    return replacement;
  });
  return [out, count];
}

export function checkAndRestoreTerminology(
  originalDraftMd: string,
  candidateRewriteMd: string,
  explicitTerms: string[] = [],
  customSubstitutions: [string, string][] = [],
): TerminologyPreservationResult {
  const protectedList: string[] = [];
  const seen = new Set<string>();
  const addProtected = (t: string) => {
    const trimmed = t.trim();
    if (trimmed && !seen.has(trimmed.toLowerCase())) {
      seen.add(trimmed.toLowerCase());
      protectedList.push(trimmed);
    }
  };
  for (const t of explicitTerms) addProtected(t);
  for (const [canon] of SYNONYM_DRIFTS) {
    if (originalDraftMd.toLowerCase().includes(canon.toLowerCase())) addProtected(canon);
  }
  for (const line of originalDraftMd.split(/\r?\n/)) {
    for (const cand of extractCandidateTerms(line)) addProtected(cand);
  }

  let restored = candidateRewriteMd;
  const drifts: TerminologyDrift[] = [];

  for (const [userTerm, aliases] of SYNONYM_DRIFTS) {
    if (!seen.has(userTerm.toLowerCase())) continue;
    for (const alias of aliases) {
      const [next, count] = replaceAllCaseInsensitive(restored, alias, userTerm);
      if (count > 0) {
        restored = next;
        drifts.push({ user_term: userTerm, drifted_term: alias, occurrences: count, restored: true });
      }
    }
  }
  for (const [userTerm, alias] of customSubstitutions) {
    const [next, count] = replaceAllCaseInsensitive(restored, alias, userTerm);
    if (count > 0) {
      restored = next;
      drifts.push({ user_term: userTerm, drifted_term: alias, occurrences: count, restored: true });
    }
  }
  const lowerRestored = restored.toLowerCase();
  for (const term of protectedList) {
    if (!lowerRestored.includes(term.toLowerCase())) {
      if (explicitTerms.some((e) => e.toLowerCase() === term.toLowerCase()) || term.includes(' ')) {
        drifts.push({ user_term: term, drifted_term: '(omitted from rewrite)', occurrences: 1, restored: false });
      }
    }
  }

  return {
    protected_terms: protectedList,
    drift_count: drifts.length,
    drifts,
    preserved_rewrite_md: restored,
    original_draft_md: originalDraftMd,
    external_update_sent: false,
  };
}

function classifyLine(line: string): [RequirementLifecycleState, string] | null {
  const trimmed = line.trim();
  if (!trimmed || trimmed.startsWith('#')) return null;
  const isBullet = /^([-*•]|\d+\.)\s/.test(trimmed);
  if (!isBullet && !/\b(?:AC|REQ)-\d+/i.test(trimmed)) return null;
  const lower = trimmed.toLowerCase();
  if (
    trimmed.includes('~~') ||
    /\[(withdrawn|removed|dropped|descoped|cancelled|canceled)\]/.test(lower) ||
    /\((withdrawn|removed|dropped)\)/.test(lower) ||
    /^(?:[-*•]\s+)?(?:withdrawn|descoped):/.test(lower)
  ) {
    return ['withdrawn', 'Explicitly withdrawn/struck-through/descoped (excluded from completed scope)'];
  }
  if (/\[(deferred)\]|\(deferred\)|deferred to |postponed/.test(lower)) {
    return ['deferred', 'Deferred to a later milestone'];
  }
  if (/^[-*]\s+\[x\]|\[(completed|done|delivered|shipped)\]|\((completed|delivered)\)/.test(lower)) {
    return ['completed', 'Marked completed/delivered'];
  }
  return ['active', 'Active in-scope requirement'];
}

function extractLifecycleIdentity(trimmed: string): { explicitId: string | null; key: string } {
  const stripped = trimmed
    .replace(/^[-*•]\s+/, '')
    .replace(/^\[[ xX]\]\s+/, '')
    .replace(/~~/g, '')
    .trim();
  const idMatch = stripped.match(/\b((?:AC|REQ|RULE|FR|NFR|BR)-\d+)\b/i);
  const explicitId = idMatch ? idMatch[1].toUpperCase() : null;
  const canonical = stripped
    .toLowerCase()
    .replace(/\[(withdrawn|removed|dropped|descoped|cancelled|canceled|deferred|completed|done|delivered|shipped)\]/g, ' ')
    .replace(/\((withdrawn|removed|dropped|deferred|completed|delivered)\)/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  return { explicitId, key: explicitId ?? canonical };
}

export function classifyRequirementLifecycle(
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): RequirementLifecycleReport {
  const entries: { key: string; item: ClassifiedRequirement }[] = [];
  const warnings: string[] = [];
  let seq = 1;

  const pushFrom = (md: string, source: string) => {
    for (const raw of md.split(/\r?\n/)) {
      const res = classifyLine(raw);
      if (!res) continue;
      const [state, reason] = res;
      const trimmed = raw.trim();
      if (state === 'withdrawn' && /^[-*]\s+\[x\]/i.test(trimmed)) {
        warnings.push(
          `Requirement “${trimmed.slice(0, 72)}” has a checked box [x] AND withdrawn markers; classified as withdrawn (not completed).`,
        );
      }
      const { explicitId, key } = extractLifecycleIdentity(trimmed);
      const existing = entries.find((e) => e.key === key);
      if (existing) {
        if (existing.item.state !== state) {
          const supersedes =
            state === 'withdrawn' ||
            (state === 'deferred' && existing.item.state !== 'withdrawn') ||
            (source === 'remote_revision' && existing.item.state !== 'withdrawn');
          if (supersedes) {
            warnings.push(
              `State conflict for ${explicitId ?? existing.item.id}: ${existing.item.source} marked ${existing.item.state} while ${source} marked ${state}; reconciled as ${state} without editing the draft.`,
            );
            existing.item = {
              ...existing.item,
              text: trimmed,
              state,
              source,
              reason: `${reason} (reconciled from conflicting revision state)`,
            };
          }
        }
        continue;
      }
      entries.push({
        key,
        item: { id: explicitId ?? `REQ-${seq++}`, text: trimmed, state, source, reason },
      });
    }
  };
  pushFrom(localDraftMd, 'local_draft');
  if (remoteFixtureMd) pushFrom(remoteFixtureMd, 'remote_revision');

  const active: ClassifiedRequirement[] = [];
  const completed: ClassifiedRequirement[] = [];
  const withdrawn: ClassifiedRequirement[] = [];
  const deferred: ClassifiedRequirement[] = [];
  for (const { item } of entries) {
    if (item.state === 'active') active.push(item);
    else if (item.state === 'completed') completed.push(item);
    else if (item.state === 'withdrawn') withdrawn.push(item);
    else deferred.push(item);
  }

  const denom = active.length + completed.length;
  return {
    active,
    completed,
    withdrawn,
    deferred,
    completion_pct_of_active_scope: denom === 0 ? 0 : Math.floor((completed.length * 100) / denom),
    misclassified_warnings: warnings,
    external_update_sent: false,
  };
}

export function checkStoryTerminologyRemote(
  storyId: string,
  body: { candidate_rewrite_md: string; original_draft_md?: string; explicit_terms?: string[] },
): Promise<TerminologyPreservationResult> {
  return api.post(`/product/stories/${encodeURIComponent(storyId)}/terminology-check`, body);
}
