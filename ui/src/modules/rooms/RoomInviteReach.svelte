<script lang="ts">
  // Who an invitation is for: one choice for each address it can be opened at,
  // and one line saying what the chosen one means. The invitation stays the same.
  import type { RoomInvite, RoomReach } from '../../lib/api/room-types';
  import { choiceLabel, reachLine } from './room-reach';
  let { invitation, onpick }: {invitation: RoomInvite; onpick: (reach: RoomReach) => void} = $props();
</script>
{#if invitation.choices.length > 1}<div class="who"><span id="room-invite-who">Who is it for?</span>
  <div class="segmented" role="group" aria-labelledby="room-invite-who">
    {#each invitation.choices as choice (choice.reach)}<button type="button" aria-pressed={choice.reach === invitation.reach} onclick={() => { if (choice.reach !== invitation.reach) onpick(choice.reach); }}>{choiceLabel(choice.reach)}</button>{/each}
  </div></div>{/if}
<p class="reach" class:warn={invitation.reach === 'this_mac'}>{reachLine(invitation.reach)}</p>
<style>
  .who { display: flex; align-items: center; flex-wrap: wrap; gap: 8px 12px; margin-block-start: 12px; font-size: var(--fs-s); }
  .reach { margin-block: 12px 4px; line-height: 1.5; font-weight: 500; }
  .reach.warn { color: var(--warning); }
</style>
