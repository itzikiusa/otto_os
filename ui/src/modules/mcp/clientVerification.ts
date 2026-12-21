// Pure helpers & wire types for OT-24.01: independent per-client post-upgrade
// verification (two local clients + paired Mac + direct HTTP clients).
import type { BadgeTone } from '../../lib/status';
import { plural } from '../../lib/plural.ts';
import type {
  McpClientTransport,
  McpClientVerificationStatus,
  McpClientVerificationRecord,
  McpClientUpgradeSummary,
} from '../../lib/api/types/mcp-operations';

export type {
  McpClientTransport,
  McpClientVerificationStatus,
  McpClientVerificationRecord,
  McpClientUpgradeSummary,
};
export type {
  McpClientRepair,
} from '../../lib/api/types/mcp-operations';

export function transportLabel(transport: McpClientTransport): string {
  switch (transport) {
    case 'local_stdio':
      return 'Local bridge';
    case 'paired_remote':
      return 'Paired Mac';
    case 'direct_http':
      return 'Direct HTTP';
  }
}

export function statusBadge(status: McpClientVerificationStatus): { label: string; tone: BadgeTone } {
  switch (status) {
    case 'verified':
      return { label: 'Verified', tone: 'ok' };
    case 'partial':
      return { label: 'Partial — read pending', tone: 'info' };
    case 'stale':
      return { label: 'Stale after upgrade', tone: 'warn' };
    case 'failed':
      return { label: 'Needs repair', tone: 'bad' };
    case 'unverified':
      return { label: 'Unverified', tone: 'neutral' };
  }
}

/** Order clients so failing/stale ones surface first for immediate repair. */
export function sortClientsForReview(
  clients: readonly McpClientVerificationRecord[],
): McpClientVerificationRecord[] {
  const rank: Record<McpClientVerificationStatus, number> = {
    failed: 0,
    stale: 1,
    partial: 2,
    unverified: 3,
    verified: 4,
  };
  return [...clients].sort((a, b) => {
    const diff = rank[a.status] - rank[b.status];
    if (diff !== 0) return diff;
    return a.client_name.localeCompare(b.client_name) || a.client_id.localeCompare(b.client_id);
  });
}

/** Concise one-line post-upgrade summary for the header strip. */
export function upgradeHeadline(summary: McpClientUpgradeSummary): string {
  if (summary.total === 0) {
    return `Daemon v${summary.daemon_version} · No external MCP clients observed yet`;
  }
  if (summary.all_verified) {
    return `Daemon v${summary.daemon_version} · All ${plural(summary.verified, 'connected client')} verified`;
  }
  const parts: string[] = [];
  if (summary.verified) parts.push(`${summary.verified} verified`);
  if (summary.stale) parts.push(`${summary.stale} stale`);
  if (summary.partial) parts.push(`${summary.partial} partial`);
  if (summary.failed) parts.push(`${summary.failed} failed`);
  if (summary.unverified) parts.push(`${summary.unverified} unverified`);
  return `Daemon v${summary.daemon_version} · ${parts.join(' · ')}`;
}
