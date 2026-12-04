-- An engine upsert can publish the body and summary together. Older builds and
-- raw checkpoint writes leave the stamp alone and retain repair-on-read behavior.
ALTER TABLE workflow_checkpoints ADD COLUMN summary_stamp INTEGER NOT NULL DEFAULT 0;

DROP TRIGGER workflow_checkpoint_insert;
CREATE TRIGGER workflow_checkpoint_insert AFTER INSERT ON workflow_checkpoints BEGIN
    UPDATE workflow_checkpoints SET summary_json=NULL
    WHERE run_id=NEW.run_id AND node_id=NEW.node_id
      AND NEW.summary_stamp=0 AND NEW.summary_json IS NOT NULL;
    UPDATE workflow_runs SET rev=rev+1,checkpoint_rev=checkpoint_rev+1 WHERE id=NEW.run_id;
END;

DROP TRIGGER workflow_checkpoint_body;
CREATE TRIGGER workflow_checkpoint_body AFTER UPDATE OF checkpoint_json ON workflow_checkpoints BEGIN
    UPDATE workflow_checkpoints SET summary_json=NULL
    WHERE run_id=NEW.run_id AND node_id=NEW.node_id
      AND NEW.summary_stamp=OLD.summary_stamp AND NEW.summary_json IS NOT NULL;
    UPDATE workflow_runs SET rev=rev+1,checkpoint_rev=checkpoint_rev+1 WHERE id=NEW.run_id;
END;
