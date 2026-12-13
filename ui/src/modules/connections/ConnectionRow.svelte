<script lang="ts">
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { Connection } from '../../lib/api/types';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { KIND_LABEL, type ListItem, type RowWord } from './connectionRows';

  let { item, status, env, compact, pinned, section, selected, optionId, live, onselect, onopen, onwarm, onmenu, ontest }: {
    item: ListItem;
    status: RowWord | null;
    env: string;
    compact: boolean;
    pinned: boolean;
    section: string;
    selected: boolean;
    optionId?: string;
    live: boolean;
    onselect(): void;
    onopen(): void;
    onwarm(): void;
    onmenu(e: MouseEvent): void;
    ontest(c: Connection): void;
  } = $props();

  const check = $derived(connectionList.checks[item.id]);
  const word = $derived(status?.word ?? 'Testing…');
  // Native click counts let the first click preview instantly, with no timer.
  // Keyboard and assistive technology activation send a click count of zero.
  function activate(e: MouseEvent): void {
    if (!viewport.isDesktop || e.detail === 0 || e.detail === 2) onopen();
    else onselect();
  }
</script>

<div class="conn-row" class:compact data-connection-id={item.id}
  id={optionId} role={optionId ? 'option' : undefined} aria-selected={optionId ? selected : undefined}>
  <InboxRow
    twoLine onPage {selected} strong={!compact}
    title={item.name}
    word={viewport.isMobile ? undefined : word}
    tone={viewport.isMobile ? '' : status?.tone ?? ''}
    tip={viewport.isDesktop ? `${status?.tip ?? word} · Double-click to open` : status?.tip}
    state={status?.word} onclick={activate} oncontextmenu={onmenu}
  >
    {#snippet titleEnd()}
      {#if pinned}<span class="pin" title="Pinned"><Icon name="pin" size={13} /><span class="sr-only">Pinned</span></span>{/if}
      {#if env && !viewport.isMobile}<EnvBadge env={item.environment} readOnly={item.readOnly} label={env} />{/if}
    {/snippet}
    {#snippet line3()}
      {#if viewport.isMobile}
        <span class="conn-compact-info">
          <span>{KIND_LABEL[item.kind]}</span>
          {#if env}<EnvBadge env={item.environment} readOnly={item.readOnly} label={env} />{/if}
          <span>{word}{status?.latency ? ` · ${status.latency}` : ''}</span>
        </span>
      {:else}
        <Icon name={engineGlyph(item.kind)} size={12} />
        <span class="conn-meta ellipsis" dir="auto">
          {KIND_LABEL[item.kind]}{item.host ? ` · ${item.host}` : ''}{section ? ` · ${section}` : ''} · {status?.reason ?? (item.lastOpened ? `opened ${rel(item.lastOpened)}` : 'never opened')}
        </span>
        {#if status?.latency}<span class="conn-latency">{status.latency}</span>{/if}
      {/if}
    {/snippet}
    {#snippet actions()}
      {#if viewport.isMobile && item.conn && !check && !live}
        {@const target = item.conn}
        <button class="btn ghost small row-test" disabled={!status} aria-label="Test {item.name}" onclick={() => ontest(target)}>Test</button>
      {/if}
      <button class="icon-btn" aria-label="Actions for {item.name}" title="Actions" onpointerenter={onwarm} onfocus={onwarm} onclick={onmenu}><Icon name="more" size={14} /></button>
    {/snippet}
  </InboxRow>
  {#if status && check && !check.ok && item.conn}
    {@const failedConn = item.conn}
    <div class="conn-check-err">
      <span class="conn-check-msg" title={check.message}>{check.message || 'Test couldn’t complete'}</span>
      <span class="conn-check-at">{rel(check.at)}</span>
      <button type="button" class="btn small ghost" onclick={() => ontest(failedConn)}>Test again</button>
    </div>
  {/if}
</div>

<style>
  .conn-row { border-block-end: 1px solid var(--separator); min-inline-size: 0; max-inline-size: 100%; }
  .conn-row :global(.tr-row) { border-radius: 0; --tr-pad-block: var(--sp-2); }
  .conn-row :global(.tr-row.selected) { --tr-tint: var(--accent-soft); box-shadow: none; }
  .conn-row :global(.tr-row.selected .tr-title) { color: var(--accent-text); }
  .conn-row :global(.tr-status:not(.success, .warning, .danger)) { color: var(--text-dim); font-size: var(--fs-s); }
  /* Give the menu its own column. Hover must never displace a name or hide a target. */
  .conn-row :global(.tr-actions) { position: static; align-self: center; padding: 0; background: none; }
  .conn-row :global(.tr-actions .icon-btn) { min-block-size: 28px; min-inline-size: 28px; }
  .compact :global(.tr-row) { --tr-gap: var(--sp-1); }
  .compact :global(.tr-row.two-line .tr-main) { min-block-size: 44px; justify-content: center; }
  .compact :global(.tr-title) { font-size: var(--fs-m); }
  .pin { display: inline-flex; color: var(--accent-text); }
  .conn-meta { min-width: 0; font-variant-numeric: tabular-nums; }
  .conn-check-err { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; max-inline-size: 100%; padding: var(--sp-1) var(--sp-4) var(--sp-2); font-size: var(--fs-xs); color: var(--danger); }
  .conn-check-msg { min-width: 0; flex: 1; overflow-wrap: anywhere; }
  .conn-compact-info { display: flex; flex-wrap: wrap; gap: 2px 6px; align-items: center; white-space: normal; }
  .row-test { min-inline-size: 44px; min-block-size: 44px; padding-inline: 4px; }
  @media (min-width: 1025px) {
    .compact :global(.tr-line) { gap: var(--sp-2); }
    .compact :global(.tr-l2) { block-size: 18px; }
    .compact :global(.tr-l3) { block-size: 16px; font-size: var(--fs-xs); }
    .conn-row :global(.tr-main) { justify-content: center; }
  }
  @media (max-width: 1024px) {
    .conn-row :global(.tr-row.two-line .tr-line) { height: auto; overflow: visible; }
    .conn-row :global(.tr-title) { display: block; white-space: normal; text-wrap: balance; overflow-wrap: anywhere; }
    .conn-row :global(.tr-status) { display: none; }
    .conn-row :global(.tr-main) { padding-inline: var(--sp-2); }
    .conn-check-err { display: grid; grid-template-columns: 1fr auto; }
    .conn-check-msg { grid-column: 1 / -1; }
    .conn-check-err button { min-block-size: 44px; }
  }
  .conn-check-at { flex-shrink: 0; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .conn-latency { flex-shrink: 0; margin-inline-start: auto; padding-inline: 6px; border-radius: 999px; background: var(--surface-2); font-variant-numeric: tabular-nums; }
  @media (hover: none), (pointer: coarse) {
    .conn-row :global(.tr-actions .icon-btn) { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
