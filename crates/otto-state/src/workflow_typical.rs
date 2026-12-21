//! How long a workflow and each of its steps usually take: medians over the
//! workflow's newest successful runs (the run page's "4m of ~10m"). One
//! bounded read — `json_each` pulls only `node_id` / `status` /
//! `duration_ms` out of `nodes_json`, never the logs or outputs.

use std::collections::BTreeMap;

use crate::convert::{dberr, ts};
use crate::DbPool;
use otto_core::Result;
use sqlx::Row;

/// Fewer samples than this give no typical time.
pub const MIN_SAMPLES: usize = 3;

/// Medians of the newest `limit` successful runs of `workflow_id` (the run
/// `exclude` left out): the run's wall time and each step's `duration_ms`
/// where that step succeeded. `None` / absent under [`MIN_SAMPLES`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Typical {
    pub run_ms: Option<u64>,
    pub steps: BTreeMap<String, u64>,
}

pub async fn typical(pool: &DbPool, workflow_id: &str, limit: u32) -> Result<Typical> {
    let runs = sqlx::query(
        "SELECT id, started_at, finished_at FROM workflow_runs \
         WHERE workflow_id = ? AND status = 'success' AND finished_at IS NOT NULL \
         ORDER BY started_at DESC, id DESC LIMIT ?",
    )
    .bind(workflow_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(dberr("typical run times"))?;
    let mut run_ms = Vec::with_capacity(runs.len());
    for r in &runs {
        let (Ok(a), Ok(b)) = (
            ts(&r.get::<String, _>("started_at")),
            ts(&r.get::<String, _>("finished_at")),
        ) else {
            continue;
        };
        run_ms.push((b - a).num_milliseconds().max(0) as u64);
    }
    let rows = sqlx::query(
        "SELECT json_extract(n.value, '$.node_id') AS node_id, \
                json_extract(n.value, '$.duration_ms') AS ms \
         FROM (SELECT nodes_json FROM workflow_runs \
               WHERE workflow_id = ? AND status = 'success' AND finished_at IS NOT NULL \
               ORDER BY started_at DESC, id DESC LIMIT ?) r, json_each(r.nodes_json) n \
         WHERE json_extract(n.value, '$.status') = 'success' \
           AND json_extract(n.value, '$.duration_ms') IS NOT NULL",
    )
    .bind(workflow_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(dberr("typical step times"))?;
    let mut per: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for r in rows {
        let (Ok(Some(id)), Ok(Some(ms))) = (
            r.try_get::<Option<String>, _>("node_id"),
            r.try_get::<Option<i64>, _>("ms"),
        ) else {
            continue;
        };
        per.entry(id).or_default().push(ms.max(0) as u64);
    }
    Ok(Typical {
        run_ms: median(run_ms),
        steps: per
            .into_iter()
            .filter_map(|(id, v)| median(v).map(|m| (id, m)))
            .collect(),
    })
}

/// The median (the upper one of an even count), `None` under [`MIN_SAMPLES`].
pub fn median(mut v: Vec<u64>) -> Option<u64> {
    if v.len() < MIN_SAMPLES {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

#[cfg(test)]
mod tests {
    use super::median;

    #[test]
    fn a_median_needs_three_samples() {
        assert_eq!(median(vec![5, 1]), None);
        assert_eq!(median(vec![9, 1, 5]), Some(5));
        assert_eq!(median(vec![4, 1, 3, 2]), Some(3));
    }
}
