// Wire types & pure formatting helpers for OT-24.02: reviewing changed tool
// capabilities (old vs new diff) before inheriting standing permissions.
import type { BadgeTone } from '../../lib/status';
import type {
  McpCapabilityChangeSeverity as CapabilityChangeSeverity,
} from '../../lib/api/types/mcp-operations';

export type {
  CapabilityChangeSeverity,
};
export type {
  McpCapabilityChange as CapabilityChange,
  McpCapabilityDiff as CapabilityDiff,
  McpServerCapabilityDiffsResp as ServerCapabilityDiffsResp,
  McpToolCapabilityDiffResp as ToolCapabilityDiffResp,
} from '../../lib/api/types/mcp-operations';

export function severityBadge(severity: CapabilityChangeSeverity): { label: string; tone: BadgeTone } {
  switch (severity) {
    case 'expansion':
      return { label: 'Expanded', tone: 'warn' };
    case 'restriction':
      return { label: 'Narrowed', tone: 'ok' };
    case 'changed':
      return { label: 'Changed', tone: 'info' };
  }
}

export function formatDiffValue(val: unknown): string {
  if (val === undefined) return '—';
  if (val === null) return 'none';
  if (typeof val === 'string') return val;
  if (typeof val === 'number' || typeof val === 'boolean') return String(val);
  try {
    return JSON.stringify(val);
  } catch {
    return String(val);
  }
}

export function shortHash(hash: string | null | undefined): string {
  if (!hash) return '—';
  return hash.slice(0, 10);
}
