<script lang="ts">
  // A TLS certificate / key field that takes a file PATH or a pasted PEM.
  // A single-line <input> strips the line breaks out of pasted text, so this
  // is the shared growing textarea: a few lines for a path, more for PEM.
  // Long lines wrap (a PEM reader ignores the wrap; nothing is inserted), so
  // the box never needs a horizontal scrollbar. The file picker stays.
  import PathField from '../../lib/components/PathField.svelte';

  interface Props {
    id: string;
    label: string;
    value: string;
    placeholder?: string;
  }
  let { id, label, value = $bindable(''), placeholder = '' }: Props = $props();
</script>

<label for={id}>{label} <span class="dim">(optional)</span></label>
<div class="pem-field">
  <PathField bind:value files>
    <textarea dir="ltr" {id} class="input mono grow pem" style:--min-rows={3} style:--max-rows={10} bind:value {placeholder} spellcheck="false" autocomplete="off"></textarea>
  </PathField>
</div>

<style>
  .pem {
    flex: 1;
    min-width: 0;
    width: 0;
    overflow-wrap: anywhere;
  }
  .pem-field :global(.path-field) {
    align-items: flex-start;
  }
</style>
