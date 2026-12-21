// Brand Kit API — the two brand routes plus the learned-rules read the editor
// shows as "Rule from team" chips. Everything else (load, save, approve,
// versions) is the ordinary Design Hall client (`lib/api/design`).
// Contract: docs/contracts/api.md § Brand Kit.

import { api, authedResponse } from '../../../lib/api/client';
import type {
  BrandDoc,
  BrandExportFormat,
  DesignLearnedResp,
  Id,
} from '../../../lib/api/types';
import type {
  ApprovedBrandException,
  BrandPropagateResp,
  ExtendedBrandImpactResp,
} from './propagation';

const enc = encodeURIComponent;

/**
 * Which artifacts use this kit, and what `content` (the proposed kit) would
 * change for them. Omit `content` for a plain "used in" listing.
 */
export function brandImpact(id: Id, content?: BrandDoc, signal?: AbortSignal): Promise<ExtendedBrandImpactResp> {
  const body = content ? { content } : {};
  return api.post<ExtendedBrandImpactResp>(`/design/artifacts/${enc(id)}/brand/impact`, body, signal);
}

/** List persisted per-artifact `approved_exception` entries on this brand kit. */
export function listBrandExceptions(kitId: Id): Promise<ApprovedBrandException[]> {
  return api.get<ApprovedBrandException[]>(`/design/artifacts/${enc(kitId)}/brand/exceptions`);
}

/** Persist an explicit `approved_exception` so an intentional override is preserved. */
export function setBrandException(
  kitId: Id,
  artifactId: Id,
  req: { tokens: string[]; override_values?: Record<string, string>; reason: string },
): Promise<ApprovedBrandException> {
  return api.put<ApprovedBrandException>(
    `/design/artifacts/${enc(kitId)}/brand/exceptions/${enc(artifactId)}`,
    req,
  );
}

/** Remove a persisted `approved_exception` for a dependent artifact. */
export function deleteBrandException(kitId: Id, artifactId: Id): Promise<void> {
  return api.del<void>(`/design/artifacts/${enc(kitId)}/brand/exceptions/${enc(artifactId)}`);
}

/** Preview (`apply: false`) or apply (`apply: true`) brand token propagation. */
export function propagateBrandChanges(
  kitId: Id,
  req: {
    content?: BrandDoc;
    base_version_id?: Id;
    apply: boolean;
    commit_message?: string;
    artifact_ids?: Id[];
  },
): Promise<BrandPropagateResp> {
  return api.post<BrandPropagateResp>(`/design/artifacts/${enc(kitId)}/brand/propagate`, req);
}

export interface BrandExport {
  text: string;
  fileName: string;
  mime: string;
}

/** The kit exported as CSS vars, a Tailwind v4 `@theme`, or DTCG JSON. */
export async function brandExport(id: Id, format: BrandExportFormat, version?: string): Promise<BrandExport> {
  const q = `?format=${enc(format)}${version ? `&version=${enc(version)}` : ''}`;
  const resp = await authedResponse(`/design/artifacts/${enc(id)}/brand/export${q}`);
  const cd = resp.headers.get('Content-Disposition') ?? '';
  const fileName = /filename="([^"]+)"/.exec(cd)?.[1] ?? `brand.${format === 'dtcg' ? 'json' : 'css'}`;
  return { text: await resp.text(), fileName, mime: resp.headers.get('Content-Type') ?? 'text/plain' };
}

/** The workspace's learned design rules (active + pending). */
export function getLearned(workspaceId: Id): Promise<DesignLearnedResp> {
  return api.get<DesignLearnedResp>(`/design/learned?workspace_id=${enc(workspaceId)}`);
}
