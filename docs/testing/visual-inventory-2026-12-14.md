# Visual inventory · 14 December 2026

[Backlog A1](../reports/2026-12-14-otto-product-and-security-backlog.md#task-a1) covers 21 [sidebar modules](../../ui/src/lib/sidebar.ts). The first Chromium sweep captured all 21 plus 15 related routes, including Settings and Help. Each of seven variants produced 36 images and a manifest. All seven checks passed with no uncaught page errors. The sweep exposed two persistent loading states and a misleading API error. A second sweep on the updated UI passed all seven variants.

## Reading the evidence

In the local verification register, A1 groups the original and updated images by route. Under `Evidence/inventory-after/`, look up each route in `<variant>.json` and use `<variant>-<route>.png`, replacing slashes in the route with hyphens. For example, the Settings preview is `tablet-rtl-settings-appearance.png`. The initial images for the three corrected routes are in `Evidence/inventory/`. These files are local and represent the state at this sweep. Earlier changes require their own before images.

| Size | Variants |
| --- | --- |
| 1440 × 900 | `native-light`, `native-dark`, `warm-dark`, `pro-dark` |
| 375 × 812 | `phone-light`, `warm-light-phone` |
| 1024 × 768 | `tablet-rtl` in native dark mode |

### Comparison with the released UI

Two additional Chromium sweeps used the production UI bundles identified
in [Daily journeys](daily-journeys-2026-12-14.md#build-identity) and the
same frozen test daemon. Both passed all seven variants. All 252 pairs
landed at the same destination. Across the original, interim, release
and candidate sweeps, the local comparison index records 1,008 images
with owner, route, screen size, header and file digest. Every sidebar
module and landing route has a capture. No sidebar exemption was needed.

Twelve pairs changed the visible shared header actions or their order,
after normalizing the generated Scratches directory name.

| Area | What changed | Where the previous action lives |
| --- | --- | --- |
| Connections, seven variants | In an empty profile the toolbar no longer offers New connection before a workspace exists. The placeholder list now explains setup. | An administrator can use New connection in the empty workspace, then in the toolbar after adding a connection. The command remains in the palette. |
| Skills Lab, four desktop variants and tablet | Skills, Review and Evaluator now precede the Side panel control. | All four controls remain in the header. The two phone variants kept their prior visible controls. |

On the desktop and phone comparison sheets, the Database and API pages
also replaced confusing first-use states. Appearance gained optional
controls and more content to scroll through. An unchanged list of toolbar
buttons cannot establish that content, shortcuts or a populated workspace
behave the same. The screen pairs cover the starting routes. The separate
saved report, database grid and daily journey evidence covers selected
states inside a module. The comparison does not cover every dialog,
provider result or native window.

The [sweep](../../ui/e2e/desktop-ux-audit-sweep.spec.ts) checks visible content, height, page overflow, direction and theme. Its three-second network-idle wait can expire before data settles. The manifests list visible shared header actions only. Manual review used contact sheets for both native desktop modes and the native light phone view, selected full images and the focused captures below. It did not cover every image at full resolution, physical devices, keyboard paths, contrast or pixel comparisons.

## Verification after correction

In [the first-use checks](../../ui/e2e/desktop-workspace-first-use.spec.ts), Connections and Database explained how to add a workspace. The API client received a readable setup reply instead of reporting that Otto was offline. Setup opened and Escape restored focus at 375 and 1280 pixels in Chromium and WebKit. The empty workspace list was simulated. The Scratch setup conflict came from a fresh daemon. A separate simulated service failure offered Retry and preserved the unsent URL. No request was sent to the example destination. See F1 in the evidence register.

## Initial findings and questions

Owners are [source areas](../../ui/src/shell/pages.svelte.ts) relative to `ui/src/modules/`. Questions flag interactions to test. There is no usage data here to justify hiding a command.

**Shell** (`ui/src/shell/`). In `native-light-api.png` the green “live” status and red daemon error give conflicting signals. Check what each describes. On phones the bottom bar highlights Menu across several pages, so the page title carries the location.

| Route | Owner | Initial observation or question |
| --- | --- | --- |
| `home` | `home` | Empty Needs you, Working and Pinned sections share the first screen. Is adding a widget easy to find? |
| `agents` | `agents` | The list of green CLI checks pushes workspace setup down the phone screen. |
| `threads` | `threads` | The permission note and shortcuts compete with the first prompt on phones. |
| `rooms` | `rooms` | Join room sits in the toolbar and Start a room in the center. Can a guest distinguish the two? |
| `rooms/recaps` | `rooms` | Is Local engines needed beside Refresh before any recap exists? |
| `workflows` | `workflows` | Runs and Workflows sit above a workspace prompt. Does selecting either explain the prerequisite? |
| `scheduled-tasks` | `scheduled-tasks` | The title repeats the selected tab. The sidebar calls this group Personal Agents. |
| `personal-agents` | `personal-agents` | The same three tabs appear under a different title. Check that switching tabs preserves orientation. |
| `loops` | `loops` | Go to Workflows competes with a no-workspace message on the legacy page. |
| `ide` | `ide` | Scratches opens with no file selected. Do Run, Debug and Stop clearly communicate availability? |
| `git` | `git` | Are Open a repository and Add repository distinct enough in the empty view? |
| `product` | `product` | New and Import story appear together. Can a first-time user predict which accepts existing work? |
| `design/create` | `design-hall` | Product opens here from the sidebar. Does Pick a workspace first offer an obvious path forward? |
| `design` | `design-hall` | Import and New in the header compete with the creation prompt and file import below. |
| `design/brand` | `design-hall` | Does the Design Hall breadcrumb lead back to the expected Product tab? |
| `design/learned` | `design-hall` | Proposed and Active are visible before a workspace is selected. Are the counts meaningful then? |
| `canvas` | `canvas`, `design-hall` | Redirects to `#/design/studio/whiteboard`. The relocation notice and empty state compete for attention. |
| `vault` | `vault` | Does the No vault selector offer the same entry point as Add vault? |
| `skills-eval` | `skills-lab` | The skills list, instructions and reference panel present three dense columns on desktop. |
| `connections` | `connections` | Initial captures show placeholders below Search. The focused check confirmed the wait never ended without a workspace. |
| `database` | `database` | The Connections heading and placeholders give little indication of how to open a table. A missing workspace prevented loading from finishing. |
| `brokers` | `brokers` | No workspace selected refers to the sidebar. Can phone users find the workspace selector when the sidebar is collapsed? |
| `aws` | `aws` | Check whether the account setup text makes the first step clear on a narrow screen. |
| `kubernetes` | `kubernetes` | Is Refresh clusters useful alongside Add cluster when none are configured? |
| `containers` | `containers` | The green running badge and empty container list describe different things. Check the runtime name at phone width. |
| `ci` | `ci` | Can users distinguish Add connection here from the separate Connections page? |
| `api` | `api` | Initial Collections error claims the daemon is unreachable. On phones Retry dominates the page. The first-use checks cover this state. |
| `browser` | `browser` | New tab and Open a URL both invite a first action. Where does keyboard focus land? |
| `mcp` | `mcp` | Six tabs share one row. Are Approvals and Audit discoverable at phone width? |
| `insights` | `insights` | Can users distinguish running one report from turning on a schedule? |
| `usage` | `usage` | Remaining plan limits dominates the empty usage view. Check whether users can distinguish missing data from zero usage. |
| `settings` | `settings` | The device, user and shared scope labels repeat down the phone list. Can users scan for a setting quickly? |
| `settings/appearance` | `settings` | Task layout, preview and theme controls share a pane. Which choices apply immediately? |
| `settings/plugins` | `settings` | Check whether the install path and Browse button fit together on phones. |
| `settings/users` | `settings` | The root account row sits above a second explanation. Is the next action clear for a sole administrator? |
| `walkthroughs` | `help` | Help combines a guide list, video and chapter links. Check whether the active chapter stays visible during playback. |

**Focused evidence outside the route sweep**

- IDE Security (`ide/security`) appears inside a project. In `screens/security-desktop-browser-saved-view.png` and its `-dark` variant, the expanded form presents eleven fields. In `screens/security-report-counts.png`, group, report and filtered counts share a small area. Can readers distinguish visible findings from the report total? These are component captures only.
- Database (`database`) has a separate simulated grid in `db-evidence/chromium/{before,after,reopened}-{light,dark}.png`. The query editor, table tree and results share space. Check whether a hidden column is easy to discover after reopening. The fixture uses no live database.
