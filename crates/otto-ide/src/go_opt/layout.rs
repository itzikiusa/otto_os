//! Struct optimization: find structs whose field order wastes memory and draft
//! the reorder. Sizes and alignments come from `go/types` (`types.SizesFor("gc",
//! GOARCH)`) through `layout_probe.go`, a stdlib-only program run with
//! `go run`: it reads the export data `go list -export` builds, so nothing is
//! downloaded (the `fieldalignment` analyzer lives in golang.org/x/tools and
//! is not part of a Go install). The layout arithmetic is gc's, done here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{run_go, tail, ModulePlan, GO_OPT_TIMEOUT};

const PROBE_SRC: &str = include_str!("layout_probe.go");

/// One struct the probe printed.
#[derive(Debug, Clone, Deserialize)]
pub struct ProbeStruct {
    pub package: String,
    pub file: String,
    pub name: String,
    pub line: u32,
    pub open_line: u32,
    pub close_line: u32,
    /// go/types' size of the struct as declared.
    pub size: u64,
    pub fields: Vec<ProbeField>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProbeField {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub size: u64,
    pub align: u64,
    /// First line of the field's declaration (its doc comment included).
    pub start_line: u32,
    pub end_line: u32,
    /// Names its declaration holds (`a, b int` = 2).
    pub names: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoStructField {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    pub size: u64,
    pub align: u64,
}

/// Replace lines `start_line..=end_line` (the struct body) with `new_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoReorderEdit {
    pub start_line: u32,
    pub end_line: u32,
    pub old_text: String,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoStructItem {
    pub path: String,
    pub package: String,
    pub name: String,
    pub line: u32,
    pub size: u64,
    pub optimal_size: u64,
    /// Declared order.
    pub fields: Vec<GoStructField>,
    /// Field names in the order that needs the least memory.
    pub optimal_order: Vec<String>,
    /// The draft reorder; none when the declaration can't be moved line by line
    /// (`a, b int`, several fields on one line).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit: Option<GoReorderEdit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GoStructsResp {
    /// Structs that would shrink, largest saving first.
    pub items: Vec<GoStructItem>,
    /// Structs looked at.
    pub scanned: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn align_up(n: u64, a: u64) -> u64 {
    let a = a.max(1);
    n.div_ceil(a) * a
}

/// gc's size of a struct with these `(size, align)` fields in this order
/// (go/types `gcSizes`): fields at aligned offsets, a zero-size final field of
/// a non-empty struct takes one byte, the total rounds up to the largest alignment.
pub fn struct_size(fields: &[(u64, u64)]) -> u64 {
    let Some(&(last_size, _)) = fields.last() else {
        return 0;
    };
    let mut offset = 0;
    let mut last_offset = 0;
    for &(size, align) in fields {
        offset = align_up(offset, align);
        last_offset = offset;
        offset += size;
    }
    let size = if last_offset > 0 && last_size == 0 {
        last_offset + 1
    } else {
        offset
    };
    align_up(size, fields.iter().map(|f| f.1).max().unwrap_or(1))
}

/// The field order with the least padding: zero-size fields first, then by
/// alignment, largest first (every Go size is a multiple of its alignment, so
/// this leaves no padding between fields). Ties keep the declared order.
pub fn optimal_order(fields: &[(u64, u64)]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..fields.len()).collect();
    idx.sort_by_key(|&i| (fields[i].0 != 0, std::cmp::Reverse(fields[i].1)));
    idx
}

/// The struct body rewritten in `order`, or none when fields don't each sit
/// on their own lines. Comments travel with the field below them; blank lines
/// between fields are dropped (the old grouping no longer holds).
pub fn reorder_edit(src: &str, s: &ProbeStruct, order: &[usize]) -> Option<GoReorderEdit> {
    let f = &s.fields;
    let separate = f.iter().all(|x| x.names == 1)
        && f.first().is_some_and(|x| x.start_line > s.open_line)
        && f.last().is_some_and(|x| x.end_line < s.close_line)
        && f.windows(2).all(|w| w[1].start_line > w[0].end_line);
    if !separate {
        return None;
    }
    let lines: Vec<&str> = src.split('\n').collect();
    let line = |n: u32| {
        n.checked_sub(1)
            .and_then(|idx| lines.get(idx as usize).copied())
    };
    let body = (s.open_line.saturating_add(1)..s.close_line)
        .map(line)
        .collect::<Option<Vec<_>>>()?;
    let block = |i: usize| -> Vec<&str> {
        let Some(cur_field) = f.get(i) else {
            return Vec::new();
        };
        let from = if i == 0 {
            s.open_line.saturating_add(1)
        } else {
            f.get(i - 1).map_or(s.open_line.saturating_add(1), |prev| {
                prev.end_line.saturating_add(1)
            })
        };
        let mut b: Vec<&str> = (from..=cur_field.end_line).filter_map(line).collect();
        let leading_empty = b.iter().take_while(|l| l.trim().is_empty()).count();
        if leading_empty > 0 {
            b.drain(..leading_empty);
        }
        b
    };
    let mut out: Vec<&str> = order.iter().flat_map(|&i| block(i)).collect();
    if let Some(last_field) = f.last() {
        out.extend(
            (last_field.end_line.saturating_add(1)..s.close_line)
                .filter_map(line)
                .filter(|l| !l.trim().is_empty()),
        );
    }
    let join = |v: &[&str]| {
        let total: usize = v.iter().map(|l| l.len() + 1).sum();
        let mut s = String::with_capacity(total);
        for l in v {
            s.push_str(l);
            s.push('\n');
        }
        s
    };
    Some(GoReorderEdit {
        start_line: s.open_line.saturating_add(1),
        end_line: s.close_line.saturating_sub(1),
        old_text: join(&body),
        new_text: join(&out),
    })
}

/// The report for one probed struct, or none when its order is already optimal.
pub fn analyse(s: &ProbeStruct, src: Option<&str>) -> Option<GoStructItem> {
    let dims: Vec<(u64, u64)> = s.fields.iter().map(|f| (f.size, f.align)).collect();
    let order = optimal_order(&dims);
    let reordered: Vec<(u64, u64)> = order.iter().map(|&i| dims[i]).collect();
    let optimal_size = struct_size(&reordered);
    if optimal_size >= s.size {
        return None;
    }
    Some(GoStructItem {
        path: s.file.clone(),
        package: s.package.clone(),
        name: s.name.clone(),
        line: s.line,
        size: s.size,
        optimal_size,
        fields: (s.fields.iter())
            .map(|f| GoStructField {
                name: f.name.clone(),
                ty: f.ty.clone(),
                size: f.size,
                align: f.align,
            })
            .collect(),
        optimal_order: order.iter().map(|&i| s.fields[i].name.clone()).collect(),
        edit: src.and_then(|src| reorder_edit(src, s, &order)),
    })
}

/// Write the probe once per content under `dir` (atomically) and return its path.
async fn ensure_probe(dir: &Path) -> Result<PathBuf> {
    let hash = hex::encode(Sha256::digest(PROBE_SRC.as_bytes()));
    let path = dir.join(format!("layout_probe_{}.go", &hash[..12]));
    if tokio::fs::metadata(&path).await.is_err() {
        let tmp = dir.join(format!(".probe-{}.tmp", uuid::Uuid::new_v4().simple()));
        let write = async {
            tokio::fs::create_dir_all(dir).await?;
            tokio::fs::write(&tmp, PROBE_SRC).await?;
            tokio::fs::rename(&tmp, &path).await
        };
        write
            .await
            .map_err(|e| Error::Internal(format!("write layout probe: {e}")))?;
    }
    Ok(path)
}

/// Probe every plan and report the structs that would shrink.
pub async fn run_structs(
    go: &Path,
    plans: &[ModulePlan],
    env: &BTreeMap<String, String>,
    probe_dir: &Path,
) -> Result<GoStructsResp> {
    let probe = ensure_probe(probe_dir).await?;
    let mut env = env.clone();
    env.insert("OTTO_GO_BIN".into(), go.to_string_lossy().into_owned());
    let mut structs = Vec::new();
    let mut errors = Vec::new();
    for plan in plans {
        let mut args = vec!["run".to_string(), probe.to_string_lossy().into_owned()];
        args.extend(plan.patterns.iter().cloned());
        let out = run_go(go, &args, &plan.dir, &env, GO_OPT_TIMEOUT).await?;
        let found: Vec<ProbeStruct> = (out.stdout.lines())
            .filter_map(|l| serde_json::from_str(l).ok())
            .filter(|s: &ProbeStruct| plan.keeps(Path::new(&s.file)))
            .collect();
        if !out.success() {
            let msg = tail(&out.stderr, 4000);
            if found.is_empty() && plans.len() == 1 {
                return Err(Error::Invalid(format!(
                    "struct layout probe failed:\n{msg}"
                )));
            }
            errors.push(msg);
        }
        structs.extend(found);
    }
    let scanned = structs.len();
    let mut items = tokio::task::spawn_blocking(move || {
        let mut sources: BTreeMap<String, Option<String>> = BTreeMap::new();
        (structs.iter())
            .filter_map(|s| {
                let src = sources
                    .entry(s.file.clone())
                    .or_insert_with(|| std::fs::read_to_string(&s.file).ok());
                analyse(s, src.as_deref())
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| Error::Internal(format!("struct layout worker: {e}")))?;
    items.sort_by(|a, b| {
        b.size
            .saturating_sub(b.optimal_size)
            .cmp(&a.size.saturating_sub(a.optimal_size))
            .then(a.path.cmp(&b.path))
    });
    Ok(GoStructsResp {
        items,
        scanned,
        error: (!errors.is_empty()).then(|| errors.join("\n")),
    })
}
