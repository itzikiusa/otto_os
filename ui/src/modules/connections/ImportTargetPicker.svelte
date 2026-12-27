<script lang="ts">
  import { tick } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import type { Connection, ConnectionSection, ParsedConnection } from '../../lib/api/types';
  import { hostOf } from './connectionRows';
  import { describeEndpointChange, formatEnvLabel, type ImportTargetProfile } from './importHelpers';

  interface Props {
    imported: ParsedConnection;
    candidates: readonly ImportTargetProfile[];
    selectedId: string;
    targetSectionId: string;
    sectionPaths: ReadonlyMap<string, string>;
    sections: readonly ConnectionSection[];
    onpick: (id: string) => void;
    onclose: () => void;
  }
  let {
    imported,
    candidates,
    selectedId,
    targetSectionId,
    sectionPaths,
    sections,
    onpick,
    onclose,
  }: Props = $props();

  let q = $state('');
  let inputEl = $state<HTMLInputElement | null>(null);
  let listEl = $state<HTMLDivElement | null>(null);
  const lw = new ListWindow('.picker-opt', { min: 60, overscan: 10, rowH: 64, selfScroll: true });

  $effect(() => {
    void tick().then(() => inputEl?.focus());
  });

  const filtered = $derived.by(() => {
    const term = q.trim().toLowerCase();
    if (!term) return candidates;
    return candidates.filter((c) => {
      const host = (c.kind === 'kafka' ? String(c.params.bootstrap_servers ?? '') : hostOf(c as Connection)).toLowerCase();
      const sec = (c.section_id ? (sectionPaths.get(c.section_id) ?? '') : 'ungrouped').toLowerCase();
      const env = formatEnvLabel(c.environment).toLowerCase();
      return (
        c.name.toLowerCase().includes(term) ||
        host.includes(term) ||
        sec.includes(term) ||
        env.includes(term)
      );
    });
  });

  const win = $derived(lw.range(filtered.length));
  const slice = $derived(filtered.slice(win.start, win.end));
  $effect(() => {
    void slice;
    lw.measure(listEl, '.picker-opt');
  });
  $effect(() => {
    void q;
    lw.reset(listEl);
  });
</script>

<Modal title={`Update connection for “${imported.name}”`} width={580} {onclose}>
  <div class="picker">
    <input
      bind:this={inputEl}
      bind:value={q}
      type="search"
      class="input picker-search"
      placeholder="Filter by name, host, environment, or section…"
      aria-label="Filter saved connections"
      spellcheck="false"
      dir="auto"
    />
    <div class="picker-meta">
      {filtered.length} of {candidates.length} {imported.kind ?? ''} profiles
    </div>
    <div
      class="picker-list"
      role="listbox"
      aria-label="Saved connections"
      bind:this={listEl}
      bind:clientHeight={lw.viewH}
      onscroll={lw.onscroll}
    >
      {#if filtered.length === 0}
        <p class="picker-empty">No matching saved profiles.</p>
      {:else}
        {#if win.top}<div class="lw-spacer" aria-hidden="true" style="height:{win.top}px"></div>{/if}
        {#each slice as target (target.id)}
          {@const preview = describeEndpointChange(target, imported, targetSectionId, sectionPaths, sections)}
          {@const isSelected = target.id === selectedId}
          <button
            type="button"
            role="option"
            aria-selected={isSelected}
            class="picker-opt"
            class:selected={isSelected}
            onclick={() => onpick(target.id)}
          >
            <div class="picker-opt-top">
              <span class="picker-name ellipsis">{target.name}</span>
              <span class="picker-env" class:prod={target.environment === 'prod'} class:staging={target.environment === 'staging'}>
                {preview.envLabel}
              </span>
              <span class="picker-sec ellipsis">{preview.currentSection}</span>
              {#if isSelected}
                <Icon name="check" size={13} />
              {/if}
            </div>
            <div class="picker-diff mono ellipsis">
              {#if preview.endpointChanged}
                {preview.currentEndpoint} → {preview.nextEndpoint}
              {:else}
                {preview.currentEndpoint} (endpoint unchanged)
              {/if}
              {#if preview.sectionChanged}
                · section → {preview.nextSection}
              {/if}
            </div>
          </button>
        {/each}
        {#if win.bottom}<div class="lw-spacer" aria-hidden="true" style="height:{win.bottom}px"></div>{/if}
      {/if}
    </div>
  </div>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
  {/snippet}
</Modal>

<style>
  .picker {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .picker-search {
    inline-size: 100%;
  }
  .picker-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .picker-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 46vh;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: var(--sp-1);
    background: var(--bg);
  }
  .picker-opt {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
    font: inherit;
  }
  .picker-opt:hover {
    background: var(--hover);
  }
  .picker-opt.selected {
    background: var(--sel-fill);
    border-color: var(--accent-line);
  }
  .picker-opt-top {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-width: 0;
  }
  .picker-name {
    font-size: var(--fs-m);
    font-weight: 600;
    min-width: 0;
  }
  .picker-env {
    flex-shrink: 0;
    padding: 0 var(--sp-2);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .picker-env.prod {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .picker-env.staging {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .picker-sec {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin-inline-start: auto;
    min-width: 0;
  }
  .picker-diff {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .picker-empty {
    margin: 0;
    padding: var(--sp-4);
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-style: italic;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
