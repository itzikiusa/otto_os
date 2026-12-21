import type { AccessHistory, AccessRole, AccessRule, AccessSubjects, AccessDecision, AccessPreview, ResourceKind } from './api/types';

export interface TeamReview {
  as_of: string;
  same_members?: string | null;
  members: number;
  rules: {
    name: string; kind: ResourceKind; revision: number; effect: 'allow' | 'deny';
    mode: 'enforced' | 'legacy'; operations: string[]; delegation: string[]; children: number | null; expired: boolean;
  }[];
}

export interface GroupDeletion {
  token: string;
  group: string;
  members: MembershipImpact[];
}

export interface MembershipImpact {
  token: string;
  group: string;
  username: string;
  targets: {
    kind: ResourceKind; resource_id: string; name: string; revision: number;
    scopes: { child: string | null; other_children: boolean; gained: string[]; lost: string[]; denied: string[] }[];
  }[];
}

// Allowlist each exported field. Names, IDs, child names and annotations never
// enter the file, even if later review responses add other sensitive details.
export function redactedTeamReview(review: TeamReview) {
  return {
    as_of: review.as_of,
    members: review.members,
    rules: review.rules.map(({kind, mode, effect, operations, delegation, children, expired}) =>
      ({kind, mode, effect, operations, delegation, named_children: Number.isSafeInteger(children) ? children : null, expired})),
  };
}

const same = (a: string[], b: string[]) => a.length === b.length && b.every(op => a.includes(op));
export function presetStatus(rule: AccessRule, roles: AccessRole[]) {
  const id = rule.metadata?.preset_id;
  if (!id) return '';
  const preset = roles.find(r => r.id === id);
  if (!preset) return 'The copied preset was deleted or moved to another resource type.';
  const matches = same(rule.operations, preset.operations)
    && same(rule.grantable_operations, rule.effect === 'allow' ? preset.grantable_operations : []);
  return matches ? `Matches “${preset.name}”.` : `Differs from “${preset.name}”. Copy again to replace these operations.`;
}

export function subjectName(rule: AccessRule, subjects: AccessSubjects) {
  const group = rule.subject_kind === 'group';
  const name = group ? subjects.groups.find(g => g.id === rule.subject_id)?.name
    : subjects.users.find(u => u.id === rule.subject_id)?.display_name;
  return `${group ? 'Group' : 'User'} · ${name || 'Unavailable'}`;
}

export function explainRules(decision: AccessDecision, rules: AccessRule[], subjects: AccessSubjects) {
  return rules.flatMap((r, i) => {
    if (!decision.matched_rule_ids.includes(r.id)) return [];
    const scope = r.children?.join(', ') ?? 'all current and future children';
    return [`Rule ${i + 1} · ${subjectName(r, subjects)} · ${r.effect === 'deny' ? 'Deny' : 'Allow'} · ${scope}`];
  });
}

export function dateInput(value?: string | null) {
  if (!value) return '';
  const date = new Date(value);
  return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
}


export function filterHistory(events: AccessHistory[], user: string, session: string | null) {
  return events.filter(e => (!user || e.user_id === user) && (session === '' || e.session_id === session));
}

export function suggestedScope(rule: AccessRule, events: AccessHistory[]) {
  if (rule.subject_kind !== 'user' || rule.effect !== 'allow' || !rule.operations.includes('invoke')
    || rule.grantable_operations.length || rule.operations.some(op => op !== 'discover' && op !== 'invoke')) return [];
  const children = new Set(
    events.filter(e => e.user_id === rule.subject_id && e.succeeded && e.would_allow
      && (!rule.children || rule.children.includes(e.tool))).map(e => e.tool),
  );
  if (rule.children && children.size >= rule.children.length) return [];
  return [...children].sort();
}

export interface ApprovalInventory {
  pending: {id: string; eligible: boolean; resources: { name: string; owner: string | null; environment: string; freeze: boolean; read_only: boolean }[]}[];
  more: boolean;
  next?: string | null;
  reconnect?: {workspace: string; name: string; revision: number; at: string}[];
  direct: {workspace: string; name: string; enabled: boolean}[];
}

export function approvalGroups(data: ApprovalInventory) {
  const groups = new Map<string, {id:string; name:string; eligible:boolean; freeze:boolean; readOnly:boolean}[]>();
  for (const request of data.pending) {
    for (const target of request.resources) {
      const key = `${target.environment} · ${target.owner ? '@' + target.owner : 'Owner unavailable'}`;
      const rows = groups.get(key) ?? [];
      rows.push({id: request.id, name: target.name, eligible: request.eligible, freeze: target.freeze, readOnly: target.read_only});
      groups.set(key, rows);
    }
  }
  return [...groups].sort(([left], [right]) => left.localeCompare(right));
}

// Compare proposed submit and approval rights at the same scope. The author
// cannot be their own independent reviewer, even if they also have root access.
export function unreviewableGrants(changes: AccessPreview['changes']) {
  const scopes = new Map<string | null, { authors: Map<string, string>; approvers: Set<string> }>();
  for (const change of changes) {
    for (const {child, after} of [{child: null, after: change.after}, ...(change.children ?? [])]) {
      const scope = scopes.get(child) ?? { authors: new Map<string, string>(), approvers: new Set<string>() };
      if (after.change_submit?.allowed) scope.authors.set(change.user_id, change.display_name);
      if (after.change_approve?.allowed) scope.approvers.add(change.user_id);
      scopes.set(child, scope);
    }
  }
  const gaps: {child: string | null; name: string}[] = [];
  for (const [child, {authors, approvers}] of scopes) {
    for (const [id, name] of authors) {
      if (approvers.size === 0 || (approvers.size === 1 && approvers.has(id))) gaps.push({child, name});
    }
  }
  return gaps;
}
