// A note's outgoing links as people see them: one entry per target.
import type { VaultOutgoingLink } from '../../lib/api/types';

export const linkKey = (o: VaultOutgoingLink): string => o.dst_path ?? `?${o.raw_target}`;

export function uniqueOutgoing(outgoing: readonly VaultOutgoingLink[]): VaultOutgoingLink[] {
  const seen = new Set<string>();
  return outgoing.filter((o) => {
    const key = linkKey(o);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

export function linkLabel(o: VaultOutgoingLink): string {
  return o.alias ?? o.raw_target.replace(/\.md$/i, '').split('/').pop() ?? o.raw_target;
}
