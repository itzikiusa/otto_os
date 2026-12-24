<script lang="ts">
  // What to know about a preset beside its name: it still needs its key or
  // a token, or an agent made it.
  import AgentChip from '../../../lib/components/AgentChip.svelte';
  import { lacksToken } from '../../../lib/api/savedParts';
  import type { ApiSavedPart } from '../../../lib/api/types';
  let { part }: { part: ApiSavedPart } = $props();
</script>

{#if part.needs_key}<span class="chip warn">Needs a key</span>{/if}
{#if lacksToken(part)}<span class="chip warn">Needs a token</span>{/if}
{#if part.by_agent}<AgentChip title="Made or last changed by an agent" />{/if}
