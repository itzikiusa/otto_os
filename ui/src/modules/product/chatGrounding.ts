// Story Chat grounding metadata helpers (OT-32.26): reads `meta_json.grounding`
// from agent messages so the UI displays the pinned repository branch/commit,
// approved mockup/attachment version citations, and any inaccessible material
// flags without mutating source files.
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { RefinementMessage } from './types';

export interface GroundedAttachment {
  id: string;
  filename: string;
  mime: string;
  version: string;
  sha256?: string;
  path: string;
  inlined: boolean;
}

export interface InaccessibleMaterial {
  kind: string;
  identifier: string;
  reason: string;
}

export interface RepoSnapshot {
  cwd: string;
  repo_root?: string;
  checked_out_branch?: string;
  selected_branch?: string;
  commit_sha?: string;
  short_sha?: string;
  other_branches?: string[];
  dirty: boolean;
  read_only: boolean;
  is_repo_bound: boolean;
  inaccessible_reason?: string;
}

export interface TurnGrounding {
  repo: RepoSnapshot;
  approved_attachments?: GroundedAttachment[];
  inaccessible_materials?: InaccessibleMaterial[];
  excluded_unapproved_attachments?: string[];
}

/** Extract `meta_json.grounding` from an agent message when present and valid. */
export function chatMessageGrounding(
  message: Pick<RefinementMessage, 'meta_json'>,
): TurnGrounding | null {
  if (!message.meta_json) return null;
  const meta = safeJsonParseObject<Record<string, unknown>>(message.meta_json, {});
  const g = meta.grounding;
  if (!g || typeof g !== 'object') return null;
  const repo = (g as { repo?: unknown }).repo;
  if (!repo || typeof repo !== 'object' || typeof (repo as { cwd?: unknown }).cwd !== 'string') {
    return null;
  }
  return g as TurnGrounding;
}

/** Concise branch + pinned SHA citation label for a repo snapshot. */
export function repoSnapshotCitation(repo: RepoSnapshot): string | null {
  if (!repo.is_repo_bound) return null;
  if (repo.selected_branch && repo.short_sha) {
    return `${repo.selected_branch} @ ${repo.short_sha}`;
  }
  if (repo.selected_branch) return `${repo.selected_branch} (unresolved)`;
  if (repo.short_sha) return repo.short_sha;
  return repo.repo_root ?? repo.cwd;
}

/** Deduplicated branch list from a thread's repo snapshot (checked-out first). */
export function availableRepoBranches(repo?: RepoSnapshot | null): string[] {
  if (!repo || !repo.is_repo_bound) return [];
  const out: string[] = [];
  const add = (b?: string | null) => {
    const trimmed = b?.trim();
    if (trimmed && !out.includes(trimmed)) out.push(trimmed);
  };
  add(repo.checked_out_branch);
  add(repo.selected_branch);
  for (const b of repo.other_branches ?? []) add(b);
  return out;
}

/** Return IDs of attachments explicitly approved in metadata (`approved: true`
 *  or `status: "approved"`). Unmarked or unapproved attachments are NOT
 *  auto-selected so users explicitly opt in to the grounding allowlist (OT-32.26). */
export function defaultApprovedAttachmentIds(
  attachments: ReadonlyArray<{ id: string; meta_json?: string | null }>,
): string[] {
  const out: string[] = [];
  for (const att of attachments) {
    if (!att.meta_json) continue;
    const meta = safeJsonParseObject<Record<string, unknown>>(att.meta_json, {});
    const explicitApproved = meta.approved === true;
    const statusApproved =
      typeof meta.status === 'string' && meta.status.trim().toLowerCase() === 'approved';
    if (explicitApproved || statusApproved) out.push(att.id);
  }
  return out;
}

export interface GroundedTurnPayload {
  body: string;
  provider?: string;
  model?: string;
  turn_id?: string;
  branch?: string;
  approved_attachment_ids?: string[];
}

/** Build the POST payload for a grounded refinement turn carrying explicit
 *  branch/ref and approved attachment allowlist selections (OT-32.26). */
export function buildGroundedTurnPayload(input: {
  body: string;
  provider?: string;
  model?: string;
  turnId?: string;
  branch?: string | null;
  approvedAttachmentIds?: ReadonlyArray<string> | null;
}): GroundedTurnPayload {
  const payload: GroundedTurnPayload = {
    body: input.body,
    provider: input.provider || undefined,
    model: input.model || undefined,
    turn_id: input.turnId || undefined,
  };
  const trimmedBranch = input.branch?.trim();
  if (trimmedBranch) payload.branch = trimmedBranch;
  if (input.approvedAttachmentIds !== undefined && input.approvedAttachmentIds !== null) {
    payload.approved_attachment_ids = [...input.approvedAttachmentIds];
  }
  return payload;
}
