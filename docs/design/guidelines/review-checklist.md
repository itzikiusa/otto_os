# UI review checklist

The author runs this before asking for review, and the reviewer (a person or
an agent) runs it on every PR that touches `ui/`. The links go to the rule
behind each item.

---

## 1. What the tooling already enforces

Run the scoped repo gate. See [UI guards](../../../ui/scripts/ui-guards.mjs) and [package scripts](../../../ui/package.json) for the current checks.

Review the rendered result for contrast, usable focus, and meaningful states. Explain any new guard exception when requesting review.

## 2. The checklist

### Structure

- [ ] The page follows one [archetype](./layout.md#4-page-archetypes) and its
      rules.
- [ ] There is exactly one `PageHeader` (Agents excepted) and one `<h1>`. The
      title is the module name or the selected item's name.
- [ ] Less is more: one toolbar row above the content; anything most visits
  don't use sits in ⋯ / a popover; no two controls do nearly the same thing;
  start/empty states show one heading and one action or input.
- [ ] There is at most one `.primary` per view. Destructive actions collapse
      first (`data-overflow` lowest) and don't sit next to the primary.
- [ ] Icon-only header actions have `aria-label`, `title` and `data-icon`
      (`data-label` if the menu text should differ).
- [ ] `PageBody` uses `width="full"` or `"readable"`. No centred narrow island.
- [ ] A new module is registered in `SIDEBAR_MODULES` with a **unique icon**,
      its `group`, `keywords` and an RBAC gate. There is no hand-written ⌘K
      "Go to" entry.
- [ ] List/detail pages open on an item (`initialSelection` /
      `rememberSelection`), never on a "pick one" void. An empty list hides the
      list pane.

### Tokens and colour ([foundations.md](./foundations.md))

- [ ] Semantic tones for meaning (`--danger`, `--warning`, `--success`,
      `--info`, plus `-soft`). Status tokens only for dots and bars.
- [ ] Accent used correctly: `--accent-text` for text, `--accent-solid` +
      `--accent-contrast` for fills, `--accent-soft` for selection. No literal
      accent.
- [ ] Check text contrast over the actual translucent material. Use full
      `--text` directly on the ambient backdrop.
- [ ] Glass only on chrome (`.sidebar-material`, `.chrome-material`,
      `.glass-raised`), never behind data, forms or Modal bodies. Content
      columns stay opaque; only Home paints the backdrop behind content.
- [ ] Checked with Settings → Appearance → Backdrop on **Wallpaper** and with
      *Reduce transparency* on (everything opaque, no backdrop).
- [ ] Colour is never the only signal.

### Type, spacing, shape

- [ ] Font sizes come from `--fs-*`. Nothing a user must read is under 11 px.
      Weights are 400, 500 or 600.
- [ ] Spacing is on the scale: 2 px steps to 24 px, 4 px above
      ([foundations §3](./foundations.md#3-spacing-and-sizing)). Radius uses `--radius-s/m/l` or pill.
      `--glass-shadow` only on floating layers.
- [ ] Icons: `Icon` with a typed name, sizes 12 / 13–14 / 16 (20 only in
      phone touch chrome, 24–26 only in empty states), no glyph characters as
      icons, `ProviderIcon` for providers.
- [ ] Check custom animation with reduced motion enabled. Use continuous
      animation for live state.

### Components ([components.md](./components.md))

- [ ] Buttons use `.btn` variants and `.icon-btn`. There is no scoped `.btn`
      redefinition and no module button system.
- [ ] Dialogs use `Modal`. Confirms and prompts use `confirmer`
      (non-destructive: `danger: false` plus a real `confirmLabel`).
- [ ] Menus use `ctxMenu`. Any custom floating UI clamps into the viewport,
      caps its height against `window.innerHeight`, and never relies on
      `100vh`.
- [ ] Toasts only for action results, with a human title and no raw exception
      as the title. Failed loads and invalid fields are shown inline.
- [ ] Every data region has **loading, empty, error and loaded** states.
      `EmptyState` with one CTA. Specific loading text. Inline error with
      Retry.
- [ ] Nothing was re-implemented that exists in `lib/components` (pickers,
      editors, diff, terminal, charts, virtual list).

### Agents and outward actions ([patterns.md](./patterns.md))

- [ ] Agent output is attributed (who, model, when), visually marked, and
      stays a draft until a person applies it.
- [ ] Variants are equal cards with Apply, Compare, and a reject-with-reason
      control.
- [ ] Anything outward-facing (PR, Jira/Confluence, Slack/Telegram, email,
      webhook, publish, prod) confirms with **where**, **what** and **who**, and
      the button names the action.
- [ ] Approvals show who asked, what, why and when; Approve and Deny are
      recorded. Nothing is auto-approved silently.
- [ ] Live work shows honest progress, can be stopped, and shows staleness.

### Copy ([content.md](./content.md))

- [ ] Sentence case. Verbs on buttons (New/Create/Add/Save/Apply/Delete/Remove
      used for their meanings). No "OK", "Yes" or "Submit". `…` for actions
      that ask for more input.
- [ ] Errors say what happened, why and what to do.
- [ ] No route ids, enum values or ULIDs as primary text. Cadences and dates
      are human. A field that stores an id (a Confluence parent page, a
      workflow) is picked by its label (`ConfluencePagePicker`,
      `ConfluenceSpaceSelect`), and outward confirm / approval copy names it
      ("under “{title}”"), falling back to the id only when the title can't
      be resolved.
- [ ] Numbers and dates use `rel()`, `formatBytes`, `formatCount` and
      `formatSeconds`. No new local formatters.

### Accessibility ([accessibility.md](./accessibility.md))

- [ ] Focus is visible on every surface.

- [ ] Keyboard: the whole flow works without a mouse. Tablists and menus
      support arrow keys. Esc closes the top-most layer. Focus returns to the
      trigger.
- [ ] Labels on every input. `aria-pressed`, `aria-selected` and
      `aria-expanded` where they apply.
- [ ] Status changes are spoken from the state edge: `announce()` (assertive
      for failures and connection loss), `announceEdge()` in an `$effect` for a
      derived state, or `use:announceShown` on a line that is inserted with its
      state. A `role="status"` region is either always mounted or absent,
      in `{:else if}` / `{:else}` branches too. `LoadState` speaks its own
      “Couldn’t refresh …” bar.
- [ ] A count that updates (search hits, “1–50 of 300”) lives in one
      always-mounted `sr-only` region; the visible count is plain text.
- [ ] No state word from a guessed fallback: a `$derived(… ?? true)` shown as
      “attached” / “on” while loading is a guess (`guessed-derived`).
- [ ] A control that removes itself (Dismiss, ✕, Clear) moves focus to a
      named successor or `focusAppContent()`, never to `<body>`.
- [ ] A checkbox whose value is still loading is disabled (or skeletoned),
      not checked with a guessed default.
- [ ] Logical properties (`inset-inline-*`, `margin-inline-*`…). Directional
      icons flip in RTL. Code and paths stay LTR.

### Responsive

- [ ] Works at phone (≤ 640 px), tablet (641–1024 px) and desktop. Only the
      640/1024 breakpoints are used; split panes use container queries.
- [ ] No horizontal page scroll. Wide content scrolls inside its own container.
- [ ] On phone, list/detail uses push navigation (`ListDetail`): the list is
      the page and the one `‹ <list>` Back is in `PageHeader` (drawn for
      you). Hit areas are at least 36 px.
- [ ] Side surfaces come from `lib/components/side` (layout.md §4.1): one
      row look, ⋯ › Hide <name> ⌘B, `otto.pane.<module>.<pane>` keys, arrow
      keys; `npm run check`'s `side-pane` ratchet does not grow.

### Keyboard and command surface

- [ ] The main verbs are registered in ⌘K (`registry.register(owner, …)` in an
      `$effect`, with `group` and `keywords`).
- [ ] New global shortcuts are added to `lib/keys.ts` **and** `KEYMAP`, and
      don't clash with system, WebKit, terminal or session chords.

## 3. Tests and evidence

Use the [E2E helpers](../../../ui/e2e/helpers.ts) to check overflow and accessibility on the affected flows. Seed enough items to exceed the viewport when testing a floating menu. Include new pages in the relevant route sweeps.

**Light and dark.**

- **Attach screenshots to the PR:** the new or changed surface at 1440×900 in
  **light and dark**, plus one phone screenshot. For anything tinted or
  accent-filled, add one in **Warm dark**. Reviewers compare them against the
  Design Hall visual target: quiet chrome, content first, one primary.

**Before you request review:**

1. `cd ui && npm run check` passes.
2. The relevant e2e specs pass locally (a slot-isolated run is fine).
3. Keyboard-only walk-through of the main flow.
4. Screenshots attached (light, dark, phone).
5. Any rule you deliberately broke is called out in the PR description with a
   reason. If the rule itself is wrong, update these docs in the same PR.
