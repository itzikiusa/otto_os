<script lang="ts">
  // Skills by name, with the installed ones offered while typing. A name that
  // is not installed is kept (an agent may still have it) and said.
  import ChipList from './ChipList.svelte';
  import { loadSkillNames, skillNames } from './skillNames.svelte';

  interface Props {
    values: readonly string[];
    disabled?: boolean;
    testid?: string;
    onchange: (next: string[]) => void;
  }
  let { values, disabled = false, testid, onchange }: Props = $props();
  $effect(() => loadSkillNames());
  const known = $derived(skillNames());
  const missing = $derived(known?.length ? values.filter((v) => !known.includes(v)) : []);
</script>

<ChipList {values} label="Skills" placeholder={known?.length ? 'Type to find a skill' : 'Type a skill name and press Return'} suggestions={known ?? []} suggest="typing" {disabled} {testid} {onchange} />
{#if missing.length}<span class="hint" data-testid="skills-missing">Not found on this Mac: {missing.join(', ')}. Check the name, or install {missing.length === 1 ? 'it' : 'them'} in Skills Lab.</span>{/if}
