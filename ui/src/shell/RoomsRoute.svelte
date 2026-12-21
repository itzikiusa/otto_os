<script lang="ts">
  // Keep each destination independent so the lobby and recap views load without
  // pulling in the live terminal and room call dependency graphs upfront.
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { router } from '../lib/router.svelte';
  const room = lazyComponent(() => import('../modules/rooms/RoomPage.svelte'));
  const recaps = lazyComponent(() => import('../modules/rooms/RoomRecapsPage.svelte'));
  const lobby = lazyComponent(() => import('../modules/rooms/RoomLobby.svelte'));

  const roomId = $derived(router.parts[1]);
  const destination = $derived(roomId === 'recaps'
    ? { lazy: recaps, what: 'room recaps' }
    : roomId
      ? { lazy: room, what: 'room', props: { roomId } }
      : { lazy: lobby, what: 'rooms' });
</script>

{#key roomId}
  <LazyMount {...destination} />
{/key}
