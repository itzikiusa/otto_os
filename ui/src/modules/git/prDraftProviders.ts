import { renderMarkdownSections } from './prDraftSections.ts';
import type { FileDiff } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import { lsGet, lsSet } from '../../lib/storage.ts';
import {
  buildOmissionLedger,
  isGeneratedDiffPath,
  omittedReasonLabel,
  type LargePrManifest,
} from './prLargeDiffLoader.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  shortRevision,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

// ── OT-14.27: User-selected drafting provider to summarize a large PR & list omitted files ─

export const PR_DRAFTING_PROVIDER_KEY = 'otto_pr_drafting_provider_v1';

export type DraftingProviderId = 'claude' | 'codex' | 'copilot' | 'local-heuristic';

export interface DraftingProviderSpec {
  id: DraftingProviderId;
  label: string;
  maxFilesInContext: number;
  maxPatchLinesBudget: number;
  note: string;
}

export const DRAFTING_PROVIDERS: readonly DraftingProviderSpec[] = [
  {
    id: 'claude',
    label: 'Claude',
    maxFilesInContext: 60,
    maxPatchLinesBudget: 12_000,
    note: 'Long-context narrative summary with structured change groups',
  },
  {
    id: 'codex',
    label: 'Codex',
    maxFilesInContext: 45,
    maxPatchLinesBudget: 9_000,
    note: 'Code-focused summary prioritizing API and contract diffs',
  },
  {
    id: 'copilot',
    label: 'GitHub Copilot',
    maxFilesInContext: 30,
    maxPatchLinesBudget: 6_000,
    note: 'Concise PR summary aligned to GitHub templates',
  },
  {
    id: 'local-heuristic',
    label: 'Local summary (offline)',
    maxFilesInContext: 100,
    maxPatchLinesBudget: 25_000,
    note: 'Deterministic local file & omission summary with zero external calls',
  },
];

export function loadSelectedDraftingProvider(): DraftingProviderId {
  const raw = lsGet(PR_DRAFTING_PROVIDER_KEY);
  return DRAFTING_PROVIDERS.some((p) => p.id === raw) ? (raw as DraftingProviderId) : 'claude';
}

export function saveSelectedDraftingProvider(id: DraftingProviderId): void {
  lsSet(PR_DRAFTING_PROVIDER_KEY, id);
}

export function getDraftingProviderSpec(id: DraftingProviderId): DraftingProviderSpec {
  return DRAFTING_PROVIDERS.find((p) => p.id === id) ?? DRAFTING_PROVIDERS[0];
}

export type SummaryOmissionReason =
  | 'budget_exceeded'
  | 'provider_truncation'
  | 'generated_file'
  | 'binary_file'
  | 'patch_byte_cap';

export interface SummaryOmittedFile {
  path: string;
  reason: SummaryOmissionReason;
  detail: string;
}

export interface LargePrDraftSummary {
  provider: DraftingProviderSpec;
  revisionPin: RevisionPin;
  reportedTotalFiles: number;
  includedFiles: string[];
  omittedFiles: SummaryOmittedFile[];
  unlistedTruncatedCount: number;
  /** True when the narrative came from an actual provider run (or explicit offline local-heuristic selection). */
  generatedByProvider: boolean;
  markdown: string;
  headline: string;
}

/**
 * Build a revision-pinned summary of a large PR using the user's selected
 * drafting provider budget, explicitly accounting for every omitted file
 * (generated, binary, byte-cap, budget overflow, and unlisted provider truncation).
 */
export function summarizeLargePrForProvider(input: {
  providerId: DraftingProviderId;
  manifest: LargePrManifest;
  prTitle: string;
  sourceBranch: string;
  targetBranch: string;
  /** Optional provider-generated prose for the included files. */
  providerNarrative?: string | null;
  /** Optional custom budget override for testing / tight limits. */
  maxFilesOverride?: number;
  maxLinesOverride?: number;
}): LargePrDraftSummary {
  const provider = getDraftingProviderSpec(input.providerId);
  const maxFiles = Math.max(1, input.maxFilesOverride ?? provider.maxFilesInContext);
  const maxLines = Math.max(10, input.maxLinesOverride ?? provider.maxPatchLinesBudget);
  const pin = createRevisionPin(input.manifest.expectedHeadSha, input.manifest.expectedBaseSha);

  const ledger = buildOmissionLedger(input.manifest, new Set<string>());
  const includedFiles: string[] = [];
  const omittedFiles: SummaryOmittedFile[] = [];
  const explicitOmitted = new Set<string>();

  for (const e of input.manifest.omittedPaths ?? []) {
    if (!e.path || explicitOmitted.has(e.path)) continue;
    explicitOmitted.add(e.path);
    const reason: SummaryOmissionReason =
      e.reason === 'file_limit_cap' ? 'budget_exceeded' : e.reason;
    omittedFiles.push({
      path: e.path,
      reason,
      detail: e.detail ?? omittedReasonLabel(e.reason),
    });
  }

  let linesUsed = 0;
  // Prioritize non-generated, non-binary source files first.
  const candidates: FileDiff[] = [];
  for (const f of input.manifest.files) {
    if (explicitOmitted.has(f.path)) continue;
    if (f.is_binary) {
      omittedFiles.push({ path: f.path, reason: 'binary_file', detail: 'Binary file omitted from text summary' });
      continue;
    }
    if (f.too_large) {
      omittedFiles.push({ path: f.path, reason: 'patch_byte_cap', detail: 'Exceeded per-file patch size cap' });
      continue;
    }
    if (isGeneratedDiffPath(f.path)) {
      omittedFiles.push({ path: f.path, reason: 'generated_file', detail: 'Generated artifact omitted from narrative summary' });
      continue;
    }
    candidates.push(f);
  }

  for (const f of candidates) {
    const fileLines = Math.max(1, (f.added ?? 0) + (f.deleted ?? 0));
    if (includedFiles.length >= maxFiles || linesUsed + fileLines > maxLines) {
      omittedFiles.push({
        path: f.path,
        reason: 'budget_exceeded',
        detail: `Omitted by ${provider.label} context budget (${maxFiles} files / ${maxLines} lines)`,
      });
      continue;
    }
    includedFiles.push(f.path);
    linesUsed += fileLines;
  }

  const unlisted = ledger.providerTruncatedUnlistedCount;
  const totalOmitted = omittedFiles.length + unlisted;
  const headShort = shortRevision(pin.expectedHeadSha);

  // Preserve ALL known omitted paths completely (no 50-item truncation — OT-14.27).
  const omittedLines: string[] = [];
  for (const item of omittedFiles) {
    omittedLines.push(`- \`${item.path}\` — ${item.detail}`);
  }
  if (unlisted > 0) {
    omittedLines.push(`- ${plural(unlisted, 'additional file')} omitted by provider list truncation (paths not returned by forge)`);
  }

  const trimmedNarrative = input.providerNarrative?.trim() || '';
  const generatedByProvider = trimmedNarrative !== '' || input.providerId === 'local-heuristic';
  const narrative =
    trimmedNarrative ||
    (input.providerId === 'local-heuristic'
      ? `Summarized ${plural(includedFiles.length, 'file')} for \`${input.sourceBranch}\` → \`${input.targetBranch}\` at \`${headShort}\` using **${provider.label}**.`
      : `Budget preview for **${provider.label}** on \`${input.sourceBranch}\` → \`${input.targetBranch}\` at \`${headShort}\` (${plural(includedFiles.length, 'file')} in scope; run ${provider.label} to generate narrative).`);

  const mdSections: { heading: string; body: string }[] = [
    {
      heading: '## Summary',
      body: generatedByProvider
        ? `${narrative}\n\n_Drafted by ${provider.label} for revision \`${headShort}\` (${includedFiles.length} of ${ledger.reportedTotalFiles} changed files included)._`
        : `${narrative}\n\n_Scope preview for ${provider.label} at revision \`${headShort}\` (${includedFiles.length} of ${ledger.reportedTotalFiles} changed files included; provider has not run yet)._`,
    },
  ];

  if (totalOmitted > 0) {
    mdSections.push({
      heading: `## Omitted files (${totalOmitted})`,
      body: omittedLines.join('\n'),
    });
  }

  return {
    provider,
    revisionPin: pin,
    reportedTotalFiles: ledger.reportedTotalFiles,
    includedFiles,
    omittedFiles,
    unlistedTruncatedCount: unlisted,
    generatedByProvider,
    markdown: renderMarkdownSections(mdSections),
    headline: generatedByProvider
      ? `${provider.label} summarized ${includedFiles.length}/${ledger.reportedTotalFiles} files at ${headShort}${totalOmitted > 0 ? ` (${totalOmitted} omitted)` : ''}`
      : `${provider.label} scope ready: ${includedFiles.length}/${ledger.reportedTotalFiles} files at ${headShort}${totalOmitted > 0 ? ` (${totalOmitted} omitted)` : ''}`,
  };
}

export function verifyLargePrSummaryRevision(
  summary: LargePrDraftSummary,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(
    summary.revisionPin,
    liveHeadSha,
    undefined,
    `applying ${summary.provider.label} summary`,
  );
}
