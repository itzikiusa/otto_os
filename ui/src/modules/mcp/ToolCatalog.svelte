<script lang="ts">
  // The Access tab's table of Otto's own tools: one line per tool with its
  // switch, what happens when an agent calls it and why (toolEffect.ts). One
  // field finds a tool by name here and by task below the table (FindTool).
  // WINDOWED (ListWindow), so a catalog of hundreds never mounts at once. The tool's rules
  // and description are in the pane beside it (ToolDetail).
  import Icon from '../../lib/components/Icon.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import type { McpOttoServerStatus, McpOttoToolInfo, UpdateMcpOttoServerReq } from '../../lib/api/types';
  import { tick, type Snippet } from 'svelte';
  import { globalCategoryRule, saveGlobalRule } from './autoRules';
  import FindTool from './FindTool.svelte';
  import { byCategory, catalogRows, matchingTools } from './toolCatalog';
  import { toolTitle, type Effect } from './toolEffect';

  interface Props {
    status: McpOttoServerStatus;
    /** The tools of the chosen profile, every category. */
    tools: McpOttoToolInfo[];
    /** '' = every category. */
    category: string;
    /** Bound: the field holds a search, which looks in every category. */
    searching?: boolean;
    selected: string | null;
    effectOf: (tool: McpOttoToolInfo) => Effect;
    onselect: (name: string) => void;
    /** A tool found by its task, which may be outside this list. */
    reveal: (name: string) => void;
    /** Saves through the page (it owns the status the catalog reads). */
    patch: (body: UpdateMcpOttoServerReq) => Promise<boolean>;
    /** After an auto-approve rule changed: reload the catalog and the rules. */
    reload: () => Promise<void>;
    disabled: boolean;
    approvalsOn: boolean;
    /** Buttons at the end of the search row. */
    toolbar: Snippet;
    /** The rules list, when it is open. */
    panel: Snippet;
  }
  let { status, tools, category, searching = $bindable(false), selected, effectOf, onselect, reveal, patch, reload, disabled, approvalsOn, toolbar, panel }: Props = $props();

  let searchField: HTMLInputElement;
  let filterInput = $state('');
  let filter = $state('');
  $effect(() => {
    const raw = filterInput;
    if (!raw.trim()) {
      filter = '';
      return;
    }
    const timer = setTimeout(() => {
      filter = raw;
    }, 120);
    return () => clearTimeout(timer);
  });
  /** Put `name` in the field, so its line is the one shown. */
  export async function search(name: string): Promise<void> {
    filterInput = filter = name;
    await tick();
    searchField.focus({ preventScroll: true });
    searchField.scrollIntoView({ block: 'center' });
  }

  export function clear(): void {
    filterInput = filter = '';
  }

  let busy = $state(false);
  const off = $derived(disabled || busy);
  $effect(() => {
    searching = !!filter.trim();
  });
  const shownCat = $derived(filter.trim() ? '' : category);
  const inCategory = $derived(shownCat ? (byCategory(tools).find((g) => g.cat === shownCat)?.tools ?? []) : tools);
  // Every category, with a heading each; one category needs none.
  const open = $derived(new Set(byCategory(inCategory).map((g) => g.cat)));
  const rows = $derived(catalogRows(inCategory, open, filter).filter((r) => !shownCat || r.kind === 'tool'));
  // Saves name the whole enabled set, whatever part of it is on screen.
  const enabledNames = $derived(new Set(status.tools.filter((t) => t.enabled).map((t) => t.name)));
  const matches = $derived(matchingTools(inCategory, filter));
  const onCount = $derived(matches.filter((t) => t.enabled).length);
  const allOn = $derived(matches.length > 0 && onCount === matches.length);
  const scopeLabel = $derived(filter ? `Tools matching “${filter}”` : category || 'Every category');
  const pendingSearch = $derived(filterInput.trim() !== filter.trim());
  const changing = $derived(status.tools.filter((t) => t.enabled && t.mutating).length);
  const lw = new ListWindow('.tc-row', { min: 60, overscan: 10, rowH: 48 });
  const win = $derived(lw.range(rows.length));

  async function toggleTool(name: string): Promise<void> {
    const next = new Set(enabledNames);
    if (next.has(name)) next.delete(name);
    else next.add(name);
    await patch({ tools: [...next] });
  }

  async function setSelection(list: readonly McpOttoToolInfo[], enable: boolean, scope: string): Promise<void> {
    if (off || pendingSearch) return;
    const changed = list.filter(t => t.enabled !== enable);
    if (!changed.length) return;
    const writes = changed.filter(t => t.mutating).length;
    const action = enable ? 'Enable' : 'Disable';
    const before = status.tools;
    const message = enable
      ? `${writes} can change things. Existing approval rules still apply. This does not turn on external access or grant auto-approval.`
      : 'External clients lose access to these tools. Approval rules stay in place.';
    busy = true;
    try {
      const confirmed = await confirmer.ask(`${scope} · Otto server for all workspaces. ${message}`,
        { title: `${action} ${changed.length} ${changed.length === 1 ? 'tool' : 'tools'}?`, confirmLabel: action });
      if (!confirmed || disabled || status.tools !== before) return;
      const next = new Set(enabledNames);
      for (const t of changed) {
        if (enable) next.add(t.name);
        else next.delete(t.name);
      }
      await patch({ tools: [...next] });
    } finally {
      busy = false;
    }
  }

  async function setCategoryRule(cat: string, list: McpOttoToolInfo[]): Promise<void> {
    const rule = globalCategoryRule(cat, list);
    busy = true;
    try {
      await saveGlobalRule({ kind: 'category', target: cat, rule, on: !rule, what: `eligible ${cat} writes (including future tools)`, irreversible: false }, reload);
    } finally {
      busy = false;
    }
  }

  function openMore(e: MouseEvent): void {
    // A menu does not change while it is open: it must name the search in the
    // field, not the one from before the typing pause.
    filter = filterInput.trim() ? filterInput : '';
    ctxMenu.showAt(e.currentTarget as Element, categoryMenu(shownCat), { align: 'end' });
  }

  /** What the ⋯ of a category (and of this toolbar) offers; '' = every one. */
  export function categoryMenu(cat: string): MenuItem[] {
    const list = cat ? (byCategory(tools).find((g) => g.cat === cat)?.tools ?? []) : tools;
    const subset = matchingTools(list, filter);
    const scope = filter ? `${cat || 'Tools'} matching “${filter}”` : cat || 'Every category';
    // The rule covers the category whatever profile is on screen.
    const all = status.tools.filter((t) => (t.category || 'Other') === cat);
    return [
      { label: filter ? 'Turn matching tools on' : 'Turn all on', icon: 'check', disabled: off || pendingSearch, action: () => void setSelection(subset, true, scope) },
      { label: filter ? 'Turn matching tools off' : 'Turn all off', icon: 'x', disabled: off || pendingSearch, action: () => void setSelection(subset, false, scope) },
      ...(cat && all.some((t) => t.mutating && t.enabled)
        ? [
            { separator: true },
            {
              label: `Auto-approve eligible ${cat} writes`,
              checked: !!globalCategoryRule(cat, all),
              disabled: off || !approvalsOn,
              title: 'Includes future tools in this category. Excludes irreversible and sensitive actions.',
              action: () => void setCategoryRule(cat, all),
            },
          ]
        : []),
    ];
  }
</script>

<section class="catalog" aria-label="Otto tools" data-testid="mcp-tool-catalog">
  {#if !approvalsOn}
    <p class="warn" data-testid="mcp-approvals-globally-off">
      Default approvals are off. Sensitive actions and agent rules can still require confirmation.
    </p>
  {/if}
  <div class="search-row">
    <label class="input-group filter">
      <Icon name="search" size={14} />
      <input dir="auto" bind:this={searchField} type="search" placeholder="Find a tool by name or by what you want to do"
        bind:value={filterInput} aria-label="Search tools" />
    </label>
    <button type="button" class="btn small ghost" title="{allOn ? 'Turn off all' : 'Turn on all'} · {scopeLabel}" data-testid="mcp-turn-all"
      disabled={off || pendingSearch || !matches.length} onclick={() => void setSelection(matches, !allOn, scopeLabel)}>{allOn ? 'Turn off all' : 'Turn on all'}</button>
    {@render toolbar()}
    <button type="button" class="icon-btn more" class:shown={!!filterInput.trim()} aria-label="More for {scopeLabel}" title="More for {scopeLabel}" data-testid="mcp-catalog-more"
      onclick={openMore}><Icon name="more" size={14} /></button>
  </div>
  {@render panel()}
  <div class="tc-head" aria-hidden="true"><span>On</span><span>Tool</span><span>When an agent calls it</span><span class="why">Why</span></div>
  <div class="tc-list" {@attach lw.attach}>
    {#if win.top}<div style:height="{win.top}px" aria-hidden="true"></div>{/if}
    {#each rows.slice(win.start, win.end) as r (r.key)}
      {#if r.kind === 'cat'}
        <div class="tc-row tc-cat"><h3>{r.cat}</h3><span class="dim">{r.on} of {r.total}</span></div>
      {:else}
        {@const t = r.tool}
        {@const e = effectOf(t)}
        <div class="tc-row tc-tool" class:selected={selected === t.name} data-tool={t.name}>
          <Switch checked={t.enabled} disabled={off} label="Agents may use {t.name}" onchange={() => void toggleTool(t.name)} />
          <button type="button" class="open" aria-current={selected === t.name ? 'true' : undefined} data-testid="mcp-tool-details-{t.name}" onclick={() => onselect(t.name)}>
            <span class="name"><b>{toolTitle(t.name)}</b><code dir="ltr">{t.name}</code></span>
            <span class="what {e.tone}" title={e.what} data-testid="mcp-tool-what">{e.what}</span>
            <span class="why" title={e.why || undefined} data-testid="mcp-tool-why">{e.why}</span>
          </button>
        </div>
      {/if}
    {/each}
    {#if win.bottom}<div style:height="{win.bottom}px" aria-hidden="true"></div>{/if}
  </div>
  {#if !rows.length}<p class="dim">{filter.trim() ? `No tools match “${filter}”.` : 'This profile has no tools here.'}</p>{/if}
  {#if status.code_native}<FindTool {status} query={filterInput} known={matches} {reveal} />{/if}
  {#if !shownCat}<p class="dim foot"><span data-testid="mcp-tool-counts">{enabledNames.size} of {status.tools.length} on · {changing} can change things</span>. Agents and external clients can use the tools that are on. Otto records every call.</p>{/if}
</section>

<style>
  .catalog {
    container: tools / inline-size;
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
    min-inline-size: 0;
    padding: var(--sp-5) var(--sp-7);
  }
  .search-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .filter {
    flex: 1 1 240px;
    min-inline-size: 0;
  }
  /* The categories' own ⋯ has the same actions, so at rest this one waits for
     the pointer, the keyboard or a search. */
  @media (hover: hover) {
    .more:not(.shown, :focus-visible) {
      opacity: 0;
    }
    .search-row:is(:hover, :has(:focus-visible)) .more {
      opacity: 1;
    }
  }
  p {
    margin: 0;
  }
  .warn {
    padding: var(--sp-4) var(--sp-5);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .tc-head,
  .tc-row {
    display: grid;
    grid-template-columns: 44px minmax(0, 1fr);
    align-items: center;
    border-block-end: 1px solid var(--separator);
  }
  .tc-head,
  .open {
    --cols: minmax(0, 1.5fr) minmax(0, 1fr) minmax(0, 1fr);
  }
  .tc-head {
    grid-template-columns: 44px var(--cols);
    margin-block-end: calc(-1 * var(--sp-5));
    padding-block-end: var(--sp-3);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .tc-head span,
  .open > span {
    padding-inline-end: var(--sp-5);
  }
  /* Every row is one pitch: the window measures one and trusts it. */
  .tc-row {
    block-size: 48px;
    box-sizing: border-box;
  }
  .tc-cat {
    display: flex;
    align-items: baseline;
    gap: var(--sp-4);
    padding-block-start: var(--sp-6);
  }
  h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .open {
    display: grid;
    grid-template-columns: var(--cols);
    align-items: center;
    block-size: 100%;
    min-inline-size: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .tc-tool:hover {
    background: var(--hover);
  }
  .tc-tool.selected {
    background: var(--accent-soft);
  }
  .name {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
  }
  .name b {
    font-weight: 600;
  }
  .name b,
  .name code,
  .what,
  .why {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name code {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .what.ask {
    color: var(--warning);
    font-weight: 600;
  }
  .what.off,
  .why,
  .dim {
    color: var(--text-dim);
  }
  .foot,
  .open .why {
    font-size: var(--fs-s);
  }
  /* No room for four columns: the reason goes, it is the pane's first line. */
  @container tools (max-width: 520px) {
    .tc-head,
    .open {
      --cols: minmax(0, 1.4fr) minmax(0, 1fr);
    }
    .why {
      display: none;
    }
    /* "Runs in 1 workspace" takes a second line instead of losing its end. */
    .what {
      display: -webkit-box;
      -webkit-box-orient: vertical;
      -webkit-line-clamp: 2;
      line-clamp: 2;
      line-height: 1.3;
      white-space: normal;
    }
  }
  @media (pointer: coarse) {
    .tc-row {
      block-size: 56px;
    }
  }
</style>
