# Scheduled task recovery and goal evidence

This extends the Scheduled Tasks and Goals sections in [the HTTP contract](api.md).
All new fields are optional for existing clients.

## Recurring schedules

The existing `schedule` JSON object accepts the following fields.

| Key | Meaning |
| --- | --- |
| `missed` | `skip` skips occurrences at least 90 seconds late, `latest` admits the newest eligible occurrence, `catch_up` retains up to the last N eligible occurrences in order. |
| `catch_up` | Integer 1–10, required with `missed: "catch_up"`. |
| `holidays` | Up to 100 local calendar dates as `YYYY-MM-DD`. Each excludes a full day in the task timezone. Without a policy, dates imply latest-only recovery. |
| `output_path` | A user-declared output used by the client to identify competing schedules. It grants no filesystem access. |

Existing tasks without these recovery fields retain their scheduling semantics.
One-shot tasks reject missed-run and holiday options. For explicit recovery the
admission transaction advances the cursor, writes a terminal `skipped` run for
each excluded occurrence and reserves at most one running occurrence. Run
`occurrence_at` is the original UTC instant in RFC 3339. A restart marks an
unfinished invocation interrupted or reconnects its existing workflow. A
manual invocation has no occurrence and leaves the cursor unchanged.

`POST /scheduled-tasks/preview` returns `next_fire_times` and `offset_change`.
The latter is an empty array or two RFC 3339 instants surrounding the next
timezone offset change. Both arrays omit holidays. List, detail, create and update responses
project the next eligible time over excluded dates while the scheduler still
wakes for those dates to record why it skipped them.

## Saved reports

The existing `destination` JSON object can carry these options.

| Key | Meaning |
| --- | --- |
| `also` | Up to seven additional destination objects. Each has `type` and an explicit `chat_id` for Slack or Telegram, `to` for email or `url` for a webhook. Nesting is invalid. |
| `quiet` | Two distinct local 24-hour times, e.g. `["22:00","07:00"]`. The start is inclusive, the end exclusive. |
| `max_age_min` | 1–43,200 minutes from report completion. A report reaching this age expires before the next send. |
| `heartbeat` | 2–100 consecutive empty scheduled results before a heartbeat. The empty marker is exactly `NO_FINDINGS` after trimming. Silent successful scheduled foreground shell jobs qualify. A manual shell run keeps its full report and leaves the count unchanged. |

The task run and its ordered queue of recipients commit together. The daemon
compares the bytes of the stored report with its saved digest before sending.
Each attempt uses the admitted destination and the existing outbound redaction
filter. An interrupted send is `unknown`, requiring an explicit decision
because the provider may have received it. A successful summary with failed
attachment is `body_only`. A task edit that changes owner or destination, a
paused automatic task, or changed report bytes prevent a queued send.

| Route | Request and response |
| --- | --- |
| `POST /scheduled-tasks/{id}/run` | Optional JSON `{"store_only":true}` suppresses report delivery in this manual run's snapshot only. The underlying command, agent or workflow keeps its own behavior. |
| `GET /scheduled-tasks/runs/{run_id}/deliveries` | Workspace viewers receive an array of `{recipient, kind, state, attempts, updated_at}`. Recipient is zero-based. Only the matching human owner sees `target` and `can_retry`. States are `pending`, `sending`, `sent`, `body_only`, `failed`, `unknown`, `changed`, `expired`. |
| `POST /scheduled-tasks/runs/{run_id}/deliveries/{index}/retry` | Empty JSON body. A human owner with edit permission can claim one `failed` or `unknown` recipient. Success returns `{"ok":true}`. Quiet hours, stale state and concurrent claims can return 409. The saved computation is never restarted. |
| `POST /scheduled-tasks/redactions` | `{"sample":"…"}` up to 32 KiB returns `{"text":"…"}` filtered locally. This checks a sample only. |
| `POST /scheduled-tasks/{id}/stewardship` | `{action, updated_at, username?}` returns the updated task. The owner uses `offer` with an active workspace editor's username or `cancel`. Only the editor named by `pending_owner_id` may `accept`. All transitions pause the task. Acceptance clears the delivery configuration and changes the owner. An edit clears any pending offer. Running or stale tasks reject transfer. Withdrawing a nonexistent offer returns 409 and leaves the schedule untouched. |

## Goal checks

`Criterion.advisory` defaults to false. A goal needs a required outcome.
Advisory observations remain in check output and history. Required checks
determine progress and repeated failures. A repeated signature in consecutive
checks or an A/B/A cycle can hold the loop for human guidance.

Research source references pass from `GoalSpec.links` to `input.goal.sources`.
A Record Behaviour replay imported in the Goal form becomes a command criterion
with the original recorded command, including the full SHA-256 manifest digest,
and the expected result in its text. The recording must remain available.
