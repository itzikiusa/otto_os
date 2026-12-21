// Wire types for docs/contracts/creative-actions.md.
// Optional request fields use the daemon defaults. Responses retain explicit nulls.
import type { Id } from './core';
import type { DesignPinnedRef } from './design-assist';
import type { TtsVisemeCue } from './media';

// Canvas scenes

export interface D2PreviewReq {
  proposed_source: string;
  version_seq?: number | null;
}

export interface D2LineChange {
  line_number: number;
  kind: 'added' | 'removed' | 'modified';
  before: string | null;
  after: string | null;
}

export interface D2ChangePreview {
  current_version_seq: number;
  has_changes: boolean;
  added_nodes: string[];
  removed_nodes: string[];
  added_edges: string[];
  removed_edges: string[];
  line_changes: D2LineChange[];
  balanced_braces: boolean;
  warnings: string[];
}

export interface CanvasRegionBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface CanvasNodeGeom extends CanvasRegionBounds {
  id: string;
  label: string;
  manually_positioned: boolean;
}

export type CanvasNodeGeomInput = Omit<CanvasNodeGeom, 'manually_positioned'> & {
  manually_positioned?: boolean;
};

export interface MergeLayoutReq {
  current: CanvasNodeGeomInput[];
  regenerated: CanvasNodeGeomInput[];
  pinned_ids?: string[];
}

export interface PartialRegenMergeResult {
  merged_nodes: CanvasNodeGeom[];
  preserved_ids: string[];
  repositioned_ids: string[];
  added_ids: string[];
  removed_ids: string[];
}

export interface CreateRegionLinkReq {
  version_seq?: number | null;
  discussion_id: string;
  discussion_title?: string;
  region: CanvasRegionBounds;
  node_ids?: string[];
  note?: string;
}

export interface CanvasRegionDiscussionLink {
  link_id: string;
  scene_id: string;
  version_seq: number;
  discussion_id: string;
  discussion_title: string;
  region: CanvasRegionBounds;
  node_ids: string[];
  note: string;
  deep_link_uri: string;
}

export type CanvasRegionLinks = CanvasRegionDiscussionLink[];

// Site Studio export

export interface DesignSitePreflightQuery {
  version?: string;
}

export interface MissingAssetFinding {
  role: string;
  uri: string;
  artifact_id: string;
  title: string;
  policy: string;
  remediation: string;
}

export interface OfflinePreviewPreflight {
  site_version_seq: number | null;
  total_linked_assets: number;
  resolved_assets: number;
  missing_assets: MissingAssetFinding[];
  ready_for_offline: boolean;
  summary: string;
}

export interface DesignSitePreflightResp {
  version_id: Id;
  seq: number;
  pinned: DesignPinnedRef[];
  warnings: string[];
  missing_count: number;
  preflight: OfflinePreviewPreflight;
}

// Design checks

export interface FontCheckReq {
  stacks: [string, string][];
  available_fonts: string[];
  version_seq?: number | null;
}

export interface DesignFontMetrics {
  family: string;
  avg_char_width_em: number;
  x_height_em: number;
  cap_height_em: number;
  ascent_em: number;
  descent_em: number;
  line_height_em: number;
}

export interface FontFallbackFinding {
  role: string;
  declared_stack: string;
  primary_family: string;
  primary_available: boolean;
  resolved_fallback: string;
  primary_metrics: DesignFontMetrics;
  fallback_metrics: DesignFontMetrics;
  width_delta_pct: number;
  x_height_delta_pct: number;
  line_height_delta_pct: number;
  reflow_risk: string;
  css_size_adjust_pct: number;
}

export interface FontFallbackReport {
  version_seq: number | null;
  missing_count: number;
  findings: FontFallbackFinding[];
}

export interface InteractiveStateSpec {
  state: string;
  fg_hex: string;
  bg_hex: string;
  focus_ring_hex?: string | null;
  adjacent_surface_hex?: string | null;
  large_text?: boolean;
}

export interface ContrastCheckReq {
  component: string;
  specs: InteractiveStateSpec[];
  version_seq?: number | null;
}

export interface StateContrastResult {
  state: string;
  text_ratio: number;
  text_level: string;
  text_required: number;
  text_passes: boolean;
  focus_ring_ratio: number | null;
  focus_ring_passes: boolean | null;
  passes: boolean;
  issue: string | null;
}

export interface ComponentContrastReport {
  component: string;
  version_seq: number | null;
  all_states_pass: boolean;
  failing_states: string[];
  states: StateContrastResult[];
}

export interface ColorAuditReq {
  source?: string | null;
  brand_kit_id?: Id | null;
  version?: string | null;
}

export interface HardcodedColorFinding {
  line: number;
  raw_value: string;
  normalized_hex: string;
  classification: string;
  nearest_token: string | null;
  nearest_token_hex: string | null;
  rgb_distance: number | null;
  suggested_replacement: string | null;
}

export interface HardcodedColorAudit {
  brand_name: string;
  version_seq: number | null;
  total_hardcoded: number;
  divergent_count: number;
  findings: HardcodedColorFinding[];
}

export interface ButtonLayoutSpec {
  id: string;
  label: string;
  container_width_px: number;
  padding_inline_px: number;
  icon_width_px: number;
  font_size_px: number;
  allow_wrap?: boolean;
  translations?: Record<string, string>;
}

export interface ButtonClipReq {
  buttons: ButtonLayoutSpec[];
  locales: string[];
  version_seq?: number | null;
}

export interface LocaleButtonClipFinding {
  button_id: string;
  locale: string;
  rtl: boolean;
  translated_label: string;
  estimated_text_width_px: number;
  available_width_px: number;
  overflow_px: number;
  clipped: boolean;
  recommended_min_width_px: number;
}

export interface ButtonClipReport {
  version_seq: number | null;
  clipped_count: number;
  findings: LocaleButtonClipFinding[];
}

export interface ComponentSpecInput {
  component_id: string;
  component_name: string;
  version_seq?: number | null;
  padding_block_px: number;
  padding_inline_px: number;
  margin_block_px: number;
  margin_inline_px: number;
  gap_px: number;
  radius_px: number;
  font_family: string;
  font_size_px: number;
  font_weight: number;
  line_height_px: number;
  letter_spacing_em: number;
}

export interface ComponentSpecExport {
  component_id: string;
  component_name: string;
  version_seq: number | null;
  css: string;
  design_tokens_json: string;
}

// Design review

export interface ScrollSectionAnchor {
  id: string;
  top_px: number;
  height_px: number;
}

export interface ResponsiveVariantPane {
  label: string;
  version_seq: number;
  viewport_width: number;
  viewport_height: number;
  content_height: number;
  anchors?: ScrollSectionAnchor[];
}

export interface SyncScrollReq {
  source: ResponsiveVariantPane;
  target: ResponsiveVariantPane;
  source_scroll_top: number;
}

export interface SynchronizedScrollResult {
  source_scroll_top: number;
  target_scroll_top: number;
  normalized_ratio: number;
  matched_anchor_id: string | null;
  mode: 'anchor' | 'proportional';
}

export interface DesignLayoutBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ElementAnchoredPin {
  comment_id: Id;
  version_seq: number;
  stage_x: number;
  stage_y: number;
  element_id: string | null;
  local_u: number;
  local_v: number;
  detached: boolean;
}

export type ElementAnchoredPinInput = Omit<ElementAnchoredPin, 'element_id'> & {
  element_id?: string | null;
};

export interface ReanchorPinsReq {
  after_boxes: Record<string, DesignLayoutBox>;
  stage: DesignLayoutBox;
  pins?: ElementAnchoredPinInput[] | null;
}

export type ReanchorPinsResp = ElementAnchoredPin[];

export interface SampleContentPack {
  name: string;
  slots: Record<string, string>;
}

export interface SampleCompareReq {
  left_source: string;
  right_source: string;
  pack?: SampleContentPack | null;
}

export interface NormalizedVariantComparison {
  pack_name: string;
  left_normalized: string;
  right_normalized: string;
  slots_applied_left: string[];
  slots_applied_right: string[];
  structurally_identical_after_normalization: boolean;
  changed_lines_after_normalization: number;
}

// 3D diagnostics

export interface GeneratedMediaAsset {
  asset_id: string;
  title: string;
  kind: string;
  head_version_seq: number;
  available_versions: number[];
}

export interface SceneMediaPlacement {
  scene_id: string;
  scene_title: string;
  asset_id: string;
  referenced_version_seq: number;
  instance_count: number;
}

export interface DiagUsageReq {
  workspace_id: Id;
  assets: GeneratedMediaAsset[];
  placements: SceneMediaPlacement[];
}

export interface AssetSceneUsage {
  asset_id: string;
  title: string;
  kind: string;
  head_version_seq: number;
  total_instances: number;
  scene_count: number;
  stale_scene_count: number;
  scenes: SceneMediaPlacement[];
  unused: boolean;
}

export interface MediaUsageLedger {
  total_assets: number;
  unused_asset_count: number;
  total_stale_references: number;
  assets: AssetSceneUsage[];
}

export interface Mesh3dSample {
  label: string;
  version_seq: number;
  vertices: [number, number, number][];
  indices?: number[];
}

export interface DiagSilhouetteReq {
  workspace_id: Id;
  left: Mesh3dSample;
  right: Mesh3dSample;
  grid_res?: number;
}

export interface OrthoCameraPose {
  view: string;
  position: [number, number, number];
  target: [number, number, number];
  up: [number, number, number];
  ortho_half_extent: number;
}

export interface SilhouetteViewComparison {
  view: string;
  camera: OrthoCameraPose;
  iou: number;
  area_delta_pct: number;
  left_occupied_cells: number;
  right_occupied_cells: number;
  width_delta_m: number;
  height_delta_m: number;
}

export interface SilhouetteComparisonReport {
  left_label: string;
  right_label: string;
  left_version_seq: number;
  right_version_seq: number;
  front: SilhouetteViewComparison;
  side: SilhouetteViewComparison;
  cameras_matched: boolean;
}

export interface TextureAssetSpec {
  name: string;
  width: number;
  height: number;
  format: string;
  mipmaps: boolean;
}

export interface MeshAssetSpec {
  asset_id: string;
  name: string;
  version_seq: number;
  triangles: number;
  vertices: number;
  draw_calls: number;
  textures: TextureAssetSpec[];
}

export interface MeshBudgetLimits {
  max_triangles: number;
  max_draw_calls: number;
  max_texture_memory_mb: number;
}

export interface DiagBudgetReq {
  workspace_id: Id;
  assets: MeshAssetSpec[];
  limits: MeshBudgetLimits;
}

export interface AssetBudgetEntry {
  asset_id: string;
  name: string;
  version_seq: number;
  triangles: number;
  vertices: number;
  draw_calls: number;
  texture_count: number;
  texture_memory_bytes: number;
  texture_memory_mb: number;
  triangle_budget_pct: number;
  texture_budget_pct: number;
  over_budget: boolean;
  violations: string[];
}

export interface MeshBudgetReport {
  total_triangles: number;
  total_draw_calls: number;
  total_texture_memory_bytes: number;
  total_texture_memory_mb: number;
  over_budget_asset_count: number;
  assets: AssetBudgetEntry[];
}

export interface ModelTransformSpec {
  unit: string;
  up_axis: string;
  forward_axis: string;
  handedness: string;
  scale: [number, number, number];
  bounds_extents: [number, number, number];
}

export interface DiagExportPreviewReq {
  workspace_id: Id;
  version_seq: number;
  source: ModelTransformSpec;
  target_preset: string;
  target: ModelTransformSpec;
}

export interface ExportTransformPreview {
  version_seq: number;
  target_preset: string;
  unit_scale_multiplier: number;
  effective_scale: [number, number, number];
  rotation_delta_deg: [number, number, number];
  handedness_flipped: boolean;
  resulting_extents: [number, number, number];
  target_unit: string;
  has_changes: boolean;
  warnings: string[];
}

export interface FootKeyframe {
  foot: string;
  time_sec: number;
  position: [number, number, number];
}

export interface DiagFootSlideReq {
  workspace_id: Id;
  version_seq: number;
  keyframes: FootKeyframe[];
  ground_y?: number;
  contact_height_tol?: number;
  max_slide_speed_mps?: number;
}

export interface FootSlideSegment {
  foot: string;
  start_sec: number;
  end_sec: number;
  slide_distance_m: number;
  peak_speed_mps: number;
  severity: string;
}

export interface FootSlideReport {
  version_seq: number;
  ground_y: number;
  slide_count: number;
  total_slide_distance_m: number;
  segments: FootSlideSegment[];
  clean: boolean;
}

// Voice diagnostics

export interface VoiceTakeInput {
  take_id: string;
  label: string;
  version_seq: number;
  samples: number[];
}

export interface DiagLoudnessReq {
  workspace_id: Id;
  take_a: VoiceTakeInput;
  take_b: VoiceTakeInput;
  target_lufs?: number;
}

export interface MatchedVoiceTake {
  take_id: string;
  label: string;
  version_seq: number;
  measured_lufs: number;
  peak_dbfs: number;
  gain_adjustment_db: number;
  linear_gain: number;
  matched_lufs: number;
  clipping_risk: boolean;
}

export interface VoiceLoudnessComparison {
  target_lufs: number;
  take_a: MatchedVoiceTake;
  take_b: MatchedVoiceTake;
  raw_loudness_diff_db: number;
}

export interface SpokenWordTiming {
  index: number;
  word: string;
  start_sec: number;
  end_sec: number;
}

export interface DiagVisemeCoverageReq {
  workspace_id: Id;
  version_seq: number;
  words: SpokenWordTiming[];
  cues: TtsVisemeCue[];
  min_overlap_sec?: number;
}

export interface UnmatchedWordFinding {
  index: number;
  word: string;
  start_sec: number;
  end_sec: number;
  overlap_sec: number;
  reason: string;
}

export interface MouthCueCoverageReport {
  version_seq: number;
  total_words: number;
  matched_words: number;
  unmatched_words: UnmatchedWordFinding[];
  coverage_pct: number;
}
