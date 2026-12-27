<script lang="ts">
  // Keep each destination independent so the lobby and recap views load without
  // pulling in the live terminal and room call dependency graphs upfront.
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../lib/lazy-component.svelte';
  import { router } from '../lib/router.svelte';
  const room = lazyComponent(() => import('../modules/rooms/RoomPage.svelte'));
  const recaps = lazyComponent(() => import('../modules/rooms/RoomRecapsPage.svelte'));
  const computer = lazyComponent(() => import('../modules/rooms/computers/ComputerRoom.svelte'));
  const lobby = lazyComponent(() => import('../modules/rooms/RoomLobby.svelte'));
</script>

{#if router.parts[1] === 'recaps'}
  <LazyMount lazy={recaps} what="room recaps" />
{:else if router.parts[1] === 'computer' && router.parts[2]}
  {#key router.parts[2]}<LazyMount lazy={computer} what="your other Mac" props={{computerId:router.parts[2]}} />{/key}
{:else if router.parts[1] && router.parts[1] !== 'computer'}
  {#key router.parts[1]}<LazyMount lazy={room} what="room" props={{roomId:router.parts[1]}} />{/key}
{:else}
  <LazyMount lazy={lobby} what="rooms" />
{/if}
