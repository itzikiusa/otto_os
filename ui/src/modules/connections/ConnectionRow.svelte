<script lang="ts">
  import type { HTMLAttributes } from 'svelte/elements';
  import { rowMenu } from '../../lib/rowMenu';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { Connection } from '../../lib/api/types';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { rowLine, targetText, type ListItem, type RowWord } from './connectionRows';

  let { item, label, status, env, compact, pinned, section, searching, selected, optionId, current, drafts, opened, since,
    drag, tabbable, onselect, onstep, onactivate, ondetails, onwarm, onprewarm, onmenu, ontest }: {
    item: ListItem;
    label: string;
    status: RowWord | null;
    env: string;
    compact: boolean;
    /** Marked on the name, except under the Pinned heading. */
    pinned: boolean;
    /** The section's path. Written out in search results, else in the tooltip. */
    section: string;
    searching: boolean;
    selected: boolean;
    optionId?: string;
    current: boolean;
    drafts: number;
    opened: boolean;
    /** When its open terminal started, epoch ms. */
    since: number | null;
    /** Kafka clusters are dragged into a section (directoryDrag.svelte.ts). */
    drag?: HTMLAttributes<HTMLDivElement>;
    tabbable: boolean;
    onselect(id: string): void;
    onstep(id: string, delta: 1 | -1): void;
    onactivate(e: MouseEvent, item: ListItem): void;
    ondetails(item: ListItem): void;
    onwarm(item: ListItem): void;
    onprewarm(): void;
    onmenu(e: MouseEvent, item: ListItem): void;
    ontest(c: Connection): void;
  } = $props();

  const check = $derived(connectionList.checks[item.id]);
  // Every database has the one database mark; the engine is in words beside it.
  const glyph = $derived(['ssh', 'custom', 'kafka'].includes(item.kind) ? engineGlyph(item.kind) : 'db');
  const line = $derived(rowLine(status, { opened, drafts, since, check, lastOpened: item.lastOpened }, nowMinute()));
  const failed = $derived(line.tone === 'bad' ? item.conn : undefined);
  const target = $derived([item.host, item.database].filter(Boolean).join(' · '));
  const tabindex = $derived(tabbable ? 0 : -1);
  const tag = $derived(label.endsWith(' · ' + item.id.slice(-6)) || label.endsWith(' · ' + item.id) ? label.split(' · ').at(-1) : '');
  // The address is written out where the name alone does not say which one it
  // is: a search result, a repeated name, a tunnel. Else it is in the tooltip.
  const named = $derived(item.kind !== 'kafka' && !item.database);
  const route = $derived(!!item.via || ((searching || label !== item.name) && !named && !!item.destination));
  const tip = $derived([`${opened ? 'Go to' : 'Open'} ${item.name}`, target, section, status?.tip ?? line.text, 'Space for details'].filter(Boolean).join(' · '));
  function keydown(e: KeyboardEvent) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      onstep(item.id, e.key === 'ArrowDown' ? 1 : -1);
    } else if (e.key === ' ') {
      e.preventDefault();
      ondetails(item);
    }
  }
</script>

<div class="conn-row" class:compact class:selected data-connection-id={item.id} {...drag}
  id={optionId} role={optionId ? 'row' : undefined} aria-label={optionId ? [label, env, item.destination, item.database, item.via && 'via ' + item.via, line.text].filter(Boolean).join(', ') : undefined} aria-selected={optionId ? selected : undefined}>
  <div class="line reveal-host" class:failed={!!failed} role={optionId ? 'gridcell' : undefined}>
    <button type="button" class="tr-main" aria-current={selected ? 'true' : undefined}
      title={tip}
      {tabindex} use:rowMenu onfocus={() => onselect(item.id)} onkeydown={keydown}
      onpointerdown={e => { if (e.button === 0 && !viewport.isMobile && item.kind !== 'ssh' && item.kind !== 'custom') onprewarm(); }}
      onclick={e => onactivate(e, item)} oncontextmenu={e => onmenu(e, item)}>
      <span class="engine-mark"><Icon name={glyph} size={16} /></span>
      <span class="identity">
        <span class="tr-title ellipsis" dir="auto">{item.name}</span>
        {#if tag}<small>#{tag}</small>{/if}
        {#if item.cluster?.color}<span class="accent-dot" style:background={item.cluster.color} aria-hidden="true"></span>{/if}
        {#if pinned}<span class="pin" title="Pinned"><Icon name="pin" size={13} /><span class="sr-only">Pinned</span></span>{/if}
      </span>
      <span class="conn-meta">
        <span class="engine ellipsis" dir="auto">{targetText(item)}</span>
        <span class="more" class:sr-only={!route && !(searching && section)}>
          <span class="conn-route ellipsis" class:sr-only={!route} dir="ltr">{item.destination}{#if item.via}<span class="via">{' via '}{item.via}</span>{/if}</span>
          {#if searching && section}<span class="context ellipsis" dir="auto">{section}</span>{/if}
        </span>
      </span>
      <span class="facts">
      <span class="tr-status {line.tone}" title={status?.tip ?? line.text}>
        <span class="ellipsis" class:conn-check-msg={line.tone === 'bad'}>{line.text}</span>
        {#if current}<span class="sr-only">Current</span>{/if}
      </span>
      <span class="environment">{#if env}<EnvBadge env={item.environment} readOnly={item.readOnly} label={env} />{/if}</span>
      </span>
      <span class="row-open">{opened ? 'Go to' : 'Open'}</span>
    </button>
    <div class="tr-actions">
      <span class="quick reveal-on-hover">
        {#if failed}
          {@const conn = failed}
          <button type="button" class="icon-btn again" {tabindex} title="Test again" aria-label="Test again" onclick={() => ontest(conn)}><Icon name="refresh" size={14} /></button>
        {/if}
        <button type="button" class="icon-btn details" {tabindex} title="Show details (Space)" aria-label="Show details for {label}" aria-haspopup="dialog" onclick={() => ondetails(item)}><Icon name="info" size={16} /></button>
      </span>
      <button type="button" class="icon-btn row-menu" {tabindex} aria-label="Actions for {label}" title="Actions" onpointerenter={() => onwarm(item)} onfocus={() => onwarm(item)} onclick={e => onmenu(e, item)}><Icon name="more" size={16} /></button>
    </div>
  </div>
</div>

<style>
  .conn-row { min-inline-size: 0; border-block-end: 1px solid var(--separator); }
  .conn-row:hover { background: var(--hover); }
  .conn-row[role='row'].selected { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .line, .tr-actions, .identity, .quick, .more { display: flex; align-items: center; min-inline-size: 0; }
  .line { position: relative; min-block-size: 43px; }
  .compact .line { min-block-size: 33px; }
  .tr-main {
    display: grid; flex: 1; min-inline-size: 0; align-items: center; align-self: stretch; column-gap: var(--sp-5);
    grid-template-columns: 18px minmax(0, 1.1fr) minmax(0, 1.25fr) minmax(0, 1.4fr) 148px 68px;
    border: 0; padding: 0; background: transparent; color: inherit; font: inherit; font-size: var(--fs-s); line-height: 15px;
    text-align: start; cursor: pointer;
  }
  .tr-main > span, .facts > span { min-inline-size: 0; }
  /* Two columns of the row; on a phone one line that wraps. */
  .facts { display: contents; }
  .engine-mark { display: flex; color: var(--text-dim); }
  .identity { gap: var(--sp-3); }
  .tr-title { font-size: var(--fs-m); line-height: 18px; font-weight: 600; }
  .accent-dot { flex: none; inline-size: 8px; block-size: 8px; border-radius: 50%; }
  .pin { display: flex; flex: none; color: var(--text-dim); }
  .tr-main:focus-visible .tr-title { color: var(--accent-text); }
  .conn-meta { display: grid; color: var(--text-dim); }
  .more { gap: var(--sp-3); }
  small, .more { font-size: var(--fs-xs); color: var(--text-dim); }
  .context { flex: 0 1 auto; }
  .tr-status { display: flex; padding-inline-end: 36px; color: var(--text-dim); }
  .failed .tr-status { padding-inline-end: 68px; }
  .live { color: var(--success); }
  .bad { color: var(--danger); }
  .tr-main :global(.env-badge) { height: 19px; font-weight: 500; border: none; }
  /* The whole row is the button; this only says what a click does. */
  .row-open {
    display: grid; place-items: center; block-size: 26px; padding-inline: var(--sp-3);
    border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface);
    font-weight: 500; white-space: nowrap;
  }
  .compact .row-open { block-size: 24px; }
  .tr-main:hover .row-open { background: var(--surface-2); }
  .tr-actions { flex: none; padding-inline-start: var(--sp-2); }
  .tr-actions button { min-inline-size: 32px; min-block-size: 32px; }
  /* In the free end of the status column, so Open and ⋯ keep their places. */
  .quick { position: absolute; inset-inline-end: 276px; }
  @container directory (width < 780px) {
    .tr-main { grid-template-columns: 18px minmax(0, 1.4fr) minmax(0, 1fr) auto auto; padding-block: var(--sp-2); }
    .engine-mark { grid-area: 1 / 1 / 3; }
    .identity { grid-area: 1 / 2; }
    .conn-meta { grid-area: 2 / 2; }
    .tr-status { grid-area: 1 / 3 / 3; }
    .environment { grid-area: 1 / 4 / 3; }
    .row-open { grid-area: 1 / 5 / 3; }
    /* Its place is taken here, so it shows: an unseen button would read as a gap. */
    .quick { position: static; opacity: 1; }
    /* Here it would push Open out of line with the other rows; ⋯ has Test. */
    .again { display: none; }
    .tr-status, .failed .tr-status { padding-inline-end: 0; }
  }
  @container directory (width < 560px) {
    /* Text on the left (the environment follows the status, or wraps under it), Open level with ⋯. */
    .tr-main { grid-template-columns: 18px minmax(0, 1fr) 68px; column-gap: var(--sp-3); row-gap: var(--sp-1); padding-block: var(--sp-4); }
    .engine-mark { grid-area: 1 / 1; }
    .facts { grid-area: 3 / 2; display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-1) var(--sp-3); }
    .row-open { grid-area: 1 / 3 / 4; }
    .tr-main .ellipsis { white-space: normal; overflow-wrap: anywhere; }
    .more { flex-wrap: wrap; }
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .quick { position: static; opacity: 1; }
    .again { display: none; }
    .tr-status, .failed .tr-status { padding-inline-end: 0; }
    .tr-actions button { min-inline-size: 44px; min-block-size: 44px; }
  }
</style>
