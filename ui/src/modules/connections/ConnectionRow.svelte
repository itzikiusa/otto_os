<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { KIND_LABEL, type ListItem, type RowWord } from './connectionRows';

  let { item, label, status, env, compact, pinned, section, selected, optionId, current, draft, opened,
    lastUsed, tabbable, onselect, onstep, onactivate, ondetails, onwarm, onprewarm, onmenu, ontest }: {
    item: ListItem;
    label: string;
    status: RowWord | null;
    env: string;
    compact: boolean;
    pinned: boolean;
    section: string;
    selected: boolean;
    optionId?: string;
    current: boolean;
    draft: boolean;
    opened: boolean;
    lastUsed: string;
    tabbable: boolean;
    onselect(id: string): void;
    onstep(id: string, delta: 1 | -1): void;
    onactivate(e: MouseEvent, item: ListItem): void;
    ondetails(item: ListItem): void;
    onwarm(item: ListItem): void;
    onprewarm(): void;
    onmenu(e: MouseEvent, item: ListItem): void;
    ontest(c: ListItem): void;
  } = $props();

  const check = $derived(connectionList.checks[item.id]);
  const word = $derived(status?.word ?? 'Testing…');
  const unchecked = $derived(word === 'Not checked');
  const target = $derived([item.host, item.database].filter(Boolean).join(' · '));
  const tabindex = $derived(tabbable ? 0 : -1);
  const tag = $derived(label.endsWith(' · ' + item.id.slice(-6)) || label.endsWith(' · ' + item.id) ? label.split(' · ').at(-1) : '');
  const context = $derived([lastUsed, section].filter(Boolean).join(' · '));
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

<div class="conn-row" class:compact class:selected data-connection-id={item.id}
  id={optionId} role={optionId ? 'row' : undefined} aria-label={optionId ? [label, env, item.destination, item.database, item.via && 'via ' + item.via, word, draft && 'Draft'].filter(Boolean).join(', ') : undefined} aria-selected={optionId ? selected : undefined}>
  <div class="line" role={optionId ? 'gridcell' : undefined}>
    <button type="button" class="tr-main" aria-current={selected ? 'true' : undefined}
      title={`Open ${item.name} · ${target} · ${status?.tip ?? word} · Space for details`}
      {tabindex} use:rowMenu onfocus={() => onselect(item.id)} onkeydown={keydown}
      onpointerdown={e => { if (e.button === 0 && !viewport.isMobile && item.kind !== 'ssh' && item.kind !== 'custom') onprewarm(); }}
      onclick={e => onactivate(e, item)} oncontextmenu={e => onmenu(e, item)}>
      <span class="identity">
        <span class="tr-title ellipsis" dir="auto">{item.name}</span>
        {#if tag}<small>#{tag}</small>{/if}
        {#if pinned}<span class="pin" title="Pinned"><Icon name="pin" size={13} /><span class="sr-only">Pinned</span></span>{/if}
        {#if context}<span class="context ellipsis" title={context}>{context}</span>{/if}
      </span>
      <span class="conn-meta">
        <span class="engine-mark"><Icon name={engineGlyph(item.kind)} size={16} /></span>
        <span class="engine ellipsis">{KIND_LABEL[item.kind]}{#if viewport.isMobile && !item.via && item.host}{' · '}{item.host}{/if}{#if item.database}<span class="db ellipsis"><span class="separator">{' · '}</span>{item.database}</span>{/if}</span>
      </span>
      {#if !viewport.isMobile || item.via}
        <span class="conn-route" dir="ltr">
          <span class="ellipsis">{item.destination}</span>
          {#if item.via}<span class="via ellipsis">via {item.via}</span>{/if}
        </span>
      {/if}
      <span class="environment">{#if env}<EnvBadge env={item.environment} readOnly={item.readOnly} label={env} />{/if}</span>
      <span class="tr-status" class:bad={!!status?.reason && !status.historical} title={status?.tip ?? word}>
        {#if status?.historical}<span class="sr-only">{word}</span>
        {:else if opened || !unchecked}
          <span class:live={word === 'Connected' || word === 'Reachable'}>{unchecked ? 'Open' : word}{status?.latency && !opened ? ' · ' + status.latency : ''}</span>
        {:else}<span class="sr-only">{word}</span>{/if}
        {#if current || draft}<span class="activity">{[current && 'Current', draft && 'Draft'].filter(Boolean).join(' · ')}</span>{/if}
      </span>
      {#if viewport.isMobile}<span class="row-open">Open</span>{/if}
    </button>
    <div class="tr-actions">
      <button type="button" class="icon-btn details" {tabindex} title="Show details (Space)" aria-label="Show details for {label}" aria-haspopup="dialog" onclick={() => ondetails(item)}><Icon name="info" size={16} /></button>
      <button class="icon-btn row-menu" {tabindex} aria-label="Actions for {label}" title="Actions" onpointerenter={() => onwarm(item)} onfocus={() => onwarm(item)} onclick={e => onmenu(e, item)}><Icon name="more" size={16} /></button>
    </div>
  </div>
  {#if status?.reason}
    <div class="conn-check-err" class:historical={status.historical} role={optionId ? 'gridcell' : undefined}>
      <button class="conn-check-msg" title="View details" onclick={() => ondetails(item)}>{status.historical ? word + " · " : ""}{status.reason}</button>
      {#if !status.historical && check && !check.ok && !opened}<span>{rel(check.at)}</span>{/if}
      <button type="button" class="btn small ghost" onclick={() => ontest(item)}>Test again</button>
    </div>
  {/if}
</div>

<style>
  .conn-row { min-inline-size: 0; background: var(--surface); border-block-end: 1px solid var(--separator); }
  .conn-row:hover { background: var(--surface-2); }
  .selected { background: var(--accent-soft); }
  .line, .tr-actions, .conn-meta, .identity { display: flex; align-items: center; min-inline-size: 0; }
  .line { min-block-size: 43px; }
  .compact .line { min-block-size: 33px; }
  .tr-main, .conn-check-msg { border: 0; background: transparent; font: inherit; color: inherit; text-align: start; cursor: pointer; }
  .tr-main {
    display: grid; flex: 1; min-inline-size: 0; align-items: center; align-content: center;
    grid-template-columns: var(--directory-grid); align-self: stretch; padding: 0; padding-inline-start: var(--sp-4);
    font-size: var(--fs-s); line-height: 15px;
  }
  .tr-main > span { min-inline-size: 0; padding-inline-end: var(--sp-4); }
  .identity { flex-wrap: wrap; column-gap: var(--sp-3); }
  .tr-title { font-size: var(--fs-m); font-weight: 550; max-inline-size: 100%; flex: 1 1 0; }
  .identity:has(.pin, small) .tr-title { flex: 0 1 auto; min-inline-size: 0; max-inline-size: calc(100% - 82px); }
  .tr-main:focus-visible .tr-title, .pin, .row-open, .activity, .selected .tr-title { color: var(--accent-text); }
  .pin, .engine-mark { display: flex; }
  small, .db, .context, .via { font-size: var(--fs-xs); color: var(--text-dim); }
  .context { flex-basis: 100%; }
  .conn-meta { gap: var(--sp-3); }
  .engine-mark { color: var(--text-dim); }
  .conn-route, .tr-status, .db { display: grid; }
  .separator { display: none; }
  .tr-status { font-size: var(--fs-xs); color: var(--text-dim); }
  .live { color: var(--success); }
  .tr-main :global(.env-badge) { min-block-size: 19px; block-size: auto; white-space: normal; font-weight: 500; border: none; }
  .tr-actions { inline-size: var(--directory-actions); justify-content: space-evenly; }
  .tr-actions button { min-inline-size: 32px; min-block-size: 32px; }
  .conn-check-err { display: flex; align-items: center; gap: var(--sp-4); padding-inline: var(--sp-4); padding-block-end: var(--sp-2); font-size: var(--fs-s); color: var(--text-dim); }
  .conn-check-msg { flex: 1; overflow-wrap: anywhere; padding: 0; }
  .conn-check-msg:hover { text-decoration: underline; }
  .conn-check-err:not(.historical) .conn-check-msg, .bad { color: var(--danger); }
  @container directory (width < 780px) {
    .tr-main { grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) auto auto; }
    .identity { grid-area: 1 / 1; }
    .context { flex: 1 1 0; }
    .identity { flex-wrap: nowrap; }
    .conn-meta { grid-area: 2 / 1; color: var(--text-dim); }
    .conn-route { grid-area: 1 / 2 / 3; }
    .environment { grid-area: 1 / 3 / 3; }
    .tr-status { grid-area: 1 / 4 / 3; }
    .separator, .db { display: inline; }
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .tr-actions button, .conn-check-err button { min-inline-size: 44px; min-block-size: 44px; }
  }
  @media (max-width: 1024px) {
    .tr-main { display: flex; flex-wrap: wrap; gap: var(--sp-2); padding-block: var(--sp-4); }
    .tr-main > span { padding-inline-end: 0; }
    .identity { flex: 1 1 100%; flex-wrap: wrap; }
    .context { flex: 1 1 100%; }
    .tr-main .ellipsis, .identity:has(.pin, small) .tr-title { white-space: normal; overflow-wrap: anywhere; max-inline-size: 100%; }
    .context, .db, .separator { display: inline; }
    .environment { order: 1; }
    .conn-meta, .conn-route { order: 2; flex-basis: 100%; color: var(--text-dim); }
    .tr-status { order: 3; display: flex; gap: var(--sp-2); }
    .tr-status:has(> .sr-only:only-child) { position: absolute; }
    .row-open { order: 1; margin-inline-start: auto; }
    .conn-check-err { flex-wrap: wrap; }
    .conn-check-msg { flex-basis: 100%; }
  }
</style>
