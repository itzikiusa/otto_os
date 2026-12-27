<script lang="ts">
  // Every screen of the other Mac, then the apps opened from +.
  import Icon from '../../../lib/components/Icon.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import type { OpenComputer } from './computers.svelte';

  /** `onpick`: a tab was chosen, by pointer or key. */
  let { room, onpick }: { room: OpenComputer; onpick: () => void } = $props();

  const screens = $derived(room.screens.map((s) => ({ id: s.id, label: s.name })));
  const apps = $derived(room.apps.map((a) => ({ id: a.id, label: a.name })));

  function pick(id: string): void {
    room.show(id);
    onpick();
  }
  function more(e: MouseEvent & { currentTarget: HTMLElement }): void {
    const running = room.state?.apps ?? [];
    const items: MenuItem[] = running.length
      ? running.map((a) => ({
          label: a.name, checked: room.apps.some((t) => t.id === a.id),
          action: () => { room.openApp(a.id); onpick(); },
        }))
      : [{ label: 'No open app to show', disabled: true, title: `Open an app on ${room.name} first` }];
    ctxMenu.showAt(e.currentTarget, items, { filter: running.length > 8, filterPlaceholder: 'Find an app…' });
  }
</script>

<div class="strip">
  {#if screens.length}
    <Tabs size="s" label="Screens of {room.name}" tabs={screens} value={screens.some((s) => s.id === room.tab) ? room.tab : null}
      onchange={pick} testid="computer-screens" />
  {/if}
  {#if apps.length}
    <Tabs size="s" variant="pill" label="Apps of {room.name}" tabs={apps} value={apps.some((a) => a.id === room.tab) ? room.tab : null}
      onchange={pick} onclose={room.closable ? (id) => { room.closeApp(id); onpick(); } : undefined} testid="computer-apps" />
  {/if}
  {#if room.state}
    <button type="button" class="icon-btn" aria-label="Show one app" title="Show one app" aria-haspopup="menu" onclick={more}><Icon name="plus" size={14} /></button>
  {/if}
</div>

<style>
  .strip { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; }
  .strip > button { flex: none; }
</style>
