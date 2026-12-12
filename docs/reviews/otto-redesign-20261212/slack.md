# Slack and MCP approvals

## What changed

- Otto used to offer **Always allow** on requests that require a fresh human decision. A personal Slack post could create a rule for bot posts while still prompting the next time the agent acted as the person. Threads and MCP Activity now offer one-time decisions for mandatory requests. The card explains why.
- A session rule used to require a terminal session. Structured threads use a separate table. Migration 0276 adds a nullable reference to that table and removes the rule when its thread is deleted. Existing terminal rules keep their original references. The manual rule picker now includes open threads in the selected workspace. The requesting session link in MCP Activity now opens the original thread.
- The catalog distinguished a single workspace or thread poorly from a global grant, hid approval state on mobile, and omitted filtered rules. It now shows the scope and identifies bot-only approval. The global switch tracks unrestricted global per-tool rules. The thread action spells out that it creates a workspace rule and waits for the catalog to confirm eligibility.
- A malformed **Only when** entry could silently lose part or all of its filter. Incomplete or duplicate pairs now block saving. An irreversible action's confirmation only applies to the selected tool. Each rule write invalidates the daemon cache, and a read started before a write cannot refill it with an obsolete snapshot.

## A missing phone prompt

An isolated iPhone WebKit run reproduced a separate issue twice. SQLite had a pending request and the phone showed Working. The browser had read an empty approval list at startup. The live event arrived during that response’s two-second cache window. Only the desktop Navigator invalidated that cache. The shared API now invalidates on each change and resynchronization. A delayed pre-event response cannot fill the cache again.

The regression uses the real local MCP bridge with a fake Claude agent. The phone showed the 44 px Deny control, the waiting tool heard the denial and the card disappeared. The desktop suite also covered one-time approval, a worker asking through its parent and surviving a provider switch. All targets were disposable local workspaces. The companion unit test is `ui/unit/pendingMcpApprovals.test.ts`.

## What still asks

Enabling a tool makes it callable. A matching auto-approve rule can cover Slack bot posts and reactions. A personal-agent team grant permits an agent to request use of the owner's identity. An agent acting as the person still needs approval for each post, reaction and read cursor change. The global default, a bot rule and a team grant cannot override that requirement.

**MCP → Activity → Audit** shows the decision and matching rule. A provider may independently ask for permission before reaching Otto. The original prompt and caller identity were unavailable, so the cause of that specific prompt remains unconfirmed.

## Verification

- 72 focused UI tests passed across MCP, thread attention, approval options and the home approvals queue.
- Eight isolated Playwright checks passed in desktop Chromium and iPhone portrait WebKit across `desktop-mcp-auto-approve`, `desktop-threads-mcp-ask` and `threads-mcp-ask-mobile`. These exercised the live UI with a prebuilt test daemon, simulated personal Slack cards and a fixture thread list. Desktop and phone checks both opened the requesting thread from Activity and verified the same pending approval appeared there.
- The initial Rust run passed 62 tests across `otto-mcp`, `otto-server` and `otto-state`. The new router test used an invalid thread timestamp to stop a bot request before credential lookup, asserted the matching rule, checked that a sibling session still prompted, and checked that `user` and `me` needed personal approval. It verified rule deletion with the thread. The catalog and cache code subsequently moved into their owning crates and gained extra assertions. See the [shared checklist](checklist.md) for verification of those final edits.
- No real Slack account, token or channel was used. Message delivery and provider-native prompts were outside this verification.
