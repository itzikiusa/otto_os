import type { DesignArtifact, DesignLink, DesignVersion } from '../../../lib/api/types';

// ---------------------------------------------------------------------------
// OT-34.04 — Story attachment version reference tracking
// ---------------------------------------------------------------------------

export interface StoryAttachmentVersionRef {
  linkId: string;
  storyId: string;
  artifactId: string;
  policy: string;
  referencedVersionId: string | null;
  referencedSeq: number | null;
  sourceAttachmentVersionId: string | null;
  sourceAttachmentSeq: number | null;
  policyVersionId: string | null;
  policySeq: number | null;
  headVersionId: string | null;
  headSeq: number | null;
  approvedVersionId: string | null;
  approvedSeq: number | null;
  isBehindHead: boolean;
  priorVersionsAccessible: number[];
  badgeText: string;
  summary: string;
}

export interface StoryRefDraft {
  originalPolicy: string;
  originalPinnedVersionId: string | null;
  draftPolicy: string;
  draftPinnedVersionId: string | null;
  cancelled: boolean;
  stage: (nextPolicy: string, nextPinnedVersionId: string | null) => void;
  cancel: () => { policy: string; pinnedVersionId: string | null };
  commit: () => { policy: string; pinnedVersionId: string | null };
}

export function createStoryRefDraft(
  policy: string,
  pinnedVersionId: string | null,
): StoryRefDraft {
  const draft: StoryRefDraft = {
    originalPolicy: policy,
    originalPinnedVersionId: pinnedVersionId,
    draftPolicy: policy,
    draftPinnedVersionId: pinnedVersionId,
    cancelled: false,
    stage(nextPolicy, nextPinnedVersionId) {
      draft.draftPolicy = nextPolicy;
      draft.draftPinnedVersionId = nextPinnedVersionId;
      draft.cancelled = false;
    },
    cancel() {
      draft.draftPolicy = draft.originalPolicy;
      draft.draftPinnedVersionId = draft.originalPinnedVersionId;
      draft.cancelled = true;
      return { policy: draft.originalPolicy, pinnedVersionId: draft.originalPinnedVersionId };
    },
    commit() {
      return { policy: draft.draftPolicy, pinnedVersionId: draft.draftPinnedVersionId };
    },
  };
  return draft;
}

function resolveSourceAttachmentVersion(
  artifact: Pick<DesignArtifact, 'id' | 'head_version_id' | 'head_seq' | 'approved_version_id'> &
    Partial<Pick<DesignArtifact, 'source_kind' | 'meta'>>,
  versions: readonly (Pick<DesignVersion, 'id' | 'seq'> & Partial<Pick<DesignVersion, 'kind' | 'blob_sha256'>>)[],
  link: Pick<DesignLink, 'dst_id' | 'src_version_id'>,
): { id: string; seq: number } | null {
  const meta = (artifact.meta && typeof artifact.meta === 'object' ? artifact.meta : null) as
    | Record<string, unknown>
    | null;
  const imp = (meta?.imported_from && typeof meta.imported_from === 'object' ? meta.imported_from : null) as
    | Record<string, unknown>
    | null;
  const isAttachmentSource =
    artifact.source_kind === 'product_attachment' || imp?.kind === 'product_attachment';
  if (!isAttachmentSource) return null;
  if (typeof imp?.story_id === 'string' && imp.story_id !== link.dst_id) return null;

  const srcSha = typeof imp?.source_sha256 === 'string' && imp.source_sha256.length > 0 ? imp.source_sha256 : null;
  if (srcSha) {
    let best: { id: string; seq: number } | null = null;
    for (const v of versions) {
      if (v.blob_sha256 === srcSha && (!best || v.seq > best.seq)) {
        best = { id: v.id, seq: v.seq };
      }
    }
    if (best) return best;
  }

  let latestImport: { id: string; seq: number } | null = null;
  for (const v of versions) {
    if ((v.kind === 'import' || v.kind === 'sync') && (!latestImport || v.seq > latestImport.seq)) {
      latestImport = { id: v.id, seq: v.seq };
    }
  }
  if (latestImport) return latestImport;

  if (link.src_version_id) {
    const src = versions.find((v) => v.id === link.src_version_id);
    if (src) return { id: src.id, seq: src.seq };
  }
  return null;
}

export type StoryKnownVersion = Pick<DesignVersion, 'id' | 'seq'> &
  Partial<Pick<DesignVersion, 'kind' | 'blob_sha256'>>;

/**
 * Merge real `DesignVersion` rows (carrying `kind` and `blob_sha256`) with any
 * extra version IDs referenced by `artifact` or `links` via `seqOf`. Real
 * version rows always take precedence so source-attachment matching works.
 */
export function collectKnownStoryVersions(
  artifact: Pick<DesignArtifact, 'head_version_id' | 'head_seq' | 'approved_version_id'>,
  versions: readonly StoryKnownVersion[],
  links: readonly Pick<DesignLink, 'pinned_version_id' | 'src_version_id'>[],
  seqOf: (versionId: string) => number | null,
): StoryKnownVersion[] {
  const byId = new Map<string, StoryKnownVersion>();
  for (const v of versions) {
    byId.set(v.id, v);
  }
  const addFallback = (id: string | null | undefined, seq: number | null | undefined): void => {
    if (!id || byId.has(id) || seq == null) return;
    byId.set(id, { id, seq });
  };
  addFallback(artifact.head_version_id, artifact.head_seq);
  if (artifact.approved_version_id) {
    addFallback(artifact.approved_version_id, seqOf(artifact.approved_version_id));
  }
  for (const l of links) {
    const vid = l.pinned_version_id ?? l.src_version_id;
    if (vid) addFallback(vid, seqOf(vid));
  }
  return [...byId.values()];
}

export function resolveStoryAttachmentRefs(
  artifact: Pick<DesignArtifact, 'id' | 'head_version_id' | 'head_seq' | 'approved_version_id'> &
    Partial<Pick<DesignArtifact, 'source_kind' | 'meta'>>,
  versions: readonly StoryKnownVersion[],
  links: readonly Pick<DesignLink, 'id' | 'dst_kind' | 'dst_id' | 'policy' | 'pinned_version_id' | 'src_version_id'>[],
): StoryAttachmentVersionRef[] {
  const seqById = new Map<string, number>();
  const seqSet = new Set<number>();
  for (const v of versions) {
    seqById.set(v.id, v.seq);
    seqSet.add(v.seq);
  }
  const accessible = [...seqSet].sort((a, b) => a - b);

  const headSeq = (artifact.head_version_id ? seqById.get(artifact.head_version_id) : undefined) ?? artifact.head_seq ?? null;
  const approvedSeq = artifact.approved_version_id ? (seqById.get(artifact.approved_version_id) ?? null) : null;
  const meta = (artifact.meta && typeof artifact.meta === 'object' ? artifact.meta : null) as
    | Record<string, unknown>
    | null;
  const adopted = typeof meta?.adopted_at === 'string' && meta.adopted_at.length > 0;

  const out: StoryAttachmentVersionRef[] = [];
  for (const link of links) {
    if (link.dst_kind !== 'story' && link.dst_kind !== 'attachment') continue;
    let policyVid: string | null = null;
    let policySeq: number | null = null;
    if (link.policy === 'pinned') {
      policyVid = link.pinned_version_id ?? link.src_version_id ?? null;
      policySeq = policyVid ? (seqById.get(policyVid) ?? null) : null;
    } else if (link.policy === 'follow_approved') {
      policyVid = artifact.approved_version_id ?? null;
      policySeq = approvedSeq;
    } else {
      policyVid = artifact.head_version_id ?? null;
      policySeq = headSeq;
    }

    const srcAtt = resolveSourceAttachmentVersion(artifact, versions, link);
    const srcAttVid = srcAtt?.id ?? null;
    const srcAttSeq = srcAtt?.seq ?? null;

    const usesSourceAtt =
      srcAttSeq != null && link.policy !== 'pinned' && (adopted || srcAttSeq !== policySeq);
    const refVid = usesSourceAtt ? srcAttVid : policyVid;
    const refSeq = usesSourceAtt ? srcAttSeq : policySeq;

    const isBehindHead = refSeq != null && headSeq != null && headSeq > refSeq;
    let badgeText = 'No version';
    let summary = 'No saved version referenced';
    if (usesSourceAtt && refSeq != null) {
      badgeText = isBehindHead ? `Story v${refSeq} · Hall head v${headSeq}` : `Story v${refSeq}`;
      summary = isBehindHead
        ? `Story attachment holds v${refSeq} (Design Hall head v${headSeq} not synced)`
        : `Story attachment synced at v${refSeq}`;
    } else if (link.policy === 'pinned' && refSeq != null) {
      badgeText = isBehindHead ? `Pinned v${refSeq} · v${headSeq} available` : `Pinned v${refSeq}`;
      summary = isBehindHead ? `Pinned to v${refSeq} (behind head v${headSeq})` : `Pinned to v${refSeq}`;
    } else if (link.policy === 'follow_approved' && refSeq != null) {
      badgeText = isBehindHead ? `Approved v${refSeq} · head v${headSeq}` : `Approved v${refSeq}`;
      summary = isBehindHead ? `Follows approved v${refSeq} (head is v${headSeq})` : `Follows approved v${refSeq}`;
    } else if (refSeq != null) {
      badgeText = `Latest v${refSeq}`;
      summary = `Follows latest v${refSeq}`;
    }

    out.push({
      linkId: link.id,
      storyId: link.dst_id,
      artifactId: artifact.id,
      policy: link.policy,
      referencedVersionId: refVid,
      referencedSeq: refSeq,
      sourceAttachmentVersionId: srcAttVid,
      sourceAttachmentSeq: srcAttSeq,
      policyVersionId: policyVid,
      policySeq,
      headVersionId: artifact.head_version_id,
      headSeq,
      approvedVersionId: artifact.approved_version_id,
      approvedSeq,
      isBehindHead,
      priorVersionsAccessible: accessible,
      badgeText,
      summary,
    });
  }
  return out;
}
