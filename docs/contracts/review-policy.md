# Shared count limits

GET and POST `/ide/projects/{id}/security/review-policy` return
[ReviewPolicyState](../../ui/src/lib/api/types/review-policy.ts). The same
project and folder checks apply as for saved report counts. One daemon
hosts one collection. Its versions are shared across eligible projects.
Only the current project's pin and pin history are returned. Actor IDs
in history are visible to root only. Times are UTC RFC 3339.

POST takes one ReviewPolicyChange and the revision returned by GET.
Every change advances that revision atomically. On 409, reload the
collection and compare again before resubmitting. Each proposal creates
an immutable version. Its limits use the saved-count JSON format v1 with
at least one nonnegative JavaScript safe integer. Unknown keys and
explicit null limits are invalid.

- A project owner or root can propose limits and pin an approved version
  for this project. Unpin resumes following the default.
- A different root user may promote an unapproved proposal. Restore
  selects a previously approved default. Both preserve all versions,
  create a history entry and leave pins alone.
- Only personal requests may write. Read access alone allows preview.
  The effective version is the pin, then the default, or none.
  An unpin event references the removed pin.

### Optional history notes

The `propose` request accepts `rationale`. A personal request by the
author or a root administrator can read it on the proposal history entry.
Only a personal root administrator can read `review_note` on `promote`
or `restore` events. Each restoration has its own record. No note is
accepted on a pin or unpin. Notes outside the reader's scope are omitted.

Both fields are optional plain text. Line endings normalize from CRLF to
LF. Whitespace at the edges is trimmed and a blank note is omitted.
The maximum is 500 Unicode scalar values. Embedded control characters
other than tabs and LF, explicit nulls and non-string values are invalid.
The event and note share one revision and one transaction. Exports of
the count limits contain only the thresholds and format version.
Notes remain in the local history and database backups.

These limits apply to saved counts on explicit selection or export.
They do not change existing jobs, personal views or review decisions.
