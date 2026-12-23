<script lang="ts">
  // One inbox row (docs/design/guidelines/patterns.md "Inbox rows, status
  // words"; first shipped as the Threads sidebar row): three lines, the whole
  // row one button —
  //   1. the project's badge and name (+ `context` chips) … the status WORD
  //      (lib/statusWords.ts), else the time;
  //   2. the title at --fs-l, bold while it needs you or finished unread;
  //   3. a dim third line (`line3`: branch, folder, kind · host …).
  // A `child` row is one tree line: status dot, title, word and `line3`.
  // Compact inboxes lead with the title and status, then put context and
  // secondary metadata on one quieter line.
  // With an `icon` a compact row leads with it (its colour is the status) and
  // the word starts the second line: "Working: running tests".
  // A `twoLine` row (a list with no project, e.g. connections)
  // drops line 1: the title carries the status word at its end, then `line3`. Hover/focus actions (`actions`) sit over line 3's end; on
  // touch they live in the row's long-press menu (use:rowMenu → oncontextmenu),
  // and an `onPage` row keeps them visible at its end as well.
  // The leading GUTTER (a 16 px disclosure column, finger-sized on touch)
  // holds the fold chevron on the title line and, while multi-selecting
  // (`checked` set), the accent check on the first line. A row with a fold
  // or a check reserves it; `gutter` reserves it on every row of a list so
  // titles line up whether or not a row has nested rows. The chevron sits
  // above the row button (never under it), so its whole box is the target.
  // Purely presentational: the page derives the words, the state and the
  // handlers. The `tr-*` class names are kept (specs and the sidebar keyboard
  // walk select them).
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from './Icon.svelte';
  import ProjectBadge from './ProjectBadge.svelte';
  import { rowMenu } from '../rowMenu';
  import { inboxDensity } from '../stores/inboxDensity.svelte';
  import type { WordTone } from '../statusWords';

  interface Props {
    /** Line 2. */
    title: string;
    /** Line 1's badge + name; omitted on a child row. */
    project?: string | null;
    /** The status word (null → `time` shows instead) and its tone. */
    word?: string | null;
    tone?: WordTone;
    time?: string;
    /** Compact rows: what the row is, coloured by its status. */
    icon?: IconName;
    /** With `icon`: continues the word ("Working: <detail>"). */
    detail?: string | null;
    /** Hover tooltip of the row button. */
    tip?: string;
    child?: boolean;
    childKind?: 'internal' | 'external';
    compact?: boolean;
    /** Keep list-specific spacing in consumers with their own density control. */
    ownDensity?: boolean;
    /** Two lines: title … word, then `line3` (no project line). */
    twoLine?: boolean;
    /** Needs you / finished unread: the title goes bold. */
    strong?: boolean;
    selected?: boolean;
    /** Open in a pane but not the focused one (a faint accent tint). */
    inPane?: boolean;
    /** The row sits on the page background, not the sidebar's. */
    onPage?: boolean;
    testid?: string;
    statusTestid?: string;
    /** `data-state` / `data-class` for specs and styling. */
    state?: string;
    cls?: string;
    /** Extra chips after the project name on line 1. */
    context?: Snippet;
    /** After the title on line 2 (a count). */
    titleEnd?: Snippet;
    /** With `icon`: where the row is (its branch), after the project. What the
     *  status sentence leaves no room for is left out whole. */
    place?: Snippet;
    /** Third-line metadata, or trailing metadata for a child row. */
    line3?: Snippet;
    actions?: Snippet;
    /** A fold chevron before the row, for rows with nested rows. */
    fold?: { folded: boolean; label: string; testid?: string; ontoggle: () => void };
    /** Reserve the gutter even with no fold or check (aligns a list's titles). */
    gutter?: boolean;
    /** Multi-select: undefined = not selecting; true / false draws the check,
     *  and a checked row takes the selected look. The page toggles on click. */
    checked?: boolean;
    onclick: (e: MouseEvent) => void;
    oncontextmenu?: (e: MouseEvent) => void;
  }

  let {
    title,
    project = null,
    word = null,
    tone = '',
    time = '',
    icon,
    detail = null,
    tip,
    childKind,
    child: nested = false,
    compact = false,
    ownDensity = false,
    twoLine = false,
    strong = false,
    selected = false,
    inPane = false,
    onPage = false,
    testid,
    statusTestid,
    state,
    cls,
    context,
    titleEnd,
    place,
    line3,
    actions,
    fold,
    gutter = false,
    checked,
    onclick,
    oncontextmenu,
  }: Props = $props();

  const selecting = $derived(checked !== undefined);
  const child = $derived(nested || childKind !== undefined);
  const lead = $derived(compact && !child && !!icon);
  const working = $derived(state === 'working' || cls === 'working' || word === 'Working');
</script>

<div
  class="tr-row reveal-host"
  class:child
  class:compact
  class:lead
  class:active={compact && selected}
  class:two-line={twoLine}
  class:tr-family={!!fold}
  class:gutter={!lead && (gutter || !!fold || selecting)}
  class:selecting
  class:checked={checked === true}
  class:strong
  class:selected
  class:in-pane={inPane && !selected && !checked}
  class:on-page={onPage}
  data-testid={testid}
  data-inbox-density={ownDensity ? undefined : inboxDensity.value}
  data-child-kind={childKind}
  data-state={state}
  data-class={cls}
>
  {#if fold}
    <button type="button" class="icon-btn tr-fold" aria-expanded={!fold.folded} aria-label="{fold.folded ? 'Show' : 'Fold'} {fold.label}" title={fold.folded ? `Show ${fold.label}` : `Fold ${fold.label}`} data-testid={fold.testid} onclick={fold.ontoggle}>
      <Icon name={fold.folded ? 'chevronRight' : 'chevronDown'} size={12} />
    </button>
  {/if}
  <button type="button" class="tr-main" title={tip} aria-current={selected && !selecting ? 'true' : undefined} aria-pressed={selecting ? checked : undefined} {onclick} {oncontextmenu} use:rowMenu>
    {#if selecting}
      <span class="side-check tr-check" class:on={checked} aria-hidden="true">{#if checked}<Icon name="check" size={12} />{/if}</span>
    {/if}
    {#if lead && icon && !selecting}
      <span class="tr-lead {tone}" class:working aria-hidden="true"><Icon name={icon} size={14} /></span>
    {/if}
    {#if !compact && !child && !twoLine}
      <span class="tr-line tr-l1">
        {#if project}
          <ProjectBadge name={project} />
          <span class="tr-proj ellipsis" dir="auto">{project}</span>
        {/if}
        {@render context?.()}
        <span class="tr-status {tone}" dir="auto" data-testid={statusTestid}>{word ?? time}</span>
      </span>
    {/if}
    <span class="tr-line tr-l2">
      {#if child || (compact && !lead)}<span class="tr-dot {tone}" class:working aria-hidden="true"></span>{/if}
      <span class="tr-title ellipsis" dir="auto">{title}</span>
      {#if !compact || child}{@render titleEnd?.()}{/if}
      {#if compact && child}{@render line3?.()}{/if}
      {#if !lead && (compact || child || twoLine)}
        <span class="tr-status {tone}" dir="auto" data-testid={statusTestid}>{word ?? time}</span>
      {/if}
      {#if !compact && child}{@render line3?.()}{/if}
    </span>
    {#if !child}
      <span class="tr-line tr-l3">
        {#if lead}
          <span class="tr-state ellipsis" dir="auto"><span class="tr-status {tone}" data-testid={statusTestid}>{word ?? time}</span>{#if detail}: <span class="tr-detail" dir="auto">{detail}</span>{/if}</span>
        {/if}
        {#if compact}
          {@render titleEnd?.()}
          {@render context?.()}
          {#if lead}
            <span class="tr-places">
              {#if project}<span class="tr-place"><ProjectBadge name={project} /><span class="tr-proj ellipsis" dir="auto">{project}</span></span>{/if}
              {#if place}<span class="tr-place tr-whole">{@render place()}</span>{/if}
            </span>
          {:else if project}
            <ProjectBadge name={project} />
            <span class="tr-proj ellipsis" dir="auto">{project}</span>
          {/if}
        {/if}
        {@render line3?.()}
      </span>
    {/if}
  </button>
  {#if actions}
    <div class="tr-actions reveal-on-hover">
      {@render actions()}
    </div>
  {/if}
</div>

<style>
  .tr-row {
    --tr-tint: transparent;
    --tr-under: var(--bg-sidebar);
    /* Row geometry the gutter controls line up with (block padding, the gap
       between lines, the gutter's width and the chevron's box). */
    --tr-pad-block: var(--sp-3);
    --tr-gap: var(--sp-1);
    --tr-gutter: 16px;
    --tr-fold-w: 16px;
    --tr-fold-h: 22px;
    position: relative;
    /* The chevron's z-index stays inside the row. */
    isolation: isolate;
    display: flex;
    align-items: flex-start;
    min-width: 0;
    border-radius: var(--radius-m);
    background: var(--tr-tint);
  }
  .tr-row.on-page {
    --tr-under: var(--bg);
  }
  .tr-row:hover {
    --tr-tint: var(--hover);
  }
  .tr-row.in-pane {
    --tr-tint: var(--accent-faint);
  }
  /* The one selection look of every list (design.md §7.10, the sidebars
     redesign): the raised --sel-fill pill with its edge and a bold title;
     keyboard focus is an inset ring, no fill. */
  .tr-row.selected,
  .tr-row.checked {
    --tr-tint: var(--sel-fill);
    box-shadow: var(--sel-edge);
  }
  .tr-row.selected .tr-title,
  .tr-row.checked .tr-title {
    font-weight: 600;
  }
  .tr-main:focus-visible {
    outline-offset: -2px;
  }
  .tr-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    /* Chrome before 128 gives a <button> `align-items: flex-start` (UA
       sheet): the lines then size to their text and a long title overflows
       the row instead of ending in an ellipsis. */
    align-items: stretch;
    gap: var(--tr-gap);
    min-block-size: 64px;
    padding-block: var(--tr-pad-block);
    /* 8 px: with the pane's 8 px inset, text starts 16 px in, as everywhere. */
    padding-inline: var(--sp-4);
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .tr-row.gutter .tr-main {
    padding-inline-start: calc(var(--sp-4) + var(--tr-gutter));
  }
  .tr-row.two-line .tr-main {
    min-block-size: 56px;
  }
  .tr-line {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-width: 0;
    block-size: 18px;
  }
  .tr-l1,
  .tr-l3 {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .tr-l2 {
    block-size: 22px;
  }
  .tr-l3 :global(svg) {
    flex-shrink: 0;
  }
  .tr-proj {
    min-width: 0;
  }
  .tr-title {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-l);
    font-weight: 500;
  }
  .tr-row.strong .tr-title {
    font-weight: 600;
  }
  .tr-status {
    flex-shrink: 0;
    margin-inline-start: auto;
    font-variant-numeric: tabular-nums;
  }
  .tr-status.warning,
  .tr-status.danger,
  .tr-status.success {
    font-weight: 600;
  }
  .tr-status.warning {
    color: var(--warning);
  }
  .tr-status.danger {
    color: var(--danger);
  }
  .tr-status.success {
    color: var(--success);
  }
  /* Hover actions over line 3's end, never over the status word or the
     title. Opaque so the line never shows through. */
  .tr-actions {
    position: absolute;
    inset-block-end: var(--sp-2);
    inset-inline-end: var(--sp-2);
    display: flex;
    align-items: center;
    padding-inline-start: var(--sp-3);
    border-radius: var(--radius-s);
    background: linear-gradient(var(--tr-tint), var(--tr-tint)), var(--tr-under);
  }
  /* Line 3's height, so they never reach the title above it. */
  .tr-actions :global(.icon-btn) {
    block-size: 20px;
    min-block-size: 20px;
  }
  /* The gutter column: the chevron is centred on the title line (line 2,
     or the first line of a child / two-line row) and drawn ABOVE the row
     button, so none of it is covered. */
  .tr-fold {
    position: absolute;
    z-index: 1;
    inset-inline-start: var(--sp-1);
    inset-block-start: calc(var(--tr-pad-block) + 18px + var(--tr-gap) + 11px - var(--tr-fold-h) / 2);
    inline-size: var(--tr-fold-w);
    block-size: var(--tr-fold-h);
    margin: 0;
  }
  .tr-row.two-line .tr-fold {
    inset-block-start: calc(var(--tr-pad-block) + 11px - var(--tr-fold-h) / 2);
  }
  /* In a two-line row the check and chevron occupy different lines. */
  .tr-row.selecting.two-line .tr-fold {
    inset-block-start: calc(var(--tr-pad-block) + 22px + var(--tr-gap) + 9px - var(--tr-fold-h) / 2);
  }
  .tr-check {
    position: absolute;
    inset-inline-start: calc(var(--sp-1) + (var(--tr-fold-w) - 16px) / 2);
    inset-block-start: calc(var(--tr-pad-block) + 1px);
  }
  .tr-row.two-line .tr-check {
    inset-block-start: calc(var(--tr-pad-block) + 3px);
  }
  /* Touch: the row is one tap target; its actions live in its long-press
     menu (use:rowMenu); the fold chevron is finger-sized. */
  @media (hover: none), (pointer: coarse) {
    .tr-actions {
      display: none;
    }
    /* …except on a full-page list (Connections, Git, Home): it has the room,
       so its ⋯ stays a visible, finger-sized control at the row's end. */
    .tr-row.on-page .tr-actions {
      display: flex;
      position: static;
      align-self: center;
      padding: 0;
      background: none;
    }
    .tr-row.on-page .tr-actions :global(.icon-btn) {
      inline-size: 44px;
      block-size: 44px;
    }
    .tr-row {
      --tr-gutter: var(--hit-min);
      --tr-fold-w: var(--hit-min);
      --tr-fold-h: var(--hit-min);
    }
    .tr-row.gutter .tr-main {
      padding-inline-start: var(--tr-gutter);
    }
    .tr-fold {
      inset-inline-start: 0;
    }
  }
  @media (max-width: 640px) {
    .tr-row {
      --tr-pad-block: var(--sp-4);
      --tr-gap: var(--sp-2);
    }
    .tr-l2 {
      block-size: auto;
      min-block-size: 22px;
      align-items: flex-start;
    }
    .tr-title {
      white-space: normal;
      display: -webkit-box;
      -webkit-line-clamp: 2;
      line-clamp: 2;
      -webkit-box-orient: vertical;
      overflow: hidden;
      line-height: 1.35;
    }
    .tr-status.warning,
    .tr-status.danger,
    .tr-status.success {
      padding: 1px 6px;
      border-radius: 999px;
      font-size: var(--fs-xs);
    }
    .tr-status.warning { background: var(--warning-soft); }
    .tr-status.danger { background: var(--danger-soft); }
    .tr-status.success { background: var(--success-soft); }
  }

  .tr-row.child {
    --tr-rail: calc(var(--sp-1) + var(--tr-fold-w) / 2);
    --tr-child-gutter: calc(var(--tr-rail) + var(--sp-4));
    border-radius: var(--radius-s);
  }
  .tr-row.child:is(.selected, .checked) {
    --tr-tint: var(--accent-faint);
    box-shadow: none;
  }
  .tr-row.child::before,
  .tr-row.child::after {
    content: '';
    position: absolute;
    inset-inline-start: var(--tr-rail);
    pointer-events: none;
  }
  .tr-row.child::before {
    inset-block: -1px;
    border-inline-start: 1px solid var(--tr-rail-color, var(--border-strong));
  }
  .tr-row.child::after {
    inset-block-start: 50%;
    inline-size: var(--sp-4);
    border-block-start: 1px solid var(--tr-rail-color, var(--border-strong));
  }
  .tr-row.child[data-child-kind='internal']::before { border-inline-start-style: dashed; }
  .tr-row.child[data-child-kind='internal']::after { border-block-start-style: dashed; }
  .tr-row.child .tr-main {
    min-block-size: 30px;
    padding-block: var(--sp-2);
    padding-inline-start: calc(var(--tr-child-gutter) + var(--sp-2));
    justify-content: center;
  }
  .tr-row.child.tr-family .tr-main { padding-inline-start: calc(var(--tr-child-gutter) + var(--tr-fold-w) + var(--sp-2)); }
  .tr-row.child.selecting .tr-main { padding-inline-start: calc(var(--tr-child-gutter) + var(--sp-7) + var(--sp-2)); }
  .tr-row.child.selecting.tr-family .tr-main { padding-inline-start: calc(var(--tr-child-gutter) + var(--tr-fold-w) + var(--sp-7) + var(--sp-2)); }
  .tr-row.child .tr-fold {
    inset-inline-start: var(--tr-child-gutter);
    inset-block-start: calc(50% - var(--tr-fold-h) / 2);
  }
  .tr-row.child.selecting .tr-fold { inset-inline-start: calc(var(--tr-child-gutter) + var(--sp-7)); }
  .tr-row.child .tr-check {
    inset-inline-start: calc(var(--tr-child-gutter) + var(--sp-1));
    inset-block-start: calc(50% - var(--sp-4));
  }
  .tr-row.child .tr-l2 { align-items: center; gap: var(--sp-3); }
  .tr-row.child .tr-title { display: block; white-space: nowrap; font-size: var(--fs-m); }
  .tr-row.child .tr-status {
    margin-inline-start: 0;
    padding: 0;
    background: none;
    font-size: var(--fs-s);
  }
  .tr-row.child .tr-status:not(.warning, .danger, .success) { color: var(--text-dim); }
  .tr-dot {
    flex: none;
    inline-size: var(--sp-3);
    block-size: var(--sp-3);
    border-radius: 50%;
    background: var(--text-dim);
  }
  .tr-dot.working { background: var(--status-working); }
  .tr-dot.warning { background: var(--warning); }
  .tr-dot.danger { background: var(--danger); }
  .tr-dot.success { background: var(--success); }
  @media (pointer: coarse) {
    .tr-row.child .tr-main { min-block-size: var(--tr-fold-h); }
  }

  .tr-row.compact {
    --tr-gap: 2px;
    --tr-fold-h: 22px;
  }
  .tr-row.compact.active,
  .tr-row.compact.checked {
    --tr-tint: var(--accent-soft);
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1px var(--accent-line);
  }
  .tr-row.active .tr-title { color: var(--text); font-weight: 600; }
  .compact:not(.child) .tr-main {
    min-block-size: 36px;
    justify-content: center;
    padding-block: 6px;
    padding-inline: 10px;
  }
  .compact.gutter:not(.child) .tr-main {
    padding-inline-start: calc(10px + var(--tr-gutter));
  }
  .compact.selecting.tr-family:not(.child) .tr-main {
    padding-inline-start: calc(10px + var(--tr-gutter) + var(--tr-fold-w));
  }
  .compact:not(.child) .tr-fold { inset-block-start: calc(15px - var(--tr-fold-h) / 2); }
  .compact.selecting:not(.child) .tr-fold { inset-inline-start: calc(var(--sp-1) + var(--tr-gutter)); }
  .compact:not(.child) .tr-check { inset-block-start: 7px; }
  .compact .tr-l2 { block-size: 18px; min-block-size: 0; align-items: center; }
  .compact .tr-l3 { block-size: 14px; font-size: var(--fs-xs); }
  .compact .tr-l3 :global(.pb) { inline-size: 16px; block-size: 12px; }
  .compact .tr-l3:empty { display: none; }
  .compact .tr-title { display: block; white-space: nowrap; font-size: var(--fs-m); }
  .compact .tr-status { font-size: var(--fs-s); }
  .compact .tr-status:not(.warning, .danger, .success) { color: var(--text-dim); }
  .compact .tr-dot { inline-size: 5px; block-size: 5px; }
  .compact.child .tr-main { padding-block: 0; }
  /* The icon column: the check takes the icon's place while selecting, and the
     fold chevron sits under it, on the second line. */
  .tr-row.compact.lead:not(.child) .tr-main,
  .tr-row.compact.lead.selecting.tr-family:not(.child) .tr-main { padding-inline: 32px 10px; }
  .tr-row.compact.lead:is(.active, .checked) {
    --tr-tint: var(--sel-fill);
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
  }
  .tr-lead {
    position: absolute;
    inset-inline-start: 10px;
    inset-block-start: 8px;
    display: flex;
    color: var(--text-dim);
  }
  .tr-lead.working { color: var(--success); }
  .tr-lead.warning { color: var(--warning); }
  .tr-lead.danger { color: var(--danger); }
  .tr-lead.success { color: var(--success); }
  .lead .tr-title { font-weight: 600; }
  /* The status sentence comes first. The project and the branch share what it
     leaves; one with no room wraps out of the line and is not drawn. */
  .tr-state { flex: 0 1 auto; min-inline-size: 0; }
  .tr-places { flex: 1 1 0; min-inline-size: 0; display: flex; flex-wrap: wrap; column-gap: var(--sp-3); block-size: 14px; overflow: hidden; }
  .tr-place { display: inline-flex; align-items: center; gap: var(--sp-2); block-size: 14px; min-inline-size: 0; max-inline-size: max(calc(50% - var(--sp-2)), 64px); }
  .tr-place:empty { display: none; }
  /* The branch shows whole or not at all (the row's tooltip has it): the empty
     box before it lets it wrap away even when it stands alone. */
  .tr-places::before { content: ''; inline-size: 0; block-size: 14px; margin-inline-end: calc(-1 * var(--sp-3)); }
  .tr-whole { max-inline-size: none; }
  .lead .tr-state .tr-status { margin: 0; padding: 0; background: none; font-size: inherit; }
  .lead.compact:not(.child) .tr-fold,
  .lead.compact.selecting:not(.child) .tr-fold { inset-inline-start: 9px; inset-block-start: 24px; --tr-fold-h: 18px; }
  .lead.compact:not(.child) .tr-check { inset-inline-start: 9px; }
  .compact .tr-actions:empty { display: none; }
  .compact:not(.child) .tr-actions { inset-block-end: 3px; }
  .compact .tr-actions :global(.icon-btn) { inline-size: 20px; block-size: 18px; min-block-size: 18px; }
  .compact.child .tr-actions {
    inset-block: 50% auto;
    transform: translateY(-50%);
  }
  @media (hover: none), (pointer: coarse) {
    .tr-row.compact { --tr-fold-h: var(--hit-min); }
    .compact:not(.child) .tr-fold { inset-block-start: calc(50% - var(--tr-fold-h) / 2); }
    .compact:not(.child) .tr-check { inset-block-start: calc(50% - 8px); }
    /* A finger-sized chevron does not fit under the icon: it goes to the end. */
    .lead.compact:not(.child) .tr-fold,
    .lead.compact.selecting:not(.child) .tr-fold { inset-inline: auto 0; inset-block-start: calc(50% - var(--hit-min) / 2); --tr-fold-h: var(--hit-min); }
    .tr-row.compact.lead.tr-family:not(.child) .tr-main,
    .tr-row.compact.lead.selecting.tr-family:not(.child) .tr-main { padding-inline-end: var(--hit-min); }
  }
  /* Spacing never changes content, wrapping rules, row identity, or the
     separate compact-inbox layout. Keep touch and phone geometry intact. */
  @media (min-width: 641px) and (hover: hover) and (pointer: fine) {
    .tr-row[data-inbox-density="compact"] { --tr-pad-block: var(--sp-2); }
    .tr-row[data-inbox-density="comfortable"] { --tr-pad-block: var(--sp-5); }
    .tr-row[data-inbox-density="compact"].two-line .tr-main { min-block-size: 48px; }
    .tr-row[data-inbox-density="comfortable"]:not(.child) .tr-actions { inset-block-end: var(--sp-4); }
    .tr-row[data-inbox-density="compact"]:not(.child) .tr-actions { inset-block-end: var(--sp-1); }
    .compact:not(.child):is([data-inbox-density="compact"], [data-inbox-density="comfortable"]) .tr-main {
      padding-block: var(--tr-pad-block);
    }
    .compact:not(.child):is([data-inbox-density="compact"], [data-inbox-density="comfortable"]) .tr-fold {
      inset-block-start: calc(var(--tr-pad-block) + 9px - var(--tr-fold-h) / 2);
    }
    .compact:not(.child):is([data-inbox-density="compact"], [data-inbox-density="comfortable"]) .tr-check {
      inset-block-start: calc(var(--tr-pad-block) + 1px);
    }
    .lead:not(.child):is([data-inbox-density="compact"], [data-inbox-density="comfortable"]) .tr-lead {
      inset-block-start: calc(var(--tr-pad-block) + 2px);
    }
    .lead.compact:not(.child):is([data-inbox-density="compact"], [data-inbox-density="comfortable"]) .tr-fold {
      inset-block-start: calc(var(--tr-pad-block) + 18px);
    }
    .tr-row.child[data-inbox-density="comfortable"] .tr-main { min-block-size: 40px; }
  }
</style>
