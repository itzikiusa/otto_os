# Otto design guidelines

Otto is used mostly by technical people, and that is never a reason for it to
look unfinished. The goal is a tool that feels like a well-made Mac app: calm,
dense where it has to be, consistent from one module to the next, and quiet
enough that the user's work (code, sessions, data) is the loudest thing on the
screen.

---

## Principles

1. **macOS-native, not a desktop-in-a-window.** Otto should behave like Finder,
   Mail or Xcode, not like an operating system drawn inside a web page:
   - a grouped source-list sidebar
   - one unified title bar and toolbar row per page (`PageHeader`)
   - ⌘K as Spotlight
   - sheets for dialogs
   - vibrancy on chrome only
   - real native windows when something pops out

   No in-app window managers, docks, taskbars or draggable inner windows. Home
   is the one "desktop": a grid of live widgets.
2. **Content first, chrome quiet.** The eye should land on the user's data or on
   the single primary action. Accent colour is for selection, focus and the
   primary action, and nothing else. If the navigation is the brightest thing on
   screen, reduce the emphasis on the navigation.
3. **Dense but readable.** Use tight spacing, good alignment and the shared type scale.
4. **One product, not 30 pages.** Every page:
   - picks one of the [page archetypes](./layout.md#4-page-archetypes)
   - renders the shared `PageHeader`, `PageBody` and `EmptyState`
   - uses the same tokens

   A user moving between Git, Swarm and Usage should never notice a different
   header height, title size, empty-state style or button placement.
5. **Less is more (restraint).** This is a rule, not a preference: when in
   doubt, remove it. Users repeatedly reported Threads, the Database Explorer
   toolbar and Connections as "crowded, not appealing" (2026-11).
   - One primary action per view.
   - One toolbar row above the content. A second row of controls means some of
     them belong in ⋯ or a settings popover.
   - Show a control by default only if most visits use it. Everything else
     (toggles, rarely used actions, power-user options) lives in ⋯, a popover
     or a context menu. It stays reachable, it is just not on screen.
   - Merge controls that do nearly the same thing into one entry point (one
     "Ask AI", not three AI buttons).
   - Empty and start states are calm: a heading, one input or action, and
     nothing that competes with it (no rows of pills, badges or explainer
     paragraphs).
   - Colour carries meaning (danger, warning, success, info, selection) and is
     never decoration. No rainbow category chips.
   - No second call to action that does the same thing as the first.
   - Nothing is added to the chrome that a menu could hold instead.
6. **Agents are first-class, and visible.**
   - Anything an agent produced is attributed and reviewable.
   - Agent output stays a draft until a person applies it.
   - Anything that leaves the Mac asks first. This is the UI side of the
     [AGENTS.md](../../../AGENTS.md) rule "ask before outward-facing actions".
     See [patterns.md](./patterns.md).
7. **Works everywhere it ships.** Every view must work in:
   - all five theme and scheme combinations (Native light/dark, Pro Dark, Warm
     light/dark)
   - right-to-left layouts
   - phone, tablet and desktop widths
   - a custom accent colour the user picked

## Visual target

The **Design Hall mockup** (published; its sources and screenshots are in the
design-hall scratchpad of the 2026-09-23 design pass) is the reference for how a
finished Otto surface looks:

- a grouped sidebar with section labels and a quiet accent-tint active row
- a single 46–48 px toolbar row: title, inline segmented control, search, one
  primary action
- hairline borders rather than shadows on cards
- status shown with small dots and soft-tinted pills
- agent messages marked with a consistent agent label and provenance chips
- an outward action ("Publish as claude.ai artifact") that always goes through a
  confirmation sheet saying where the content goes and who can see it

The user also pointed to two outside references:

| Reference | Take | Don't take |
|---|---|---|
| **cnvs.dev** | A full-bleed ambient (blurred) backdrop seen through translucent chrome. Almost no chrome. One floating glass pill at the bottom ("Type or speak… ⌘K · model picker · spaces 01–04"). | Chrome-less layouts on data-dense tool pages. Glass behind text-heavy content. |
| **bridgemind.ai** | Confident, calm dark UI; generous spacing around a few strong elements; agent activity presented as a first-class feed. | Marketing-page scale type and hero sections inside the app. |

The ambient backdrop and the glass chrome are shipped
([foundations.md §7](./foundations.md#7-translucency-vibrancy-and-the-ambient-backdrop)),
and Home is the desktop they frame ([layout.md → Home](./layout.md#home-the-desktop)).
The [floating command bar](./layout.md#7-floating-command-bar) is the shared entry point for commands and Ask Otto.

## How to use these docs

| Doc | Read it when you… |
|---|---|
| [foundations.md](./foundations.md) | pick a colour, font size, spacing, radius, shadow, layer, animation, icon or translucency |
| [layout.md](./layout.md) | add a page or module, place a header, choose a page archetype, handle phone/tablet |
| [components.md](./components.md) | need a button, form, tabs, chip, table, dialog, confirm, menu, toast, or an empty/loading/error state |
| [patterns.md](./patterns.md) | build agent-facing UI (presence, agent-authored content, variants, provenance, approvals), dense data views, destructive actions or keyboard flows, or a page on the shared kit (reading surface 760/1200, InboxRow, status words, DetailsCard — §10) |
| [content.md](./content.md) | write any user-visible text: labels, errors, empty states, numbers, dates |
| [accessibility.md](./accessibility.md) | check contrast, focus, keyboard, ARIA, RTL; run axe |
| [review-checklist.md](./review-checklist.md) | open or review a UI PR (humans and agents both run it) |

If a rule here conflicts with the surrounding code, the rule wins for **new**
code. Existing drift is fixed when you touch that file, not in drive-by
repo-wide rewrites. If a rule here conflicts with reality, for example because
a component API changed, fix the doc in the same PR.

### Status markers

| Marker | Meaning |
|---|---|
| (none) | Shipped. Use it. |
| **Proposed** | A proposal awaiting implementation. |
| **TBD** | An open decision or a planned follow-up. |

## Checklist for a new feature or page

Use the [review checklist](./review-checklist.md) for new pages.

## Background reading

The September 2026 audits informed the design rules here. The current static checks live in [ui-guards.mjs](../../../ui/scripts/ui-guards.mjs).
