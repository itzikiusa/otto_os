// Shared evidence and state for GitHub Actions and Jenkins investigations.
import type { JenkinsDiagnoseContext } from '../../lib/api/types';

export type CiProvider = 'github_actions' | 'jenkins';

export type JenkinsDiagnoseContextExt = JenkinsDiagnoseContext;

export interface DiagnoseWorkflowInput {
  readonly name: string;
  readonly value: string;
}

export interface CiEvidenceAnnotation {
  readonly level: 'failure' | 'warning' | 'notice';
  readonly path?: string;
  readonly startLine?: number;
  readonly endLine?: number;
  readonly title?: string;
  readonly message: string;
  readonly rawDetails?: string;
}

/** Immutable evidence packet bound to one failed CI job at its exact revision. */
export interface CiEvidencePacket {
  readonly provider: CiProvider;
  readonly packetDigest: string;
  readonly sourceLabel: string;
  readonly repoOrJob: string;
  readonly runId: string;
  readonly runNumber: number;
  readonly runAttempt?: number;
  readonly jobId: string;
  readonly jobName: string;
  readonly workflowName?: string;
  readonly workflowPath?: string;
  readonly event?: string;
  readonly displayTitle?: string;
  readonly result: string;
  readonly revision: string | null;
  readonly revisionVerified: boolean;
  readonly branch?: string;
  readonly remotes: readonly string[];
  readonly steps: readonly string[];
  readonly failedStep?: string;
  readonly failedCommand?: string;
  readonly logSource: 'step' | 'job' | 'stage' | 'console' | 'pending';
  readonly redactedLogExcerpt: string;
  readonly logLinesDropped: number;
  readonly annotations: readonly CiEvidenceAnnotation[];
  readonly failedTests: readonly string[];
  readonly workflowInputs: readonly DiagnoseWorkflowInput[];
  readonly workflowExcerpt?: string;
  readonly workflowFileIncluded: boolean;
  readonly workflowTruncated: boolean;
  readonly redactedCount: number;
  readonly url?: string;
}

export type InvestigationStage = 'read_only' | 'repro_approved' | 'draft_verified';

export interface TestRunEvidence {
  readonly status: 'failed' | 'passed' | 'unknown';
  readonly exitCode?: number;
  readonly output: string;
}

export interface SessionCommandExecutionRecord {
  readonly id?: string;
  readonly ordinal?: number;
  readonly command: string;
  readonly cwd?: string;
  readonly revision?: string;
  readonly exitCode?: number;
  readonly status?: string;
  readonly output?: string;
  readonly startedAt?: string | null;
  readonly completedAt?: string | null;
}

export interface VerificationExecutionProof {
  /** Actual command execution records observed in the session after Stage 2 approval. */
  readonly executions?: readonly SessionCommandExecutionRecord[];
  /** Verified HEAD SHA observed in the approved worktree (if separately probed). */
  readonly observedWorktreeHead?: string;
}

export interface BeforeAfterVerification {
  readonly before: TestRunEvidence;
  readonly after: TestRunEvidence;
  readonly draftPrTitle?: string;
  readonly draftPrSummary?: string;
  /** Strictly false — PR publication requires explicit human action outside the agent. */
  readonly prPublished: false;
  /** True only when actual executed before (non-zero exit) & after (exit 0) evidence is verified for this packet. */
  readonly executionVerified: boolean;
  readonly beforeExecutionId?: string;
  readonly afterExecutionId?: string;
  readonly worktreePath?: string;
  readonly observedRevision?: string;
  readonly observedPacketDigest?: string;
  readonly unverifiedReason?: string;
}

export interface IsolatedWorktreeProof {
  readonly kind: 'detached_worktree';
  readonly revision: string;
  readonly repoName: string;
  readonly worktreePath?: string;
  readonly headSha?: string;
  readonly mainCheckoutPath?: string;
  readonly mainCheckoutUntouched: true;
  readonly verified: boolean;
}

export interface CiInvestigationState {
  readonly packet: Readonly<CiEvidencePacket>;
  readonly stage: InvestigationStage;
  readonly sessionId: string | null;
  readonly prPolicy: 'unpublished_draft_only';
  readonly prPublished: false;
  readonly reproApprovedAt?: number;
  readonly reproCommand?: string;
  readonly isolation?: IsolatedWorktreeProof;
  readonly verification?: BeforeAfterVerification;
}
