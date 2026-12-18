import { getCollator } from '../../lib/intlCache.ts';
// Pure filtering, sorting, and policy-lookup helpers for TopicsTab.svelte.
import type { TopicStats, TopicSummary } from '../../lib/api/types';

export type TopicSortCol = 'name' | 'partitions' | 'rf' | 'count' | 'rate';

export function topicPolicyOf(
  name: string,
  policies: Record<string, string | null>,
  stats: Record<string, TopicStats | null | 'err'>,
): string | null | undefined {
  if (Object.prototype.hasOwnProperty.call(policies, name)) return policies[name];
  const s = stats[name];
  return s != null && s !== 'err' ? s.cleanup_policy : undefined;
}

export function collectCleanupOptions(
  policies: Record<string, string | null>,
  stats: Record<string, TopicStats | null | 'err'>,
): string[] {
  return [
    ...new Set(
      [
        ...Object.values(policies),
        ...Object.values(stats)
          .filter((s): s is TopicStats => s != null && s !== 'err')
          .map((s) => s.cleanup_policy),
      ].filter((p): p is string => Boolean(p)),
    ),
  ].sort();
}

const TOPIC_COLLATOR = getCollator();

export function filterAndSortTopics(opts: {
  baseTopics: TopicSummary[];
  cleanupFilter: string;
  policies: Record<string, string | null>;
  stats: Record<string, TopicStats | null | 'err'>;
  sortCol: TopicSortCol;
  sortDir: 'asc' | 'desc';
}): TopicSummary[] {
  const { baseTopics, cleanupFilter, policies, stats, sortCol, sortDir } = opts;
  const list = baseTopics.filter(
    (t) => !cleanupFilter || topicPolicyOf(t.name, policies, stats) === cleanupFilter,
  );
  const statCount = (name: string): number => {
    const s = stats[name];
    return s != null && s !== 'err' ? s.message_count : -1;
  };
  const statRate = (name: string): number => {
    const s = stats[name];
    return s != null && s !== 'err' && s.msg_per_sec != null ? s.msg_per_sec : -1;
  };
  const dir = sortDir === 'asc' ? 1 : -1;
  list.sort((a, b) => {
    let cmp = 0;
    if (sortCol === 'name') cmp = TOPIC_COLLATOR.compare(a.name, b.name);
    else if (sortCol === 'partitions') cmp = a.partitions - b.partitions;
    else if (sortCol === 'rf') cmp = a.replication_factor - b.replication_factor;
    else if (sortCol === 'count') cmp = statCount(a.name) - statCount(b.name);
    else if (sortCol === 'rate') cmp = statRate(a.name) - statRate(b.name);
    return cmp !== 0 ? cmp * dir : TOPIC_COLLATOR.compare(a.name, b.name);
  });
  return list;
}
