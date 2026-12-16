# Connections in Otto 0.8.1-rc.1

These are design judgments out of 10 for the implemented interface. A 9 means the tested task works cleanly with room for refinement. A 10 highlights a particularly strong result for that task.

| Section | Design | Usability | UX | Foundations | Polish | Power | Safety | Access |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| [Library & layout](desktop-browser-library-light.png) | 9 | 9 | 9 | 10 | 9 | 9 | 9 | 9 |
| [Search & filters](desktop-browser-search-staging.png) | 9 | 10 | 9 | 9 | 9 | 10 | 9 | 9 |
| [Names & SSH routes](desktop-browser-library-dark.png) | 9 | 9 | 9 | 10 | 9 | 9 | 10 | 9 |
| [Pins, folders & recents](desktop-browser-inspector.png) | 9 | 9 | 9 | 9 | 9 | 9 | 9 | 9 |
| [Sessions & drafts](desktop-browser-drafts.png) | 9 | 9 | 10 | 9 | 9 | 10 | 9 | 9 |
| [Close & return](connections-one.png) | 9 | 10 | 10 | 10 | 9 | 9 | 10 | 9 |
| [Details & actions](desktop-browser-inspector.png) | 9 | 9 | 9 | 9 | 9 | 9 | 10 | 9 |
| [New & edit](new-connection.png) | 9 | 9 | 9 | 9 | 9 | 9 | 9 | 9 |
| [Errors & recovery](tunnel-retry.png) | 9 | 9 | 9 | 9 | 9 | 9 | 10 | 9 |
| [Phone & keyboard](conn-list-320.png) | 9 | 9 | 9 | 9 | 9 | 9 | 9 | 9 |

## What we checked

- **Library & layout**. Compact mode fits at least 15 complete profiles at 1280 × 800. Sort columns within folders.
- **Search & filters**. AMS narrows 125 profiles to 30. Staging leaves 10. Reversing the data on refresh keeps the selected ID and Enter opens it.
- **Names & SSH routes**. Saved names lead. A separate line identifies the SSH gateway. Short IDs distinguish identical names and hosts.
- **Pins, folders & recents**. Show in folder returns to the nested profile. Visiting Recent preserves the library’s sort, selection and scroll position.
- **Sessions & drafts**. A draft outside the filter takes two clicks to resume. With 12 sessions, searching for draft finds three editors.
- **Close & return**. The first × stays in place through one, two and one tabs. The last tab stays closed during refresh. Reopening restores the unsent query.
- **Details & actions**. Inspect a production profile without connecting. Escape returns focus. Details identifies the profile, destination, tunnel and folder.
- **New & edit**. Paste a URI or pick an engine. Tests cover preserving TLS settings on edit and omitting credentials on duplication.
- **Errors & recovery**. Editing clears a stale tunnel failure. The next explicit test uses the corrected gateway. An ended SSH session can be reconnected.
- **Phone & keyboard**. At 320 and 390 CSS pixels, long names wrap. Tested phone list controls meet the 44 × 44 target. The picker supports arrow keys, Enter and Escape.

## Evidence

Playwright drove Otto against an isolated local daemon with synthetic profiles and simulated database responses. SSH exit tests used an invalid hostname and live terminal tests used a disposable local command. Checks covered keyboard behavior, accessible names, focus and touch geometry. No live production database, physical phone, manual VoiceOver session or independent user study was involved.

These are unedited Playwright captures. In `ui/e2e`, run `desktop-connection-selection.spec.ts` for directory, details and picker views, `desktop-connections-list-states.spec.ts` for the close sequence, `desktop-connection-targets.spec.ts` for phone views and `desktop-connections-list-flow.spec.ts` for the form. Set `OTTO_E2E_SHOTS` to an absolute output directory.

[Two tabs](connections-two.png) · [One tab](connections-one.png) · [Phone picker](conn-drafts-320.png)
