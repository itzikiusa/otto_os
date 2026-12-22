<script lang="ts">
  // Suggestions for a free-text IANA timezone field: `list={id}` on the input.
  let { id }: { id: string } = $props();
  const zones: string[] = (() => {
    try {
      return (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.('timeZone') ?? [];
    } catch {
      return [];
    }
  })();
</script>

{#if zones.length}<datalist {id}>{#each zones as z (z)}<option value={z}></option>{/each}</datalist>{/if}
