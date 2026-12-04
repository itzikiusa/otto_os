-- Read one compact counter before a budgeted step. Maintain it alongside the
-- authoritative checkpoints, including direct imports and retry resets.
CREATE TABLE workflow_loop_active_time (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    loop_id TEXT NOT NULL,
    active_ms INTEGER NOT NULL,
    PRIMARY KEY (run_id, loop_id)
) WITHOUT ROWID;

CREATE VIEW workflow_checkpoint_active_time AS
SELECT run_id, node_id,
       CASE WHEN json_valid(checkpoint_json) THEN json_extract(checkpoint_json, '$.loop_id') END AS loop_id,
       CASE WHEN json_valid(checkpoint_json)
            THEN MAX(0, COALESCE(CAST(json_extract(checkpoint_json, '$.active_ms') AS INTEGER), 0))
            ELSE 0 END AS active_ms
FROM workflow_checkpoints;

INSERT INTO workflow_loop_active_time(run_id,loop_id,active_ms)
SELECT run_id,loop_id,SUM(active_ms)
FROM workflow_checkpoint_active_time
WHERE loop_id IS NOT NULL AND node_id <> loop_id AND active_ms > 0
GROUP BY run_id,loop_id;

CREATE TRIGGER workflow_checkpoint_time_insert AFTER INSERT ON workflow_checkpoints
BEGIN
    INSERT INTO workflow_loop_active_time(run_id,loop_id,active_ms)
    SELECT run_id,loop_id,active_ms FROM workflow_checkpoint_active_time
    WHERE run_id = NEW.run_id AND node_id = NEW.node_id AND node_id <> loop_id AND active_ms > 0
    ON CONFLICT(run_id,loop_id) DO UPDATE SET active_ms = active_ms + excluded.active_ms;
END;

CREATE TRIGGER workflow_checkpoint_time_update AFTER UPDATE OF checkpoint_json ON workflow_checkpoints
WHEN OLD.checkpoint_json IS NOT NEW.checkpoint_json
BEGIN
    UPDATE workflow_loop_active_time
    SET active_ms = active_ms - MAX(0, COALESCE(CAST(json_extract(OLD.checkpoint_json, '$.active_ms') AS INTEGER), 0))
    WHERE run_id = OLD.run_id AND loop_id = CASE WHEN json_valid(OLD.checkpoint_json)
        THEN json_extract(OLD.checkpoint_json, '$.loop_id') END AND loop_id <> OLD.node_id;
    INSERT INTO workflow_loop_active_time(run_id,loop_id,active_ms)
    SELECT run_id,loop_id,active_ms FROM workflow_checkpoint_active_time
    WHERE run_id = NEW.run_id AND node_id = NEW.node_id AND node_id <> loop_id AND active_ms > 0
    ON CONFLICT(run_id,loop_id) DO UPDATE SET active_ms = active_ms + excluded.active_ms;
END;

CREATE TRIGGER workflow_checkpoint_time_delete AFTER DELETE ON workflow_checkpoints
BEGIN
    UPDATE workflow_loop_active_time
    SET active_ms = active_ms - MAX(0, COALESCE(CAST(json_extract(OLD.checkpoint_json, '$.active_ms') AS INTEGER), 0))
    WHERE run_id = OLD.run_id AND loop_id = CASE WHEN json_valid(OLD.checkpoint_json)
        THEN json_extract(OLD.checkpoint_json, '$.loop_id') END AND loop_id <> OLD.node_id;
END;
