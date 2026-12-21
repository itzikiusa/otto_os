import type { Id } from './core';
import type { BrandDoc, BrandPropagationPlan } from './design-assist';
import type { Media3dOutputFormat, Media3dPipelineStage } from './media';

// Brand kits

export interface SetBrandExceptionReq {
  tokens?: string[];
  override_values?: Record<string, string>;
  reason: string;
}

export interface BrandPropagateReq {
  content?: BrandDoc | string | null;
  apply?: boolean;
  commit_message?: string | null;
  artifact_ids?: Id[] | null;
}

interface PropagatedArtifact {
  artifact_id: Id;
  version_id: Id;
  version_seq: number;
  status: string;
  requires_approval: boolean;
  propagated_tokens: string[];
  preserved_overrides: string[];
}

export interface BrandPropagateResp {
  applied: boolean;
  kit_id: Id;
  plan: BrandPropagationPlan;
  updated_artifacts: PropagatedArtifact[];
  preserved_exceptions: Id[];
  skipped_pinned: Id[];
}

// Approved baselines and comparisons

interface ElementBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface TrackedElement {
  id: string;
  kind: string;
  label?: string;
  role?: string;
  bounds?: ElementBounds;
  tokens?: Record<string, string>;
  dynamic_approved: boolean;
  visible: boolean;
}

interface ViewportSnapshot {
  name: string;
  width: number;
  height: number;
  visual_hash?: string;
  tokens?: Record<string, string>;
  elements: TrackedElement[];
}

interface DynamicRegionRule {
  target_id?: string;
  id_prefix?: string;
  role?: string;
  ignore_text: boolean;
  ignore_bounds: boolean;
  ignore_visual_hash: boolean;
  reason: string;
  approved_by?: string;
}

type SnapshotInput = Omit<ViewportSnapshot, 'elements'> & {
  elements?: (Omit<TrackedElement, 'visible' | 'dynamic_approved'> & {
    visible?: boolean;
    dynamic_approved?: boolean;
  })[];
};

type RuleInput = Pick<DynamicRegionRule, 'reason'> & Partial<DynamicRegionRule>;

export interface CaptureBaselineReq {
  viewports?: SnapshotInput[];
  dynamic_rules?: RuleInput[];
}

interface DeviationPolicy {
  position_tolerance_px: number;
  dimension_tolerance_px: number;
  dimension_tolerance_pct: number;
  require_all_actions: boolean;
  flag_visual_hash_drift: boolean;
}

export interface CompareTraceReq {
  implementation_ref: string;
  implementation_artifact_id?: Id | null;
  viewports: SnapshotInput[];
  policy?: DeviationPolicy | null;
  extra_dynamic_rules?: RuleInput[];
}

export interface DesignBaseline {
  artifact_id: Id;
  approved_version_id: Id;
  approved_seq: number;
  content_sha256: string;
  baseline_sha256: string;
  captured_at: string;
  viewports: ViewportSnapshot[];
  dynamic_rules: DynamicRegionRule[];
}

interface ViewportDeviationSummary {
  viewport: string;
  width: number;
  height: number;
  passed: boolean;
  material_deviations: number;
  missing_actions: number;
  ignored_dynamic_changes: number;
}

type DeviationKind =
  | 'missing_action'
  | 'missing_viewport'
  | 'missing_element'
  | 'token_drift'
  | 'layout_shift'
  | 'dimension_drift'
  | 'visual_hash_drift'
  | 'label_drift';

type DeviationSeverity = 'critical' | 'major' | 'minor' | 'info';

interface Deviation {
  viewport: string;
  kind: DeviationKind;
  severity: DeviationSeverity;
  element_id?: string;
  message: string;
  expected?: string;
  actual?: string;
}

interface IgnoredDynamicChange {
  viewport: string;
  element_id?: string;
  aspect: string;
  reason: string;
}

export interface DeviationReport {
  artifact_id: Id;
  approved_version_id: Id;
  approved_seq: number;
  baseline_sha256: string;
  implementation_ref: string;
  compared_at: string;
  has_material_deviations: boolean;
  status: 'pass' | 'deviations_detected';
  viewport_results: ViewportDeviationSummary[];
  deviations: Deviation[];
  ignored_dynamic: IgnoredDynamicChange[];
}

export interface DesignTraceState {
  baseline?: DesignBaseline;
  latest_report?: DeviationReport;
  reports: DeviationReport[];
}

// Browser and simulator evidence

type EvidenceSurface = 'browser' | 'simulator';

interface EvidenceDeviceProfile {
  platform: string;
  name: string;
  os_version?: string;
  runtime?: string;
  appearance?: string;
}

interface EvidenceViewport {
  width: number;
  height: number;
  scale?: number;
  orientation?: string;
}

interface EvidenceRedaction {
  field: string;
  mask_kind: string;
  reason: string;
}

interface EvidenceMaskRegion {
  x: number;
  y: number;
  width: number;
  height: number;
  label: string;
  reason: string;
}

type EvidenceStepStatus = 'passed' | 'diverged' | 'failed' | 'unsupported';

interface EvidenceStepRecord {
  index: number;
  name: string;
  action: string;
  status: EvidenceStepStatus;
  unsupported_label?: string;
  unsupported_reason?: string;
  expected_state?: string;
  actual_state?: string;
  screenshot_sha256?: string;
  viewport?: EvidenceViewport;
  inputs?: Record<string, string>;
  sensitive: boolean;
  redactions?: EvidenceRedaction[];
}

export interface AttachEvidenceReq {
  version_id?: string | null;
  surface: EvidenceSurface;
  fixture_id: string;
  fixture_version?: string | null;
  device_profile: EvidenceDeviceProfile;
  viewport: EvidenceViewport;
  url?: string | null;
  image_b64?: string | null;
  image_sha256?: string | null;
  image_mime?: string | null;
  captured_at?: string | null;
  masked?: boolean;
  redactions?: EvidenceRedaction[];
  masked_regions?: EvidenceMaskRegion[];
  reproducibility?: unknown;
  steps?: (Omit<EvidenceStepRecord, 'sensitive'> & { sensitive?: boolean })[];
}

export interface ListEvidenceQuery {
  fixture_id?: string;
  version_id?: string;
  surface?: EvidenceSurface;
}

export interface ReviewEvidenceRecord {
  id: Id;
  artifact_id: Id;
  version_id: Id;
  version_seq: number;
  surface: EvidenceSurface;
  fixture_id: string;
  fixture_version?: string;
  device_profile: EvidenceDeviceProfile;
  viewport: EvidenceViewport;
  url?: string;
  image_sha256?: string;
  image_mime?: string;
  image_bytes_len?: number;
  captured_at: string;
  masked: boolean;
  redactions: EvidenceRedaction[];
  masked_regions: EvidenceMaskRegion[];
  reproducibility: unknown;
  steps: EvidenceStepRecord[];
  created_by: Id;
}

export interface CompareEvidenceReq {
  browser_evidence_id: Id;
  simulator_evidence_id: Id;
}

interface DivergentStep {
  step_index: number;
  step_name: string;
  action: string;
  artifact_version_id: Id;
  artifact_version_seq: number;
  browser_status: EvidenceStepStatus;
  simulator_status: EvidenceStepStatus;
  reason: string;
  browser_viewport: EvidenceViewport;
  simulator_viewport: EvidenceViewport;
  browser_evidence_sha256?: string;
  simulator_evidence_sha256?: string;
  masked: boolean;
  redactions: EvidenceRedaction[];
}

interface UnsupportedInteraction {
  surface: EvidenceSurface;
  step_index: number;
  step_name: string;
  action: string;
  label: string;
  reason: string;
}

export interface ReplayComparisonReport {
  artifact_id: Id;
  fixture_id: string;
  browser_evidence_id: Id;
  simulator_evidence_id: Id;
  version_id: Id;
  version_seq: number;
  browser_viewport: EvidenceViewport;
  simulator_viewport: EvidenceViewport;
  matched: boolean;
  first_divergent_step?: DivergentStep;
  unsupported_interactions: UnsupportedInteraction[];
  masked: boolean;
  total_redactions: number;
  compared_at: string;
}

// 3D job recovery

export interface StageCheckpoint {
  stage: Media3dPipelineStage;
  input_hash: string;
  output_sha256: string;
  output_bytes_len: number;
  output_format: Media3dOutputFormat;
  artifact_id?: Id;
  version_id?: Id;
  cache_file?: string;
  provider_job_id?: string;
  manifest?: unknown;
  verified_at: string;
}

export interface JobCheckpointLedger {
  job_id: Id;
  workspace_id: Id;
  provider_id: Id;
  initial_stages: Media3dPipelineStage[];
  provider_job_id?: string;
  stages: Record<string, StageCheckpoint>;
  resumed_from_job_id: Id | null;
  reused_stages: Media3dPipelineStage[];
  updated_at: string;
}

export interface ReconcileProviderJobReq {
  provider_job_id: string;
  stage?: Media3dPipelineStage | null;
  output_format?: Media3dOutputFormat | null;
  output_b64?: string | null;
  artifact_id?: Id | null;
  version_id?: Id | null;
  manifest?: unknown;
}

export interface ResumeMedia3dJobReq {
  provider_job_id?: string | null;
  prompt?: string | null;
  poly_budget?: number | null;
  seed?: number | null;
  params?: Record<string, unknown> | null;
  then_stages?: Exclude<Media3dPipelineStage, 'generate'>[] | null;
  export_relative_path?: string | null;
  auto_save_artifact?: boolean | null;
}
