// A publish of a rewrite is refused with 409 when the Jira issue or the
// Confluence page changed since Otto last synced it (someone edited it there),
// or when Otto could not read back what Jira held after its last publish.
// That is not an error to toast: the person refreshes, reviews the new source
// (or inspects the structured 3-way merge preview) and publishes again — so
// the Rewrite tab offers Refresh instead.

export type MergeStatus = 'clean_no_remote_change' | 'auto_merged' | 'conflicts_require_review';

export interface MergeConflictHunk {
  id: string;
  section?: string;
  base: string;
  local: string;
  remote: string;
  start_block: number;
}

export interface ThreeWayMergeResult {
  status: MergeStatus;
  merged_md: string;
  conflicts: MergeConflictHunk[];
  auto_merged_local: number;
  auto_merged_remote: number;
  convergent_edits: number;
}

export interface FieldMergeDecision {
  field: string;
  outcome: 'unchanged' | 'kept_local' | 'kept_remote' | 'auto_merged' | 'conflict';
  detail: string;
}

export interface StoryMergeResult {
  status: MergeStatus;
  has_conflicts: boolean;
  requires_review: boolean;
  can_auto_publish: boolean;
  merged: { title: string; body_md: string; tags?: string };
  field_decisions: FieldMergeDecision[];
  body_merge: ThreeWayMergeResult;
  summary: string;
  remote_body_md?: string;
  remote_version?: number;
}

/** The daemon's "changed since the last sync" publish refusal, or `null`
 *  for any other failure. Duck-typed on `status` so it stays free of the
 *  API client (the unit test feeds it plain objects). */
export function publishConflictMessage(e: unknown): string | null {
  if (typeof e !== 'object' || e === null) return null;
  const { status, message } = e as { status?: unknown; message?: unknown };
  if (status !== 409 || typeof message !== 'string') return null;
  // "could not confirm": the last publish's read-back failed — a Refresh
  // records what Jira holds and re-arms the check (otto-product publish_guard).
  return /changed in Jira|page changed since Otto last synced|could not confirm what is in Jira/i.test(message) ? message : null;
}

/** True when a 3-way merge preview has overlapping conflicts that block auto-publish. */
export function mergeRequiresManualReview(merge: StoryMergeResult): boolean {
  return merge.has_conflicts || !merge.can_auto_publish || merge.body_merge.conflicts.length > 0;
}

/** Concise labels of conflicting sections/paragraphs from a 3-way merge preview. */
export function conflictSectionLabels(merge: StoryMergeResult): string[] {
  return merge.body_merge.conflicts.map(
    (c) => c.section ?? `Paragraph ${c.start_block + 1}`,
  );
}

export type ConflictChoice = 'local' | 'remote' | 'both';

/** Build resolved markdown by replacing each 3-way conflict marker block in
 *  `merge.body_merge.merged_md` (or appending chosen hunk text) according to
 *  explicit user choices per hunk ID. Returns `allResolved: true` only when
 *  every conflict hunk has an explicit choice. */
export function applyConflictChoices(
  merge: StoryMergeResult,
  choices: Record<string, ConflictChoice>,
): { resolvedMd: string; unresolvedIds: string[]; allResolved: boolean } {
  const unresolvedIds: string[] = [];
  let text = merge.body_merge.merged_md;

  for (const hunk of merge.body_merge.conflicts) {
    const choice = choices[hunk.id];
    if (!choice) {
      unresolvedIds.push(hunk.id);
      continue;
    }
    const replacement =
      choice === 'local'
        ? hunk.local
        : choice === 'remote'
          ? hunk.remote
          : [hunk.local.trimEnd(), hunk.remote.trimStart()].filter(Boolean).join('\n\n');

    // Replace standard 3-way conflict marker block emitted by `publish_guard.rs`.
    const markerPattern =
      /<<<<<<<[^\n]*\n[\s\S]*?(?:\|\|\|\|\|\|\|[^\n]*\n[\s\S]*?)?=======\n[\s\S]*?>>>>>>>[^\n]*/;
    if (markerPattern.test(text)) {
      text = text.replace(markerPattern, replacement);
    } else if (hunk.local && text.includes(hunk.local)) {
      text = text.replace(hunk.local, replacement);
    }
  }

  return {
    resolvedMd: text,
    unresolvedIds,
    allResolved: unresolvedIds.length === 0,
  };
}
