<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The sidebar's project filter (T3): "Search projects…", "Group by project"
  // (folders instead of one inbox list, remembered here), All projects, then
  // each project with a check (multi-select), a pin star and a ⚙ for the
  // project's own menu. Under them, always in reach, the list's actions
  // (Select threads, Add project…). A clamped popover under the filter button.
  import { onMount, tick } from 'svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { placeAnchored, type AnchorPlacement } from '../../lib/anchorPlace';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { threads } from './threadsStore.svelte';
  import { compactPath } from './threadsHelpers';

  interface Project {
    key: string;
    label: string;
    cwd: string;
  }
  interface Props {
    anchor: HTMLElement;
    projects: readonly Project[];
    homePath: string | null;
    actions?: readonly MenuItem[];
    onclose: () => void;
    onsettings: (e: MouseEvent, p: Project) => void;
  }
  let { anchor, projects, homePath, actions = [], onclose, onsettings }: Props = $props();

  let query = $state('');
  let panelEl = $state<HTMLDivElement | null>(null);
  let searchEl = $state<HTMLInputElement | null>(null);
  let pos = $state<AnchorPlacement>({ top: -9999, left: 0, maxH: 420 });

  const projectFilterSet = $derived(new Set(threads.projectFilters));
  const shown = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const list = q ? projects.filter((p) => `${p.label} ${p.cwd}`.toLowerCase().includes(q)) : [...projects];
    return list.sort((a, b) => Number(threads.isProjectPinned(b.key)) - Number(threads.isProjectPinned(a.key)));
  });

  function place(): void {
    if (panelEl) pos = placeAnchored(anchor, panelEl, { prefer: 'below', align: 'end' });
  }
  onMount(() => {
    ui.pushModal();
    void tick().then(() => {
      place();
      searchEl?.focus();
    });
    window.addEventListener('resize', place);
    return () => {
      ui.popModal();
      window.removeEventListener('resize', place);
    };
  });
  $effect(() => {
    void shown.length;
    void tick().then(place);
  });

  function run(action: MenuItem): void {
    const back = anchor; // closing unmounts this popover and clears the prop
    onclose();
    back.focus();
    action.action?.();
  }

  function focusables(): HTMLElement[] {
    if (!panelEl) return [];
    return [...panelEl.querySelectorAll<HTMLElement>('input:not(:disabled), button:not(:disabled), [tabindex]:not([tabindex="-1"])')].filter(
      (el) => el.offsetParent !== null,
    );
  }

  function onKey(e: KeyboardEvent): void {
    if (e.key === 'Tab') {
      const items = focusables();
      if (items.length === 0) return;
      const first = items[0], last = items[items.length - 1];
      const active = document.activeElement as HTMLElement | null;
      if (e.shiftKey) {
        if (!active || active === first || !panelEl?.contains(active)) {
          e.preventDefault();
          last.focus();
        }
      } else if (!active || active === last || !panelEl?.contains(active)) {
        e.preventDefault();
        first.focus();
      }
      return;
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (query && document.activeElement === searchEl) {
        query = '';
        return;
      }
      const back = anchor; // closing unmounts this popover and clears the prop
      onclose();
      back.focus();
      return;
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const rows = [...(panelEl?.querySelectorAll<HTMLButtonElement>('.pf-row:not(:disabled)') ?? [])];
      if (!rows.length) return;
      e.preventDefault();
      const cur = rows.indexOf(document.activeElement as HTMLButtonElement);
      const next = cur < 0 ? (e.key === 'ArrowDown' ? 0 : rows.length - 1) : (cur + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length;
      rows[next]?.focus();
    } else if (e.key === 'Enter' && !isImeComposing(e) && document.activeElement === searchEl && shown.length > 0) {
      e.preventDefault();
      threads.toggleProjectFilter(shown[0].key);
    }
  }
</script>

<button type="button" class="pf-catch" aria-label="Close the filter menu" title="Close" tabindex="-1" onclick={onclose}></button>
<div
  bind:this={panelEl}
  class="pf-panel"
  role="dialog"
  aria-label="Filter and select"
  tabindex="-1"
  style:top="{pos.top}px"
  style:left="{pos.left}px"
  style:max-height="{pos.maxH}px"
  data-testid="threads-project-filter-popover"
  onkeydown={onKey}
>
  <div class="pf-search"><div class="input-group">
    <Icon name="search" size={13} />
    <input bind:this={searchEl} bind:value={query} type="search" dir="auto" placeholder="Search projects…" aria-label="Search projects" />
  </div></div>
  <div class="pf-list">
    <button
      type="button"
      class="pf-row"
      aria-pressed={threads.groupByProject}
      data-testid="threads-group-by-project"
      onclick={() => threads.setGroupByProject(!threads.groupByProject)}
    >
      <span class="pf-check">{#if threads.groupByProject}<Icon name="check" size={12} />{/if}</span>
      <span class="pf-name">Group by project</span>
    </button>
    <hr class="pf-sep" />
    <button
      type="button"
      class="pf-row"
      aria-pressed={threads.projectFilters.length === 0}
      onclick={() => (threads.projectFilters = [])}
    >
      <span class="pf-check">{#if threads.projectFilters.length === 0}<Icon name="check" size={12} />{/if}</span>
      <span class="pf-name">All projects</span>
    </button>
    {#each shown as p (p.key)}
      {@const on = projectFilterSet.has(p.key)}
      {@const pinned = threads.isProjectPinned(p.key)}
      <div class="pf-rowwrap reveal-host">
        <button type="button" class="pf-row" aria-pressed={on} title={p.cwd} onclick={() => threads.toggleProjectFilter(p.key)}>
          <span class="pf-check">{#if on}<Icon name="check" size={12} />{/if}</span>
          <span class="pf-name ellipsis" dir="auto">{p.label}</span>
          <span class="pf-path mono ellipsis" dir="ltr">{compactPath(p.cwd, homePath)}</span>
        </button>
        <button
          type="button"
          class="icon-btn pf-pin"
          class:on={pinned}
          class:reveal-on-hover={!pinned}
          aria-pressed={pinned}
          aria-label="{pinned ? 'Unpin' : 'Pin'} {p.label}"
          title={pinned ? 'Unpin project' : 'Pin project to the top'}
          onclick={() => threads.toggleProjectPin(p.key)}
        >
          <Icon name="star" size={12} />
        </button>
        <button
          type="button"
          class="icon-btn reveal-on-hover"
          aria-haspopup="menu"
          aria-label="{p.label} project options"
          title="Project options"
          onclick={(e) => onsettings(e, p)}
        >
          <Icon name="gear" size={12} />
        </button>
      </div>
    {:else}
      <p class="pf-empty">No projects match.</p>
    {/each}
  </div>
  {#if actions.length}
    <div class="pf-actions" role="group" aria-label="List actions">
      {#each actions as a, i (a.label ?? i)}
        {#if a.separator}
          <hr class="pf-sep" />
        {:else}
          <button type="button" class="pf-row" title={a.title} disabled={a.disabled} aria-pressed={a.checked} onclick={() => run(a)}>
            <span class="pf-check">{#if a.checked}<Icon name="check" size={12} />{:else if a.icon}<Icon name={a.icon as IconName} size={14} />{/if}</span>
            <span class="pf-name">{a.label}</span>
            {#if a.hint}<span class="pf-path">{a.hint}</span>{/if}
          </button>
        {/if}
      {/each}
    </div>
  {/if}
</div>

<style>
  .pf-catch {
    position: fixed;
    inset: 0;
    z-index: var(--z-popover-backdrop);
    border: 0;
    padding: 0;
    background: transparent;
    cursor: default;
  }
  .pf-panel {
    position: fixed;
    z-index: var(--z-popover);
    inline-size: min(320px, calc(100vw - 16px));
    display: flex;
    flex-direction: column;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    box-shadow: var(--glass-shadow);
  }
  .pf-search { padding: 6px; border-block-end: 1px solid var(--border); }
  .pf-list {
    flex: 1 1 auto;
    min-height: 124px;
    overflow-y: auto;
    padding: 4px;
  }
  .pf-actions {
    flex: 0 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: var(--sp-2);
    border-block-start: 1px solid var(--border);
  }
  .pf-actions .pf-row { inline-size: 100%; }
  .pf-actions .pf-row:hover:not(:disabled) { background: var(--hover); }
  .pf-actions .pf-row:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .pf-actions .pf-check { color: var(--text-dim); }
  @media (pointer: coarse) {
    .pf-actions .pf-row { block-size: 44px; }
  }
  .pf-rowwrap {
    display: flex;
    align-items: center;
    border-radius: var(--radius-m);
  }
  .pf-rowwrap:hover {
    background: var(--hover);
  }
  .pf-row {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    block-size: 30px;
    padding-inline: 6px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .pf-check {
    inline-size: 14px;
    display: inline-flex;
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .pf-name {
    min-width: 0;
  }
  .pf-path {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: end;
  }
  .pf-pin.on {
    color: var(--warning);
  }
  .pf-pin.on :global(svg path) {
    fill: currentColor;
  }
  .pf-sep {
    margin: var(--sp-2) var(--sp-3);
    border: 0;
    border-block-start: 1px solid var(--separator);
  }
  .pf-empty {
    margin: 0;
    padding: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
