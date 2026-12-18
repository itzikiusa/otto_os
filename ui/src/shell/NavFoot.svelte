<script lang="ts">
  // The Navigator's footer: ONE row — the account chip (name, role; click =
  // enriched account & quick appearance menu) and Help, Customize sidebar and
  // Settings as icon buttons. A staged update adds "Restart to update to <v>"
  // by the chip. While customizing, the row is Reset (confirmed) + Done.
  import type { Snippet } from 'svelte';
  import Icon from '../lib/components/Icon.svelte';
  import { confirmer } from '../lib/confirm.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { router } from '../lib/router.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import NavLightToggle from './NavLightToggle.svelte';
  import UpdateRow from './UpdateRow.svelte';
  import UpdateRestart from './UpdateRestart.svelte';

  let { extras }: { extras?: Snippet } = $props();
  const name = $derived(auth.me?.display_name ?? '');
  const role = $derived(auth.isRoot ? 'root' : ((ws.currentId ? ws.workspaceById.get(ws.currentId)?.my_role : undefined) ?? auth.me?.username ?? ''));

  function openShortcuts(): void {
    queueMicrotask(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: '?', bubbles: true }));
    });
  }

  function account(e: MouseEvent): void {
    const identity = role && role !== name ? `${name || 'Account'} · ${role}` : (name || 'Account');
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: identity, icon: 'user', disabled: true },
      { separator: true },
      { label: 'Light', checked: ui.scheme === 'light', action: () => ui.setScheme('light') },
      { label: 'Dark', checked: ui.scheme === 'dark', action: () => ui.setScheme('dark') },
      { label: 'Auto', checked: ui.scheme === 'auto', action: () => ui.setScheme('auto') },
      { separator: true },
      { label: 'Shortcuts', icon: 'command', hint: '?', action: openShortcuts },
      { label: 'Settings', icon: 'gear', hint: '⌘,', action: () => router.openModule('settings') },
      { separator: true },
      { label: 'Sign out', icon: 'logout', action: () => auth.logout() },
    ]);
  }

  let resetting = false;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });

  async function confirmReset(): Promise<void> {
    if ((typeof resetting === 'boolean' && resetting) || (typeof destroyed === 'boolean' && destroyed) || !ui.sidebarEditMode) return;
    if (typeof resetting === 'boolean') resetting = true;
    try {
      const ok = await confirmer.ask(
        'This restores the default module order, section order, and visibility, and clears your Favorites.',
        { title: 'Reset sidebar to default?', confirmLabel: 'Reset sidebar', danger: true },
      );
      if (ok && !(typeof destroyed === 'boolean' && destroyed) && ui.sidebarEditMode) ui.resetSidebar();
    } finally {
      if (typeof resetting === 'boolean') resetting = false;
    }
  }
</script>

<div class="nav-foot">
  {@render extras?.()}
  <UpdateRow />
  <NavLightToggle />
  {#if ui.sidebarEditMode}
    <!-- Customizing: a button row, not a nav row — "Done" drawn as the
         selected page read as if it were one. -->
    <div class="edit-foot">
      <button type="button" class="btn small" onclick={() => void confirmReset()} data-testid="sidebar-reset" title="Restore the default order, sections and visibility, and clear Favorites">
        <Icon name="refresh" size={12} /> Reset to default
      </button>
      <span class="foot-grow"></span>
      <button type="button" class="btn small primary" onclick={() => ui.toggleSidebarEdit()} title="Finish customizing the sidebar" data-testid="sidebar-edit-toggle">Done</button>
    </div>
  {:else}
    <div class="foot-row">
      <button type="button" class="me" aria-haspopup="menu" onclick={account} title={`${name} — account`} data-testid="nav-account">
        <span class="sr-only">Account</span>
        <span class="avatar" aria-hidden="true">{(name || '?').slice(0, 1).toUpperCase()}</span>
        <span class="me-t">
          <span class="me-n ellipsis">{name}</span>
          <span class="me-s ellipsis">{role}</span>
        </span>
      </button>
      <UpdateRestart />
      <button
        type="button"
        class="icon-btn foot-btn"
        class:on={router.module === 'walkthroughs'}
        aria-current={router.module === 'walkthroughs' ? 'page' : undefined}
        onclick={() => router.openModule('walkthroughs')}
        title="Help"
        aria-label="Help"
      >
        <Icon name="help" size={16} />
      </button>
      <button type="button" class="icon-btn foot-btn" onclick={() => ui.toggleSidebarEdit()} title="Customize sidebar" aria-label="Customize sidebar" data-testid="sidebar-edit-toggle">
        <Icon name="sliders" size={16} />
      </button>
      <button
        type="button"
        class="icon-btn foot-btn"
        class:on={router.module === 'settings'}
        aria-current={router.module === 'settings' ? 'page' : undefined}
        onclick={() => router.openModule('settings')}
        title="Settings"
        aria-label="Settings"
        aria-keyshortcuts="Meta+,"
      >
        <Icon name="gear" size={16} />
      </button>
    </div>
  {/if}
</div>

<style>
  .nav-foot {
    flex-shrink: 0;
    border-block-start: 1px solid var(--separator);
    padding-block: 4px;
    padding-inline: 8px;
  }
  .foot-row {
    display: flex;
    align-items: center;
    gap: 2px;
    min-block-size: 44px;
  }
  .me {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 8px;
    /* The avatar stays whole when the update's Restart button shares the row. */
    min-inline-size: 32px;
    block-size: 36px;
    padding-inline: 2px 6px;
    border: none;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .avatar {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 24px;
    block-size: 24px;
    border-radius: 50%;
    background: linear-gradient(145deg, var(--tint-insight), var(--accent-solid));
    color: var(--accent-contrast);
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .me-t {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    line-height: 1.2;
  }
  .me-n {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .me-s {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .foot-btn {
    inline-size: 28px;
    block-size: 28px;
  }
  .me:hover {
    background: var(--hover);
    color: var(--text);
  }
  .foot-btn.on {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
    color: var(--text);
  }
  .me:focus-visible,
  .foot-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .edit-foot {
    display: flex;
    align-items: center;
    gap: 6px;
    min-block-size: 44px;
    padding-inline: 4px;
  }
  .foot-grow {
    flex: 1;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .foot-btn {
      inline-size: 44px;
      block-size: 44px;
    }
    .foot-row {
      min-block-size: 52px;
    }
  }
</style>
