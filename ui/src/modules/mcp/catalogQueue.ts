// MCP server alias conflict detection (OT-24.13) and turn-boundary catalog
// refresh queueing (OT-24.28).

import type {
  McpServerAliasConflict as ServerAliasConflict,
  McpAliasConflictReport as AliasConflictReport,
  McpQueuedCatalogRefresh as QueuedCatalogRefresh,
  McpCatalogRefreshQueueSnapshot as CatalogRefreshQueueSnapshot,
  McpTurnBoundaryDecision as TurnBoundaryDecision,
} from '../../lib/api/types/mcp-operations';

export type {
  ServerAliasConflict,
  AliasConflictReport,
  QueuedCatalogRefresh,
  CatalogRefreshQueueSnapshot,
  TurnBoundaryDecision,
};
export type {
  McpAliasConflictKind as AliasConflictKind,
  McpCatalogRefreshStatus as CatalogRefreshStatus,
} from '../../lib/api/types/mcp-operations';

// ---- OT-24.13: Detect conflicting aliases for the same registered server --

export interface AliasServerInput {
  id: string;
  name: string;
  transport: string;
  url?: string | null;
  command?: string;
  args?: string[];
  managed?: boolean;
}

export function normalizeServerAlias(name: string): string {
  return name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

function normalizeUrlPreservePath(raw: string): string {
  const trimmed = raw.trim();
  const sep = trimmed.indexOf('://');
  if (sep < 0) return trimmed.replace(/\/+$/, '');
  const scheme = trimmed.slice(0, sep).toLowerCase();
  const rest = trimmed.slice(sep + 3);
  const tailIdx = rest.search(/[/?#]/);
  const authorityRaw = tailIdx < 0 ? rest : rest.slice(0, tailIdx);
  const tail = tailIdx < 0 ? '' : rest.slice(tailIdx);
  let authority = authorityRaw.toLowerCase();
  if (scheme === 'https' && authority.endsWith(':443')) authority = authority.slice(0, -4);
  else if (scheme === 'http' && authority.endsWith(':80')) authority = authority.slice(0, -3);
  const qIdx = tail.search(/[?#]/);
  const pathPart = qIdx < 0 ? tail : tail.slice(0, qIdx);
  const queryPart = qIdx < 0 ? '' : tail.slice(qIdx);
  const pathNorm = pathPart.replace(/\/+$/, '');
  return `${scheme}://${authority}${pathNorm}${queryPart}`;
}

export function canonicalServerTarget(s: AliasServerInput): string {
  if (s.transport === 'http' || s.transport === 'sse') {
    const normalized = normalizeUrlPreservePath(s.url ?? '');
    return `${s.transport}://${normalized}`;
  }
  const cmd = (s.command ?? '').trim();
  const args = (s.args ?? []).map((a) => a.trim()).join('\u001f');
  return `stdio://${cmd}\u001f${args}`;
}

export function detectServerAliasConflicts(servers: AliasServerInput[]): AliasConflictReport {
  const byTarget = new Map<string, AliasServerInput[]>();
  const byAlias = new Map<string, AliasServerInput[]>();

  for (const s of servers) {
    const tk = canonicalServerTarget(s);
    const ak = normalizeServerAlias(s.name);
    byTarget.set(tk, [...(byTarget.get(tk) ?? []), s]);
    byAlias.set(ak, [...(byAlias.get(ak) ?? []), s]);
  }

  const conflicts: ServerAliasConflict[] = [];

  for (const [target, group] of byTarget) {
    if (group.length < 2) continue;
    const distinctAliases = new Set(group.map((s) => normalizeServerAlias(s.name)));
    if (distinctAliases.size > 1) {
      const aliases = group.map((s) => s.name);
      conflicts.push({
        kind: 'duplicate_target_different_alias',
        canonical_key: target,
        server_ids: group.map((s) => s.id),
        aliases,
        summary: `Aliases ${aliases.join(', ')} all point to the same registered server target (${target}).`,
        remediation: 'Consolidate duplicate entries into one canonical alias and share it across workspaces.',
      });
    }
  }

  for (const [alias, group] of byAlias) {
    if (group.length < 2) continue;
    const targets = new Set(group.map(canonicalServerTarget));
    const modes = new Set(group.map((s) => Boolean(s.managed)));
    if (targets.size > 1 || modes.size > 1) {
      const aliases = group.map((s) => s.name);
      conflicts.push({
        kind: 'duplicate_alias_different_target',
        canonical_key: alias,
        server_ids: group.map((s) => s.id),
        aliases,
        summary: `Conflicting servers share normalized alias '${alias}' (${aliases.join(' vs ')}).`,
        remediation: 'Rename one server so every tool prefix and policy match resolves unambiguously.',
      });
    }
  }

  return {
    has_conflicts: conflicts.length > 0,
    checked_servers: servers.length,
    conflicts,
  };
}

export function checkAliasDispatch(
  servers: AliasServerInput[],
  serverId: string,
  toolName: string,
): { allowed: boolean; executed: boolean; tool: string; reason?: string; conflicting_aliases?: string[] } {
  const report = detectServerAliasConflicts(servers);
  const hit = report.conflicts.find((c) => c.server_ids.includes(serverId));
  if (hit) {
    return {
      allowed: false,
      executed: false,
      tool: toolName,
      reason: hit.summary,
      conflicting_aliases: hit.aliases,
    };
  }
  return { allowed: true, executed: false, tool: toolName };
}

// ---- OT-24.28: Queue catalog refresh for next safe turn boundary ----------

export class CatalogRefreshQueueController {
  private activeTurns = new Set<string>();
  private items: QueuedCatalogRefresh[] = [];
  private seq = 0;

  beginTurn(sessionId: string): void {
    this.activeTurns.add(sessionId);
  }

  endTurn(sessionId: string): QueuedCatalogRefresh[] {
    this.activeTurns.delete(sessionId);
    const now = new Date().toISOString();
    const released: QueuedCatalogRefresh[] = [];
    for (const item of this.items) {
      item.blocking_sessions = item.blocking_sessions.filter((s) => s !== sessionId);
      if (item.status === 'queued_for_turn_boundary' && this.activeTurns.size === 0) {
        item.status = 'applied';
        item.applied_at = now;
        released.push({ ...item });
      }
    }
    return released;
  }

  requestRefresh(opts: {
    server_id: string;
    server_name: string;
    tool_name?: string;
    reason: string;
    requested_by: string;
    force_immediate?: boolean;
  }): TurnBoundaryDecision {
    const blockers = [...this.activeTurns].sort();
    if (blockers.length > 0 && opts.force_immediate) {
      return {
        server_id: opts.server_id,
        tool_name: opts.tool_name ?? null,
        decision: 'refused_mid_turn',
        executed: false,
        blocking_sessions: blockers,
        summary: `Refused mid-turn catalog refresh for '${opts.server_name}' while ${blockers.length} turn(s) are active (${blockers.join(', ')}).`,
      };
    }

    this.seq += 1;
    const now = new Date().toISOString();
    const idle = blockers.length === 0;
    const item: QueuedCatalogRefresh = {
      id: `refresh-${this.seq}`,
      server_id: opts.server_id,
      server_name: opts.server_name,
      tool_name: opts.tool_name ?? null,
      reason: opts.reason,
      requested_by: opts.requested_by,
      requested_at: now,
      status: idle ? 'applied' : 'queued_for_turn_boundary',
      blocking_sessions: blockers,
      applied_at: idle ? now : null,
    };
    this.items.push(item);

    return {
      server_id: opts.server_id,
      tool_name: opts.tool_name ?? null,
      decision: idle ? 'applied' : 'queued_for_turn_boundary',
      executed: idle,
      blocking_sessions: blockers,
      summary: idle
        ? `Catalog refresh for '${opts.server_name}' applied immediately at a safe idle boundary.`
        : `Queued catalog refresh for '${opts.server_name}' until active turn(s) complete: ${blockers.join(', ')}.`,
    };
  }

  snapshot(): CatalogRefreshQueueSnapshot {
    return {
      active_turns: [...this.activeTurns].sort(),
      pending_count: this.items.filter((i) => i.status === 'queued_for_turn_boundary').length,
      applied_count: this.items.filter((i) => i.status === 'applied').length,
      items: this.items.map((i) => ({ ...i })),
    };
  }
}
