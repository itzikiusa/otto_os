<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { effectiveCssZoom } from '../../lib/anchorPlace';
  // Namespace combobox: type to filter, "All namespaces" pinned first, arrow
  // keys + Enter/Esc. The popup is `position: fixed`, CLAMPED into the viewport
  // and height-capped (scrolls) so a cluster with hundreds of namespaces stays
  // reachable (AGENTS.md "Floating UI must survive long content"). Phones get
  // a native <select> instead.
  import { tick, untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import type { K8sNamespace } from '../../lib/api/types';

  interface Props {
    value: string;
    namespaces: K8sNamespace[];
    /** Non-empty when the namespace list failed to load — typing still works. */
    error?: string;
    /** The daemon could list only the namespaces known to work (RBAC). */
    partial?: boolean;
    disabled?: boolean;
    allowAll?: boolean;
    onchange: (ns: string) => void;
  }
  let { value, namespaces, error = '', partial = false, disabled = false, allowAll = true, onchange }: Props = $props();
  /** Either way the list is not the cluster's full set. */
  const limited = $derived(!!error || partial);

  const ALL = '';
  let open = $state(false);
  let query = $state('');
  let active = $state(0);
  let inputEl = $state<HTMLInputElement | null>(null);
  let popEl = $state<HTMLDivElement | null>(null);
  let pos = $state({ top: 0, left: 0, width: 240, maxH: 320 });

  const options = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const names = namespaces.map((n) => n.name).filter((n) => !q || n.toLowerCase().includes(q));
    const list: { value: string; label: string }[] = [];
    if (allowAll && (!q || 'all namespaces'.includes(q))) list.push({ value: ALL, label: 'All namespaces' });
    for (const n of names) list.push({ value: n, label: n });
    // Let the user type a namespace the list doesn't know (RBAC-limited
    // `get namespaces`, or the list failed) and still select it.
    // Namespaces are lowercase DNS labels — normalize the free-typed one so a
    // phone's auto-capitalized "Mscasino" doesn't turn into a 403.
    if (q && !names.some((n) => n.toLowerCase() === q)) list.push({ value: q, label: `Use “${q}”` });
    return list;
  });

  // A namespace created meanwhile shifts the open list: the highlight (what
  // Enter picks) stays on its option.
  let listed: typeof options = [];
  let listedFor = '';
  $effect.pre(() => {
    const now = options;
    untrack(() => {
      const was = listedFor === query ? listed[active] : undefined;
      const at = was && now[active]?.value !== was.value ? now.findIndex((o) => o.value === was.value) : -1;
      if (at >= 0) active = at;
      listed = now;
      listedFor = query;
    });
  });

  const shown = $derived(value === ALL ? 'All namespaces' : value);

  function place(): void {
    if (!inputEl) return;
    const z = effectiveCssZoom(inputEl);
    const r = inputEl.getBoundingClientRect();
    const pad = 8;
    const vw = window.innerWidth / z;
    const vh = window.innerHeight / z;
    const rLeft = r.left / z;
    const rTop = r.top / z;
    const rBottom = r.bottom / z;
    const rWidth = r.width / z;
    const width = Math.max(220, Math.min(360, rWidth));
    const left = Math.max(pad, Math.min(rLeft, Math.max(pad, vw - width - pad)));
    const below = vh - rBottom - pad;
    // Prefer below; if there's more room above, open upward but keep it capped
    // and INSIDE the viewport (never a negative top).
    const above = rTop - pad;
    const wantH = 320;
    let top: number;
    let maxH: number;
    if (below >= Math.min(wantH, 160) || below >= above) {
      top = rBottom + 4;
      maxH = Math.max(120, Math.min(wantH, below - 4));
    } else {
      maxH = Math.max(120, Math.min(wantH, above - 4));
      top = Math.max(pad, rTop - 4 - maxH);
    }
    // The 120px floor can still overrun a short window — keep the whole popup
    // on screen (and never above the top edge).
    maxH = Math.max(40, Math.min(maxH, vh - 2 * pad));
    top = Math.max(pad, Math.min(top, Math.max(pad, vh - pad - maxH)));
    pos = { top, left, width, maxH };
  }

  async function show(resetQuery = true): Promise<void> {
    if (disabled) return;
    if (resetQuery) query = '';
    active = 0;
    open = true;
    await tick();
    place();
  }

  function choose(v: string): void {
    open = false;
    query = '';
    if (v !== value) onchange(v);
  }

  async function onPhoneSelect(e: Event): Promise<void> {
    const sel = e.currentTarget as HTMLSelectElement;
    if (sel.value === '__custom') {
      // Restore the visible selection while the prompt is open.
      sel.value = value;
      const typed = await confirmer.promptText('Enter a namespace name (lowercase DNS label).', {
        title: 'Use namespace',
        confirmLabel: 'Use',
        initial: value,
        placeholder: 'e.g. default',
        danger: false,
      });
      const norm = typed?.trim().toLowerCase() ?? '';
      if (norm && norm !== value) onchange(norm);
      return;
    }
    onchange(sel.value);
  }

  function onKey(e: KeyboardEvent): void {
    if (!open && (e.key === 'ArrowDown' || (e.key === 'Enter' && !isImeComposing(e)))) {
      e.preventDefault();
      void show();
      return;
    }
    if (!open) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      active = Math.min(options.length - 1, active + 1);
      scrollActive();
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      active = Math.max(0, active - 1);
      scrollActive();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const o = options[active];
      if (o) choose(o.value);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      open = false;
      query = '';
    }
  }

  function scrollActive(): void {
    popEl?.querySelector<HTMLElement>(`[data-i="${active}"]`)?.scrollIntoView({ block: 'nearest' });
  }

  function onInput(): void {
    active = 0;
    if (!open) void show(false);
  }

  // Close on outside pointerdown + keep placed on resize/scroll.
  $effect(() => {
    if (!open) return;
    const down = (e: PointerEvent): void => {
      const t = e.target as Node;
      if (popEl?.contains(t) || inputEl?.contains(t)) return;
      open = false;
      query = '';
    };
    const re = (): void => place();
    window.addEventListener('pointerdown', down, true);
    window.addEventListener('resize', re);
    window.addEventListener('scroll', re, true);
    return () => {
      window.removeEventListener('pointerdown', down, true);
      window.removeEventListener('resize', re);
      window.removeEventListener('scroll', re, true);
    };
  });

  /** Let the workspace focus the field (`n` shortcut). */
  export function focus(): void {
    inputEl?.focus();
    void show();
  }
</script>

{#if viewport.isPhone}
  <select
    class="input ns-select"
    aria-label="Namespace"
    {disabled}
    value={value}
    onchange={(e) => void onPhoneSelect(e)}
    data-testid="k8s-ns-picker"
  >
    {#if allowAll}<option value="">All namespaces</option>{/if}
    {#each namespaces as n (n.name)}<option value={n.name}>{n.name}</option>{/each}
    {#if value && !namespaces.some((n) => n.name === value)}<option value={value}>{value}</option>{/if}
    {#if limited}
      <option value="__custom">Other namespace…</option>
    {/if}
  </select>
{:else}
  <div class="ns" class:has-error={limited} data-testid="k8s-ns-picker">
    {#if limited}
      <span class="ns-warn" title="Namespaces couldn’t be listed — type one to use it"><Icon name="warning" size={13} /></span>
    {:else}
      <Icon name="layers" size={13} />
    {/if}
    <input dir="ltr"
      bind:this={inputEl}
      class="ns-input"
      role="combobox"
      aria-label="Namespace"
      aria-expanded={open}
      aria-controls="k8s-ns-listbox"
      aria-autocomplete="list"
      aria-activedescendant={open ? `k8s-ns-opt-${active}` : undefined}
      placeholder={shown}
      autocapitalize="off"
      autocorrect="off"
      spellcheck={false}
      title={disabled ? 'This kind is cluster-scoped — no namespace applies' : error ? `Namespaces couldn’t be listed: ${error}` : shown}
      value={open ? query : shown}
      {disabled}
      onblur={() => { open = false; query = ''; }}
      onfocus={() => void show()}
      onclick={() => void show()}
      oninput={(e) => { query = (e.currentTarget as HTMLInputElement).value; onInput(); }}
      onkeydown={onKey}
    />
    <Icon name="chevronDown" size={12} />
  </div>
  {#if open}
    <div
      bind:this={popEl}
      id="k8s-ns-listbox"
      class="ns-pop"
      role="listbox"
      aria-label="Namespaces"
      tabindex="-1"
      style="top:{pos.top}px;left:{pos.left}px;width:{pos.width}px;max-height:{pos.maxH}px"
      onmousedown={(e) => e.preventDefault()}
    >
      {#if limited}<div class="ns-err" data-testid="k8s-ns-partial">Couldn’t list every namespace (RBAC) — showing ones you’ve used; type any other to use it.</div>{/if}
      {#each options as o, i (o.value + ':' + o.label)}
        <div
          id="k8s-ns-opt-{i}"
          data-i={i}
          class="ns-opt"
          class:active={i === active}
          class:current={o.value === value}
          role="option"
          aria-selected={o.value === value}
          tabindex="-1"
          onpointerenter={() => (active = i)}
          onpointerdown={(e) => { e.preventDefault(); choose(o.value); }}
          onkeydown={(e) => { if (e.key === 'Enter') choose(o.value); }}
        >
          <span class="ns-opt-label" class:mono={o.value !== ''} title={o.label}>{o.label}</span>
          {#if o.value === value}<Icon name="check" size={12} />{/if}
        </div>
      {/each}
      {#if !options.length}<div class="ns-err">No match</div>{/if}
    </div>
  {/if}
{/if}

<style>
  .ns {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 27px;
    padding: 0 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--control-border);
    background: var(--surface-2);
    color: var(--text-dim);
    min-width: 0;
    width: 220px;
  }
  .ns:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  /* Degraded, not broken: the list failed (often RBAC) but typing still works. */
  .ns.has-error {
    border-color: color-mix(in srgb, var(--warning) 55%, var(--border));
  }
  .ns-warn {
    display: inline-flex;
    color: var(--warning);
  }
  .ns-input {
    flex: 1;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
    font-family: var(--font-mono);
    outline: none;
  }
  .ns-input::placeholder {
    color: var(--text);
    opacity: 0.9;
  }
  .ns-select {
    max-width: 100%;
  }
  .ns-pop {
    position: fixed;
    z-index: var(--z-popover);
    overflow-y: auto;
    padding: 4px;
    background: var(--surface);
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-l);
    box-shadow: var(--glass-shadow);
  }
  .ns-opt {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    font-size: var(--fs-m);
    cursor: pointer;
  }
  .ns-opt.active {
    background: var(--surface-2);
  }
  .ns-opt.current {
    color: var(--accent-text);
  }
  .ns-opt-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ns-err {
    padding: 6px 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
