// Pass 5 PR Forge Governance: Reviewer Recipients, Submission Permissions & Capabilities.
// Pure TypeScript (unit-tested directly by `node --test`).
// Covers:
//   - OT-14.09: Preview reviewer notification recipients including team aliases
//   - OT-14.10: Offer a provider-specific checklist of missing submission permissions
//   - OT-14.24: Mark review requests unavailable on the selected forge
// Also re-exports merge intelligence (OT-14.19..22) from prMergeIntel.ts.
import type { PrMergeCheck } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

export {
  acceptPinnedPrCommits,
  clearPinnedPrCommitsForHead,
  computeNormalizedFilePatchId,
  describeMergeStrategyEffects,
  detectDuplicateMergedPatch,
  explainSyntheticMergeCi,
  linkRevertedPrEvidence,
  loadComparablePrPatchFiles,
  needsFullPatchForDuplicateCheck,
  resolvePinnedPrCommitCount,
  resolveRevertedPrEvidence,
  verifyDuplicateActionRevision,
  type DuplicatePatchMatch,
  type DuplicatePatchReport,
  type MergedPatchCandidate,
  type MergeStrategyHistoryEffect,
  type MergeStrategyHistoryMatrix,
  type OriginalPrAcceptanceEvidence,
  type PinnedPrCommitsState,
  type ResolveRevertChecksLike,
  type ResolveRevertLogCommitLike,
  type ResolveRevertOutcome,
  type ResolveRevertPrDetailLike,
  type RevertedPrEvidenceLink,
  type SyntheticMergeCiExplanation,
  type SyntheticMergeCiStatus,
} from './prMergeIntel.ts';

function normHandle(h: string): string {
  return h.trim().replace(/^@/, '').toLowerCase();
}

// ── OT-14.09: Preview reviewer notification recipients including team aliases ─

export interface TeamAliasExpansion {
  alias: string;
  expandedMembers: string[];
  excludedAuthor: boolean;
  /** True when the team roster wasn't provided locally and the forge expands it server-side. */
  rosterUnknown: boolean;
}

export interface ReviewerRecipientsPreview {
  revisionPin: RevisionPin;
  directIndividuals: string[];
  teamAliases: TeamAliasExpansion[];
  /** Deduplicated individual handles who will be notified (PR author excluded). */
  uniqueIndividualRecipients: string[];
  /** Team aliases whose member roster is unknown (forge notifies the full team). */
  opaqueTeamAliases: string[];
  excludedAuthorHandle: string | null;
  summary: string;
}

export function isTeamAliasHandle(raw: string): boolean {
  const clean = raw.trim().replace(/^@/, '');
  return clean.includes('/') || /^team:/i.test(clean) || /^group:/i.test(clean);
}

export function previewReviewerNotificationRecipients(input: {
  requestedReviewers: readonly string[];
  prAuthor?: string | null;
  teamRosters?: Readonly<Record<string, readonly string[]>>;
  headSha?: string | null;
}): ReviewerRecipientsPreview {
  const pin = createRevisionPin(input.headSha);
  const authorKey = input.prAuthor ? normHandle(input.prAuthor) : '';
  const rosterByNorm = new Map<string, readonly string[]>();
  for (const [k, members] of Object.entries(input.teamRosters ?? {})) {
    rosterByNorm.set(normHandle(k), members);
  }

  const directIndividuals: string[] = [];
  const teamAliases: TeamAliasExpansion[] = [];
  const uniqueMap = new Map<string, string>();
  const opaqueTeamAliases: string[] = [];
  let excludedAuthorHandle: string | null = null;

  for (const raw of input.requestedReviewers) {
    const trimmed = raw.trim();
    if (!trimmed) continue;
    const key = normHandle(trimmed);
    if (!key) continue;

    if (isTeamAliasHandle(trimmed) || rosterByNorm.has(key)) {
      const roster = rosterByNorm.get(key);
      if (roster && roster.length > 0) {
        const expanded: string[] = [];
        let excluded = false;
        for (const member of roster) {
          const mk = normHandle(member);
          if (!mk) continue;
          if (authorKey && mk === authorKey) {
            excluded = true;
            excludedAuthorHandle = member.trim();
            continue;
          }
          if (!expanded.some((e) => normHandle(e) === mk)) expanded.push(member.trim());
          if (!uniqueMap.has(mk)) uniqueMap.set(mk, member.trim());
        }
        teamAliases.push({
          alias: trimmed,
          expandedMembers: expanded,
          excludedAuthor: excluded,
          rosterUnknown: false,
        });
      } else {
        opaqueTeamAliases.push(trimmed);
        teamAliases.push({
          alias: trimmed,
          expandedMembers: [],
          excludedAuthor: false,
          rosterUnknown: true,
        });
      }
    } else {
      if (authorKey && key === authorKey) {
        excludedAuthorHandle = trimmed;
        continue;
      }
      if (!directIndividuals.some((d) => normHandle(d) === key)) {
        directIndividuals.push(trimmed);
      }
      if (!uniqueMap.has(key)) uniqueMap.set(key, trimmed);
    }
  }

  const uniqueIndividualRecipients = [...uniqueMap.values()];
  const parts: string[] = [];
  if (uniqueIndividualRecipients.length > 0) {
    parts.push(`${plural(uniqueIndividualRecipients.length, 'person', 'people')} notified`);
  }
  if (teamAliases.length > 0) {
    parts.push(`${plural(teamAliases.length, 'team alias', 'team aliases')}`);
  }
  if (opaqueTeamAliases.length > 0) {
    parts.push(`${opaqueTeamAliases.join(', ')} roster expands on forge`);
  }

  return {
    revisionPin: pin,
    directIndividuals,
    teamAliases,
    uniqueIndividualRecipients,
    opaqueTeamAliases,
    excludedAuthorHandle,
    summary: parts.length > 0 ? parts.join(' · ') : 'No reviewer notifications will be sent.',
  };
}

export function verifyReviewerUpdateRevision(
  preview: ReviewerRecipientsPreview,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(preview.revisionPin, liveHeadSha, undefined, 'updating reviewer requests');
}

// ── OT-14.10: Provider-specific checklist of missing submission permissions ─

export type PermissionCheckStatus = 'present' | 'missing' | 'unverified';

export interface SubmissionPermissionItem {
  id: string;
  label: string;
  status: PermissionCheckStatus;
  requiredFor: string;
  remediation: string;
}

export interface SubmissionPermissionChecklist {
  provider: string;
  revisionPin: RevisionPin;
  items: SubmissionPermissionItem[];
  verifiedCount: number;
  unverifiedCount: number;
  missingCount: number;
  /** True when the failure was a local Otto workspace RBAC role denial (e.g. Editor role), not a forge token scope error (OT-14.10). */
  workspaceRoleDenied: boolean;
  overallStatus: 'verified' | 'unverified' | 'missing' | 'workspace_denied';
  canSubmit: boolean;
  summary: string;
}

const WORKSPACE_ROLE_DENIAL_RE =
  /\b(workspace\s+(?:role|editor|owner|admin|permission)|requires?\s+(?:workspace\s+)?editor|editor\s+role|only\s+the\s+(?:account\s+)?owner|not\s+a\s+member\s+of\s+(?:this\s+)?workspace|local\s+workspace\s+role)\b/i;

export function evaluateSubmissionPermissions(input: {
  provider: string | null | undefined;
  headSha?: string | null;
  tokenScopes?: readonly string[];
  hasWriteAccess?: boolean | null;
  ssoAuthorized?: boolean | null;
  lastErrorStatus?: number | null;
  lastErrorMessage?: string | null;
  mergeChecks?: readonly PrMergeCheck[] | null;
}): SubmissionPermissionChecklist {
  const provider = (input.provider ?? 'unknown').toLowerCase();
  const pin = createRevisionPin(input.headSha);
  const scopes = new Set((input.tokenScopes ?? []).map((s) => s.trim().toLowerCase()).filter(Boolean));
  const scopesKnown = scopes.size > 0;
  const errMsg = (input.lastErrorMessage ?? '').toLowerCase();
  const workspaceRoleDenied =
    input.lastErrorStatus === 403 && WORKSPACE_ROLE_DENIAL_RE.test(input.lastErrorMessage ?? '');
  const forbidden = !workspaceRoleDenied && (input.lastErrorStatus === 403 || input.lastErrorStatus === 401);
  const ssoBlocked = input.ssoAuthorized === false || (!workspaceRoleDenied && /saml|sso/i.test(errMsg));
  const items: SubmissionPermissionItem[] = [];

  if (workspaceRoleDenied) {
    items.push({
      id: 'otto-workspace-editor',
      label: 'Otto workspace Editor role',
      status: 'missing',
      requiredFor: 'Submitting pull request writes from this Otto workspace',
      remediation: 'Ask a workspace owner to grant you the Editor role in Otto Settings (this is a local workspace permission, not a missing forge token scope).',
    });
  }

  if (provider === 'github') {
    const hasRepoScope = scopes.has('repo') || scopes.has('public_repo');
    const hasPrWrite = hasRepoScope || scopes.has('pull_requests:write');
    items.push({
      id: 'gh-pr-write',
      label: 'Pull requests write scope (`repo` or fine-grained Pull requests: Read & Write)',
      status: scopesKnown ? (hasPrWrite ? 'present' : 'missing') : forbidden ? 'missing' : 'unverified',
      requiredFor: 'Opening, commenting, approving, requesting reviewers, and merging PRs',
      remediation: 'GitHub Settings → Developer settings → Personal access tokens: grant `repo` (classic) or `Pull requests: Read & Write`.',
    });
    const hasContentsWrite = hasRepoScope || scopes.has('contents:write');
    items.push({
      id: 'gh-contents-write',
      label: 'Repository contents write permission (`Contents: Read & Write`)',
      status:
        input.hasWriteAccess === false
          ? 'missing'
          : scopesKnown
            ? hasContentsWrite
              ? 'present'
              : 'missing'
            : input.hasWriteAccess === true
              ? 'present'
              : 'unverified',
      requiredFor: 'Pushing commits, merging, and deleting the source branch',
      remediation: 'Confirm write collaborator access on the repository and grant `Contents: Read & Write` on the token.',
    });
    if (ssoBlocked || input.ssoAuthorized !== undefined) {
      items.push({
        id: 'gh-sso',
        label: 'Organization SAML SSO authorization',
        status: ssoBlocked ? 'missing' : input.ssoAuthorized === true ? 'present' : 'unverified',
        requiredFor: 'Accessing SAML-enforced organization repositories',
        remediation: 'Authorize this token for the organization under GitHub Settings → Personal access tokens → Configure SSO.',
      });
    }
  } else if (provider === 'gitlab') {
    const hasApi = scopes.has('api');
    items.push({
      id: 'gl-api-scope',
      label: 'GitLab `api` token scope',
      status: scopesKnown ? (hasApi ? 'present' : 'missing') : forbidden ? 'missing' : 'unverified',
      requiredFor: 'Creating MRs, commenting, approving, setting reviewers, and merging',
      remediation: 'GitLab User Settings → Access Tokens: create or rotate token with the `api` scope.',
    });
    const protectedBlock = (input.mergeChecks ?? []).some(
      (c) => !c.passed && /protected|maintainer|permission|allowed to merge/i.test(`${c.label} ${c.detail ?? ''}`),
    );
    items.push({
      id: 'gl-branch-role',
      label: 'Allowed role on protected target branch (Developer/Maintainer)',
      status:
        protectedBlock || input.hasWriteAccess === false
          ? 'missing'
          : input.hasWriteAccess === true
            ? 'present'
            : 'unverified',
      requiredFor: 'Merging into a protected target branch on GitLab',
      remediation: 'Ask a project Maintainer to merge or grant your role merge permission under Repository → Protected branches.',
    });
  } else if (provider === 'bitbucket') {
    const hasPrWrite = scopes.has('pullrequest:write') || scopes.has('pullrequest');
    const hasRepoWrite = scopes.has('repository:write') || scopes.has('repository');
    items.push({
      id: 'bb-pr-write',
      label: 'Bitbucket Cloud `pullrequest:write` permission',
      status: scopesKnown ? (hasPrWrite ? 'present' : 'missing') : forbidden ? 'missing' : 'unverified',
      requiredFor: 'Opening, approving, commenting, declining, and merging PRs',
      remediation: 'Bitbucket Personal settings → App passwords / API tokens: enable Pull requests: Write.',
    });
    items.push({
      id: 'bb-repo-write',
      label: 'Bitbucket Cloud `repository:write` permission',
      status:
        input.hasWriteAccess === false
          ? 'missing'
          : scopesKnown
            ? hasRepoWrite
              ? 'present'
              : 'missing'
            : input.hasWriteAccess === true
              ? 'present'
              : 'unverified',
      requiredFor: 'Pushing source branches and closing branches on merge',
      remediation: 'Enable Repositories: Write on your Bitbucket token and confirm write access to the workspace repo.',
    });
  } else {
    items.push({
      id: 'forge-unsupported',
      label: 'Supported git forge connection',
      status: 'missing',
      requiredFor: 'Submitting pull request actions through Otto',
      remediation: 'Bind a supported GitHub, GitLab, or Bitbucket Cloud account in Settings → Git Accounts.',
    });
  }

  const verifiedCount = items.filter((i) => i.status === 'present').length;
  const unverifiedCount = items.filter((i) => i.status === 'unverified').length;
  const missingCount = items.filter((i) => i.status === 'missing').length;
  const overallStatus: SubmissionPermissionChecklist['overallStatus'] = workspaceRoleDenied
    ? 'workspace_denied'
    : missingCount > 0
      ? 'missing'
      : unverifiedCount > 0
        ? 'unverified'
        : 'verified';
  const canSubmit = missingCount === 0;
  const summary = workspaceRoleDenied
    ? 'Local Otto workspace Editor role is required (forge token scopes were not rejected).'
    : missingCount > 0
      ? `${plural(missingCount, 'missing submission permission')} on ${provider}.`
      : unverifiedCount > 0
        ? `${plural(unverifiedCount, 'permission')} on ${provider} not yet verified.`
        : `Submission permissions verified for ${provider}.`;

  return {
    provider,
    revisionPin: pin,
    items,
    verifiedCount,
    unverifiedCount,
    missingCount,
    workspaceRoleDenied,
    overallStatus,
    canSubmit,
    summary,
  };
}

// ── OT-14.24: Mark review requests unavailable on the selected forge ────────

export interface ForgeReviewCapabilities {
  provider: string;
  revisionPin: RevisionPin;
  reviewRequestsAvailable: boolean;
  teamReviewRequestsAvailable: boolean;
  listRequestedReviewsAvailable: boolean;
  withdrawChangesAvailable: boolean;
  reactionsAvailable: boolean;
  unavailableReason: string | null;
  fallbackGuidance: string | null;
}

export function getForgeReviewCapabilities(input: {
  provider: string | null | undefined;
  forge?: string | null;
  remoteUrl?: string | null;
  gitlabApiBaseUrl?: string | null;
  headSha?: string | null;
  readOnlyToken?: boolean;
  archivedRepo?: boolean;
}): ForgeReviewCapabilities {
  const provider = (input.provider ?? input.forge ?? 'unrecognized').toLowerCase();
  const pin = createRevisionPin(input.headSha);
  const remote = (input.remoteUrl ?? '').toLowerCase();

  if (input.archivedRepo) {
    return {
      provider,
      revisionPin: pin,
      reviewRequestsAvailable: false,
      teamReviewRequestsAvailable: false,
      listRequestedReviewsAvailable: true,
      withdrawChangesAvailable: false,
      reactionsAvailable: false,
      unavailableReason: 'Review requests are unavailable because this repository is archived (read-only).',
      fallbackGuidance: 'Unarchive the repository on the forge before requesting reviews.',
    };
  }

  if (input.readOnlyToken) {
    return {
      provider,
      revisionPin: pin,
      reviewRequestsAvailable: false,
      teamReviewRequestsAvailable: false,
      listRequestedReviewsAvailable: true,
      withdrawChangesAvailable: false,
      reactionsAvailable: false,
      unavailableReason: 'Review requests are unavailable because the bound git account token is read-only.',
      fallbackGuidance: 'Update the account token with write scope in Settings → Git Accounts.',
    };
  }

  if (provider === 'github') {
    const isEnterprise =
      remote !== '' && remote.includes('github') && !remote.includes('github.com');
    if (isEnterprise) {
      return {
        provider: 'github-enterprise',
        revisionPin: pin,
        reviewRequestsAvailable: false,
        teamReviewRequestsAvailable: false,
        listRequestedReviewsAvailable: false,
        withdrawChangesAvailable: false,
        reactionsAvailable: false,
        unavailableReason: 'Review requests aren’t available for GitHub Enterprise remotes in Otto (only github.com is supported).',
        fallbackGuidance: 'Manage reviewer requests directly in your GitHub Enterprise web UI.',
      };
    }
    return {
      provider: 'github',
      revisionPin: pin,
      reviewRequestsAvailable: true,
      teamReviewRequestsAvailable: true,
      listRequestedReviewsAvailable: true,
      withdrawChangesAvailable: true,
      reactionsAvailable: true,
      unavailableReason: null,
      fallbackGuidance: null,
    };
  }

  if (provider === 'gitlab') {
    const isSelfHostedMissingBase =
      remote !== '' &&
      remote.includes('gitlab') &&
      !remote.includes('gitlab.com') &&
      !(input.gitlabApiBaseUrl && input.gitlabApiBaseUrl.trim());
    if (isSelfHostedMissingBase) {
      return {
        provider: 'gitlab-self-hosted',
        revisionPin: pin,
        reviewRequestsAvailable: false,
        teamReviewRequestsAvailable: false,
        listRequestedReviewsAvailable: false,
        withdrawChangesAvailable: false,
        reactionsAvailable: false,
        unavailableReason: 'Review requests are unavailable until this self-hosted GitLab account’s API base URL is configured.',
        fallbackGuidance: 'Set the API base URL in Settings → Git Accounts.',
      };
    }
    return {
      provider: 'gitlab',
      revisionPin: pin,
      reviewRequestsAvailable: true,
      teamReviewRequestsAvailable: false,
      listRequestedReviewsAvailable: true,
      withdrawChangesAvailable: false,
      reactionsAvailable: true,
      unavailableReason: null,
      fallbackGuidance: 'GitLab does not support team-alias review requests or withdrawing change requests via this API.',
    };
  }

  if (provider === 'bitbucket') {
    return {
      provider: 'bitbucket',
      revisionPin: pin,
      reviewRequestsAvailable: true,
      teamReviewRequestsAvailable: false,
      listRequestedReviewsAvailable: true,
      withdrawChangesAvailable: true,
      reactionsAvailable: false,
      unavailableReason: null,
      fallbackGuidance: 'Bitbucket Cloud supports individual reviewers (team aliases and comment reactions aren’t available).',
    };
  }

  return {
    provider,
    revisionPin: pin,
    reviewRequestsAvailable: false,
    teamReviewRequestsAvailable: false,
    listRequestedReviewsAvailable: false,
    withdrawChangesAvailable: false,
    reactionsAvailable: false,
    unavailableReason: `Review requests aren’t available on the selected forge (${provider || 'unrecognized'}).`,
    fallbackGuidance: 'Open the remote repository in your browser to manage pull request reviewers.',
  };
}
