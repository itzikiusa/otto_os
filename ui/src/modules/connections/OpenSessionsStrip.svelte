<script lang="ts">
  // Compact macOS-native strip of open / connected workbench sessions shown at
  // the top of the Connections home screen for 1-click jump and tab cleanup.
  import Icon from '../../lib/components/Icon.svelte';
  import { engineGlyph } from '../../lib/stores/database/model';
  import { rowMenu } from '../../lib/rowMenu';
  import type { Id } from '../../lib/api/types';
  import type { WorkbenchTabKind } from '../../lib/database/workbenchTabs';

  export interface OpenSessionItem {
    kind: WorkbenchTabKind;
    id: Id;
    name: string;
    engineKind: string;
    status: 'connected' | 'connecting' | 'error' | 'idle' | 'ended';
    statusTitle?: string;
    prod?: boolean;
  }

  let {
    sessions,
    onopen,
    onclose,
    onmenu,
  }: {
    sessions: readonly OpenSessionItem[];
    onopen: (item: OpenSessionItem) => void;
    onclose: (item: OpenSessionItem) => void;
    onmenu: (e: MouseEvent, item: OpenSessionItem) => void;
  } = $props();
</script>

{#if sessions.length > 0}
  <section class="open-strip" aria-label="Open sessions" data-testid="conn-open-sessions">
    <div class="open-strip-head">
      <span class="open-strip-label">Open sessions</span>
      <span class="open-strip-count">{sessions.length}</span>
    </div>
    <div class="open-strip-list">
      {#each sessions as s (`${s.kind}:${s.id}`)}
        <div
          use:rowMenu
          class="open-tab"
          class:is-connected={s.status === 'connected'}
          class:is-error={s.status === 'error'}
          class:is-prod={s.prod}
          role="presentation"
          oncontextmenu={(e) => { e.preventDefault(); onmenu(e, s); }}
          data-testid="open-session-tab"
        >
          <button
            type="button"
            class="open-tab-main"
            onclick={() => onopen(s)}
            title={s.statusTitle ? `${s.name} — ${s.statusTitle}` : s.name}
          >
            <span class="open-tab-glyph"><Icon name={engineGlyph(s.engineKind)} size={12} /></span>
            <span class="open-tab-name ellipsis">{s.name}</span>
            {#if s.status === 'connecting'}
              <span class="open-tab-spin spinner" style="--spinner-size: 10px" aria-hidden="true"></span>
            {:else if s.status === 'connected'}
              <span class="open-tab-state is-ok">Connected</span>
            {:else if s.status === 'error'}
              <span class="open-tab-state is-err">Can’t connect</span>
            {:else if s.status === 'ended'}
              <span class="open-tab-state is-dim">Ended</span>
            {/if}
          </button>
          <button
            type="button"
            class="open-tab-act"
            onclick={(e) => onmenu(e, s)}
            aria-haspopup="menu"
            aria-label="More actions for {s.name}"
            title="More actions for {s.name}"
          >
            <Icon name="more" size={12} />
          </button>
          <button
            type="button"
            class="open-tab-act"
            onclick={(e) => { e.stopPropagation(); onclose(s); }}
            aria-label="Close {s.name}"
            title="Close {s.name}"
          >
            <Icon name="x" size={12} />
          </button>
        </div>
      {/each}
    </div>
  </section>
{/if}

<style>
  .open-strip {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .open-strip-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .open-strip-count {
    font-variant-numeric: tabular-nums;
  }
  .open-strip-list {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .open-tab {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    min-block-size: 28px;
    max-inline-size: 100%;
    padding-block: 0;
    padding-inline: var(--sp-3) var(--sp-1);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    transition: background var(--dur-fast) var(--ease-out), border-color var(--dur-fast) var(--ease-out);
  }
  .open-tab:hover {
    background: var(--hover);
    border-color: var(--border-strong);
  }
  .open-tab.is-prod {
    border-color: color-mix(in srgb, var(--danger) 45%, transparent);
  }
  .open-tab-main {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 500;
    cursor: pointer;
  }
  .open-tab-glyph {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .open-tab.is-connected .open-tab-glyph {
    color: var(--accent-text);
  }
  .open-tab-name {
    min-inline-size: 0;
    max-inline-size: 220px;
  }
  .open-tab-state {
    font-size: var(--fs-xs);
    font-weight: 500;
    white-space: nowrap;
    flex-shrink: 0;
  }
  .open-tab-state.is-ok {
    color: var(--success);
  }
  .open-tab-state.is-err {
    color: var(--danger);
  }
  .open-tab-state.is-dim {
    color: var(--text-dim);
  }
  .open-tab-spin {
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .open-tab-act {
    display: grid;
    place-items: center;
    inline-size: 20px;
    block-size: 20px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
    transition: background var(--dur-fast) var(--ease-out), color var(--dur-fast) var(--ease-out);
  }
  .open-tab-act:hover {
    background: var(--hover);
    color: var(--text);
  }
  @media (pointer: coarse) {
    .open-tab {
      min-block-size: var(--hit-min);
    }
    .open-tab-act {
      inline-size: 28px;
      block-size: 28px;
    }
  }
</style>
