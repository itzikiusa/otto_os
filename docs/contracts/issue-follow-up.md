# Jira follow-up receipts

For a read-only preview, GET `/issue/{account_id}/{project_key}/issue-types`
with `?requirements_for=<type name or ID>`. The Jira-only response is
`{description_allowed, description_required, additional_required}`. The
booleans indicate whether description is on the create screen and whether
it is required without a default. The list contains the display names of
other required fields that need input beyond project, type and title,
including a parent for subtasks. This request sends no draft data and
reserves no issue. Without the query, the route returns the usual array
of issue type names. Creation always validates the current requirements.

The existing POST to `/issue/{account_id}/issues` keeps its contract without
query parameters. A caller may opt in for Jira by adding
`?follow_up_id=<64 lowercase hex digits>`. The report UI uses the SHA-256
of the UTF-8 bytes of JSON.stringify([projectId, scan.id, finding.fingerprint]).
The identity belongs to one signed-in Otto user, account and tracker URL.
It does not deduplicate independent clients on different servers.

- GET the same URL with the ID to read [IssueFollowUp](../../ui/src/lib/api/types/issue-follow-up.ts).
  A clear result has no local record. Pending includes a project key,
  attempt ID and whether a manual retry is available. Linked contains the
  original key and browse URL. A local link does not establish current access
  or issue status. Use the regular issue detail read for a fresh view.
- POST with the ID reserves the attempt before contacting Jira. The normal
  create response is unchanged. Another request for this ID returns 409 if
  pending or already linked. Read the receipt again. A transport error or
  lost response leaves the attempt pending unless Otto already saved a key.
  On an initial create, a local validation error (400) before the Jira
  POST releases the reservation. Re-read the receipt before correcting
  the draft. On a retry the earlier attempt is still unresolved, so a
  validation error leaves the record pending. A provider failure after
  dispatch does not establish whether the issue exists.
- PUT the same path without a query, with RecoverIssueFollowUp as JSON.
  Only the matching pending attempt may be linked. Otto verifies the key
  against Jira and checks the project before saving the result. The response
  contains the key and URL. This operation does not create or edit a ticket.
- After five minutes a person who checked Jira and found no issue may
  explicitly submit another POST with both follow_up_id and
  `retry_attempt_id=<current attempt ID>`. A stale ID returns 409. The
  caller must warn that Jira could still have accepted the first request.
  No automatic retry or background submission is performed.

The receipt stores no ticket body, summary, comments, report contents or
verification details. Removing the issue account removes its local receipts.
