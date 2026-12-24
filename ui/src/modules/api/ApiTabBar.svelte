<script lang="ts">
  // Request tab bar for ApiPage: renders open request tabs (with dirty badge,
  // send status, and live stream indicator dot), special views (Environments /
  // Automation), right-click context menu, middle-click close, new-tab button,
  // the horizontal/vertical split layout toggle and, at the end, where the open
  // request is saved with its Save and ⋯ (RequestActions).
  import { tick } from 'svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import Icon from '../../lib/components/Icon.svelte';
  import MethodTag, { methodWord } from './MethodTag.svelte';
  import RequestActions from './RequestActions.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { apiStream } from '../../lib/stores/apiStream.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { copyTabCurl, renameOpenRequest } from './requestActions';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { requestAddress, requestLabels } from '../../lib/stores/apiClient/tabLabels';
  import { scrollBehavior } from '../../lib/motion';

  import type { ApiPageView } from './apiPageState.svelte';

  interface Props {
    viewKind: ApiPageView['kind'];
    /** What an automation or a collection beside its code is called. */
    viewName: string;
    horizontalSplit: boolean;
    onswitch: (i: number) => void;
    onclose: (i: number) => void;
    onnew: () => void;
    onshowrequest: () => void;
    ontogglesplit: () => void;
  }
  let {
    viewKind,
    viewName,
    horizontalSplit,
    onswitch,
    onclose,
    onnew,
    onshowrequest,
    ontogglesplit,
  }: Props = $props();

  function reqTabMenu(e: MouseEvent | KeyboardEvent, i: number): void {
    const t = apiClient.tabs[i];
    if (!t) return;
    const hasOthers = apiClient.tabs.length > 1;
    const hasRight = i < apiClient.tabs.length - 1;
    ctxMenu.show(e, [
      { label: 'Close', icon: 'x', action: () => onclose(i) },
      { label: 'Close others', disabled: !hasOthers, action: () => void apiClient.closeOtherTabs(i) },
      { label: 'Close to the right', disabled: !hasRight, action: () => void apiClient.closeTabsToRight(i) },
      { label: 'Close all', icon: 'x', action: () => void apiClient.closeAllTabs() },
      { separator: true },
      { label: 'Rename…', icon: 'edit', action: () => void renameOpenRequest(t.tabId) },
      { label: 'Duplicate', icon: 'copy', action: () => { apiClient.duplicateDraft(t); onshowrequest(); } },
      ...(t.kind === 'message' ? [] : [{ label: 'Copy as cURL', icon: 'terminal', action: () => void copyTabCurl(t) }]),
    ]);
  }

  const labels = $derived(requestLabels(apiClient.tabs));
  let tablistEl: HTMLDivElement | null = $state(null);
  function findTab(e: MouseEvent): void {
    ctxMenu.show(e, apiClient.tabs.map((t, i) => ({
      label: labels[i].title,
      searchText: requestAddress(t.url),
      hint: apiClient.isDirty(t) ? 'Unsaved' : '',
      icon: i === apiClient.activeTab ? 'check' : 'dot',
      action: () => {
        const index = apiClient.tabs.findIndex(tab => tab.tabId === t.tabId);
        if (index >= 0) onswitch(index);
      },
    })), { filter: true, filterPlaceholder: 'Find an open request', wide: true });
  }

  // Keep the active tab scrolled into view when opening or cycling tabs.
  $effect(() => {
    void apiClient.activeTab;
    void apiClient.tabs.length;
    void viewKind;
    void tick().then(() => {
      tablistEl?.querySelector<HTMLElement>('.req-tab.active')?.scrollIntoView({
        behavior: scrollBehavior(),
        inline: 'nearest',
        block: 'nearest',
      });
    });
  });
</script>

<div class="req-tabs">
  <div class="req-tablist scroll-thin" bind:this={tablistEl}>
    {#each apiClient.tabs as t, i (t.tabId ?? i)}
      {@const active = viewKind === 'request' && apiClient.activeTab === i}
      {@const { title: label, method, path, destination, requestName } = labels[i]}
      {@const verb = methodWord(method)}
      {@const visible = [verb, requestName || path, destination].filter(Boolean).join(' ')}
      <!-- The words on the tab lead its accessible name (WCAG 2.5.3); the rest follows. -->
      {@const tabName = [visible, requestName ? path : '', verb === method.toUpperCase() ? '' : method].filter(Boolean).join(' · ')}
      {@const dirty = apiClient.isDirty(t)}
      {@const st = apiClient.tabStatus(t.tabId)}
      {@const streamSt = apiStream.statusFor(t.tabId)}
      {@const streamLive = streamSt === 'open' || streamSt === 'connecting'}
      <div
        class="req-tab"
        role="presentation"
        class:active
        oncontextmenu={(e) => reqTabMenu(e, i)}
        onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
        onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); onclose(i); } }}
      >
        <button
          use:rowMenu
          class="req-tab-main"
          aria-label={`${tabName}${dirty ? ', unsaved changes' : ''}${streamLive ? ', live stream active' : ''}${st === 'ok' ? ', last send succeeded' : st === 'fail' ? ', last send failed' : st === 'sending' ? ', sending' : ''}`}
          aria-current={active ? 'true' : undefined}
          onclick={() => onswitch(i)}
          ondblclick={() => void renameOpenRequest(t.tabId)}
          oncontextmenu={(e) => { e.stopPropagation(); reqTabMenu(e, i); }}
          title={dirty ? `${label} (unsaved changes)` : label}
        >
          <MethodTag {method} plain />
          <span class="req-tab-label" dir="auto">{requestName || path}</span>
          {#if destination}<small class="req-tab-host" dir="ltr">{destination}</small>{/if}
          {#if streamLive}<span class="req-tab-stream" class:connecting={streamSt === 'connecting'} title={streamSt === 'open' ? 'Live stream connected' : 'Stream connecting…'} aria-hidden="true"></span>{/if}
          {#if dirty}<span class="req-tab-dirty" aria-hidden="true"></span>{/if}
          {#if st === 'sending'}<span class="spinner" style="--spinner-size: 9px" aria-hidden="true" title="Sending…"></span>
          {:else if st}<span class="req-tab-status {st}" aria-label={st === 'ok' ? 'Last send succeeded' : 'Last send failed'} title={st === 'ok' ? 'Last send succeeded' : 'Last send failed'}><Icon name={st === 'ok' ? 'check' : 'x'} size={12} /></span>{/if}
        </button>
        <button class="req-tab-more icon-btn" title={`Tab actions for ${label}`} aria-label={`Tab actions for ${label}`} aria-haspopup="menu" onclick={(e) => reqTabMenu(e, i)}><Icon name="more" size={12} /></button>
        <button class="req-tab-close icon-btn" title={`Close tab ${label}`} aria-label={`Close tab ${label}`} onclick={() => onclose(i)}><Icon name="x" size={12} /></button>
      </div>
    {/each}
    {#if viewKind !== 'request'}
      <div class="req-tab active special">
        <span class="req-tab-main" aria-current="true">
          <Icon name={viewKind === 'environments' ? 'globe' : viewKind === 'repo' ? 'branch' : 'zap'} size={12} />
          <span class="req-tab-label" dir="auto" title={viewName || undefined}>{viewKind === 'environments' ? 'Environments' : viewName || (viewKind === 'repo' ? 'Repository' : 'Automations')}</span>
        </span>
        <button class="req-tab-close icon-btn" title="Close" aria-label="Close {viewKind === 'environments' ? 'environments' : viewKind === 'repo' ? 'repository' : 'automation'}" onclick={onshowrequest}><Icon name="x" size={12} /></button>
      </div>
    {/if}
  </div>
  {#if apiClient.tabs.length >= 3}
    <button class="req-tab-find btn small ghost" title="Find an open request" aria-label="Find an open request" aria-haspopup="menu" onclick={findTab}>
      <Icon name="chevronDown" size={12} />{apiClient.tabs.length}
    </button>
  {/if}
  <button class="req-tab-new icon-btn" title="New request (⌘T)" aria-label="New request tab" onclick={onnew}><Icon name="plus" size={14} /></button>
  {#if !viewport.isPhone && viewKind === 'request'}
    <button
      class="req-tab-split icon-btn"
      aria-pressed={horizontalSplit}
      aria-label={horizontalSplit ? 'Switch to stacked layout (request above response)' : 'Switch to side-by-side layout (request beside response)'}
      title={horizontalSplit ? 'Stacked layout (request above response)' : 'Side-by-side layout (request beside response)'}
      onclick={ontogglesplit}
    >
      <Icon name={horizontalSplit ? 'unified' : 'columns'} size={14} />
    </button>
  {/if}
  {#if viewKind === 'request'}<RequestActions />{/if}
</div>

<style>
  .req-tabs {
    display: flex;
    align-items: center;
    gap: 2px;
    min-block-size: 40px;
    padding: 4px 12px;
    border-block-end: 1px solid var(--separator);
    flex-shrink: 0;
    min-width: 0;
  }
  .req-tablist {
    display: flex;
    gap: 2px;
    overflow-x: auto;
    min-width: 0;
  }
  /* The open tab is the raised pill the lists use for their selected row. */
  .req-tab {
    display: flex;
    align-items: center;
    max-width: clamp(220px, 20vw, 310px);
    flex-shrink: 0;
    padding-inline-end: 2px;
    border-radius: var(--radius-m);
    color: var(--text-dim);
  }
  .req-tab:hover {
    background: var(--hover);
  }
  .req-tab.active {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
    color: var(--text);
  }
  .req-tab-main {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    height: 30px;
    padding-block: 0;
    padding-inline: 10px 6px;
    border: none;
    background: transparent;
    color: inherit;
    font-size: var(--fs-s);
  }
  button.req-tab-main {
    cursor: pointer;
  }
  .req-tab-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .req-tab-main:has(.req-tab-host) {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) repeat(3, auto);
    height: auto;
    min-height: 40px;
    row-gap: 0;
  }
  .req-tab-host {
    grid-column: 1 / -1;
    grid-row: 2;
    min-width: 0;
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .req-tab-dirty { background: var(--warning); inline-size: 6px; block-size: 6px; border-radius: 50%; flex-shrink: 0; }
  .req-tab-stream { width: 7px; height: 7px; border-radius: 50%; background: var(--success); flex-shrink: 0; }
  .req-tab-stream.connecting { background: var(--warning); }
  .req-tab-status { display: inline-flex; flex-shrink: 0; }
  .req-tab-status.ok { color: var(--success); }
  .req-tab-status.fail { color: var(--danger); }
  .req-tab-more,
  .req-tab-close {
    width: 26px;
    height: 26px;
  }
  .req-tab-find,
  .req-tab-new,
  .req-tab-split {
    flex-shrink: 0;
  }
  .req-tab-split {
    margin-inline-start: auto;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .req-tab-main { min-height: 44px; padding-inline: 4px; gap: 4px; }
    .req-tab:not(.active) :is(.req-tab-close, .req-tab-more) { display: none; }
    .req-tab-more, .req-tab-close { min-width: 44px; min-height: 44px; }
    .req-tab-find, .req-tab-new { min-height: 44px; min-width: 44px; }
  }
  /* Narrow: the tabs keep the whole first row; where it is saved, Save and ⋯
     take their own row under it. */
  @container api-main (max-width: 640px) {
    .req-tab-split { display: none; }
    .req-tabs { flex-wrap: wrap; padding-inline: 8px; }
    .req-tablist { max-inline-size: calc(100% - 48px); }
    .req-tablist:has(+ .req-tab-find) { max-inline-size: calc(100% - 96px); }
    .req-tabs > :global(.req-end) { flex: 1 0 100%; }
  }
</style>
