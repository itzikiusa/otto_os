# Foundations

The design tokens and low-level rules: colour, type, spacing, radius, elevation,
layers, translucency, motion and icons.

The token definitions are in [tokens.css](../../../ui/src/lib/tokens.css). Shared styles live in [app.css](../../../ui/src/app.css).

---

## 1. Colour

### 1.1 Themes and schemes

- Never branch on the theme in component CSS. The tokens already change per
  theme and scheme. `html[data-scheme='dark'] …` overrides belong in
  `tokens.css` (and, for now, the highlight.js colours in `app.css`), not in
  modules.
- Never hard-code the accent (`#0a84ff`). It is blue only in Native: violet in
  Pro Dark, green in Warm, and anything at all with a custom accent.
- Test every new surface in at least Native light and Native dark. Check Warm
  dark if you use accent fills, because its accent is bright enough that
  `--accent-contrast` flips to dark text.

### 1.2 Token reference

**Surfaces**, lowest to highest. This is also the elevation ladder:

| Token | Use for |
|---|---|
| `--bg` | Window and page background, content behind cards (and the base under the toolbar glass) |
| `--bg-sidebar` | Sidebar tint (see [§7 Translucency](#7-translucency-vibrancy-and-the-ambient-backdrop)) |
| `--surface` | Cards, sheets (Modal), popovers, menus, toasts, list panes |
| `--surface-2` | Inputs, wells, code blocks, hovered buttons, empty-state icon tile |
| `--surface-3` | Pressed or nested wells, a selected cell inside a `--surface-2` well. Use sparingly. |
| `--term-bg` | Terminal and log panes only |

**Lines and interaction**

| Token | Use for |
|---|---|
| `--border` | Hairline borders: cards, inputs, dividers inside content |
| `--separator` | The quieter hairline between chrome and content: the `PageHeader` bottom edge, the sidebar's inline-end edge, the status bar's top edge, a Modal footer, stat dividers in Home widgets |
| `--border-strong` | Emphasised borders: focused/selected cards, drag targets, the agent-content rule (see patterns.md) |
| `--hover` | Hover wash on rows and ghost controls (7% of `--text`, works on any surface) |
| `--scrim` | The dimmed backdrop behind a `Modal` or `Drawer` (incl. the phone "More" drawer) (per scheme) |
| `--scrim-soft` | A lighter backdrop for the command palette, which should keep the page legible |
| `--scrim-media` | The veil behind a caption or control sitting on an image, video or 3D viewport (same in both schemes; text on it is white) |

**Text**

| Token | Use for |
|---|---|
| `--text` | Primary text, titles, values |
| `--text-dim` | Secondary text: subtitles, metadata, labels, placeholders, dim icons |

**Accent.** Each variant has one job:

| Token | Use for | Never for |
|---|---|---|
| `--accent` | Indicators: active icon tint, progress fills, focus-adjacent marks | Text, a fill under text, or a bar down the side of a selected row |
| `--accent-text` | Links, accent-coloured labels, `.chip.accent`, breadcrumb hover, focus outlines/input borders | Large fills |
| `--accent-solid` + `--accent-contrast` | A filled primary button and its label (`.btn.primary`) | Anything that isn't the one primary action |
| `--accent-soft` | "On" toggles, a selected card, accent chips (14% tint) | Side-surface selection (that is `--sel-fill`), large backgrounds, whole cards |

**Sidebar surfaces** (0.7.1 redesign; dark and light values in `tokens.css`):

| Token | Use for |
|---|---|
| `--sel-fill` + `--sel-edge` | The one selection pill: Navigator, Rail, list-pane and inbox rows, trees, the Side-panel strip, the selected part of tabs and switches. Always with weight 600 |
| `--field-fill` | The quiet search field: a filled, borderless input with a magnifier (`.side-search`, `.input-group` and a bare `<input class="input" type="search">` get it without module CSS), and the track of tabs and switches |
| `--tint-<group>` | Navigator / Rail group icon tints — graphics only |
| `--knock` | The mark knocked out of a `StatusGlyph` disc (✓ ✕ ! ? shield) |
| `--run-track` | The running ring's track (its arc is `--status-working`) |
| `--badge-needs-*` / `--badge-fail-*` / `--badge-solid-*` | Live Navigator / Rail / BottomNav badges and the Now block's count |
| `--env-dev` / `--env-prod` | The workspace environment dot — always beside the word |

**Semantic tones** (text-safe). The bare name is ≥ 4.5:1 on `--bg`, `--surface`,
`--surface-2` and on its own `-soft` tint in every theme:

| Tone | Text/icon | Tinted background | Filled | Meaning |
|---|---|---|---|---|
| danger | `--danger` | `--danger-soft` | `--danger-solid` (white text; the confirm button only) | failed, destructive, error, prod |
| warning | `--warning` | `--warning-soft` | — | needs attention, pending, degraded, dirty |
| success | `--success` | `--success-soft` | — | passed, healthy, done, connected |
| info | `--info` | `--info-soft` | — | informational, neutral-positive, in progress (non-live) |

**Status indicators.** Dots, bars and rails only; they only need 3:1 as
graphics. They are what `StatusDot` renders:

| Token | State |
|---|---|
| `--status-working` | live and actively working (pulses) |
| `--status-idle` | idle |
| `--status-exited` | exited or failed |
| `--status-warn` / `--status-warn-soft` | attention: needs you, ahead/behind, waiting (a suspended session is a hollow idle ring, not amber) |

Use a tone token for text and a status token for dots. Don't write a status
label in `--status-working`; use `--success`.

### 1.3 Semantic usage: do and don't

- **Colour never carries meaning alone.** Always pair it with a word, an icon
  or a shape. `StatusDot` has a `title`; chips carry text; diffs carry `+`/`−`.
- **No categorical rainbows.** Label sources and kinds (Jira, GitHub, Slack…)
  with neutral chips and their icon, not eight hues. (Run with Otto's source
  chips are the known offender.)
- **Studio badges** (Design Hall) are the one categorical exception:
  `--studio-frames`, `--studio-graphics`, `--studio-site`, `--studio-3d`,
  `--studio-whiteboard`, `--studio-brand` and `--studio-spatial` fill a
  studio's small badge tile behind a `--studio-glyph` icon, always next to the
  studio's name. They are never text, status or a large area.
- **Git worktree identity**: `--worktree` (pip fill, tints, borders) and
  `--worktree-text` (text-safe) mark a branch checked out in another
  worktree, so it never reads as the local-branch accent. Defined per scheme.
- **Chart series** use the categorical palette `--cat-1…6` (per scheme,
  graphics only: bars, segments, legend swatches — never text or status).
  Always pair a series with its legend label. Other kinds (sources, features)
  are told apart by icon and label on a neutral chip.
- **Agent identity has no colour token.** An agent is told apart by its
  provider icon and name (`AgentChip`, `AgentByline`) on neutral chrome — never
  by the accent or an extra hue — so there is no `--agent` token. See
  [patterns.md → Agent-authored content](./patterns.md#2-agent-authored-content).

### 1.4 Contrast: measured values

Review new color combinations against WCAG AA. The [token contrast tests](../../../ui/unit/tokenContrast.test.ts) measure the shared text and accent combinations across schemes.

- Use the syntax and find-highlight tokens for code.

- Tones are safe on `--bg`, `--surface`, `--surface-2`, `--surface-3` and their
  own soft tint. Don't put a tone on another tone's tint (for example
  `--warning` text on `--danger-soft`).
- Nothing on a `--accent-solid` fill except `--accent-contrast`. Don't assume
  white: Warm dark uses near-black.
- Text over an image or a translucent material must be checked against the
  **worst** backdrop it can sit on. See [§7](#7-translucency-vibrancy-and-the-ambient-backdrop)
  for the measured glass table.

### 1.5 Where literal colours are still allowed

Use a token in module styles. Reserve literal colors for:

- brand marks (`ProviderIcon`'s Claude/Codex/Antigravity art)
- the terminal palette (`lib/termtheme.ts`)
- user content previews (iframes, device frames, a designed site on a canvas)
- the find-in-page highlights and highlight.js colours in `app.css`. These are
  existing exceptions; move them into tokens when you touch them.
- black-alpha shadows (`rgba(0,0,0,.x)`)

Everything else uses a token. When migrating an old module, map:

| Legacy | Use |
|---|---|
| `--fg` | `--text` |
| `--fg-muted`, `--muted`, `--text-muted`, `--text-2/3` | `--text-dim` |
| `--mono` | `--font-mono` |
| `--radius` | `--radius-m` |
| `--bg-2`, `--bg-secondary`, `--surface-raised` | `--surface-2` |
| `--border-1` | `--border` |
| `--ok`, `--warn`, `--red` | `--success`, `--warning`, `--danger` |
| `#7ee787` / `#febc2e` / `#ff5f57` etc. | the matching tone |

---

## 2. Typography

Two families only:

- `--font-ui` (the system font: SF Pro)
- `--font-mono` (`ui-monospace`, SF Mono, Menlo)

### 2.1 Scale

| Token | px | Use |
|---|---|---|
| `--fs-xs` | 11 | **The floor.** Metadata, chip text, hints, section titles (uppercase), table meta columns |
| `--fs-s` | 12 | Secondary body, the `PageHeader` subtitle, labels, small buttons (`.btn.small`), segmented controls, code and mono (`code`, `pre`, `.mono`) |
| `--fs-m` | 13 | **Body default** (`body`), buttons, inputs, list rows |
| `--fs-l` | 15 | The page title (`PageHeader` h1), page-level empty-state title |
| `--fs-xl` | 18 | Hero numbers in KPI tiles, rare in-content headings |
| `--fs-2xl` | 22 | Dashboard hero figures; the top heading of long-form **content** (a walkthrough step, an article in the browser's reader view); a number card's empty dash — never chrome |
| `--fs-hero` | 28 | The wordmark on the boot, sign-in and onboarding screens; the single big number of a data-viz number card (`database/Chart`) — never body or page titles |

- Use the shared type scale. Sub-11 px counters are decorative. Text inputs can use 16 px to prevent iOS Safari from zooming on focus.

- **One title size.** Every page title is `--fs-l`/600 in `PageHeader`. Don't
  give a page a bigger h1. (Legacy `.page-header h1` is aligned to `--fs-l`.)
- **Content exception.** Rendered long-form content — a walkthrough step
  (`help/Walkthroughs`), an article in the reader view (`browser/ReaderView`),
  markdown bodies — is a document, not chrome: its own top heading may use
  `--fs-2xl`/600 (and `--fs-xl` below it). The page title above it in
  `PageHeader` still stays `--fs-l`.
- Track uppercase micro-labels at .06em and larger titles at -0.01em.

- **Weights:** 400 (body), 500 (buttons, labels, chips), 600 (titles, active
  nav item, table headers). No 700/800 in chrome.
- **Uppercase micro-labels** exist in one form only: `.section-title`
  (`--fs-xs`, 600, `letter-spacing: .06em`, `--text-dim`). Don't invent
  9–10 px letter-spaced labels.
- **Mono** for identifiers, paths, hashes, commands, code, and numbers in
  columns. Add `font-variant-numeric: tabular-nums` to columns of numbers,
  sans or mono, so digits line up.

---

## 3. Spacing and sizing

The scale is **2 px steps up to 24 px, 4 px steps above** (28, 32, 40, 48…).
The named rungs are tokens in `tokens.css`:

| Token | `--sp-1` | `--sp-2` | `--sp-3` | `--sp-4` | `--sp-5` | `--sp-6` | `--sp-7` | `--sp-8` | `--sp-9` |
|---|---|---|---|---|---|---|---|---|---|
| px | 2 | 4 | 6 | 8 | 12 | 16 | 20 | 24 | 32 |

Prefer the tokens in new shared primitives; a literal px value on the scale is
fine in module styles. The half-steps 10, 14, 18 and 22 px are allowed for
control internals (button side padding, row padding) and must not be used for
layout gaps between groups. Odd values (3, 5, 7, 9, 11, 13 px) are off the
scale: `ui-guards` ratchets them (`off-grid-spacing`), and the remaining
baseline is virtualized rows whose JS assumes a pixel height.

Gaps: 6 px between toolbar controls, 8 px between related controls, 12 px
between groups, 16–24 px between sections. Line things up to a shared left
edge instead of adding more space.

Control-state and size tokens (`tokens.css`):

| Token | Use |
|---|---|
| `--disabled-opacity` | Shared disabled-control treatment |
| `--hit-min` | Minimum touch hit area for custom controls. Shared buttons already apply it. |
| `--prose-readable` | Reading width for chat and prose surfaces. Whole pages use `PageBody width="readable"`. |

---

## 4. Radius

| Token | px | Use |
|---|---|---|
| `--radius-s` | 5 | Controls: buttons, inputs, icon buttons, nav rows, the focus ring |
| `--radius-m` | 8 | Cards, list items, code blocks, skeleton rows |
| `--radius-l` | 12 | Sheets (Modal), popovers, the notification panel, Home widgets and glance cards, the empty-state icon tile, the floating bar |
| `999px` | pill | `.chip`, `.pill-toggle`, status pills |

Don't use 3 px, 4 px, 6 px or `99px`. (4 px inside the `.segmented` track is
the one existing exception.)

---

## 5. Elevation and shadow

Elevation comes from **surface steps and hairlines first, shadow second**.
There are three levels, each with one token:

| Level | What | Token |
|---|---|---|
| 0: the page | `--bg` (and, on Home, the ambient backdrop) | none |
| 1: content cards | `.card`, Home widgets and glance cards, the empty-space panel on Home: `--surface` + 1 px `--border` | `--shadow-card` (a whisper: 1–2 px, low alpha, tuned per scheme) |
| 2: floating layers | Modal sheets, menus, popovers, the palette, the floating bar | `--glass-shadow`, with a `--glass-border` hairline |

- `.card` carries `--shadow-card` globally, so a card rests just above the page
  and above the ambient backdrop on Home. Don't add a stronger shadow to "lift"
  a card; change its surface step or its border (`--border-strong`) instead.
- Floating layers share one family: `--glass-border` + `--glass-shadow`, whether
  the surface is glass (menus, palette) or opaque (Modal). The legacy
  `--shadow` alias is retired; toasts and popovers use `--glass-shadow` too.
- The selected row, tab or segment has the hairline of `--sel-edge`. That is
  the only other in-flow shadow.

Don't stack shadows, add coloured glows, or invent a fourth level.

---

## 6. Layers (z-index)

The layers are `--z-*` tokens in `lib/tokens.css`. Put new UI in one of them
(`z-index: var(--z-modal)`); don't invent a number. `npm run check` ratchets
z-index literals outside the in-pane range (−1…10).

| Layer | Token (value) | Who |
|---|---|---|
| In-pane stacking | literal 1–10, `--z-sticky` (10) | sticky headers, resize handles, the right-panel edge (5); in the agents grid: pane chrome ≤ 5, split/tile dividers 8, corner grip and pane close 9, the drag-drop veil 10 |
| Floating bar | `--z-floating-bar` (40) | `FloatingBar` over the content column (below every sheet and menu) |
| Mobile chrome | `--z-mobile-nav` (60), `--z-drawer` (90, +1) | `BottomNav`, `Drawer` (90–91; the phone's one Navigator drawer, the Side panel sheet and `DetailPane` sheets) |
| Command surfaces | `--z-command` (150) | `Palette`, `ShortcutsOverlay` |
| Sheets | `--z-modal` (200) | `Modal` (and so `ConfirmDialog`) |
| Toasts | `--z-toast` (300) | `Toasts` |
| Find bar | `--z-find` (9000) | `FindInPage` |
| Menus | `--z-popover-backdrop` (9998), `--z-popover` (9999) | `ContextMenu` backdrop and menu, `NotificationBell` popover |

Rules:

- **A new dialog is a `Modal`.** Don't hand-roll a fixed overlay with its own
  z-index. Hand-rolled overlays at z-index 50 have ended up *under* the mobile
  bottom nav, and they don't register with `ui.pushModal()`, so the native
  browser webview paints over them.
- A menu opened from inside a Modal still goes through `ctxMenu`, which sits
  above sheets.
- Nothing goes above `--z-overlay-max` (9999).
- **Contain a component's own stack** with `isolation: isolate` (or `contain:
  paint`, as the terminal does) when its internals use the in-pane range and
  it hosts no fixed overlay. Don't isolate a container that renders a
  non-portalled `Modal` or lightbox — the overlay would be trapped under its
  later siblings and the app chrome.

---

## 7. Translucency, vibrancy and the ambient backdrop

Use the ambient backdrop on Home and the shared glass materials for chrome.

### 7.1 Tokens and classes

Use `.sidebar-material` for navigation, `.chrome-material` for header and status bars, and `.glass-raised` for floating menus and popovers. The definitions are in [app.css](../../../ui/src/app.css).

### 7.2 The rule: glass is for chrome, never for content

| Glass allowed (chrome) | Always opaque (content) |
|---|---|
| Sidebar / Rail | Tables, grids, result sets |
| The toolbar strip (`PageHeader`) and the status bar | Editors, terminals, diffs, logs |
| Menus, popovers, the palette, the menu-bar popover (`#/tray`) | Forms and settings bodies |
| The floating command bar | Modal sheets: they hold forms, so they are opaque `--surface` with the glass edge and shadow |
| The ambient backdrop on Home, around the widgets | Anything the user reads for more than a glance |

The content column (`.center` in the shell) is always `--bg`. Only **Home**
paints the ambient behind its content, and only around opaque cards.

### 7.3 The contrast contract

The [ambient contrast tests](../../../ui/unit/ambient.test.ts) composite the shared glass tints over representative backdrop extremes.

Rules that follow:

1. **Only `--text` sits straight on the backdrop.** `--text-dim` is not AA on
   the raw ambient; put secondary text on a card or on glass.
2. **Raised glass assumes app content behind it.** It is measured over the
   scheme's own surfaces for `--text-dim` and over black and white for
   `--text`. Keep dim text in menus short (shortcut hints, meta).
3. Use the shared materials so reduced-transparency settings and no-blur fallbacks take effect.

4. **One level of glass.** Never put a translucent surface on top of another
   translucent surface. (A menu opened from a menu is fine: each one sits over
   content.)

---

## 8. Motion

Motion confirms an action or shows live state. It is never decoration.

| Use | Duration / easing | Examples |
|---|---|---|
| Hover and press feedback | 120–140 ms `ease-out` | `.btn` (130 ms), `.icon-btn`, `.segmented`, `.pill-toggle` |
| Enter/leave of a floating layer | 140–160 ms `ease-out`, fade plus ≤ 8 px translate, scale ≥ 0.985 | `Modal` backdrop fade and sheet-in |
| Live state (continuous) | 1.4–1.6 s ease-in-out loop | `StatusDot` working pulse (`otto-pulse`), `Skeleton` shimmer |
| Busy ring | 0.8 s linear spin | the shared `.spinner` (`otto-spin`) |

Rules:

- Keep UI feedback at 200 ms or less. No bounces, springs or parallax.
- Continuous animation is **only for live state**: something is working right
  now, or loading. A finished or failed item stops animating.
- Don't animate data changes: rows arriving, numbers ticking. Update them in
  place. **Data bars and meters** (usage bars, progress fills, the done-contract
  ring) show their value — no `transition` on `width`, `inline-size`,
  `flex-basis` or `stroke-dasharray` (`data-bar-transition` ratchet). Chrome
  that changes size because the user dragged it, or a bar morphing between
  its own states (the floating command bar), is marked `ui-guards: allow`.
- Add a reduced-motion treatment where instant CSS animation still conveys the wrong state. For example, a busy indicator can use a static ring.

- Use `scrollBehavior()` and `motionMs()` from `lib/motion.ts` for script-driven motion.

- Use the shared spinner, pulse and entrance animations. A local animation needs a distinct purpose, such as a cursor blink.

---

## 9. Icons

Use [Icon.svelte](../../../ui/src/lib/components/Icon.svelte) for interface icons.

- Use `asIcon(value, fallback)` / `isIconName()` for strings from data. Don't
  write `as IconName`.
- **Sizes:**

  | px | Where |
  |---|---|
  | 12 | inside `.btn.small`, chips, inline with `--fs-xs`/`--fs-s` text, and the caret of a split button or disclosure (no smaller caret) |
  | 13–14 | inside `.btn`, `.icon-btn` and toolbars (14 is the toolbar minimum) |
  | 16 | nav rows, the `PageHeader` icon, standalone |
  | 20 | **phone touch chrome only**: `BottomNav`, `MobileActionBar` and the mobile top bar (`shell/App.svelte`) |
  | 24–26 | empty-state / placeholder tiles only |

- **Adding an icon:** add a path to `paths` in `Icon.svelte`'s module script. It
  should be drawn for 16×16 as strokes in the same visual weight, with a
  one-line comment if the metaphor isn't obvious. Check it at 12 px and at
  16 px.
- **One icon per module.** Sidebar icons must be unique across
  `SIDEBAR_MODULES`, because the collapsed Rail shows icons only. The registry
  uses `book` (Vault), `compass` (Browser), `server` (MCP) and `calendar`
  (Scheduled Tasks) to remove the old `globe`/`plug`/`clock` collisions. Don't
  reuse a module's icon for a different module.
- **One icon per concept.** Don't give two adjacent buttons the same icon (as
  "Ask AI" and "Ask in English" once did).
- **No glyph characters as icons** in new code: `✕ × ⋯ → ▸`. Use `x`,
  `chevronRight` and so on; for "more" use `more` (`PageHeader`'s overflow
  button and Home's widget menu do). Existing exceptions: the Modal and toast
  close `✕`.
- **Provider marks** (Claude, Codex, Antigravity, custom providers) come from
  `ProviderIcon`, never from `Icon`. Every provider gets a mark; custom ones
  get a deterministic monogram tile.
- Icons inherit colour. Dim icons use `--text-dim`, the active nav icon uses
  `--accent`, and destructive icons take `--danger` only inside a destructive
  control.
