// Wire types for docs/contracts/phone-operations.md. The phonePair helpers use
// camelCase client state. The daemon serializes these payloads in snake_case.
import type {
  SimAppearance, SimDeviceCapabilities, SimFormFactor, SimOrientation, SimPlatform,
  SimScreenshotFormat,
} from './simulators';

export interface PhoneMachineIdentity {
  machine_id: string;
  origin: string;
  fingerprint?: string;
  label?: string;
}

export interface PhoneExpectedHeaders {
  'X-Otto-Expected-Machine'?: string;
  'X-Otto-Expected-Origin'?: string;
  'X-Otto-Expected-Fingerprint'?: string;
}

export interface PhoneReachabilityQuery {
  peer?: string;
  offline_for_secs?: number;
  error?: string;
}

export interface PhoneReachability {
  kind: 'online' | 'likely_asleep' | 'unreachable' | 'tailscale_offline' | 'unknown';
  distinguishable: boolean;
  title: string;
  explanation: string;
  remediation: string;
  machine_name?: string;
  last_seen_at?: string;
  offline_for_secs?: number;
}

export interface PhoneHostnameChangeQuery {
  previous_origin?: string;
}

export interface PhoneHostnameChangeGuide {
  changed: boolean;
  previous_origin: string;
  current_origin: string;
  previous_host: string;
  current_host: string;
  requires_repairing: boolean;
  summary: string;
  steps: { step: number; title: string; detail: string }[];
}

export interface PhoneVerifiedConnection {
  device_id: string;
  verified_at_epoch: number;
  peer_ip: string | null;
  transport: string;
  machine_id: string;
  machine_name: string;
  origin: string;
}

export type PhoneVerifiedConnections = Record<string, PhoneVerifiedConnection>;

export interface PhoneAffectedSession {
  id: string;
  kind: string;
  title: string;
  workspace_id: string | null;
}

export interface PhoneRevokePreview {
  device_id: string;
  device_name: string;
  recently_active: boolean;
  active_sessions: PhoneAffectedSession[];
  pending_handoffs: PhoneAffectedSession[];
  total_affected: number;
  summary: string;
}

export interface PhoneDiagnosticReq {
  origin: string;
  machine_id?: string | null;
  status: string;
  latency_ms?: number | null;
  last_error?: string | null;
  reconnect_count?: number;
}

export interface PhoneDiagnostic extends Required<PhoneDiagnosticReq> {
  checked_at_epoch: number;
}

export interface PhonePairDiagnosisReq {
  phase: string;
  http_status?: number | null;
  code_valid?: boolean;
  has_poll_secret?: boolean;
  detail?: string | null;
  remaining_secs?: number | null;
  estimated_setup_secs?: number | null;
}

export interface PhonePairDiagnosisResp {
  diagnosis: {
    stage: 'tailnet_reachability' | 'code_format' | 'claim_code' | 'mac_approval' | 'token_collection';
    stage_number: number;
    stage_label: string;
    cause: string;
    recovery: string;
    preserves_pending_state: boolean;
  };
  expiry_forecast?: {
    remaining_secs: number;
    estimated_setup_secs: number;
    at_risk: boolean;
    expired: boolean;
    severity: 'expired' | 'high' | 'warn' | 'ok';
    warning: string | null;
  };
}

export interface PhoneHandoffBinding {
  machine_id: string;
  workspace_id: string;
  entity_kind: 'session' | 'thread' | 'approval';
  entity_id: string;
  revision: string;
}

export interface PhoneHandoffEntityQuery {
  entity_kind: PhoneHandoffBinding['entity_kind'];
  entity_id: string;
  revision?: string;
}

export interface PhoneCreatePairingReq {
  next?: string | null;
  handoff?: PhoneHandoffBinding | null;
}

export type PhoneApprovePairingReq =
  | { name?: string | null; device_name?: never }
  | { device_name: string | null; name?: never };

export type PhoneHandoffSurface = 'desktop' | 'phone';

export interface PhoneCreateHandoffReq {
  binding: PhoneHandoffBinding;
  prompt_summary?: string | null;
  desktop_draft?: string | null;
}

export interface PhoneSaveDraftReq {
  surface?: PhoneHandoffSurface | null;
  text: string;
  base_revision: string;
}

export interface PhoneAnswerReq {
  surface?: PhoneHandoffSurface | null;
  text: string;
  expected_revision: string;
  idempotency_key: string;
}

export interface PhoneHandoffDraft {
  surface: PhoneHandoffSurface;
  text: string;
  base_revision: string;
  updated_at_ms: number;
  device_id?: string;
}

export interface PhoneHandoffSnapshot {
  handoff_id: string;
  binding: PhoneHandoffBinding;
  route: string;
  prompt_summary?: string;
  desktop_draft?: PhoneHandoffDraft;
  phone_draft?: PhoneHandoffDraft;
  merged_draft: string;
  has_divergent_drafts: boolean;
  accepted_answer?: {
    answer_id: string;
    text: string;
    surface: PhoneHandoffSurface;
    revision: string;
    accepted_at_ms: number;
    idempotency_key: string;
  };
  expires_at_ms: number;
}

export interface PhoneAnswerOutcome {
  snapshot: PhoneHandoffSnapshot;
  idempotent_replay: boolean;
}

export type PhoneTriageMode = 'compact' | 'full';

export interface PhoneTriageQuery {
  mode?: PhoneTriageMode;
  budget?: number;
  include_history?: boolean;
}

export interface PhoneTriageEvidence {
  kind: string;
  title: string;
  summary: string;
  excerpt: string;
  byte_len: number;
  full_bytes: number;
  truncated: boolean;
}

export interface PhoneTriageDecision {
  id: string;
  title: string;
  prompt: string;
  machine_id: string;
  workspace_id: string;
  entity_kind: string;
  entity_id: string;
  revision: string;
  required_evidence: PhoneTriageEvidence[];
}

export interface PhoneTriageHistory {
  id: string;
  summary: string;
  body: string;
}

export interface PhonePackTriageReq {
  mode?: PhoneTriageMode | null;
  budget_bytes?: number | null;
  include_history?: boolean;
  decisions?: (Omit<PhoneTriageDecision, 'required_evidence'> & {
    required_evidence?: PhoneTriageEvidence[];
  })[];
  history?: (Omit<PhoneTriageHistory, 'body'> & { body?: string })[];
}

export interface PhoneTriageBundle {
  mode: PhoneTriageMode;
  budget_bytes: number;
  transferred_bytes: number;
  remaining_budget_bytes: number;
  decisions: PhoneTriageDecision[];
  history: PhoneTriageHistory[];
  deferred_decisions_count: number;
  deferred_history_count: number;
  deferred_bytes: number;
  can_load_full_details: boolean;
}

export type PhoneScrollbackMode = 'low_data' | 'standard';

export interface PhoneTrimScrollbackReq {
  lines: string[];
  mode?: PhoneScrollbackMode;
  max_lines?: number | null;
  max_bytes?: number | null;
}

export interface PhoneTrimmedScrollback {
  mode: PhoneScrollbackMode;
  lines: string[];
  total_lines: number;
  omitted_lines: number;
  transferred_bytes: number;
  full_bytes: number;
  saved_bytes: number;
  can_load_older: boolean;
}

export interface PhoneApprovalExcerptReq {
  diff: string;
  max_bytes?: number | null;
  max_lines?: number | null;
}

export interface PhoneApprovalExcerpt {
  files: { path: string; additions: number; deletions: number }[];
  total_additions: number;
  total_deletions: number;
  excerpt: string;
  shown_lines: number;
  omitted_lines: number;
  byte_len: number;
  full_bytes: number;
  truncated: boolean;
}

export interface PhoneDesktopOpenReq {
  machine_id: string;
  workspace_id: string;
  route: string;
  file_path?: string | null;
  line?: number | null;
  anchor?: string | null;
  idempotency_key: string;
}

export interface PhoneDesktopOpenReceipt {
  request_id: string;
  idempotent_replay: boolean;
  machine_id: string;
  workspace_id: string;
  route: string;
  file_path?: string;
  line?: number;
  anchor?: string;
  desktop_url: string;
  queued_at_epoch: number;
  consumed: boolean;
  consumed_at_epoch?: number;
}

export interface PhoneCreateUploadReq {
  file_name: string;
  total_bytes: number;
  chunk_size?: number;
}

export interface PhoneUploadChunkReq {
  offset: number;
  chunk_bytes: number;
}

export interface PhoneResumeUploadReq {
  network_switched?: boolean;
}

/** Only progress metadata crosses the wire. */
export interface PhonePendingUpload {
  upload_id: string;
  owner_id: string;
  machine_id: string;
  file_name: string;
  total_bytes: number;
  uploaded_bytes: number;
  chunk_size: number;
  status: 'pending' | 'uploading' | 'paused_network_switch' | 'completed';
  network_switches: number;
  last_acked_chunk: number;
  updated_at_epoch: number;
}

export interface PhoneNotificationPolicy {
  hide_prompt_text: boolean;
  show_machine_name: boolean;
}

export interface PhoneNotificationPolicyResp {
  policy: PhoneNotificationPolicy;
  sample_preview: { title: string; body: string; redacted: boolean };
}

// Simulator review evidence and fixture replay.

export interface SimRedaction {
  field: string;
  mask_kind: string;
  reason: string;
}

/** Describes a region only. The returned image still contains the original pixels. */
export interface SimMaskRegion {
  x: number;
  y: number;
  width: number;
  height: number;
  label: string;
  reason: string;
}

interface SimFixtureOptions {
  fixture_version?: string | null;
  app_version?: string | null;
  locale?: string | null;
  deterministic_seed?: number | null;
  format?: SimScreenshotFormat;
  masked_regions?: SimMaskRegion[];
}

export interface SimEvidenceCaptureReq extends SimFixtureOptions {
  fixture_id?: string | null;
  url?: string | null;
  auto_forward_localhost?: boolean | null;
  include_image_b64?: boolean;
}

export interface SimEvidenceDeviceProfile {
  device_id: string;
  platform: SimPlatform;
  name: string;
  os_version: string;
  api_level?: number;
  device_type?: string;
  form_factor: SimFormFactor;
  orientation: SimOrientation;
  appearance?: SimAppearance;
  is_physical: boolean;
}

export interface SimEvidenceViewport {
  width: number;
  height: number;
  scale?: number;
  dpi?: number;
  orientation: SimOrientation;
}

export interface SimReproducibilityMeta {
  deterministic_seed?: number;
  locale?: string;
  orientation: SimOrientation;
  appearance?: SimAppearance;
  platform: SimPlatform;
  capabilities_snapshot: SimDeviceCapabilities;
}

interface SimEvidenceMetadata {
  evidence_id: string;
  surface: 'simulator';
  fixture_version?: string;
  app_version?: string;
  device_profile: SimEvidenceDeviceProfile;
  viewport: SimEvidenceViewport;
  captured_at: string;
  masked: boolean;
  redactions: SimRedaction[];
  masked_regions: SimMaskRegion[];
  reproducibility: SimReproducibilityMeta;
}

export interface SimEvidenceCapture extends SimEvidenceMetadata {
  fixture_id?: string;
  url?: string;
  effective_url?: string;
  forwarded_ports: number[];
  image_mime: string;
  image_sha256: string;
  image_bytes_len: number;
  image_b64?: string;
}

export type SimReplayStepKind =
  | { action: 'open_url'; url: string; auto_forward_localhost?: boolean | null }
  | { action: 'tap'; x: number; y: number; normalized?: boolean }
  | {
      action: 'swipe';
      x1: number; y1: number; x2: number; y2: number;
      duration_ms?: number | null;
      normalized?: boolean;
    }
  | { action: 'input_text'; field: string; text: string; sensitive?: boolean }
  | { action: 'key_event'; key: string }
  | { action: 'capture_screen'; expected_sha256?: string | null }
  | { action: 'hover' | 'right_click' | 'file_upload'; selector?: string | null }
  | { action: 'keyboard_shortcut'; keys: string };

export type SimReplayStepReq = SimReplayStepKind & {
  name: string;
  expected_state?: string | null;
  capture_screenshot?: boolean;
};

export interface SimReplayFixtureReq extends SimFixtureOptions {
  fixture_id: string;
  steps: SimReplayStepReq[];
}

export type SimReplayStepStatus = 'passed' | 'diverged' | 'failed' | 'unsupported';

export interface SimReplayStepOutcome {
  index: number;
  name: string;
  action: SimReplayStepKind['action'];
  status: SimReplayStepStatus;
  unsupported_label?: string;
  unsupported_reason?: string;
  expected_state?: string;
  actual_state?: string;
  screenshot_sha256?: string;
  viewport: SimEvidenceViewport;
  inputs?: Record<string, string>;
  sensitive: boolean;
  redactions?: SimRedaction[];
}

export interface SimReplayResult extends SimEvidenceMetadata {
  fixture_id: string;
  steps: SimReplayStepOutcome[];
  first_divergent_step_index?: number;
  unsupported_count: number;
}

export interface PhonePairReachabilityReq extends PhoneReachabilityQuery {
  pairing_id: string;
  poll_secret: string;
}

export interface PhonePairReachabilityResp {
  tailscale_logged_in: boolean;
  peer_online: boolean;
  in_network_map: boolean;
  last_seen_at?: string;
  offline_for_secs?: number;
  reachability: PhoneReachability;
}
