-- Discard only the derived Check projections that predate the display totals.
-- The normal checkpoint read rebuilds them from the preserved recovery body.
UPDATE workflow_checkpoints SET summary_json = NULL
WHERE json_extract(summary_json, '$.kind') = 'check'
  AND json_type(summary_json, '$.output') = 'object'
  AND json_type(summary_json, '$.output.all_met') IS NULL;
