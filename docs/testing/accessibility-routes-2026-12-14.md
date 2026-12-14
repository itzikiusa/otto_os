# Accessibility checks for entry routes

This review covers route entry and selected interactions in the 14 December
working copy. The [visual inventory](visual-inventory-2026-12-14.md) identifies
the corresponding screens. The checks use an isolated local daemon and
synthetic data.

## What changed

The old [baseline](../../ui/e2e/a11y-baseline.json) was an empty object.
Axe failed critical violations across all pages, but no page enforced serious
violations. The reviewed baseline covers 34 page identifiers, Settings
Appearance and Users, and the whiteboard destination of the Canvas redirect.
Each entry permits zero serious violations. Recording still runs the assertion.
The merge script refuses to add exceptions, and the page coverage unit test
guards against removing an entry.

Each engine first reported three serious occurrences across 72 entries. Home
omitted the visible space number twice. API omitted the blank request tab's
method on desktop. With those names corrected, each engine returned zero
violations across 180 checks. These used 36 routes at 1440 × 900 and 390 × 844
in native light and dark, plus 1024 × 768 in dark RTL.

A delayed retry revealed a separate critical issue. The collection tree
exposed an empty state and row actions as direct children. The empty state
now uses a named group. Each populated item contains its controls and points
to its visible label. Filter counts stay mounted outside the tree. The
[entry tests](../../ui/e2e/desktop-entry-access.spec.ts) also check focus
after cancellation, nested keyboard navigation and retained request drafts.
The [Appearance tests](../../ui/e2e/desktop-appearance-continuity.spec.ts)
exercise filtered search, a context menu, a preview dialog and a failed
preview. API request tabs include visible DEL and OPT abbreviations as
well as their full method names. A separate test reproduces this with a
draft and checks that switching methods sends no request.
The [toolbar tests](../../ui/e2e/desktop-dense-toolbars.spec.ts)
cover Skills Lab and Containers, including cancellation of both confirmations.

The mobile page tests use a named level-one heading in Threads. The list
shows Threads, while the detail uses a thread breadcrumb. The three profiles
below passed all nine Threads checks for size, overflow and accessibility.

## Repeat the checks

From ui with the local test prerequisites installed, select an unused test
slot and ports. The suites start disposable services.

```sh
export OTTO_E2E_SLOT=42 OTTO_E2E_PORT=7842 OTTO_E2E_PW_PORT=5242 OTTO_E2E_SWEEP_ORPHANS=0
npm run test:unit -- unit/pagesCoverage.test.ts unit/sidePanes.test.ts
npm run test:e2e -- --project=desktop-browser --project=desktop-webkit e2e/desktop-entry-access.spec.ts e2e/desktop-appearance-continuity.spec.ts e2e/desktop-dense-toolbars.spec.ts e2e/desktop-workspace-first-use.spec.ts
npm run test:e2e -- --project=iphone-portrait --project=ipad-landscape --project=android-phone e2e/pages.spec.ts e2e/theme.spec.ts e2e/rtl.spec.ts
```

## Manual checks remaining

Axe identified areas requiring human review. In each engine, 172 of the 180
states had an undecided contrast check, 38 an undecided visible-label check,
19 an undecided prohibited-attribute check and 11 an undecided child-role
check. A single page can count in several groups. Browser assertions verify
exposed names and live-region text. VoiceOver speech, timing, hardware
gestures and every populated module still need a human check.

With VoiceOver enabled, select Home space 01 and confirm that its position
and name are announced together. In API, move between the folder and request
with the arrow keys, open and close the request menu, and filter from one
match to none. Confirm that the count is spoken once and focus returns to
the same row after closing the menu. In Appearance, cancel the enlarged
preview during a failed image load and confirm that the opener regains focus.
