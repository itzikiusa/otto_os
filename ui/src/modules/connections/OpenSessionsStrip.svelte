<script lang="ts">
  // Compact macOS-native strip of open / connected workbench sessions shown at
  // the top of the Connections home screen for 1-click jump and tab cleanup.
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EnvBadge from '../../lib/components/EnvBadge.svelte';
  import { engineGlyph } from '../../lib/database/engineGlyph';
  import { rowMenu } from '../../lib/rowMenu';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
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
    oncloseended,
    oncloseall,
  }: {
    sessions: readonly OpenSessionItem[];
    onopen: (item: OpenSessionItem) => void;
    onclose: (item: OpenSessionItem) => void;
    onmenu: (e: MouseEvent, item: OpenSessionItem) => void;
    oncloseended?: () => void;
    oncloseall?: () => void;
  } = $props();

  const endedCount = $derived(sessions.filter((s) => s.status === 'ended').length);

  function stripMenu(e: MouseEvent): void {
    ctxMenu.show(e, [
      {
        label: endedCount > 0 ? `Close ended (${endedCount})` : 'Close ended',
        icon: 'x',
        disabled: endedCount === 0,
        action: () => {
          if (oncloseended) oncloseended();
          else {
            for (const s of sessions) {
              if (s.status === 'ended') onclose(s);
            }
          }
        },
      },
      {
        label: `Close all (${sessions.length})`,
        icon: 'trash',
        danger: true,
        action: () => {
          if (oncloseall) oncloseall();
          else {
            for (const s of [...sessions]) onclose(s);
          }
        },
      },
    ]);
  }
</script>

{#if sessions.length > 0}
  <section class="open-strip" aria-label="Open sessions" data-testid="conn-open-sessions">
    <div class="open-strip-head">
      <span class="open-strip-label">Open sessions</span>
      <span class="num">{sessions.length}</span>
      <button
        type="button"
        class="icon-btn open-strip-btn"
        onclick={stripMenu}
        aria-haspopup="menu"
        aria-label="Open sessions actions"
        title="Close ended or all open sessions"
        data-testid="open-sessions-more"
      >
        <Icon name="more" size={13} />
      </button>
    </div>
    <div class="open-strip-list">
      {#each sessions as s (`${s.kind}:${s.id}`)}
        <div
          use:rowMenu
          class="open-tab"
          class:is-connected={s.status === 'connected'}
          role="presentation"
          onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
          onauxclick={(e) => { if (e.button === 1) { e.preventDefault(); onclose(s); } }}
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
            {#if s.prod}
              <EnvBadge env="prod" />
            {/if}
            {#if s.status === 'connecting'}
              <Badge tone="info" label="Connecting…" live />
            {:else if s.status === 'connected'}
              <Badge tone="ok" label="Connected" />
            {:else if s.status === 'error'}
              <Badge tone="bad" label="Can’t connect" />
            {:else if s.status === 'ended'}
              <Badge label="Ended" />
            {/if}
          </button>
          <button
            type="button"
            class="icon-btn open-strip-btn"
            onclick={(e) => onmenu(e, s)}
            aria-haspopup="menu"
            aria-label="More actions for {s.name}"
            title="More actions for {s.name}"
          >
            <Icon name="more" size={12} />
          </button>
          <button
            type="button"
            class="icon-btn open-strip-btn"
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
    min-inline-size: 0;
    max-inline-size: 100%;
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--separator);
  }
  .open-strip-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .open-strip-head .open-strip-btn { margin-inline-start: auto; }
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
    border: 1px solid transparent;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text);
    transition: background var(--dur-fast) var(--ease-out), border-color var(--dur-fast) var(--ease-out);
  }
  .open-tab:hover {
    background: var(--hover);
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
    color: var(--success);
  }
  .open-tab-name {
    min-inline-size: 0;
    max-inline-size: 220px;
  }
  @media (pointer: coarse) {
    .open-tab-main, .open-strip-btn { min-block-size: var(--hit-min); }
    .open-strip-btn { min-inline-size: var(--hit-min); }
  }
</style>
