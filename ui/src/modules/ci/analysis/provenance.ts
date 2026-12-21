// Cross-provider artifact provenance & substitution detection (OT-25.03).
// Pure domain module (no Svelte runes, no DOM, no stores).

import type {
  ProvenanceProvider,
  ProvenanceStageRole,
  ProvenanceHopRelation,
  IntegrityStatus,
  ProvenanceInput,
  ArtifactProvenance,
  ProvenanceHop,
  ArtifactSubstitutionAlert,
  ArtifactProvenanceChain,
} from '../../../lib/api/types/ci-analysis';
import type {
  GhaArtifact,
  GhaJob,
  GhaRun,
  JenkinsBuildDetail,
  JenkinsTestSummary,
} from '../../../lib/api/types';
import type { BadgeTone } from '../../../lib/status';
import { isFailureConclusion } from './isolation.ts';
import { normalizeRemote } from '../../../lib/jenkins/replayModel.ts';

export type {
  ProvenanceProvider,
  ProvenanceStageRole,
  ProvenanceHopRelation,
  SubstitutionKind,
  IntegrityStatus,
  ProvenanceInput,
  ProvenanceTestSummary,
  ArtifactProvenance,
  ProvenanceHop,
  ArtifactSubstitutionAlert,
  ArtifactProvenanceChain,
} from '../../../lib/api/types/ci-analysis';

const SENSITIVE_KEY_RE = /(?:password|secret|token|api_?key|private_?key|credential)/i;
const INLINE_SECRET_RE = /(?:gh[pousr]_[A-Za-z0-9_]{12,}|Bearer\s+[A-Za-z0-9._-]{8,}|sk-[A-Za-z0-9]{12,})/g;

export function normalizeArtifactDigest(raw?: string | null): string | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  const colon = trimmed.indexOf(':');
  if (colon > 0) {
    const algo = trimmed.slice(0, colon).trim().toLowerCase();
    const hex = trimmed.slice(colon + 1).trim().toLowerCase();
    const wantLen = algo === 'sha256' ? 64 : algo === 'sha512' ? 128 : algo === 'sha1' ? 40 : algo === 'md5' ? 32 : 0;
    if (wantLen > 0 && hex.length === wantLen && /^[0-9a-f]+$/.test(hex)) {
      return `${algo}:${hex}`;
    }
    return undefined;
  }
  const bare = trimmed.toLowerCase();
  if (bare.length === 64 && /^[0-9a-f]+$/.test(bare)) return `sha256:${bare}`;
  return undefined;
}

export function canonicalArtifactName(name: string): string {
  const parts = name.split(/[/\\]/);
  return (parts[parts.length - 1] ?? name).trim().toLowerCase();
}

export function inferStageRole(name: string): ProvenanceStageRole {
  const low = name.toLowerCase();
  if (low.includes('deploy') || low.includes('rollout') || low.includes('prod')) return 'deploy';
  if (low.includes('release') || low.includes('publish')) return 'release';
  if (low.includes('promot') || low.includes('stage') || low.includes('staging')) return 'promote';
  if (low.includes('build') || low.includes('compile') || low.includes('package') || low.includes('ci')) return 'build';
  return 'unknown';
}

export function sanitizeProvenanceInput(name: string, rawValue: unknown, secretFlag = false): ProvenanceInput {
  if (secretFlag || SENSITIVE_KEY_RE.test(name)) {
    return { name, value: '••• (redacted)', redacted: true };
  }
  const str = rawValue === null || rawValue === undefined ? '' : String(rawValue);
  let redacted = false;
  const cleaned = str.replace(INLINE_SECRET_RE, () => {
    redacted = true;
    return '[redacted]';
  });
  return { name, value: cleaned, redacted };
}

function verifiedGhaArtifactAttempt(
  run: GhaRun,
  jobs: readonly GhaJob[],
  artifact: GhaArtifact & { readonly run_attempt?: number },
): number | undefined {
  if (typeof artifact.run_attempt === 'number' && artifact.run_attempt >= 1) {
    return artifact.run_attempt;
  }
  if (run.attempts <= 1) return 1;
  const createdMs = artifact.created_at ? Date.parse(artifact.created_at) : NaN;
  if (!Number.isFinite(createdMs)) return undefined;
  const jobStarts = jobs
    .map((j) => (j.started_at ? Date.parse(j.started_at) : NaN))
    .filter(Number.isFinite);
  const startMs = run.run_started_at
    ? Date.parse(run.run_started_at)
    : jobStarts.length > 0
      ? Math.min(...jobStarts)
      : NaN;
  if (!Number.isFinite(startMs) || createdMs < startMs) return undefined;
  const jobEnds = jobs
    .map((j) => (j.completed_at ? Date.parse(j.completed_at) : NaN))
    .filter(Number.isFinite);
  const endMs =
    jobEnds.length > 0
      ? Math.max(...jobEnds)
      : run.status === 'completed'
        ? Date.parse(run.updated_at)
        : NaN;
  if (Number.isFinite(endMs) && createdMs > endMs + 120_000) return undefined;
  return run.run_attempt;
}

export function provenanceFromGhaArtifact(
  connectionId: string,
  run: GhaRun,
  jobs: readonly GhaJob[],
  artifact: GhaArtifact & { readonly run_attempt?: number },
  workflowInputs: Record<string, unknown> = {},
): ArtifactProvenance {
  const digest = normalizeArtifactDigest(artifact.digest);
  const testJobs = jobs.filter((j) => /test|spec|check|e2e|lint/i.test(j.name));
  const pool = testJobs.length > 0 ? testJobs : jobs;
  let passed = 0;
  let failed = 0;
  let skipped = 0;
  for (const j of pool) {
    if (j.conclusion === 'success') passed++;
    else if (isFailureConclusion(j.conclusion)) failed++;
    else if (j.conclusion) skipped++;
  }
  const total = passed + failed + skipped;
  return {
    artifact_id: String(artifact.id),
    artifact_name: artifact.name,
    digest,
    digest_verified: !!digest,
    size_bytes: artifact.size_in_bytes,
    provider: 'github_actions',
    pipeline_id: connectionId,
    repo_or_job: run.repo,
    workflow_or_pipeline: run.name,
    run_id: String(run.id),
    run_number: run.run_number,
    run_attempt: verifiedGhaArtifactAttempt(run, jobs, artifact),
    source_commit_sha: run.head_sha,
    source_branch: run.head_branch,
    source_repo_url: `https://github.com/${run.repo}`,
    build_inputs: Object.entries(workflowInputs).map(([k, v]) => sanitizeProvenanceInput(k, v, false)),
    test_results:
      pool.length > 0
        ? { passed, failed, skipped, total, status: failed > 0 ? 'failed' : total === 0 ? 'missing' : 'passed', source: 'gha_jobs' }
        : undefined,
    produced_at: artifact.created_at ?? run.updated_at,
    stage_role: inferStageRole(run.name),
    html_url: run.html_url,
  };
}

/** Pair every artifact row on a GitHub Actions run with its exact provenance record
 *  by `artifact_id` (NEVER collapsing same-name uploads with distinct IDs/digests
 *  into a single map entry; OT-25.03). */
export function resolveGhaArtifactProvenanceMap(
  connectionId: string,
  run: GhaRun,
  jobs: readonly GhaJob[],
  artifacts: readonly GhaArtifact[],
  serverProvenance: readonly ArtifactProvenance[] | null | undefined,
): Map<number, ArtifactProvenance> {
  const map = new Map<number, ArtifactProvenance>();
  const byId = new Map<string, ArtifactProvenance>();
  const byNameList = new Map<string, ArtifactProvenance[]>();
  for (const sp of serverProvenance ?? []) {
    if (sp.artifact_id) {
      byId.set(String(sp.artifact_id), sp);
    }
    const list = byNameList.get(sp.artifact_name) ?? [];
    list.push(sp);
    byNameList.set(sp.artifact_name, list);
  }
  const inheritedInputs: Record<string, string> = {};
  for (const inp of serverProvenance?.[0]?.build_inputs ?? []) {
    inheritedInputs[inp.name] = inp.value;
  }

  for (const a of artifacts) {
    const exact = byId.get(String(a.id));
    if (exact) {
      map.set(a.id, exact);
      continue;
    }
    // Legacy server response without `artifact_id`: only match a name entry when it
    // uniquely matches this artifact's digest (or size/timestamp) so same-name uploads
    // with distinct digests never overwrite one another.
    const sameName = byNameList.get(a.name) ?? [];
    const normDigest = normalizeArtifactDigest(a.digest);
    const matchedLegacy =
      sameName.find(
        (sp) =>
          !sp.artifact_id &&
          ((normDigest && normalizeArtifactDigest(sp.digest) === normDigest) ||
            (sameName.length === 1 &&
              artifacts.filter((other) => other.name === a.name).length === 1)),
      ) ?? null;
    if (matchedLegacy) {
      map.set(a.id, { ...matchedLegacy, artifact_id: String(a.id) });
    } else {
      map.set(a.id, provenanceFromGhaArtifact(connectionId, run, jobs, a, inheritedInputs));
    }
  }
  return map;
}

export function provenanceFromJenkinsArtifact(
  controllerId: string,
  job: string,
  detail: JenkinsBuildDetail,
  artifact: { file_name: string; relative_path: string },
  tests?: JenkinsTestSummary | null,
  explicitDigest?: string,
  buildUrl?: string,
): ArtifactProvenance {
  const paramDigest = detail.parameters.find(
    (p) => !p.secret && /^(?:ARTIFACT_DIGEST|DIGEST|IMAGE_DIGEST|SHA256|ARTIFACT_SHA256)$/i.test(p.name),
  )?.value;
  const digest =
    normalizeArtifactDigest(explicitDigest) ??
    (detail.artifacts.length === 1 && paramDigest !== undefined ? normalizeArtifactDigest(String(paramDigest)) : undefined);
  const total = tests ? tests.passed + tests.failed + tests.skipped : 0;
  return {
    artifact_name: artifact.file_name,
    artifact_path: artifact.relative_path,
    digest,
    digest_verified: !!digest,
    provider: 'jenkins',
    pipeline_id: controllerId,
    repo_or_job: job,
    workflow_or_pipeline: detail.display_name || job,
    run_id: String(detail.number),
    run_number: detail.number,
    source_commit_sha: detail.revision,
    source_branch: detail.branch?.replace(/^refs\/remotes\/origin\//, ''),
    build_inputs: detail.parameters.map((p) => sanitizeProvenanceInput(p.name, p.value, p.secret)),
    test_results: tests
      ? {
          passed: tests.passed,
          failed: tests.failed,
          skipped: tests.skipped,
          total,
          status: tests.failed > 0 ? 'failed' : total === 0 ? 'missing' : 'passed',
          source: 'jenkins_junit',
        }
      : undefined,
    produced_at: detail.timestamp > 0 ? new Date(detail.timestamp + Math.max(0, detail.duration_ms)).toISOString() : undefined,
    stage_role: inferStageRole(job),
    html_url: buildUrl,
  };
}

const ROLE_RANK: Record<ProvenanceStageRole, number> = {
  build: 0,
  promote: 1,
  release: 2,
  deploy: 3,
  unknown: 4,
};

function providerLabel(p: ProvenanceProvider): string {
  return p === 'github_actions' ? 'GitHub Actions' : 'Jenkins';
}

function shortDigest(d: string): string {
  return d.length <= 19 ? d : `${d.slice(0, 19)}…`;
}

function isRelatedForSubstitution(
  hops: readonly ProvenanceHop[],
  canonicalDigest: string | undefined,
  item: ArtifactProvenance,
): boolean {
  const itemRepo = item.source_repo_url ? normalizeRemote(item.source_repo_url) : undefined;
  const itemSha = item.source_commit_sha?.trim().toLowerCase() || undefined;

  const linksViaInputs = item.build_inputs.some((inp) => {
    const val = inp.value.trim();
    if (!val) return false;
    if (canonicalDigest && val.toLowerCase() === canonicalDigest.toLowerCase()) return true;
    return hops.some(({ provenance: hp }) => {
      const sha = hp.source_commit_sha?.trim();
      return (
        (sha && sha.length >= 7 && val.includes(sha)) ||
        (!!hp.repo_or_job && val.includes(hp.repo_or_job))
      );
    });
  });
  if (linksViaInputs) return true;

  for (const { provenance: hp } of hops) {
    const hopSha = hp.source_commit_sha?.trim().toLowerCase() || undefined;
    if (itemSha && hopSha && itemSha === hopSha) return true;

    const hopRepo = hp.source_repo_url ? normalizeRemote(hp.source_repo_url) : undefined;
    if (itemRepo && hopRepo) {
      if (itemRepo === hopRepo) return true;
      continue;
    }

    if (item.provider === hp.provider && item.repo_or_job === hp.repo_or_job) return true;

    if (
      item.provider === 'jenkins' &&
      hp.provider === 'jenkins' &&
      item.pipeline_id === hp.pipeline_id &&
      (item.stage_role === 'promote' ||
        item.stage_role === 'release' ||
        item.stage_role === 'deploy' ||
        hp.stage_role === 'promote' ||
        hp.stage_role === 'release' ||
        hp.stage_role === 'deploy')
    ) {
      return true;
    }
  }
  return false;
}

export function traceArtifactProvenance(
  target: ArtifactProvenance,
  records: readonly ArtifactProvenance[],
): ArtifactProvenanceChain {
  const seen = new Set<string>();
  const all: ArtifactProvenance[] = [];
  for (const item of [target, ...records]) {
    const digest = normalizeArtifactDigest(item.digest);
    const norm: ArtifactProvenance = { ...item, digest, digest_verified: !!digest };
    const key = `${norm.provider}|${norm.pipeline_id}|${norm.repo_or_job}|${norm.run_id}|${norm.run_attempt ?? ''}|${norm.artifact_id ?? ''}|${canonicalArtifactName(norm.artifact_name)}|${norm.digest ?? ''}`;
    if (!seen.has(key)) {
      seen.add(key);
      all.push(norm);
    }
  }

  const targetCanon = canonicalArtifactName(target.artifact_name);
  const targetDigest = normalizeArtifactDigest(target.digest);

  const matches = targetDigest ? all.filter((r) => r.digest === targetDigest) : [all[0]];
  matches.sort(
    (a, b) =>
      ROLE_RANK[a.stage_role] - ROLE_RANK[b.stage_role] ||
      (a.produced_at ?? '9999-12-31T23:59:59Z').localeCompare(b.produced_at ?? '9999-12-31T23:59:59Z') ||
      a.run_number - b.run_number,
  );

  const origin = matches[0] ?? all[0];
  const canonicalDigest = origin.digest;
  const providersCrossed: ProvenanceProvider[] = [];
  const hops: ProvenanceHop[] = matches.map((item, idx) => {
    if (!providersCrossed.includes(item.provider)) providersCrossed.push(item.provider);
    const relation: ProvenanceHopRelation =
      idx === 0
        ? 'origin'
        : item.provider !== origin.provider || item.repo_or_job !== origin.repo_or_job
          ? 'promoted_match'
          : 'republished_match';
    return { relation, provenance: item };
  });

  const substitutions: ArtifactSubstitutionAlert[] = [];
  for (const item of all) {
    if (canonicalArtifactName(item.artifact_name) !== targetCanon) continue;
    if (!isRelatedForSubstitution(hops, canonicalDigest, item)) continue;
    if (canonicalDigest && item.digest && item.digest !== canonicalDigest) {
      substitutions.push({
        severity: 'critical',
        kind: 'digest_mismatch',
        artifact_name: item.artifact_name,
        expected_digest: canonicalDigest,
        actual_digest: item.digest,
        provider: item.provider,
        repo_or_job: item.repo_or_job,
        run_number: item.run_number,
        source_commit_sha: item.source_commit_sha,
        summary: `Substituted artifact “${item.artifact_name}” in ${providerLabel(item.provider)} ${item.repo_or_job} #${item.run_number}: digest ${shortDigest(item.digest)} does not match origin ${shortDigest(canonicalDigest)} from ${providerLabel(origin.provider)} ${origin.repo_or_job} #${origin.run_number}.`,
      });
    } else if (canonicalDigest && !item.digest) {
      substitutions.push({
        severity: 'warning',
        kind: 'missing_digest',
        artifact_name: item.artifact_name,
        expected_digest: canonicalDigest,
        provider: item.provider,
        repo_or_job: item.repo_or_job,
        run_number: item.run_number,
        source_commit_sha: item.source_commit_sha,
        summary: `Artifact “${item.artifact_name}” in ${providerLabel(item.provider)} ${item.repo_or_job} #${item.run_number} carries no digest and cannot be verified against origin ${shortDigest(canonicalDigest)}.`,
      });
    }
  }

  const hasMismatch = substitutions.some((s) => s.kind === 'digest_mismatch');
  const integrityStatus: IntegrityStatus = hasMismatch
    ? 'substituted'
    : !canonicalDigest || substitutions.length > 0
      ? 'unverified_digest'
      : hops.length >= 2
        ? 'verified_chain'
        : 'single_origin';

  const originSourceVerified =
    !!origin.source_commit_sha?.trim() &&
    !!origin.test_results &&
    origin.test_results.failed === 0 &&
    origin.test_results.total > 0;

  return {
    target_name: target.artifact_name,
    canonical_digest: canonicalDigest,
    integrity_status: integrityStatus,
    origin,
    hops,
    substitutions,
    providers_crossed: providersCrossed,
    origin_source_verified: originSourceVerified,
  };
}

export function integrityMeta(status: IntegrityStatus): { label: string; tone: BadgeTone } {
  switch (status) {
    case 'verified_chain': return { label: 'Verified chain', tone: 'ok' };
    case 'substituted': return { label: 'Substituted artifact', tone: 'bad' };
    case 'unverified_digest': return { label: 'Unverified digest', tone: 'warn' };
    case 'single_origin': return { label: 'Verified origin', tone: 'info' };
  }
}
