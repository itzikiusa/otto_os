<script lang="ts">
  // The address field: what the page is (its connection, private or not), the
  // address itself, and suggestions from the person's tabs, bookmarks and
  // history. A combobox: the arrows choose, Enter opens, Escape first closes
  // the list and then gives the page's address back.
  import * as browserApi from '../../lib/api/browser';
  import type { BrowserHistoryEntry } from '../../lib/api/types';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { suggest, type Suggestion } from './addressSuggestions';
  import { browserBookmarks, shortHostLabel } from './bookmarks.svelte';
  import { siteMemory } from './native/siteMemory';
  import { securityOf } from './native/pageWords';
  import { addressParts, withoutLogin } from '../../lib/webAddress';
  import type { NativePage } from './native/pageState.svelte';

  interface Props {
    value: string;
    page?: NativePage;
    /** The host being loaded, while another page is still on screen. */
    pending?: string;
    /** Who opened a page that has no address of its own. */
    from?: string;
    /** The address of what is on screen. */
    shown: string;
    /** A private tab is open, or about to be. */
    isPrivate?: boolean;
    oninput: (v: string) => void;
    onfocuschange: (focused: boolean) => void;
    go: (address?: string) => void;
    /** The list is open: the page below must not cover it. */
    onlist: (open: boolean) => void;
    onsite: (anchor: HTMLElement) => void;
  }
  let { value, page, pending = '', from = '', shown, isPrivate = false, oninput, onfocuschange, go, onlist, onsite }: Props = $props();
  const uid = $props.id();

  let el = $state<HTMLInputElement | null>(null);
  let typed = $state(false);
  let focused = $state(false);
  /** While nobody edits it, the page's address is drawn over the field: who the
   *  host belongs to stands out and stays in sight, however long the rest is. */
  const parts = $derived(!focused && value && value === shown ? addressParts(value) : null);
  let history = $state.raw<BrowserHistoryEntry[]>([]);
  let at = $state(-1);
  const list = $derived(typed ? suggest(value, browser.tabs, browserBookmarks.items, history, browser.activeId) : []);
  const open = $derived(list.length > 0);
  const security = $derived(page && !page.problem && page.url ? securityOf(page.security, page.url) : null);
  const ICONS: Record<Suggestion['kind'], IconName> = { tab: 'compass', bookmark: 'star', history: 'clock' };

  $effect(() => onlist(open));
  $effect(() => () => onlist(false));
  $effect(() => {
    const words = typed ? value.trim() : '';
    const wid = ws.currentId;
    if (!words || !wid) { history = []; return; }
    const stop = new AbortController();
    const wait = setTimeout(() => {
      // Suggestions are a convenience: without them the address still opens.
      browserApi.listHistory(wid, { q: words, limit: 8 }, stop.signal).then((rows) => { if (!stop.signal.aborted) history = rows; }, () => undefined);
    }, 90);
    return () => { clearTimeout(wait); stop.abort(); };
  });

  export function focus(): void { el?.focus(); el?.select(); }

  function close(): void { typed = false; at = -1; }
  function choose(s: Suggestion): void {
    close();
    el?.blur();
    if (s.tab) browser.select(s.tab);
    else go(s.url);
  }
  function key(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (open && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      const n = list.length + 1; // one stop is the typed text itself
      at = ((at + 1 + (e.key === 'ArrowDown' ? 1 : -1) + n) % n) - 1;
      document.getElementById(`${uid}-${at}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Escape') {
      if (open) { e.preventDefault(); e.stopPropagation(); close(); return; }
      oninput(shown);
      el?.blur();
    } else if (e.key === 'Enter' && open && at >= 0) {
      e.preventDefault();
      choose(list[at]);
    }
  }
  function submit(e: SubmitEvent): void {
    e.preventDefault();
    const address = value; // leaving the field gives the page's address back
    close();
    el?.blur();
    go(address);
  }
</script>

<div class="box">
  <form class="url-form" onsubmit={submit}>
    {#if isPrivate}
      <span class="private" title="Private tab: Otto keeps no history, cookies or marks of it"><Icon name="eyeOff" size={13} /><span class="word">Private</span></span>
    {/if}
    {#if security}
      <button type="button" class="site" class:warn={security.tone === 'warn'} aria-label="{security.label}. About this page" title={security.words} aria-haspopup="menu"
        data-testid="site-security" onclick={(e) => onsite(e.currentTarget)}>
        <Icon name={security.icon} size={13} />{#if security.tone === 'warn'}<span class="word">{security.label}</span>{/if}
      </button>
    {/if}
    {#if from}<span class="aside" title="This page has no address of its own. It was opened by {from}, which can write into it.">Opened by <span class="whose"><bdi dir="ltr">{from}</bdi></span></span>{/if}
    <span class="entry" class:drawn={!!parts}>
    <input
      class="input address"
      type="text"
      dir="ltr"
      placeholder={pending ? '' : 'e.g. https://example.com'} title="Web address or local file path"
      aria-label="Address"
      role="combobox"
      aria-expanded={open}
      aria-controls="{uid}-list"
      aria-autocomplete="list"
      aria-activedescendant={at >= 0 ? `${uid}-${at}` : undefined}
      autocomplete="off"
      enterkeyhint="go"
      inputmode="url"
      autocapitalize="off"
      spellcheck="false"
      bind:this={el}
      {value}
      oninput={(e) => { typed = true; at = -1; oninput(e.currentTarget.value); }}
      onfocus={(e) => { focused = true; onfocuschange(true); e.currentTarget.select(); }}
      onkeydown={key}
      onblur={() => { focused = false; close(); onfocuschange(false); }}
    />
    {#if parts}
      <span class="drawing" dir="ltr" aria-hidden="true" data-testid="address-parts"><span>{parts.lead}</span><span class="whose"><bdi dir="ltr">{parts.host}<b>{parts.site}</b></bdi></span><span class="rest">{parts.rest}</span></span>
    {/if}
    </span>
    <span class="aside" role="status" data-testid="address-pending">{#if pending}Loading <span class="whose"><bdi dir="ltr">{pending}</bdi></span>…{/if}</span>
    <button type="submit" class="icon-btn go-btn" title="Go" aria-label="Go" disabled={!value.trim()}>
      <Icon name="chevronRight" size={14} />
    </button>
  </form>
  <ul class="list scroll-thin" id="{uid}-list" role="listbox" aria-label="Suggestions" hidden={!open}>
    {#each list as s, i (s.kind + s.url)}
      {@const icon = siteMemory.icon(s.url)}
      <!-- The field keeps the focus and the keys; a press must not blur it first. -->
      <li id="{uid}-{i}" role="option" aria-selected={i === at} class:at={i === at} title={withoutLogin(s.url)}
        onpointerdown={(e) => e.preventDefault()} onclick={() => choose(s)} onkeydown={key}>
        {#if icon}<img src={icon} alt="" width="16" height="16" />{:else}<Icon name={ICONS[s.kind]} size={16} />{/if}
        <span class="name" dir="auto">{s.title || shortHostLabel(s.url)}</span>
        <small dir="ltr">{s.kind === 'tab' ? 'Switch to tab' : shortHostLabel(s.url)}</small>
      </li>
    {/each}
  </ul>
</div>

<style>
  .box { flex: 1; min-inline-size: 0; position: relative; }
  .url-form {
    display: flex; align-items: center; gap: var(--sp-1); min-inline-size: 0; padding-inline: var(--sp-2);
    background: var(--surface); border: 1px solid var(--control-border); border-radius: var(--radius-m);
  }
  .url-form:focus-within { border-color: var(--accent-solid); box-shadow: 0 0 0 2px var(--accent-soft); }
  .entry { flex: 1; min-inline-size: 0; position: relative; display: flex; }
  .address { flex: 1; min-inline-size: 0; background: transparent; border: 0; box-shadow: none; outline: none; }
  .drawn .address { color: transparent; }
  .drawing {
    /* The host takes what it needs, up to all that the scheme leaves; the path gets
       the rest. As flex items the host shrank with a long path, by a hair, and a
       hair too little cuts a letter off its start. */
    position: absolute; inset: 0; display: grid; grid-template-columns: max-content minmax(0, max-content) minmax(0, 1fr); align-items: center; padding-inline: var(--sp-4); pointer-events: none;
    white-space: pre; font-size: var(--fs-m); color: var(--text-dim);
  }
  .rest { overflow: hidden; text-overflow: ellipsis; }
  /* Cut at its start, by the direction of the box; the name itself reads left to right. */
  .whose { flex: 0 1 auto; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; direction: rtl; }
  .whose b { font-weight: 600; color: var(--text); }
  .site, .private { flex: none; display: inline-flex; align-items: center; gap: var(--sp-2); padding: var(--sp-1) var(--sp-3); border-radius: var(--radius-s); font-size: var(--fs-s); color: var(--text-dim); }
  .aside { flex: 0 1 auto; max-inline-size: 45%; display: flex; gap: 0.3em; overflow: hidden; white-space: nowrap; font-size: var(--fs-s); color: var(--text-dim); }
  .site { border: 0; background: none; font-family: inherit; cursor: pointer; }
  .site:hover { background: var(--surface-2); }
  .site.warn { color: var(--warning); }
  .private { background: var(--surface-2); color: var(--text); }
  .list {
    position: absolute; inset-inline: 0; inset-block-start: calc(100% + var(--sp-2)); z-index: var(--z-popover);
    margin: 0; padding: var(--sp-2); list-style: none; max-block-size: min(340px, 50dvh); overflow-y: auto;
    background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card);
  }
  .list[hidden] { display: none; }
  li { display: flex; align-items: center; gap: var(--sp-4); padding: var(--sp-3) var(--sp-4); border-radius: var(--radius-s); cursor: pointer; }
  li:hover { background: var(--surface-2); }
  li.at { background: var(--accent-soft); color: var(--accent-text); }
  li img { flex: none; border-radius: var(--radius-s); }
  .name { flex: 0 1 auto; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-m); }
  small { flex: 1; min-inline-size: 6ch; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-s); color: var(--text-dim); text-align: start; }
  @media (max-width: 640px), (max-height: 500px) { .go-btn, .word { display: none; } }
  @media (pointer: coarse) {
    .drawing { font-size: var(--fs-xl); }
    .address { min-block-size: var(--hit-min); font-size: var(--fs-xl); /* Keep focused fields above Safari’s auto-zoom threshold. */ }
    .site { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); justify-content: center; }
    li { min-block-size: 44px; }
  }
</style>
