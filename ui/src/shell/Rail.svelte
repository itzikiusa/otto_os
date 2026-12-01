<script lang="ts">
  import { rowMenu } from '../lib/rowMenu';
  // Collapsed 44px icon rail (⌘1 expands to the Navigator), in the
  // Navigator's language: the workspace tile (same switcher), the Now block
  // as one button with its count (opens Triage), group-tinted icons, the
  // selection pill with the accent bar on the window edge, badges on the
  // icon's corner (a solid needs count, a running dot), the footer icons.
  import { navBadge, runningCount } from '../lib/navBadge';
  import NavWorkspace from './NavWorkspace.svelte';
  import { triage } from './triage.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import NotificationBell from './NotificationBell.svelte';
  import { router } from '../lib/router.svelte';
  import { navPending } from '../lib/navPending.svelte';
  import { viewport } from '../lib/stores/viewport.svelte';
  import { lightMode } from '../lib/lightMode.svelte';
  import { ui } from '../lib/stores/ui.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import { plugins } from '../lib/stores/plugins.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { sidePane, splitMenuItems, navClick, SPLIT_HINT } from '../lib/stores/sidePane.svelte';
  import { tick } from 'svelte';
  import {
    activeNavId,
    availableModules,
    moduleHome,
    resolveOrder,
    sidebarSections,
    visibleOrder,
    type SidebarModule,
  } from '../lib/sidebar';
  import SidebarMore from './SidebarMore.svelte';
  import { listNav } from '../lib/components/side/listNav';
  import UpdateRow from './UpdateRow.svelte';
  import UpdateRestart from './UpdateRestart.svelte';
  import { navUsage } from '../lib/stores/navUsage.svelte';

  // The collapsed rail mirrors the same resolved module list as the Navigator
  // (shared registry → RBAC filter + plugins → user's saved order, minus hidden
  // ones), section by section with a thin separator between sections (no
  // headers or folding — the Navigator owns those): Favorites first, then the
  // rest in the user's section order. It's read-only here: reordering /
  // show-hide / favoriting happens in the expanded Navigator (and Settings →
  // Appearance). See ui.svelte.ts for persistence.
  const pluginEntries = $derived(
    plugins.list
      .filter((p) => auth.canPlugin(p.slug, 'view'))
      .map((p) => ({ id: `plugin/${p.slug}`, icon: p.icon, label: p.name })),
  );
  const sections = $derived(
    sidebarSections(
      visibleOrder(
        resolveOrder(
          availableModules((f) => auth.can(f, 'view'), pluginEntries),
          ui.sidebarOrder,
        ),
        ui.sidebarHidden,
      ),
      ui.sidebarFavorites,
      ui.sidebarGroupOrder,
    ),
  );

  // The module column scrolls when the window is short; keep the active icon
  // in view on every route change (same rule as the Navigator).
  let listEl = $state<HTMLDivElement>();
  $effect(() => {
    void router.parts.join('/');
    const el = listEl;
    if (!el) return;
    void tick().then(() => el.querySelector<HTMLElement>('.rail-btn.active')?.scrollIntoView({ block: 'nearest' }));
  });

  // Active when the route highlights the entry (plugin slug, default route →
  // Agents, database/brokers → Connections: see activeNavId).
  const activeId = $derived(activeNavId(router.parts));
  function isActive(id: string): boolean {
    return activeId === id;
  }
  // What he uses stays; the rest folds under one More button (sidebarMore.ts).
  const split = $derived(navUsage.split(sections));

  // Same row menu as the Navigator (minus in-section moves): the side-by-side
  // entries, Favorites, and a way into Customize — which lives in the
  // expanded Navigator, so it expands the sidebar first.
  function moduleMenu(e: MouseEvent, id: string, label: string): void {
    const fav = ui.sidebarFavorites.includes(id);
    const split = splitMenuItems(id, label);
    const items: MenuItem[] = [
      // Plain clicks resume the module where it was left; this is the way home.
      { label: `Open ${label} main page`, icon: 'home', action: () => router.go(moduleHome(id)) },
      { separator: true },
      ...split,
      ...(split.length ? [{ separator: true }] : []),
      fav
        ? { label: 'Remove from Favorites', icon: 'star', action: () => ui.removeSidebarFavorite(id) }
        : { label: 'Add to Favorites', icon: 'star', action: () => ui.addSidebarFavorite(id) },
      { separator: true },
      {
        label: 'Customize sidebar',
        icon: 'edit',
        action: () => {
          if (!ui.railExpanded) ui.toggleRail();
          ui.sidebarEditMode = true;
        },
      },
    ];
    ctxMenu.show(e, items);
  }

  // The Now block, folded to one button: what waits on you (count) or, when
  // nothing does, a running dot; absent when calm.
  triage.watchApprovals();
  const nowNeeds = $derived(triage.items.length);
  const nowRunning = $derived(runningCount());
  const nowLabel = $derived(
    [nowNeeds === 1 ? '1 needs you' : nowNeeds ? `${nowNeeds} need you` : '', nowRunning ? `${nowRunning} running` : ''].filter(Boolean).join(' · '),
  );

  // The account avatar was a button that did nothing — and the collapsed
  // rail had no way to sign out (only the expanded Navigator's footer did).
  function accountMenu(e: MouseEvent): void {
    const name = auth.me?.display_name ?? 'Account';
    const sub = auth.isRoot ? 'root' : auth.me?.username;
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: sub && sub !== name ? `${name} (${sub})` : name, icon: 'user', disabled: true },
      { separator: true },
      // Help and Settings are the rail buttons right above this one.
      { label: 'Sign out', icon: 'logout', action: () => auth.logout() },
    ]);
  }
</script>

{#snippet railRow(m: SidebarModule)}
  {@const inSide = sidePane.active && sidePane.key === m.id}
  {@const b = navBadge(m.id)}
  <button use:rowMenu
    class="rail-btn t-{m.group}"
    class:active={isActive(m.id)}
    aria-current={isActive(m.id) ? 'page' : undefined}
    class:side={inSide}
    onclick={(e) => navClick(e, m.id, m.label)}
    oncontextmenu={(e) => moduleMenu(e, m.id, m.label)}
    title={`${m.label}${b ? ` · ${b.title}` : ''}${inSide ? ' · in the side pane' : sidePane.supported ? ` — ${SPLIT_HINT}` : ''}`}
    aria-label={`${m.label}${inSide ? ' (in the side pane)' : ''}${b?.spoken ?? ''}`}
    data-testid={`rail-${m.id}`}
    data-nav-id={m.id}
    aria-busy={navPending.id === m.id || undefined}
  >
    <Icon name={m.icon} size={16} />
    <!-- Needs you outranks running: a solid count, else a running dot. -->
    {#if b?.tone === 'needs'}
      <span class="rail-badge" aria-hidden="true">{b.count}</span>
    {:else if b}
      <span class="rail-dot" aria-hidden="true"></span>
    {/if}
  </button>
{/snippet}

<nav class="rail sidebar-material" aria-label="Modules" use:listNav={{ rows: '.rail-btn' }}>
  <button
    class="rail-btn"
    onclick={() => (viewport.isTablet ? viewport.toggleTabletRail(true) : ui.toggleRail())}
    title="Expand sidebar"
    aria-label="Expand sidebar"
    aria-keyshortcuts="Meta+1"
  >
    <Icon name="sidebar" size={16} />
  </button>
  <NavWorkspace compact />
  <!-- Back / Forward: the expanded Navigator's header carries them; the
       collapsed rail must not lose them (⌘⇧←/→ are not discoverable). -->
  <button
    class="rail-btn"
    onclick={() => router.back()}
    disabled={!router.canBack}
    title="Go back"
    aria-label="Go back"
    aria-keyshortcuts="Meta+Shift+ArrowLeft"
    data-testid="rail-back"
  >
    <Icon name="chevronLeft" size={14} />
  </button>
  <button
    class="rail-btn"
    onclick={() => router.forward()}
    disabled={!router.canForward}
    title="Go forward"
    aria-label="Go forward"
    aria-keyshortcuts="Meta+Shift+ArrowRight"
    data-testid="rail-forward"
  >
    <Icon name="chevronRight" size={14} />
  </button>
  <NotificationBell />
  {#if nowNeeds > 0 || nowRunning > 0}
    <button
      class="rail-btn rail-now"
      onclick={() => triage.show()}
      title={`Now · ${nowLabel}`}
      aria-label={`Now, ${nowLabel}`}
      aria-keyshortcuts="Meta+Shift+A"
      data-testid="rail-now"
    >
      <Icon name="radar" size={16} />
      {#if nowNeeds > 0}<span class="rail-badge" aria-hidden="true">{nowNeeds}</span>{:else}<span class="rail-dot" aria-hidden="true"></span>{/if}
    </button>
  {/if}

  <div class="rail-modules" bind:this={listEl}>
    {#each split.sections as sec, si (sec.group.id)}
      {#if si > 0}
        <div class="rail-sep" role="separator" aria-label={sec.group.label} data-testid="rail-sep"></div>
      {/if}
      {#each sec.modules as m (m.id)}
        {@render railRow(m)}
      {/each}
    {/each}
    <SidebarMore modules={split.more} row={railRow} active={activeId} rail />
  </div>

  <div class="rail-bottom">
    {#if lightMode.available}
      <button
        class="rail-btn"
        class:active={lightMode.active}
        aria-pressed={lightMode.active}
        data-testid="rail-light-toggle"
        onclick={() => void lightMode.set(!lightMode.active)}
        title={lightMode.active ? 'Switch to Full app' : 'Switch to Light version'}
        aria-label={lightMode.active ? 'Switch to Full app' : 'Switch to Light version'}
      >
        <Icon name={lightMode.active ? 'maximize' : 'minimize'} />
      </button>
    {/if}
    <UpdateRow rail />
    <UpdateRestart rail />
    <button
      class="rail-btn"
      class:active={router.module === 'walkthroughs'}
      aria-current={router.module === 'walkthroughs' ? 'page' : undefined}
      onclick={() => router.openModule('walkthroughs')}
      title="Help"
      aria-label="Help"
    >
      <Icon name="help" size={16} />
    </button>
    <button
      class="rail-btn"
      onclick={() => {
        if (!ui.railExpanded) ui.toggleRail();
        ui.sidebarEditMode = true;
      }}
      title="Customize sidebar"
      aria-label="Customize sidebar"
    >
      <Icon name="sliders" size={16} />
    </button>
    <button
      class="rail-btn"
      class:active={router.module === 'settings'}
      aria-current={router.module === 'settings' ? 'page' : undefined}
      onclick={() => router.openModule('settings')}
      title="Settings"
      aria-label="Settings"
      aria-keyshortcuts="Meta+,"
    >
      <Icon name="gear" size={16} />
    </button>
    <button
      class="rail-btn user"
      onclick={accountMenu}
      title={auth.me?.display_name ?? 'Account'}
      aria-label="Account"
      aria-haspopup="menu"
    >
      <span class="avatar">{(auth.me?.display_name ?? '?').slice(0, 1).toUpperCase()}</span>
    </button>
  </div>
</nav>

<style>
  .rail {
    width: 44px;
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    padding: 8px 0;
    gap: 2px;
    border-inline-end: 1px solid var(--separator);
  }
  /* Scrolls (scrollbar hidden) when the window is shorter than the icon
     column, so the bottom Settings/account buttons are never pushed under the
     status bar. */
  .rail-modules {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    margin-top: 8px;
    flex: 1;
    min-height: 0;
    width: 100%;
    overflow-y: auto;
    scrollbar-width: none;
    /* A scroller clips: room for the first/last icon's focus ring and the
       count badge that overhangs the icon's top edge. */
    padding-block: 4px;
  }
  .rail-modules::-webkit-scrollbar {
    display: none;
  }
  /* A 20 px hairline between groups. */
  .rail-sep {
    flex-shrink: 0;
    width: 20px;
    height: 1px;
    margin: 4px 0;
    background: var(--separator);
  }
  .rail-bottom {
    display: flex;
    flex-direction: column;
    gap: 2px;
    align-items: center;
    padding-top: 6px;
    border-top: 1px solid var(--separator);
    width: 34px;
  }
  .rail-btn {
    position: relative;
    width: 34px;
    height: 32px;
    display: grid;
    place-items: center;
    border: none;
    background: transparent;
    border-radius: var(--radius-m);
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
    transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out;
  }
  .rail-btn:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
  }
  .rail-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .rail-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  /* Module icons take their group's tint (the Navigator's rule). */
  .rail-modules .rail-btn > :global(svg) {
    color: var(--t, var(--text-dim));
  }
  .t-work { --t: var(--tint-work); }
  .t-automate { --t: var(--tint-automate); }
  .t-build { --t: var(--tint-build); }
  .t-infra { --t: var(--tint-infra); }
  .t-insight { --t: var(--tint-insight); }
  /* Same selection language as the Navigator: the raised neutral pill, and a
     3 px accent bar on the window edge. */
  .rail-btn.active {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
    color: var(--text);
  }
  /* The module shown in the side-by-side pane: open, but not the page — a
     hairline ring instead of the selection pill. */
  .rail-btn.side {
    color: var(--text);
    box-shadow: inset 0 0 0 1px var(--border-strong);
  }
  .rail-modules .rail-btn.active::before {
    content: '';
    position: absolute;
    inset-inline-start: -5px;
    inset-block: 8px;
    width: 3px;
    border-radius: 0 2px 2px 0;
    background: var(--accent);
  }
  :global([dir='rtl']) .rail-modules .rail-btn.active::before {
    border-radius: 2px 0 0 2px;
  }
  /* The Now button: the card's fill, so it reads as the Now block folded. */
  .rail-now {
    margin-block-start: 4px;
    background: color-mix(in srgb, var(--surface) 55%, transparent);
    box-shadow: 0 0 0 0.5px var(--separator);
    color: var(--text);
  }
  /* Badges on the icon's corner, ringed in the rail's colour: a solid needs
     count, or an 8 px running dot. */
  .rail-badge {
    position: absolute;
    top: -2px;
    inset-inline-end: -2px;
    min-width: 16px;
    height: 16px;
    padding: 0 4px;
    border-radius: 999px;
    background: var(--badge-solid-needs);
    color: var(--badge-solid-text);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: 1;
    display: grid;
    place-items: center;
  }
  .rail-dot {
    position: absolute;
    top: 2px;
    inset-inline-end: 2px;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--status-working);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
  }
  .avatar {
    width: 24px;
    height: 24px;
    border-radius: 50%;
    background: linear-gradient(145deg, var(--tint-insight), var(--accent-solid));
    color: var(--accent-contrast);
    font-size: var(--fs-xs);
    font-weight: 600;
    display: grid;
    place-items: center;
  }
</style>
