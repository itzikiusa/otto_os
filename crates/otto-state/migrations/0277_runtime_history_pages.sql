-- A cold history page must not deserialize every turn and item. NULL marks
-- entries whose open state or cross-turn links require the full projection.
-- Keep this expression aligned with page_key! in agent_runtime/paging.rs.
CREATE INDEX IF NOT EXISTS idx_agent_runtime_history_page
ON agent_runtime_entities(session_id, kind,
    CASE WHEN json_valid(payload_json) THEN CASE
        WHEN kind = 'turn'
         AND json_extract(payload_json,'$.status') IN ('completed','interrupted','failed','cancelled')
         AND json_extract(payload_json,'$.id') = entity_id
        THEN json_extract(payload_json,'$.ordinal')
        WHEN kind = 'turn_item'
         AND json_extract(payload_json,'$.status') IN ('completed','interrupted','failed','cancelled')
         AND json_extract(payload_json,'$.parent_item_id') IS NULL
         AND coalesce(json_extract(payload_json,'$.streaming'),0) = 0
        THEN json_extract(payload_json,'$.turn_id')
    END END
) WHERE kind IN ('turn','turn_item');
