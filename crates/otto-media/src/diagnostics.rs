//! Media, 3D Studio, and Voice Studio QA & diagnostics engines:
//! - OT-34.16: Track generated media usage across multiple scenes
//! - OT-34.17: Compare 3D silhouettes from matched front and side cameras
//! - OT-34.18: Report mesh budget and texture memory by asset
//! - OT-34.19: Show scale and orientation changes before model export
//! - OT-34.20: Detect animation foot sliding against the ground plane
//! - OT-34.21: Compare voice takes at matched loudness
//! - OT-34.22: Highlight words without matching mouth cues

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::types::TtsVisemeCue;

// ---------------------------------------------------------------------------
// OT-34.16 — Track generated media usage across multiple scenes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedMediaAsset {
    pub asset_id: String,
    pub title: String,
    /// `3d` | `tts` | `image`.
    pub kind: String,
    pub head_version_seq: i64,
    pub available_versions: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneMediaPlacement {
    pub scene_id: String,
    pub scene_title: String,
    pub asset_id: String,
    pub referenced_version_seq: i64,
    pub instance_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetSceneUsage {
    pub asset_id: String,
    pub title: String,
    pub kind: String,
    pub head_version_seq: i64,
    pub total_instances: usize,
    pub scene_count: usize,
    pub stale_scene_count: usize,
    pub scenes: Vec<SceneMediaPlacement>,
    pub unused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaUsageLedger {
    pub total_assets: usize,
    pub unused_asset_count: usize,
    pub total_stale_references: usize,
    pub assets: Vec<AssetSceneUsage>,
}

/// Build a cross-scene media usage ledger identifying which scenes reference
/// each generated asset, how many instances exist, and which scenes pin an
/// older version behind head.
pub fn track_generated_media_usage(
    assets: &[GeneratedMediaAsset],
    placements: &[SceneMediaPlacement],
) -> MediaUsageLedger {
    let mut by_asset: BTreeMap<&str, Vec<SceneMediaPlacement>> = BTreeMap::new();
    for p in placements {
        by_asset
            .entry(p.asset_id.as_str())
            .or_default()
            .push(p.clone());
    }

    let mut entries = Vec::with_capacity(assets.len());
    let mut unused_asset_count = 0usize;
    let mut total_stale_references = 0usize;

    for asset in assets {
        let mut scenes = by_asset.remove(asset.asset_id.as_str()).unwrap_or_default();
        scenes.sort_by(|a, b| a.scene_id.cmp(&b.scene_id));

        let distinct_scenes: BTreeSet<&str> = scenes.iter().map(|s| s.scene_id.as_str()).collect();
        let total_instances: usize = scenes.iter().map(|s| s.instance_count).sum();
        let stale_scene_count = scenes
            .iter()
            .filter(|s| s.referenced_version_seq < asset.head_version_seq)
            .count();
        let unused = scenes.is_empty();
        if unused {
            unused_asset_count += 1;
        }
        total_stale_references += stale_scene_count;

        entries.push(AssetSceneUsage {
            asset_id: asset.asset_id.clone(),
            title: asset.title.clone(),
            kind: asset.kind.clone(),
            head_version_seq: asset.head_version_seq,
            total_instances,
            scene_count: distinct_scenes.len(),
            stale_scene_count,
            scenes,
            unused,
        });
    }

    MediaUsageLedger {
        total_assets: entries.len(),
        unused_asset_count,
        total_stale_references,
        assets: entries,
    }
}

// ---------------------------------------------------------------------------
// OT-34.17 — Compare 3D silhouettes from matched front and side cameras
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mesh3dSample {
    pub label: String,
    pub version_seq: i64,
    /// Sampled 3D surface vertices `[x, y, z]` in meters.
    pub vertices: Vec<[f64; 3]>,
    /// Optional triangle index buffer (3 vertex indices per triangle). When
    /// present, silhouettes rasterize exact mesh triangle surfaces; when empty,
    /// the 2D convex hull of the projected vertices is rasterized solidly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrthoCameraPose {
    pub view: String,
    pub position: [f64; 3],
    pub target: [f64; 3],
    pub up: [f64; 3],
    pub ortho_half_extent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SilhouetteViewComparison {
    pub view: String,
    pub camera: OrthoCameraPose,
    pub iou: f64,
    pub area_delta_pct: f64,
    pub left_occupied_cells: usize,
    pub right_occupied_cells: usize,
    pub width_delta_m: f64,
    pub height_delta_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SilhouetteComparisonReport {
    pub left_label: String,
    pub right_label: String,
    pub left_version_seq: i64,
    pub right_version_seq: i64,
    pub front: SilhouetteViewComparison,
    pub side: SilhouetteViewComparison,
    pub cameras_matched: bool,
}

/// Project two 3D meshes through matched orthographic front (+Z) and side (+X)
/// cameras derived from their union bounding box, then compute silhouette IoU
/// and bounding dimension deltas.
pub fn compare_3d_silhouettes(
    left: &Mesh3dSample,
    right: &Mesh3dSample,
    grid_res: usize,
) -> SilhouetteComparisonReport {
    let res = grid_res.clamp(8, 128);
    let (min_b, max_b) = union_bounds(&left.vertices, &right.vertices);
    let center = [
        (min_b[0] + max_b[0]) * 0.5,
        (min_b[1] + max_b[1]) * 0.5,
        (min_b[2] + max_b[2]) * 0.5,
    ];
    let span_x = (max_b[0] - min_b[0]).max(0.01);
    let span_y = (max_b[1] - min_b[1]).max(0.01);
    let span_z = (max_b[2] - min_b[2]).max(0.01);
    let max_span = span_x.max(span_y).max(span_z);
    let half_extent = round4(max_span * 0.6);
    let dist = round4(max_span * 2.5);

    let front_cam = OrthoCameraPose {
        view: "front".into(),
        position: [
            round4(center[0]),
            round4(center[1]),
            round4(center[2] + dist),
        ],
        target: [round4(center[0]), round4(center[1]), round4(center[2])],
        up: [0.0, 1.0, 0.0],
        ortho_half_extent: half_extent,
    };
    let side_cam = OrthoCameraPose {
        view: "side".into(),
        position: [
            round4(center[0] + dist),
            round4(center[1]),
            round4(center[2]),
        ],
        target: [round4(center[0]), round4(center[1]), round4(center[2])],
        up: [0.0, 1.0, 0.0],
        ortho_half_extent: half_extent,
    };

    let front = compare_view(
        "front",
        front_cam,
        &left.vertices,
        &left.indices,
        &right.vertices,
        &right.indices,
        center,
        half_extent,
        res,
        0,
        1,
    );
    let side = compare_view(
        "side",
        side_cam,
        &left.vertices,
        &left.indices,
        &right.vertices,
        &right.indices,
        center,
        half_extent,
        res,
        2,
        1,
    );

    SilhouetteComparisonReport {
        left_label: left.label.clone(),
        right_label: right.label.clone(),
        left_version_seq: left.version_seq,
        right_version_seq: right.version_seq,
        front,
        side,
        cameras_matched: true,
    }
}

#[allow(clippy::too_many_arguments)]
fn compare_view(
    view: &str,
    camera: OrthoCameraPose,
    left_verts: &[[f64; 3]],
    left_indices: &[usize],
    right_verts: &[[f64; 3]],
    right_indices: &[usize],
    center: [f64; 3],
    half_extent: f64,
    res: usize,
    axis_u: usize,
    axis_v: usize,
) -> SilhouetteViewComparison {
    let left_mask = rasterize_silhouette(
        left_verts,
        left_indices,
        center,
        half_extent,
        res,
        axis_u,
        axis_v,
    );
    let right_mask = rasterize_silhouette(
        right_verts,
        right_indices,
        center,
        half_extent,
        res,
        axis_u,
        axis_v,
    );

    let mut inter = 0usize;
    let mut union = 0usize;
    let mut left_occ = 0usize;
    let mut right_occ = 0usize;
    for (&l, &r) in left_mask.iter().zip(right_mask.iter()) {
        if l {
            left_occ += 1;
        }
        if r {
            right_occ += 1;
        }
        if l && r {
            inter += 1;
        }
        if l || r {
            union += 1;
        }
    }
    let iou = if union > 0 {
        round4(inter as f64 / union as f64)
    } else {
        1.0
    };
    let area_delta_pct = if left_occ > 0 {
        round2(((right_occ as f64 - left_occ as f64) / left_occ as f64) * 100.0)
    } else if right_occ > 0 {
        100.0
    } else {
        0.0
    };

    let (lw, lh) = projected_extents(left_verts, axis_u, axis_v);
    let (rw, rh) = projected_extents(right_verts, axis_u, axis_v);

    SilhouetteViewComparison {
        view: view.to_string(),
        camera,
        iou,
        area_delta_pct,
        left_occupied_cells: left_occ,
        right_occupied_cells: right_occ,
        width_delta_m: round4(rw - lw),
        height_delta_m: round4(rh - lh),
    }
}

fn union_bounds(a: &[[f64; 3]], b: &[[f64; 3]]) -> ([f64; 3], [f64; 3]) {
    let mut min_b = [f64::INFINITY; 3];
    let mut max_b = [f64::NEG_INFINITY; 3];
    for p in a.iter().chain(b.iter()) {
        for i in 0..3 {
            min_b[i] = min_b[i].min(p[i]);
            max_b[i] = max_b[i].max(p[i]);
        }
    }
    if !min_b[0].is_finite() {
        return ([-0.5, -0.5, -0.5], [0.5, 0.5, 0.5]);
    }
    (min_b, max_b)
}

fn projected_extents(verts: &[[f64; 3]], axis_u: usize, axis_v: usize) -> (f64, f64) {
    if verts.is_empty() {
        return (0.0, 0.0);
    }
    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for p in verts {
        min_u = min_u.min(p[axis_u]);
        max_u = max_u.max(p[axis_u]);
        min_v = min_v.min(p[axis_v]);
        max_v = max_v.max(p[axis_v]);
    }
    ((max_u - min_u).max(0.0), (max_v - min_v).max(0.0))
}

fn cross2(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Andrew's monotone chain 2D convex hull (CCW order, deduplicated).
fn convex_hull_2d(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let mut sorted = pts.to_vec();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    sorted.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
    if sorted.len() <= 2 {
        return sorted;
    }
    let mut lower: Vec<[f64; 2]> = Vec::new();
    for &p in &sorted {
        while lower.len() >= 2 && cross2(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 1e-9
        {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<[f64; 2]> = Vec::new();
    for &p in sorted.iter().rev() {
        while upper.len() >= 2 && cross2(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 1e-9
        {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Rasterize a single 2D triangle in pixel coordinates `[0..res]` using edge functions.
fn rasterize_triangle_2d(grid: &mut [bool], res: usize, a: [f64; 2], b: [f64; 2], c: [f64; 2]) {
    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
    let max_x = (a[0].max(b[0]).max(c[0]).ceil() as isize).clamp(0, (res - 1) as isize) as usize;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let max_y = (a[1].max(b[1]).max(c[1]).ceil() as isize).clamp(0, (res - 1) as isize) as usize;
    let area = cross2(a, b, c);
    if area.abs() < 1e-9 {
        return;
    }
    let sign = if area > 0.0 { 1.0 } else { -1.0 };
    for gy in min_y..=max_y {
        let py = gy as f64 + 0.5;
        for gx in min_x..=max_x {
            let px = gx as f64 + 0.5;
            let p = [px, py];
            let w0 = cross2(b, c, p) * sign;
            let w1 = cross2(c, a, p) * sign;
            let w2 = cross2(a, b, p) * sign;
            if w0 >= -1e-6 && w1 >= -1e-6 && w2 >= -1e-6 {
                grid[gy * res + gx] = true;
            }
        }
    }
}

fn rasterize_silhouette(
    verts: &[[f64; 3]],
    indices: &[usize],
    center: [f64; 3],
    half_extent: f64,
    res: usize,
    axis_u: usize,
    axis_v: usize,
) -> Vec<bool> {
    let mut grid = vec![false; res * res];
    if verts.is_empty() || half_extent <= 0.0 {
        return grid;
    }
    let inv = 1.0 / (2.0 * half_extent);
    let res_f = res as f64;
    let projected: Vec<[f64; 2]> = verts
        .iter()
        .map(|p| {
            let u = ((p[axis_u] - (center[axis_u] - half_extent)) * inv).clamp(0.0, 1.0) * res_f;
            let v = ((p[axis_v] - (center[axis_v] - half_extent)) * inv).clamp(0.0, 1.0) * res_f;
            [u, v]
        })
        .collect();

    if indices.len() >= 3 {
        // Rasterize exact mesh triangle surfaces (tessellation-invariant).
        for tri in indices.as_chunks::<3>().0 {
            if let (Some(&a), Some(&b), Some(&c)) = (
                projected.get(tri[0]),
                projected.get(tri[1]),
                projected.get(tri[2]),
            ) {
                rasterize_triangle_2d(&mut grid, res, a, b, c);
            }
        }
    } else {
        // When only surface points are supplied without triangle indices, fill the
        // 2D projected convex hull solidly so subdivided faces keep identical IoU.
        let hull = convex_hull_2d(&projected);
        if hull.len() >= 3 {
            for i in 1..hull.len() - 1 {
                rasterize_triangle_2d(&mut grid, res, hull[0], hull[i], hull[i + 1]);
            }
        } else {
            for p in &projected {
                let gx = (p[0] as usize).min(res - 1);
                let gy = (p[1] as usize).min(res - 1);
                grid[gy * res + gx] = true;
            }
        }
    }
    grid
}

// ---------------------------------------------------------------------------
// OT-34.18 — Report mesh budget and texture memory by asset
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureAssetSpec {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// `rgba8` | `rgb8` | `rgba16f` | `bc7` | `astc4x4` | `ktx2`.
    pub format: String,
    pub mipmaps: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshAssetSpec {
    pub asset_id: String,
    pub name: String,
    pub version_seq: i64,
    pub triangles: u64,
    pub vertices: u64,
    pub draw_calls: u32,
    pub textures: Vec<TextureAssetSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshBudgetLimits {
    pub max_triangles: u64,
    pub max_draw_calls: u32,
    pub max_texture_memory_mb: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetBudgetEntry {
    pub asset_id: String,
    pub name: String,
    pub version_seq: i64,
    pub triangles: u64,
    pub vertices: u64,
    pub draw_calls: u32,
    pub texture_count: usize,
    pub texture_memory_bytes: u64,
    pub texture_memory_mb: f64,
    pub triangle_budget_pct: f64,
    pub texture_budget_pct: f64,
    pub over_budget: bool,
    pub violations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshBudgetReport {
    pub total_triangles: u64,
    pub total_draw_calls: u32,
    pub total_texture_memory_bytes: u64,
    pub total_texture_memory_mb: f64,
    pub over_budget_asset_count: usize,
    pub assets: Vec<AssetBudgetEntry>,
}

/// Estimate uncompressed/compressed GPU VRAM footprint for a single texture.
pub fn texture_memory_bytes(tex: &TextureAssetSpec) -> u64 {
    let pixels = u64::from(tex.width) * u64::from(tex.height);
    let base_bytes = match tex.format.to_ascii_lowercase().as_str() {
        "rgba16f" => pixels * 8,
        "rgb8" => pixels * 3,
        "bc7" | "astc4x4" | "ktx2" => pixels, // ~1 byte/px compressed
        _ => pixels * 4,                      // rgba8 default
    };
    if tex.mipmaps {
        // Full mip chain adds ~1/3 memory overhead.
        (base_bytes * 4) / 3
    } else {
        base_bytes
    }
}

/// Report per-asset mesh budget and GPU texture memory against target limits.
pub fn report_mesh_and_texture_budget(
    assets: &[MeshAssetSpec],
    limits: &MeshBudgetLimits,
) -> MeshBudgetReport {
    let mut entries = Vec::with_capacity(assets.len());
    let mut total_triangles = 0u64;
    let mut total_draw_calls = 0u32;
    let mut total_tex_bytes = 0u64;
    let mut over_budget_asset_count = 0usize;

    for asset in assets {
        let tex_bytes: u64 = asset.textures.iter().map(texture_memory_bytes).sum();
        let tex_mb = round2(tex_bytes as f64 / (1024.0 * 1024.0));
        let tri_pct = if limits.max_triangles > 0 {
            round1((asset.triangles as f64 / limits.max_triangles as f64) * 100.0)
        } else {
            0.0
        };
        let tex_pct = if limits.max_texture_memory_mb > 0.0 {
            round1((tex_mb / limits.max_texture_memory_mb) * 100.0)
        } else {
            0.0
        };

        let mut violations = Vec::new();
        if asset.triangles > limits.max_triangles {
            violations.push(format!(
                "triangles {} exceed limit {}",
                asset.triangles, limits.max_triangles
            ));
        }
        if asset.draw_calls > limits.max_draw_calls {
            violations.push(format!(
                "draw calls {} exceed limit {}",
                asset.draw_calls, limits.max_draw_calls
            ));
        }
        if tex_mb > limits.max_texture_memory_mb {
            violations.push(format!(
                "texture memory {:.2} MB exceeds limit {:.2} MB",
                tex_mb, limits.max_texture_memory_mb
            ));
        }
        let over_budget = !violations.is_empty();
        if over_budget {
            over_budget_asset_count += 1;
        }

        total_triangles += asset.triangles;
        total_draw_calls += asset.draw_calls;
        total_tex_bytes += tex_bytes;

        entries.push(AssetBudgetEntry {
            asset_id: asset.asset_id.clone(),
            name: asset.name.clone(),
            version_seq: asset.version_seq,
            triangles: asset.triangles,
            vertices: asset.vertices,
            draw_calls: asset.draw_calls,
            texture_count: asset.textures.len(),
            texture_memory_bytes: tex_bytes,
            texture_memory_mb: tex_mb,
            triangle_budget_pct: tri_pct,
            texture_budget_pct: tex_pct,
            over_budget,
            violations,
        });
    }

    MeshBudgetReport {
        total_triangles,
        total_draw_calls,
        total_texture_memory_bytes: total_tex_bytes,
        total_texture_memory_mb: round2(total_tex_bytes as f64 / (1024.0 * 1024.0)),
        over_budget_asset_count,
        assets: entries,
    }
}

// ---------------------------------------------------------------------------
// OT-34.19 — Show scale and orientation changes before model export
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelTransformSpec {
    /// `meters` | `centimeters` | `millimeters`.
    pub unit: String,
    /// `Y` | `Z`.
    pub up_axis: String,
    /// `-Z` | `+Z` | `+Y`.
    pub forward_axis: String,
    /// `right` | `left`.
    pub handedness: String,
    pub scale: [f64; 3],
    pub bounds_extents: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportTransformPreview {
    pub version_seq: i64,
    pub target_preset: String,
    pub unit_scale_multiplier: f64,
    pub effective_scale: [f64; 3],
    pub rotation_delta_deg: [f64; 3],
    pub handedness_flipped: bool,
    pub resulting_extents: [f64; 3],
    pub target_unit: String,
    pub has_changes: bool,
    pub warnings: Vec<String>,
}

fn meters_per_unit(unit: &str) -> f64 {
    match unit.to_ascii_lowercase().as_str() {
        "centimeters" | "cm" => 0.01,
        "millimeters" | "mm" => 0.001,
        _ => 1.0,
    }
}

/// Preview exact scale, rotation, handedness, and bounding-box dimension
/// changes before exporting a 3D model to a target engine preset.
pub fn preview_model_export_transforms(
    version_seq: i64,
    source: &ModelTransformSpec,
    target_preset: &str,
    target: &ModelTransformSpec,
) -> ExportTransformPreview {
    let unit_mult = round4(meters_per_unit(&source.unit) / meters_per_unit(&target.unit));
    let effective_scale = [
        round4(source.scale[0] * unit_mult),
        round4(source.scale[1] * unit_mult),
        round4(source.scale[2] * unit_mult),
    ];

    let rot_x: f64 = if source.up_axis.eq_ignore_ascii_case("Z")
        && target.up_axis.eq_ignore_ascii_case("Y")
    {
        -90.0
    } else if source.up_axis.eq_ignore_ascii_case("Y") && target.up_axis.eq_ignore_ascii_case("Z") {
        90.0
    } else {
        0.0
    };
    let rot_y = if source.forward_axis != target.forward_axis && rot_x == 0.0 {
        180.0
    } else {
        0.0
    };
    let rotation_delta_deg = [rot_x, rot_y, 0.0];
    let handedness_flipped = !source.handedness.eq_ignore_ascii_case(&target.handedness);

    let resulting_extents = if rot_x.abs() > 45.0 {
        [
            round4(source.bounds_extents[0] * unit_mult),
            round4(source.bounds_extents[2] * unit_mult),
            round4(source.bounds_extents[1] * unit_mult),
        ]
    } else {
        [
            round4(source.bounds_extents[0] * unit_mult),
            round4(source.bounds_extents[1] * unit_mult),
            round4(source.bounds_extents[2] * unit_mult),
        ]
    };

    let mut warnings = Vec::new();
    if (unit_mult - 1.0).abs() > 1e-4 {
        warnings.push(format!(
            "Unit conversion ({} → {}) scales coordinates by {unit_mult}x.",
            source.unit, target.unit
        ));
    }
    if rot_x != 0.0 || rot_y != 0.0 {
        warnings.push(format!(
            "Axis conversion ({}-up/{} → {}-up/{}) applies rotation [{}, {}, {}] deg.",
            source.up_axis,
            source.forward_axis,
            target.up_axis,
            target.forward_axis,
            rotation_delta_deg[0],
            rotation_delta_deg[1],
            rotation_delta_deg[2]
        ));
    }
    if handedness_flipped {
        warnings.push(format!(
            "Handedness changes ({} → {}); winding order / normals will be mirrored.",
            source.handedness, target.handedness
        ));
    }
    let non_uniform = (source.scale[0] - source.scale[1]).abs() > 1e-4
        || (source.scale[1] - source.scale[2]).abs() > 1e-4;
    if non_uniform {
        warnings.push("Source model has non-uniform scale; apply scale before rigging.".into());
    }

    let has_changes = !warnings.is_empty();

    ExportTransformPreview {
        version_seq,
        target_preset: target_preset.to_string(),
        unit_scale_multiplier: unit_mult,
        effective_scale,
        rotation_delta_deg,
        handedness_flipped,
        resulting_extents,
        target_unit: target.unit.clone(),
        has_changes,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// OT-34.20 — Detect animation foot sliding against the ground plane
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootKeyframe {
    pub foot: String,
    pub time_sec: f64,
    /// `[x, y, z]` world coordinates where `y` is vertical height.
    pub position: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootSlideSegment {
    pub foot: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub slide_distance_m: f64,
    pub peak_speed_mps: f64,
    pub severity: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootSlideReport {
    pub version_seq: i64,
    pub ground_y: f64,
    pub slide_count: usize,
    pub total_slide_distance_m: f64,
    pub segments: Vec<FootSlideSegment>,
    pub clean: bool,
}

/// Detect horizontal foot slippage whenever a foot is planted within
/// `contact_height_tol` of `ground_y` and slides faster than
/// `max_slide_speed_mps`.
pub fn detect_animation_foot_sliding(
    version_seq: i64,
    keyframes: &[FootKeyframe],
    ground_y: f64,
    contact_height_tol: f64,
    max_slide_speed_mps: f64,
) -> FootSlideReport {
    let mut by_foot: BTreeMap<&str, Vec<&FootKeyframe>> = BTreeMap::new();
    for kf in keyframes {
        by_foot.entry(kf.foot.as_str()).or_default().push(kf);
    }

    let mut segments = Vec::new();
    let mut total_dist = 0.0f64;

    for (foot, mut frames) in by_foot {
        frames.sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));
        let mut active: Option<(f64, f64, f64, f64)> = None; // (start, end, dist, peak_speed)

        for pair in frames.windows(2) {
            let a = pair[0];
            let b = pair[1];
            let dt = b.time_sec - a.time_sec;
            if dt <= 1e-6 {
                continue;
            }
            let planted_a = (a.position[1] - ground_y).abs() <= contact_height_tol;
            let planted_b = (b.position[1] - ground_y).abs() <= contact_height_tol;
            let dx = b.position[0] - a.position[0];
            let dz = b.position[2] - a.position[2];
            let horiz_dist = (dx * dx + dz * dz).sqrt();
            let speed = horiz_dist / dt;

            if planted_a && planted_b && speed > max_slide_speed_mps {
                active = Some(match active {
                    Some((s, _, d, pk)) => (s, b.time_sec, d + horiz_dist, pk.max(speed)),
                    None => (a.time_sec, b.time_sec, horiz_dist, speed),
                });
            } else if let Some((s, e, d, pk)) = active.take() {
                total_dist += d;
                segments.push(build_slide_segment(foot, s, e, d, pk));
            }
        }
        if let Some((s, e, d, pk)) = active.take() {
            total_dist += d;
            segments.push(build_slide_segment(foot, s, e, d, pk));
        }
    }

    FootSlideReport {
        version_seq,
        ground_y,
        slide_count: segments.len(),
        total_slide_distance_m: round4(total_dist),
        clean: segments.is_empty(),
        segments,
    }
}

fn build_slide_segment(
    foot: &str,
    start_sec: f64,
    end_sec: f64,
    dist: f64,
    peak_speed: f64,
) -> FootSlideSegment {
    let severity = if dist >= 0.08 || peak_speed >= 0.4 {
        "high"
    } else if dist >= 0.03 {
        "medium"
    } else {
        "low"
    };
    FootSlideSegment {
        foot: foot.to_string(),
        start_sec: round3(start_sec),
        end_sec: round3(end_sec),
        slide_distance_m: round4(dist),
        peak_speed_mps: round3(peak_speed),
        severity: severity.to_string(),
    }
}

// ---------------------------------------------------------------------------
// OT-34.21 — Compare voice takes at matched loudness
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceTakeInput {
    pub take_id: String,
    pub label: String,
    pub version_seq: i64,
    /// Mono normalized PCM samples in `[-1.0, 1.0]`.
    pub samples: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchedVoiceTake {
    pub take_id: String,
    pub label: String,
    pub version_seq: i64,
    pub measured_lufs: f64,
    pub peak_dbfs: f64,
    pub gain_adjustment_db: f64,
    pub linear_gain: f64,
    pub matched_lufs: f64,
    pub clipping_risk: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceLoudnessComparison {
    pub target_lufs: f64,
    pub take_a: MatchedVoiceTake,
    pub take_b: MatchedVoiceTake,
    pub raw_loudness_diff_db: f64,
}

/// Estimate integrated loudness (LUFS approximation from RMS) and peak dBFS.
pub fn measure_integrated_lufs(samples: &[f32]) -> (f64, f64) {
    if samples.is_empty() {
        return (-70.0, -96.0);
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f64;
    for &s in samples {
        let v = f64::from(s);
        sum_sq += v * v;
        peak = peak.max(v.abs());
    }
    let rms = (sum_sq / samples.len() as f64).sqrt();
    let lufs = if rms > 1e-9 {
        round2(-0.691 + 20.0 * rms.log10())
    } else {
        -70.0
    };
    let peak_dbfs = if peak > 1e-9 {
        round2(20.0 * peak.log10())
    } else {
        -96.0
    };
    (lufs, peak_dbfs)
}

/// Compute non-destructive gain matching for two voice takes so A/B comparison
/// plays at the same perceived loudness (`target_lufs`, e.g. `-16.0`).
pub fn compare_voice_takes_matched_loudness(
    take_a: &VoiceTakeInput,
    take_b: &VoiceTakeInput,
    target_lufs: f64,
) -> VoiceLoudnessComparison {
    let ma = build_matched_take(take_a, target_lufs);
    let mb = build_matched_take(take_b, target_lufs);
    let raw_diff = round2((ma.measured_lufs - mb.measured_lufs).abs());
    VoiceLoudnessComparison {
        target_lufs: round2(target_lufs),
        take_a: ma,
        take_b: mb,
        raw_loudness_diff_db: raw_diff,
    }
}

fn build_matched_take(take: &VoiceTakeInput, target_lufs: f64) -> MatchedVoiceTake {
    let (lufs, peak_dbfs) = measure_integrated_lufs(&take.samples);
    let gain_db = round2((target_lufs - lufs).clamp(-24.0, 24.0));
    let linear_gain = round4(10.0f64.powf(gain_db / 20.0));
    let matched_peak = peak_dbfs + gain_db;
    MatchedVoiceTake {
        take_id: take.take_id.clone(),
        label: take.label.clone(),
        version_seq: take.version_seq,
        measured_lufs: lufs,
        peak_dbfs,
        gain_adjustment_db: gain_db,
        linear_gain,
        matched_lufs: round2(lufs + gain_db),
        clipping_risk: matched_peak > -0.5,
    }
}

// ---------------------------------------------------------------------------
// OT-34.22 — Highlight words without matching mouth cues
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpokenWordTiming {
    pub index: usize,
    pub word: String,
    pub start_sec: f64,
    pub end_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnmatchedWordFinding {
    pub index: usize,
    pub word: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub overlap_sec: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MouthCueCoverageReport {
    pub version_seq: i64,
    pub total_words: usize,
    pub matched_words: usize,
    pub unmatched_words: Vec<UnmatchedWordFinding>,
    pub coverage_pct: f64,
}

/// Find every spoken word that lacks an overlapping non-silence mouth cue
/// (`X` / `sil` / empty cues count as closed mouth / silence).
pub fn highlight_words_without_mouth_cues(
    version_seq: i64,
    words: &[SpokenWordTiming],
    cues: &[TtsVisemeCue],
    min_overlap_sec: f64,
) -> MouthCueCoverageReport {
    let active_cues: Vec<&TtsVisemeCue> = cues
        .iter()
        .filter(|c| {
            let v = c.value.trim();
            !v.is_empty() && !v.eq_ignore_ascii_case("x") && !v.eq_ignore_ascii_case("sil")
        })
        .collect();

    let mut unmatched = Vec::new();
    let mut matched_words = 0usize;

    for w in words {
        let mut overlap = 0.0f64;
        for cue in &active_cues {
            let lo = w.start_sec.max(cue.start);
            let hi = w.end_sec.min(cue.end);
            if hi > lo {
                overlap += hi - lo;
            }
        }
        if overlap >= min_overlap_sec {
            matched_words += 1;
        } else {
            let reason = if overlap <= 1e-6 {
                "No mouth cue overlaps this word".to_string()
            } else {
                format!(
                    "Mouth cue overlap ({:.3}s) is below minimum {:.3}s",
                    overlap, min_overlap_sec
                )
            };
            unmatched.push(UnmatchedWordFinding {
                index: w.index,
                word: w.word.clone(),
                start_sec: round3(w.start_sec),
                end_sec: round3(w.end_sec),
                overlap_sec: round3(overlap),
                reason,
            });
        }
    }

    let total_words = words.len();
    let coverage_pct = if total_words > 0 {
        round1((matched_words as f64 / total_words as f64) * 100.0)
    } else {
        100.0
    };

    MouthCueCoverageReport {
        version_seq,
        total_words,
        matched_words,
        unmatched_words: unmatched,
        coverage_pct,
    }
}

// ---------------------------------------------------------------------------
// Rounding helpers
// ---------------------------------------------------------------------------

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round3(v: f64) -> f64 {
    (v * 1_000.0).round() / 1_000.0
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

// ---------------------------------------------------------------------------
// Unit tests (OT-34.16 .. OT-34.22)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ot_34_16_track_generated_media_usage_across_scenes() {
        let assets = vec![
            GeneratedMediaAsset {
                asset_id: "m-hero".into(),
                title: "Hero Mech".into(),
                kind: "3d".into(),
                head_version_seq: 2,
                available_versions: vec![1, 2],
            },
            GeneratedMediaAsset {
                asset_id: "m-orphan".into(),
                title: "Unused Prop".into(),
                kind: "3d".into(),
                head_version_seq: 1,
                available_versions: vec![1],
            },
        ];
        let placements = vec![
            SceneMediaPlacement {
                scene_id: "scene-a".into(),
                scene_title: "Landing Hero".into(),
                asset_id: "m-hero".into(),
                referenced_version_seq: 1,
                instance_count: 2,
            },
            SceneMediaPlacement {
                scene_id: "scene-b".into(),
                scene_title: "Showcase".into(),
                asset_id: "m-hero".into(),
                referenced_version_seq: 2,
                instance_count: 1,
            },
        ];
        let ledger = track_generated_media_usage(&assets, &placements);
        assert_eq!(ledger.total_assets, 2);
        assert_eq!(ledger.unused_asset_count, 1);
        assert_eq!(ledger.total_stale_references, 1);
        assert_eq!(ledger.assets[0].scene_count, 2);
        assert_eq!(ledger.assets[0].total_instances, 3);
        assert_eq!(ledger.assets[0].stale_scene_count, 1);
        assert!(ledger.assets[1].unused);
    }

    #[test]
    fn ot_34_17_compare_3d_silhouettes_matched_front_and_side_cameras() {
        let box_v1 = Mesh3dSample {
            label: "Crate v1".into(),
            version_seq: 1,
            vertices: vec![
                [-0.5, 0.0, -0.5],
                [0.5, 0.0, -0.5],
                [-0.5, 1.0, -0.5],
                [0.5, 1.0, -0.5],
                [-0.5, 0.0, 0.5],
                [0.5, 0.0, 0.5],
                [-0.5, 1.0, 0.5],
                [0.5, 1.0, 0.5],
            ],
            indices: vec![],
        };
        let box_v2 = Mesh3dSample {
            label: "Crate v2 taller".into(),
            version_seq: 2,
            vertices: vec![
                [-0.5, 0.0, -0.5],
                [0.5, 0.0, -0.5],
                [-0.5, 1.5, -0.5],
                [0.5, 1.5, -0.5],
                [-0.5, 0.0, 0.5],
                [0.5, 0.0, 0.5],
                [-0.5, 1.5, 0.5],
                [0.5, 1.5, 0.5],
            ],
            indices: vec![],
        };
        let cmp = compare_3d_silhouettes(&box_v1, &box_v2, 32);
        assert!(cmp.cameras_matched);
        assert_eq!(
            cmp.front.camera.ortho_half_extent,
            cmp.side.camera.ortho_half_extent
        );
        assert_eq!(cmp.front.height_delta_m, 0.5);
        assert_eq!(cmp.side.height_delta_m, 0.5);
        assert!(cmp.front.iou < 1.0);
        // Solid interior must be rasterized (not just two thin rows).
        assert!(cmp.front.left_occupied_cells > 100);

        // Identical geometry with subdivided faces must have IoU == 1.0!
        let mut subdivided_verts = box_v1.vertices.clone();
        subdivided_verts.extend_from_slice(&[
            [0.0, 0.5, -0.5],
            [0.0, 0.5, 0.5],
            [-0.5, 0.5, 0.0],
            [0.5, 0.5, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ]);
        let box_v1_subdivided = Mesh3dSample {
            label: "Crate v1 subdivided".into(),
            version_seq: 1,
            vertices: subdivided_verts,
            indices: vec![],
        };
        let inv = compare_3d_silhouettes(&box_v1, &box_v1_subdivided, 32);
        assert_eq!(
            inv.front.iou, 1.0,
            "subdivided faces must not alter front silhouette IoU"
        );
        assert_eq!(
            inv.side.iou, 1.0,
            "subdivided faces must not alter side silhouette IoU"
        );
    }

    #[test]
    fn ot_34_18_report_mesh_budget_and_texture_memory() {
        let limits = MeshBudgetLimits {
            max_triangles: 50_000,
            max_draw_calls: 8,
            max_texture_memory_mb: 32.0,
        };
        let assets = vec![MeshAssetSpec {
            asset_id: "a-1".into(),
            name: "Hero Statue".into(),
            version_seq: 1,
            triangles: 72_000,
            vertices: 40_000,
            draw_calls: 4,
            textures: vec![TextureAssetSpec {
                name: "albedo_4k".into(),
                width: 4096,
                height: 4096,
                format: "rgba8".into(),
                mipmaps: true,
            }],
        }];
        let report = report_mesh_and_texture_budget(&assets, &limits);
        assert_eq!(report.over_budget_asset_count, 1);
        assert!(report.assets[0].over_budget);
        assert_eq!(report.assets[0].violations.len(), 2); // triangles + texture VRAM
        assert!(report.assets[0].texture_memory_mb > 80.0);
    }

    #[test]
    fn ot_34_19_show_scale_and_orientation_changes_before_export() {
        let src = ModelTransformSpec {
            unit: "meters".into(),
            up_axis: "Y".into(),
            forward_axis: "-Z".into(),
            handedness: "right".into(),
            scale: [1.0, 1.0, 1.0],
            bounds_extents: [1.0, 2.0, 0.5],
        };
        let unreal = ModelTransformSpec {
            unit: "centimeters".into(),
            up_axis: "Z".into(),
            forward_axis: "+Y".into(),
            handedness: "left".into(),
            scale: [1.0, 1.0, 1.0],
            bounds_extents: [1.0, 2.0, 0.5],
        };
        let preview = preview_model_export_transforms(1, &src, "Unreal Engine", &unreal);
        assert!(preview.has_changes);
        assert_eq!(preview.unit_scale_multiplier, 100.0);
        assert_eq!(preview.rotation_delta_deg[0], 90.0);
        assert!(preview.handedness_flipped);
        assert_eq!(preview.resulting_extents, [100.0, 50.0, 200.0]);
    }

    #[test]
    fn ot_34_20_detect_animation_foot_sliding() {
        let v1_frames = vec![
            FootKeyframe {
                foot: "left".into(),
                time_sec: 0.0,
                position: [0.0, 0.01, 0.0],
            },
            FootKeyframe {
                foot: "left".into(),
                time_sec: 0.25,
                position: [0.15, 0.01, 0.0], // 0.6 m/s slide while planted!
            },
            FootKeyframe {
                foot: "left".into(),
                time_sec: 0.5,
                position: [0.2, 0.25, 0.0], // lifted off ground
            },
        ];
        let r_v1 = detect_animation_foot_sliding(1, &v1_frames, 0.0, 0.03, 0.05);
        assert!(!r_v1.clean);
        assert_eq!(r_v1.slide_count, 1);
        assert!((r_v1.total_slide_distance_m - 0.15).abs() < 1e-4);

        // v2 locks planted foot -> clean.
        let mut v2_frames = v1_frames;
        v2_frames[1].position = [0.002, 0.01, 0.0];
        let r_v2 = detect_animation_foot_sliding(2, &v2_frames, 0.0, 0.03, 0.05);
        assert!(r_v2.clean);
    }

    #[test]
    fn ot_34_21_compare_voice_takes_at_matched_loudness() {
        let take_v1 = VoiceTakeInput {
            take_id: "take-1".into(),
            label: "Take v1 (quiet)".into(),
            version_seq: 1,
            samples: vec![0.05; 1000],
        };
        let take_v2 = VoiceTakeInput {
            take_id: "take-2".into(),
            label: "Take v2 (loud)".into(),
            version_seq: 2,
            samples: vec![0.4; 1000],
        };
        let cmp = compare_voice_takes_matched_loudness(&take_v1, &take_v2, -16.0);
        assert!(cmp.raw_loudness_diff_db > 15.0);
        assert!((cmp.take_a.matched_lufs - -16.0).abs() < 0.05);
        assert!((cmp.take_b.matched_lufs - -16.0).abs() < 0.05);
        assert!(cmp.take_a.gain_adjustment_db > 0.0);
        assert!(cmp.take_b.gain_adjustment_db < 0.0);
    }

    #[test]
    fn ot_34_22_highlight_words_without_matching_mouth_cues() {
        let words = vec![
            SpokenWordTiming {
                index: 0,
                word: "Welcome".into(),
                start_sec: 0.0,
                end_sec: 0.4,
            },
            SpokenWordTiming {
                index: 1,
                word: "to".into(),
                start_sec: 0.45,
                end_sec: 0.65,
            },
            SpokenWordTiming {
                index: 2,
                word: "Otto".into(),
                start_sec: 0.7,
                end_sec: 1.1,
            },
        ];
        let cues_v1 = vec![
            TtsVisemeCue {
                start: 0.0,
                end: 0.35,
                value: "A".into(),
            },
            TtsVisemeCue {
                start: 0.45,
                end: 0.65,
                value: "X".into(), // silence cue -> "to" has no mouth cue!
            },
            TtsVisemeCue {
                start: 0.75,
                end: 1.05,
                value: "O".into(),
            },
        ];
        let r_v1 = highlight_words_without_mouth_cues(1, &words, &cues_v1, 0.04);
        assert_eq!(r_v1.total_words, 3);
        assert_eq!(r_v1.matched_words, 2);
        assert_eq!(r_v1.unmatched_words.len(), 1);
        assert_eq!(r_v1.unmatched_words[0].word, "to");
    }
}
