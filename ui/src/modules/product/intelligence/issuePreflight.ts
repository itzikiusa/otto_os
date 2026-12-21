// Jira / issue preflight helpers (OT-32.07, OT-32.09, OT-32.10, OT-32.11, OT-32.25).
// Strictly local/read-only: preserves local edits and sends zero external updates.

import { api } from '../../../lib/api/client';
import type { IssueFull } from '../types';
import type {
  AdminSetupReadinessReport,
  AdminSetupStep,
  ExternalDependenciesReport,
  ExternalTeamDependency,
  FormattingLossItem,
  FormattingLossPreview,
  IssueLinkRef,
  QuestionSnapshot,
  StatusTransitionResolution,
  StatusTransitionRule,
  TransitionDescriptor,
  TransitionField,
  TransitionFieldIssue,
  TransitionPreflightResult,
} from './types';

// ---------------------------------------------------------------------------
// OT-32.09 — Preview Jira formatting loss before publishing a rewrite
// ---------------------------------------------------------------------------

export function previewJiraFormattingLossLocal(
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): FormattingLossPreview {
  const losses: FormattingLossItem[] = [];
  const push = (
    construct: string,
    location: string,
    severity: 'degraded' | 'dropped' | 'cosmetic',
    whatChanges: string,
    excerpt: string,
  ) => {
    losses.push({
      id: `loss-${losses.length + 1}`,
      construct,
      location,
      severity,
      what_changes: whatChanges,
      excerpt: excerpt.trim().slice(0, 96),
    });
  };

  const lines = localDraftMd.split(/\r?\n/);
  let inFence = false;
  let inPanel = false;

  lines.forEach((raw, idx) => {
    const trimmed = raw.trim();
    const loc = `line ${idx + 1}`;
    if (trimmed.startsWith('```') || trimmed.startsWith('~~~')) {
      const lang = trimmed.slice(3).trim().toLowerCase();
      if (!inFence) {
        if (lang === 'mermaid') {
          push('mermaid_diagram', loc, 'degraded', 'Mermaid diagram renders as raw code in Jira instead of a diagram', trimmed);
        }
        if (inPanel) {
          push('code_block_in_panel', loc, 'degraded', 'Fenced code block inside a callout panel becomes inline monospace text', trimmed);
        }
      }
      inFence = !inFence;
      return;
    }
    if (inFence) return;

    if (/^>\s*\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]/i.test(trimmed)) {
      inPanel = true;
    } else if (!trimmed.startsWith('>')) {
      inPanel = false;
    }

    if (trimmed.startsWith('>')) {
      const inner = trimmed.replace(/^>+\s*/, '');
      if (/^#{1,6}\s+/.test(inner)) {
        push('nested_heading', 'blockquote', 'degraded', 'Heading inside blockquote degrades to a bold paragraph in Jira ADF', inner);
      }
      if (/^\|.+\|$/.test(inner) && !/^[\s|:-]+$/.test(inner)) {
        if (!losses.some((l) => l.construct === 'nested_table')) {
          push('nested_table', 'blockquote', 'degraded', 'Table inside blockquote flattens into pipe-separated paragraphs', inner);
        }
      }
      if (/^[-*]\s+\[[ xX]\]\s+/.test(inner)) {
        push('nested_task_list', 'blockquote', 'degraded', 'Checkbox list inside blockquote degrades to ☐/☑ plain bullets', inner);
      }
      if (/^---+$/.test(inner)) {
        push('nested_rule', 'blockquote', 'dropped', 'Horizontal rule inside blockquote is dropped in Jira ADF', inner);
      }
    }

    // List-item headings (`- ## Approval rules`, `1. ### Title`) are demoted
    // to bold paragraphs by `crates/otto-issues/src/md_adf.rs` (OT-32.09).
    const listItemHeading = trimmed.match(/^(?:[-*+]|\d+[.)])\s+(#{1,6}\s+.+)$/);
    if (listItemHeading) {
      push(
        'nested_heading',
        'list item',
        'degraded',
        'Heading inside list item becomes a bold paragraph in Jira ADF',
        listItemHeading[1],
      );
    }

    if (/^\s{2,}[-*]\s+\[[ xX]\]\s+/.test(raw)) {
      push('nested_task_list', 'list item', 'degraded', 'Nested task list degrades to ☐/☑ plain bullets in Jira ADF', trimmed);
    }

    for (const m of trimmed.matchAll(/!\[([^\]]*)\]\(([^)]+)\)/g)) {
      push('embedded_image', loc, 'degraded', 'Markdown image degrades to a plain hyperlink in Jira ADF', m[0]);
    }
    for (const m of trimmed.matchAll(/(?<!!)\[[^\]]+\]\(([^)]+)\)/g)) {
      const href = m[1].trim().toLowerCase();
      if (href && !/^(?:https?:\/\/|mailto:)/.test(href)) {
        push('unsafe_link_href', loc, 'dropped', 'Link with non-http(s)/mailto href is stripped to plain text', href);
      }
    }
    if (/<(?:details|summary|table|div|span|img|iframe|sub|sup|kbd|mark|style)\b/i.test(trimmed)) {
      push('raw_html', loc, 'dropped', 'Raw HTML renders as literal text in Jira ADF', trimmed);
    }
    if (/\[\^[^\]]+\]/.test(trimmed)) {
      push('footnote', loc, 'degraded', 'Markdown footnote renders as literal text in Jira ADF', trimmed);
    }
    if (trimmed.includes('|') && trimmed.includes('---') && trimmed.includes(':')) {
      const cells = trimmed.replace(/^\||\|$/g, '').split('|');
      if (cells.length > 0 && cells.every((c) => /^[\s:-]+$/.test(c) && c.trim().length > 0)) {
        push('table_alignment', loc, 'cosmetic', 'GFM table column alignment (:---:, ---:) is ignored by Jira ADF', trimmed);
      }
    }
  });

  const droppedCount = losses.filter((l) => l.severity === 'dropped').length;
  const degradedCount = losses.filter((l) => l.severity === 'degraded').length;
  return {
    adf_valid: true,
    safe_to_publish_lossless: losses.length === 0,
    loss_count: losses.length,
    dropped_count: droppedCount,
    degraded_count: degradedCount,
    losses,
    roundtrip_markdown: localDraftMd,
    preserved_local_md: localDraftMd,
    remote_revision_differs: remoteFixtureMd !== undefined && remoteFixtureMd !== null
      ? remoteFixtureMd.trim() !== localDraftMd.trim()
      : undefined,
    external_update_sent: false,
  };
}

export function previewStoryFormatLossRemote(
  storyId: string,
  markdown: string,
  remoteRevisionMd?: string,
): Promise<FormattingLossPreview> {
  return api.post(`/product/stories/${encodeURIComponent(storyId)}/format-preview`, {
    markdown,
    remote_revision_md: remoteRevisionMd,
  });
}

// ---------------------------------------------------------------------------
// OT-32.10 — Keep a mapping between local statuses and remote transitions
// ---------------------------------------------------------------------------

export const DEFAULT_STATUS_MAPPINGS: StatusTransitionRule[] = [
  { local_stage: 'draft', remote_statuses: ['Backlog', 'Draft', 'Open', 'Triage'], preferred_transition: 'Backlog' },
  { local_stage: 'imported', remote_statuses: ['To Do', 'Backlog', 'Open', 'New'], preferred_transition: 'To Do' },
  { local_stage: 'analyzed', remote_statuses: ['In Discovery', 'Discovery', 'Refinement', 'In Analysis'], preferred_transition: 'In Discovery' },
  { local_stage: 'questions', remote_statuses: ['Needs Clarification', 'Blocked', 'Waiting for Info', 'In Discovery'], preferred_transition: 'Needs Clarification' },
  { local_stage: 'rewritten', remote_statuses: ['In Review', 'Spec Review', 'Ready for Review'], preferred_transition: 'In Review' },
  { local_stage: 'tests', remote_statuses: ['QA Review', 'Test Planning', 'In Review'], preferred_transition: 'QA Review' },
  { local_stage: 'planned', remote_statuses: ['Ready for Dev', 'Ready', 'Selected for Development'], preferred_transition: 'Ready for Dev' },
  { local_stage: 'ready', remote_statuses: ['Ready for Dev', 'In Progress', 'Selected for Development'], preferred_transition: 'Ready for Dev' },
  { local_stage: 'published', remote_statuses: ['In Progress', 'In Development', 'Ready for Dev'], preferred_transition: 'In Progress' },
  { local_stage: 'done', remote_statuses: ['Done', 'Closed', 'Resolved', 'Shipped'], preferred_transition: 'Done' },
];

export function resolveStatusTransitionMapping(
  localStage: string,
  remoteStatus: string,
  availableTransitions: TransitionDescriptor[],
  customRules: StatusTransitionRule[] = [],
): StatusTransitionResolution {
  const rules = DEFAULT_STATUS_MAPPINGS.map((r) => ({ ...r, remote_statuses: [...r.remote_statuses] }));
  for (const ov of customRules) {
    const idx = rules.findIndex((r) => r.local_stage.toLowerCase() === ov.local_stage.toLowerCase());
    if (idx >= 0) rules[idx] = ov;
    else rules.push(ov);
  }

  const normLocal = localStage.trim().toLowerCase();
  const normRemote = remoteStatus.trim().toLowerCase();
  const localRule = rules.find((r) => r.local_stage.toLowerCase() === normLocal);
  const inSync = Boolean(localRule?.remote_statuses.some((s) => s.toLowerCase() === normRemote));
  const mappedLocalForRemote =
    rules.find((r) => r.remote_statuses.some((s) => s.toLowerCase() === normRemote))?.local_stage ?? null;

  const matched = !inSync && localRule
    ? availableTransitions.find(
        (t) =>
          localRule.remote_statuses.some(
            (s) => s.toLowerCase() === t.to_status.toLowerCase() || s.toLowerCase() === t.name.toLowerCase(),
          ) ||
          t.name.toLowerCase() === localRule.preferred_transition.toLowerCase() ||
          t.to_status.toLowerCase() === localRule.preferred_transition.toLowerCase(),
      )
    : undefined;

  return {
    local_stage: localStage,
    remote_status: remoteStatus,
    mapped_local_for_remote: mappedLocalForRemote,
    in_sync: inSync,
    drift_detected: !inSync,
    suggested_transition_id: matched?.id ?? null,
    suggested_transition_name: matched?.name ?? null,
    suggested_to_status: matched?.to_status ?? null,
    available_mappings: rules,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.11 — Show required transition fields before submitting an issue update
// ---------------------------------------------------------------------------

function valuePresent(v: unknown): boolean {
  if (v === null || v === undefined) return false;
  if (typeof v === 'string') return v.trim().length > 0;
  if (Array.isArray(v)) return v.length > 0;
  if (typeof v === 'object') return Object.keys(v as Record<string, unknown>).length > 0;
  return true;
}

function matchesAllowed(v: unknown, field: TransitionField): boolean {
  const allowed = field.allowed_values ?? [];
  if (!allowed.length) return true;
  const okStr = (s: string) =>
    allowed.some((o) => o.id.toLowerCase() === s.toLowerCase() || o.label.toLowerCase() === s.toLowerCase());
  if (typeof v === 'string') return okStr(v);
  if (Array.isArray(v)) return v.every((item) => matchesAllowed(item, field));
  if (v && typeof v === 'object') {
    const rec = v as Record<string, unknown>;
    const raw = rec.id ?? rec.name ?? rec.value;
    return typeof raw === 'string' && okStr(raw);
  }
  return true;
}

/**
 * Jira sends standard fields separately and the remaining values in fields,
 * keyed by their Jira IDs (including custom fields, components and fixVersions).
 */
export function issueFieldValues(issue: IssueFull | null): Record<string, unknown> {
  if (!issue) return {};
  return {
    ...Object.fromEntries((issue.fields ?? []).map(({ key, value }) => [key, value])),
    summary: issue.summary,
    description: issue.description_md,
    issuetype: issue.issue_type,
    status: issue.status,
    priority: issue.priority,
    assignee: issue.assignee?.account_id ?? null,
    reporter: issue.reporter?.account_id ?? null,
    labels: issue.labels,
  };
}

export function checkTransitionRequiredFields(
  transition: TransitionDescriptor,
  currentFields: Record<string, unknown>,
  pendingUpdates: Record<string, unknown> = {},
): TransitionPreflightResult {
  const fields = transition.required_fields ?? [];
  const missing: TransitionFieldIssue[] = [];
  const invalid: TransitionFieldIssue[] = [];
  const satisfied: string[] = [];

  for (const field of fields) {
    const pending = pendingUpdates[field.key];
    let val = pending !== undefined ? pending : currentFields[field.key];
    // Jira's stringify_value joins arrays with comma-space. Prefer an exact
    // label match before splitting, since one option can contain a comma.
    if (pending === undefined && field.schema_type === 'array' && typeof val === 'string' && !matchesAllowed(val, field)) {
      val = val.split(', ');
    }
    if (!valuePresent(val)) {
      if (field.required && !field.has_default_value) {
        missing.push({
          key: field.key,
          name: field.name,
          schema_type: field.schema_type,
          reason: `Required by Jira transition “${transition.name}” → ${transition.to_status}`,
          allowed_values: (field.allowed_values ?? []).map((o) => o.label),
        });
      } else if (field.has_default_value) {
        satisfied.push(field.key);
      }
      continue;
    }
    if (!matchesAllowed(val, field)) {
      invalid.push({
        key: field.key,
        name: field.name,
        schema_type: field.schema_type,
        reason: `Value for “${field.name}” is not among the allowed transition options`,
        allowed_values: (field.allowed_values ?? []).map((o) => o.label),
      });
    } else {
      satisfied.push(field.key);
    }
  }

  return {
    transition_id: transition.id,
    transition_name: transition.name,
    to_status: transition.to_status,
    ready_to_submit: missing.length === 0 && invalid.length === 0,
    required_fields: fields,
    missing_fields: missing,
    invalid_fields: invalid,
    satisfied_field_keys: satisfied,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.07 — Surface unresolved dependencies on other teams’ tickets
// ---------------------------------------------------------------------------

const RESOLVED_STATUSES = new Set(['done', 'closed', 'resolved', 'shipped', 'released', 'completed', 'verified']);
const NON_TICKET_PREFIXES = new Set(['AC', 'FR', 'NFR', 'REQ', 'TC', 'US', 'OT', 'QA']);

function projectPrefix(key: string): string {
  return (key.split('-')[0] ?? '').trim().toUpperCase();
}

export function extractTicketKeys(text: string): string[] {
  const keys: string[] = [];
  const seen = new Set<string>();
  for (const m of text.matchAll(/\b([A-Z][A-Z0-9]{1,11}-\d+)\b/g)) {
    const key = m[1];
    const prefix = projectPrefix(key);
    if (NON_TICKET_PREFIXES.has(prefix)) continue;
    if (!seen.has(key)) {
      seen.add(key);
      keys.push(key);
    }
  }
  return keys;
}

function isProseLineResolved(lower: string): boolean {
  if (
    /\bunresolved\b|\bnot\s+resolved\b|\bnot\s+(?:yet\s+)?done\b|\bnot\s+shipped\b|\bunshipped\b|\bnot\s+completed\b|\bincomplete\b/.test(
      lower,
    )
  ) {
    return false;
  }
  return /\[x\]|\b(?:done|resolved|shipped|completed|closed)\b/.test(lower);
}

export function analyzeExternalTeamDependencies(
  storyKey: string,
  links: IssueLinkRef[],
  localDraftMd: string,
  remoteFixtureMd?: string | null,
): ExternalDependenciesReport {
  const ownPrefix = projectPrefix(storyKey);
  const deps: ExternalTeamDependency[] = [];
  const seen = new Set<string>();

  for (const link of links) {
    const prefix = projectPrefix(link.key);
    const isOther = Boolean(ownPrefix && prefix && prefix !== ownPrefix);
    const depRel = /blocked by|depends on|waiting on|requires|precondition|dependency/i.test(link.rel);
    if (!depRel && !isOther) continue;
    const resolved = RESOLVED_STATUSES.has(link.status.trim().toLowerCase());
    seen.add(link.key.toUpperCase());
    deps.push({
      ticket_key: link.key,
      team_prefix: prefix,
      relation: link.rel,
      summary: link.summary,
      status: link.status,
      resolved,
      is_other_team: isOther,
      source: 'jira_link',
      blocking: !resolved && (depRel || isOther),
    });
  }

  const scan = (md: string, source: string) => {
    for (const line of md.split(/\r?\n/)) {
      const lower = line.toLowerCase();
      const mentionsDep = /depend|blocked|waiting|requires|team|upstream/.test(lower);
      for (const key of extractTicketKeys(line)) {
        const up = key.toUpperCase();
        if (up === storyKey.toUpperCase() || seen.has(up)) continue;
        const prefix = projectPrefix(key);
        const isOther = Boolean(ownPrefix && prefix !== ownPrefix);
        if (!isOther && !mentionsDep) continue;
        const resolved = isProseLineResolved(lower);
        seen.add(up);
        deps.push({
          ticket_key: key,
          team_prefix: prefix,
          relation: mentionsDep ? 'depends on' : 'referenced cross-team ticket',
          summary: line.trim(),
          status: resolved ? 'Done' : 'Unresolved (unverified)',
          resolved,
          is_other_team: isOther,
          source,
          blocking: !resolved && isOther,
        });
      }
    }
  };
  scan(localDraftMd, 'local_draft');
  if (remoteFixtureMd) scan(remoteFixtureMd, 'remote_revision');

  deps.sort((a, b) => Number(b.blocking) - Number(a.blocking) || Number(b.is_other_team) - Number(a.is_other_team) || a.ticket_key.localeCompare(b.ticket_key));
  const unresolvedOther = deps.filter((d) => d.is_other_team && !d.resolved).length;
  const resolvedCount = deps.filter((d) => d.resolved).length;

  return {
    own_project_prefix: ownPrefix,
    total_dependencies: deps.length,
    unresolved_other_team_count: unresolvedOther,
    resolved_count: resolvedCount,
    has_unresolved_external_blockers: unresolvedOther > 0,
    dependencies: deps,
    external_update_sent: false,
  };
}

// ---------------------------------------------------------------------------
// OT-32.25 — Identify stories waiting only on an administrative setup step
// ---------------------------------------------------------------------------

const ADMIN_CATEGORIES: [string, string[]][] = [
  ['access_and_iam', ['iam', 'access request', 'permission', 'role grant', 'service account', 'jira permission', 'sso']],
  ['provisioning_and_infra', ['provision', 'dns', 'ssl', 'certificate', 'firewall', 'allowlist', 'whitelist', 'sandbox credentials', 'kms key', 'webhook registration']],
  ['legal_and_procurement', ['legal sign-off', 'procurement', 'license', 'vendor onboarding', 'security questionnaire', 'billing account', 'app store review', 'dpa']],
];

function matchAdminCat(text: string): string | null {
  const lower = text.toLowerCase();
  for (const [cat, kws] of ADMIN_CATEGORIES) {
    if (kws.some((k) => lower.includes(k))) return cat;
  }
  return null;
}

export function evaluateAdminSetupOnly(
  localDraftMd: string,
  remoteFixtureMd: string | null | undefined,
  openQuestions: QuestionSnapshot[],
  links: IssueLinkRef[],
): AdminSetupReadinessReport {
  const adminSteps: AdminSetupStep[] = [];
  const nonAdminBlockers: string[] = [];

  for (const q of openQuestions) {
    if (['answered', 'dismissed', 'resolved', 'closed'].includes(q.status.trim().toLowerCase())) continue;
    const cat = matchAdminCat(q.text);
    if (cat) adminSteps.push({ source: `question:${q.id}`, category: cat, description: q.text });
    else nonAdminBlockers.push(`Open question (${q.id}): ${q.text}`);
  }

  for (const link of links) {
    const unresolved = !RESOLVED_STATUSES.has(link.status.trim().toLowerCase());
    if (!unresolved || !/blocked|depend|wait/i.test(link.rel)) continue;
    const cat = matchAdminCat(link.summary);
    if (cat) adminSteps.push({ source: `ticket:${link.key}`, category: cat, description: `${link.key}: ${link.summary}` });
    else nonAdminBlockers.push(`Unresolved blocking ticket ${link.key}: ${link.summary} (${link.status})`);
  }

  const scan = (md: string, src: string) => {
    for (const raw of md.split(/\r?\n/)) {
      const t = raw.trim();
      const lower = t.toLowerCase();
      if (!/waiting on|blocked on|pending |needs setup|^- \[ \]/.test(lower)) continue;
      const cat = matchAdminCat(t);
      if (cat) {
        if (!adminSteps.some((s) => s.description === t)) {
          adminSteps.push({ source: src, category: cat, description: t });
        }
      } else if (/blocked on|waiting on/.test(lower)) {
        nonAdminBlockers.push(`${src}: ${t}`);
      }
    }
  };
  scan(localDraftMd, 'local_draft');
  if (remoteFixtureMd) scan(remoteFixtureMd, 'remote_revision');

  const waitingOnly = adminSteps.length > 0 && nonAdminBlockers.length === 0;
  const summary = waitingOnly
    ? `Ready to proceed once ${adminSteps.length} administrative setup step(s) complete — no product or engineering blockers remain.`
    : nonAdminBlockers.length > 0
      ? `Blocked by ${nonAdminBlockers.length} product/engineering item(s) (plus ${adminSteps.length} admin setup step(s)).`
      : 'No administrative setup blockers detected.';

  return {
    waiting_only_on_admin_setup: waitingOnly,
    admin_setup_steps: adminSteps,
    non_admin_blockers: nonAdminBlockers,
    summary,
    external_update_sent: false,
  };
}
