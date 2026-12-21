# Canvas links, Design Hall checks and media diagnostics

All paths are relative to `/api/v1`. Send JSON for POST and expect `200` JSON unless specified. The matching wire types are in `ui/src/lib/api/types/creative-actions.ts`. A trailing `?` marks optional input.

Feature permissions apply before the workspace checks. The handlers require Viewer on the scene, artifact or supplied `workspace_id`, except that layout merging and scene link writes require Editor. Authentication and permission failures return `401` or `403`. Missing scenes, artifacts and selected versions return `404`. Only link creation and deletion write to the scene. These routes add no WebSocket events.

## API methods

| Method and path | Request and purpose | Result and exceptions |
|---|---|---|
| `POST /canvas/scenes/{id}/d2-preview` | Compare `proposed_source` with the current document’s `source` (default empty). `version_seq?` labels the preview and defaults to 1. | `D2ChangePreview` reports added and removed nodes and edges, line changes, brace balance and warnings. |
| `POST /canvas/scenes/{id}/merge-layout` | Match `current` and `regenerated` nodes by ID, then label. Keep manual positions and `pinned_ids?`. Each node has `id`, `label`, `x`, `y`, `width`, `height` and `manually_positioned?`. | `PartialRegenMergeResult` contains `merged_nodes` and lists of preserved, repositioned, added and removed IDs. |
| `GET /canvas/scenes/{id}/region-links` | Read the scene’s saved discussion links. | Array of `CanvasRegionDiscussionLink`. An absent or unreadable list yields `[]`. |
| `POST /canvas/scenes/{id}/region-links` | Append a link with `discussion_id`, `region` (x, y, width, height), `discussion_title?`, `node_ids?`, `note?` and `version_seq?`. An omitted or nonpositive sequence uses the saved version count, minimum 1. | `201` with the link, including generated `link_id`, `scene_id` and `deep_link_uri`. Blank discussion IDs or nonpositive dimensions yield `400`. A concurrent scene edit yields `409`. |
| `DELETE /canvas/scenes/{id}/region-links/{link_id}` | Remove the link from the scene document. No body. | `204` with no body, `404` for an unknown link or `409` on a concurrent scene edit. |
| `GET /design/artifacts/{id}/export/preflight` | Validate an `otto-site` and resolve its references. Query `version?` selects a version ID, `v12` or `12`, defaulting to head. | `DesignSitePreflightResp` includes `version_id`, `seq`, `pinned`, `warnings`, `missing_count` and `preflight` with missing assets, remedies and `ready_for_offline`. Inaccessible links count as missing. Invalid site format or schema yields `400`. |
| `POST /design/artifacts/{id}/checks/fonts` | Compare `stacks` (pairs of role and CSS font stack) against `available_fonts`, with `version_seq?`. | `FontFallbackReport` includes `missing_count` and findings with resolved families, metrics, reflow risk and size adjustment. |
| `POST /design/artifacts/{id}/checks/contrast` | Supply `component`, `version_seq?` and `specs` with `state`, `fg_hex`, `bg_hex`, `large_text?` and optional `focus_ring_hex` plus `adjacent_surface_hex`. | `ComponentContrastReport` includes state ratios, pass flags, `failing_states` and `all_states_pass`. Focus is tested when both optional colors are present. |
| `POST /design/artifacts/{id}/checks/colors` | Audit `source?` or a saved `version?` (default head). Resolve `brand_kit_id?`, then the project kit, then an outgoing `uses_tokens` link. | `HardcodedColorAudit` reports counts, line locations, nearest tokens and replacements. The kit requires Viewer access. Missing kit yields `404` and invalid kit JSON yields `400`. |
| `POST /design/artifacts/{id}/checks/i18n-clip` | Estimate clipping for `buttons`, `locales` and `version_seq?`. `ButtonLayoutSpec` includes label, available dimensions, font size, optional translations and wrapping. | `ButtonClipReport` includes `clipped_count` and per-locale estimates of text width, overflow and recommended minimum width. |
| `POST /design/artifacts/{id}/checks/component-spec` | Send `ComponentSpecInput` with component ID and name, `version_seq?`, padding, margins, gap, radius and typography. | `ComponentSpecExport` includes the component identifiers, version, `css` and `design_tokens_json` as strings. |
| `POST /design/artifacts/{id}/review/sync-scroll` | Map `source_scroll_top` between `source` and `target` panes using shared section anchors when available. | `SynchronizedScrollResult` includes clamped offsets, `normalized_ratio`, nullable `matched_anchor_id` and `mode` (anchor or proportional). |
| `POST /design/artifacts/{id}/review/reanchor-pins` | Supply `after_boxes` keyed by element ID and a `stage` rectangle. Omit `pins` to use saved comment pins. | Array of `ElementAnchoredPin` with normalized stage positions. Missing elements mark pins `detached`. Comments stay unchanged. |
| `POST /design/artifacts/{id}/review/sample-compare` | Fill placeholders and HTML data slots in `left_source` and `right_source` using `pack?` with `name` and `slots` or the built-in sample. | `NormalizedVariantComparison` includes both normalized strings, applied slots, equality and changed line count. |
| `POST /design/3d/diagnostics/usage` | Group `placements` by generated `assets` and compare referenced versions with asset heads. | `MediaUsageLedger` includes per-asset scenes and instance totals, `unused_asset_count` and `total_stale_references`. |
| `POST /design/3d/diagnostics/silhouette` | Compare `left` and `right` meshes with a label, version, vertex triples and optional triangle indices. `grid_res?` defaults to 32 and clamps to 8–128. | `SilhouetteComparisonReport` contains matched camera poses, front and side overlap (IoU), areas and dimension differences. |
| `POST /design/3d/diagnostics/budget` | Compare mesh and texture `assets` against `limits` for triangles, draw calls and texture memory in MB. | `MeshBudgetReport` gives totals, `over_budget_asset_count` and per-asset usage, percentages and violations. |
| `POST /design/3d/diagnostics/export-preview` | Compare `source` and `target` transform specs with `version_seq` and `target_preset`. | `ExportTransformPreview` includes scale, rotation, handedness, resulting extents, change flag and warnings. No file is created. |
| `POST /design/3d/diagnostics/foot-slide` | Evaluate `version_seq` and `keyframes` (foot, seconds, position triple). Defaults are `ground_y` 0, `contact_height_tol` 0.05 and `max_slide_speed_mps` 0.08. | `FootSlideReport` includes `clean`, slide count, total distance and segments with time range, speed and severity. |
| `POST /product/tts/diagnostics/loudness` | Compare `take_a` and `take_b` with IDs, labels, versions and PCM samples. `target_lufs?` defaults to −16. | `VoiceLoudnessComparison` includes RMS-based loudness estimates, peak dBFS, suggested gains, clipping risk and `raw_loudness_diff_db`. |
| `POST /product/tts/diagnostics/viseme-coverage` | Compare `version_seq`, timed `words` and `cues`. `min_overlap_sec?` defaults to 0.02. Blank, X and sil cues are ignored. | `MouthCueCoverageReport` includes word totals, `coverage_pct` and `unmatched_words` with overlap and reason. |

All seven media diagnostics require `workspace_id` in the request body and operate on the supplied data. The optional `version_seq` on design checks labels the report and defaults to the artifact head sequence. For color checks, providing `source` overrides `version` and uses the head sequence.

## Examples

### Link a region to a discussion

Request for scene `scene-2`

```json
{
  "discussion_id": "thread-8",
  "region": { "x": 12, "y": 24, "width": 160, "height": 80 },
  "version_seq": 3
}
```

Created link (`201`)

```json
{
  "link_id": "link-4",
  "scene_id": "scene-2",
  "version_seq": 3,
  "discussion_id": "thread-8",
  "discussion_title": "",
  "region": { "x": 12, "y": 24, "width": 160, "height": 80 },
  "node_ids": [],
  "note": "",
  "deep_link_uri": "otto://canvas/scene-2@v3#region=12.0,24.0,160.0,80.0&discussion=thread-8"
}
```

### Map a scroll position between two layouts

Request without anchors

```json
{
  "source": { "label": "Phone", "version_seq": 1, "viewport_width": 390, "viewport_height": 800, "content_height": 2400 },
  "target": { "label": "Desktop", "version_seq": 2, "viewport_width": 1280, "viewport_height": 800, "content_height": 1800 },
  "source_scroll_top": 800
}
```

The response places both panes halfway down their scrollable ranges.

```json
{
  "source_scroll_top": 800,
  "target_scroll_top": 500,
  "normalized_ratio": 0.5,
  "matched_anchor_id": null,
  "mode": "proportional"
}
```

### Check mouth cue coverage

Request with a silence cue on the second word

```json
{
  "workspace_id": "ws-7",
  "version_seq": 1,
  "words": [
    { "index": 0, "word": "Welcome", "start_sec": 0, "end_sec": 0.4 },
    { "index": 1, "word": "to", "start_sec": 0.45, "end_sec": 0.65 }
  ],
  "cues": [
    { "start": 0, "end": 0.35, "value": "A" },
    { "start": 0.45, "end": 0.65, "value": "X" }
  ]
}
```

Only the first word has an active cue.

```json
{
  "version_seq": 1,
  "total_words": 2,
  "matched_words": 1,
  "unmatched_words": [
    { "index": 1, "word": "to", "start_sec": 0.45, "end_sec": 0.65, "overlap_sec": 0, "reason": "No mouth cue overlaps this word" }
  ],
  "coverage_pct": 50
}
```
