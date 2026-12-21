//! Structured evidence is owner-only. The query returns counts and timestamps,
//! never message text, tool arguments, attachment names, paths, or fingerprints.
use super::Activity;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Turn {
    ordinal: i64,
    input: Option<i64>,
    context_used_tokens: Option<i64>,
    failed_repeats: i64,
    attachments: i64,
    #[serde(default)]
    file_reads: Vec<Option<i64>>,
    workers: i64,
    timed_workers: i64,
    worker_ms: i64,
    elapsed_ms: i64,
    prompts: i64,
    prompt_bytes: i64,
    repeated_bytes: i64,
    exact: bool,
}

// Limit the set before projecting tool metadata. The IN predicate is essential
// on large histories, as is the owner check independent of report visibility.
const SQL: &str = r#"
WITH owned AS (
 SELECT id FROM agent_runtime_sessions WHERE created_by = ? AND id IN (SELECT value FROM json_each(?))
), turns AS MATERIALIZED (
 SELECT session_id AS sid, entity_id AS tid, json_extract(payload_json,'$.ordinal') AS ordinal,
 date(json_extract(payload_json,'$.completed_at'),'localtime') AS day,
 json_extract(payload_json,'$.input.provider') AS provider,
 json_extract(payload_json,'$.model') AS model,
 json_extract(payload_json,'$.context_used_tokens') AS context_used_tokens,
 CASE WHEN coalesce(json_extract(payload_json,'$.turn_token_usage.unreported'),'') NOT IN ('input','both')
 THEN json_extract(payload_json,'$.turn_token_usage.input_tokens') END AS input
 FROM agent_runtime_entities WHERE session_id IN (SELECT id FROM owned) AND kind='turn'
 AND date(json_extract(payload_json,'$.completed_at'),'localtime') BETWEEN ? AND ?
 ORDER BY day DESC, session_id, ordinal DESC LIMIT 20001
), items AS (
 SELECT session_id AS sid, json_extract(payload_json,'$.turn_id') AS tid,
 json_extract(payload_json,'$.parent_item_id') AS parent,
 json_extract(payload_json,'$.type') AS kind_name,
 json_extract(payload_json,'$.status') AS status,
 json_extract(payload_json,'$.tool_name') AS tool,
 CASE WHEN json_extract(payload_json,'$.status')='failed' THEN json_extract(payload_json,'$.input') END AS args,
 json_array_length(payload_json,'$.attachments') AS attachments,
 json_extract(payload_json,'$.attachments') AS files,
 json_extract(payload_json,'$.ordinal') AS item_position,
 CASE WHEN json_extract(payload_json,'$.type')='dynamic_tool'
      AND lower(json_extract(payload_json,'$.tool_name')) IN ('read','read_file','readfile')
      THEN coalesce(json_extract(payload_json,'$.input.file_path'),
                    json_extract(payload_json,'$.input.path'),json_extract(payload_json,'$.input.filePath'))
 END AS read_path,
 json_extract(payload_json,'$.prompt') AS prompt,
 round(julianday(json_extract(payload_json,'$.started_at')) * 86400000) AS start_ms,
 round(julianday(json_extract(payload_json,'$.completed_at')) * 86400000) AS end_ms
 FROM agent_runtime_entities
 WHERE session_id IN (SELECT id FROM owned) AND kind='turn_item'
 AND json_extract(payload_json,'$.type') IN ('subagent','user_message','dynamic_tool','command_execution')
), ranked AS (
 SELECT i.*,
 row_number() OVER (PARTITION BY i.sid,i.tid,parent,kind_name,tool,args,status) AS attempt,
 row_number() OVER (PARTITION BY i.sid,i.tid,parent,prompt,kind_name) AS copies
 FROM items i JOIN turns t ON t.sid=i.sid AND t.tid=i.tid
 WHERE parent IS NULL
), observed AS (
 SELECT sid,tid,substr(read_path,instr(read_path,'/runtime-attachments/')) AS target,
 sum(status='completed') AS successes
 FROM ranked
 WHERE status IN ('completed','failed') AND instr(read_path,'/runtime-attachments/')>0
 GROUP BY sid,tid,target
), file_reads AS (
 SELECT sid,tid,json_group_array(successes) AS reads FROM (
   SELECT r.sid,r.tid,o.successes
   FROM ranked r JOIN json_each(r.files) f
   LEFT JOIN observed o ON r.sid=o.sid AND r.tid=o.tid
     AND o.target='/runtime-attachments/' || r.sid || '/' || json_extract(f.value,'$.id')
   WHERE r.kind_name='user_message' AND json_extract(f.value,'$.kind')='file'
   ORDER BY r.sid,r.tid,r.item_position,f.key
 ) GROUP BY sid,tid
), counts AS (
 SELECT sid, tid,
 sum(CASE WHEN status='failed' AND attempt>1 AND args IS NOT NULL AND kind_name IN ('command_execution','dynamic_tool') THEN 1 ELSE 0 END) AS repeats,
 sum(coalesce(attachments,0)) AS attached,
 count(*) FILTER (WHERE kind_name='subagent') AS workers,
 count(*) FILTER (WHERE kind_name='subagent' AND end_ms>=start_ms) AS timed,
 sum(end_ms-start_ms) FILTER (WHERE kind_name='subagent' AND end_ms>=start_ms) AS worker_ms,
 max(end_ms) FILTER (WHERE kind_name='subagent' AND end_ms>=start_ms) -
 min(start_ms) FILTER (WHERE kind_name='subagent' AND end_ms>=start_ms) AS elapsed_ms,
 count(prompt) FILTER (WHERE kind_name='subagent') AS prompts,
 sum(length(cast(prompt AS blob))) FILTER (WHERE kind_name='subagent') AS bytes,
 sum(length(cast(prompt AS blob))) FILTER (WHERE kind_name='subagent' AND copies>1) AS repeated
 FROM ranked GROUP BY sid,tid
)
SELECT t.*, coalesce(repeats,0) AS failed, coalesce(attached,0) AS attachments,
 coalesce(workers,0) AS workers, coalesce(timed,0) AS timed,
 cast(coalesce(worker_ms,0) AS integer) AS worker_ms,
 cast(coalesce(elapsed_ms,0) AS integer) AS elapsed_ms,
 coalesce(prompts,0) AS prompts, coalesce(bytes,0) AS bytes,
 coalesce(repeated,0) AS repeated, coalesce(f.reads,'[]') AS file_reads
 FROM turns t LEFT JOIN counts c ON t.sid=c.sid AND t.tid=c.tid
 LEFT JOIN file_reads f ON t.sid=f.sid AND t.tid=f.tid
"#;

pub(super) async fn enrich(
    pool: &otto_state::DbPool,
    caller: &str,
    rows: &mut [Activity],
) -> Result<(), sqlx::Error> {
    let mut exact = HashMap::new();
    let mut by_model = HashMap::new();
    let mut sessions = HashSet::new();
    for (index, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.surface == "Threads")
    {
        sessions.insert(&row.session_id);
        if !row.turn_id.is_empty() {
            exact.insert((&row.session_id, &row.turn_id), index);
        } else {
            // A transcript is measured separately. Never spread its aggregate
            // cost over turns or choose among multiple candidate accounts.
            by_model
                .entry((&row.session_id, &row.day, &row.provider, &row.model))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
        }
    }
    let (Some(newest), Some(oldest)) = (rows.first(), rows.last()) else {
        return Ok(());
    };
    if sessions.is_empty() {
        return Ok(());
    }
    let metrics = sqlx::query(SQL)
        .bind(caller)
        .bind(serde_json::json!(sessions).to_string())
        .bind(&oldest.day)
        .bind(&newest.day)
        .fetch_all(pool)
        .await?;
    if metrics.len() > 20_000 {
        return Err(sqlx::Error::Protocol(
            "usage turn detail limit exceeded".into(),
        ));
    }
    let mut result = Vec::new();
    for m in metrics {
        let sid: String = m.try_get("sid")?;
        let tid: String = m.try_get("tid")?;
        let direct = exact.get(&(&sid, &tid));
        let day: String = m.try_get("day")?;
        let provider: Option<String> = m.try_get("provider")?;
        let model: Option<String> = m.try_get("model")?;
        let candidate = provider
            .as_ref()
            .zip(model.as_ref())
            .and_then(|(p, model)| {
                by_model
                    .get(&(&sid, &day, p, model))
                    .and_then(Option::as_ref)
            });
        let Some(&index) = direct.or(candidate) else {
            continue;
        };
        result.push((
            index,
            Turn {
                ordinal: m.try_get("ordinal")?,
                input: m.try_get("input")?,
                context_used_tokens: m.try_get("context_used_tokens")?,
                failed_repeats: m.try_get("failed")?,
                attachments: m.try_get("attachments")?,
                file_reads: serde_json::from_str(m.try_get::<&str, _>("file_reads")?)
                    .map_err(|e| sqlx::Error::Decode(Box::new(e)))?,
                workers: m.try_get("workers")?,
                timed_workers: m.try_get("timed")?,
                worker_ms: m.try_get("worker_ms")?,
                elapsed_ms: m.try_get("elapsed_ms")?,
                prompts: m.try_get("prompts")?,
                prompt_bytes: m.try_get("bytes")?,
                repeated_bytes: m.try_get("repeated")?,
                exact: direct.is_some(),
            },
        ));
    }
    for (index, turn) in result {
        rows[index].turns.push(turn);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn owner_only_projection_keeps_zero_and_hides_tool_and_prompt_payloads() {
        let pool: otto_state::DbPool = sqlx::SqlitePool::connect("sqlite::memory:")
            .await
            .unwrap()
            .into();
        sqlx::raw_sql(r#"
          CREATE TABLE agent_runtime_sessions(id TEXT, created_by TEXT);
          CREATE TABLE agent_runtime_entities(session_id TEXT, kind TEXT, entity_id TEXT, payload_json TEXT);
          INSERT INTO agent_runtime_sessions VALUES ('s','viewer');
          INSERT INTO agent_runtime_entities VALUES
           ('s','turn','t','{"ordinal":1,"completed_at":"2026-12-17T12:00:00Z","turn_token_usage":{"input_tokens":0}}'),
           ('s','turn_item','1','{"turn_id":"t","type":"dynamic_tool","status":"failed","tool_name":"Read","input":{"file_path":"/runtime-attachments/s/private"}}'),
           ('s','turn_item','2','{"turn_id":"t","type":"dynamic_tool","status":"failed","tool_name":"Read","input":{"file_path":"/runtime-attachments/s/private"}}'),
           ('s','turn_item','3','{"turn_id":"t","type":"user_message","attachments":[{"id":"private","kind":"file"},{"id":"other","kind":"file"}]}'),
           ('s','turn_item','4','{"turn_id":"t","type":"subagent","prompt":"abc"}'),
           ('s','turn_item','5','{"turn_id":"t","type":"subagent","prompt":"abc"}');
        "#).execute(&pool).await.unwrap();
        let mut rows = [
            Activity {
                day: "2026-12-18".into(),
                session_id: "s".into(),
                turn_id: "t".into(),
                surface: "Threads".into(),
                ..Default::default()
            },
            Activity {
                day: "2026-12-16".into(),
                ..Default::default()
            },
        ];
        enrich(&pool, "other", &mut rows).await.unwrap();
        assert!(rows[0].turns.is_empty());
        enrich(&pool, "viewer", &mut rows).await.unwrap();
        let t = &rows[0].turns[0];
        assert_eq!(t.input, Some(0));
        assert_eq!(t.failed_repeats, 1);
        assert_eq!(t.file_reads, vec![Some(0), None]);
        assert_eq!((t.prompt_bytes, t.repeated_bytes), (6, 3));
        let json = serde_json::to_string(t).unwrap();
        assert!(!json.contains("private") && !json.contains("abc"));
    }
}
