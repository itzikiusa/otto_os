<script lang="ts">
  // FolderPicker, loaded when it opens. The shell's prompt dialog (PathField),
  // the side panel and the Agents page mount a picker only on Browse…, so the
  // ~6 KB gzip picker stays out of their chunks. Same props as FolderPicker.
  import type { ComponentProps } from 'svelte';
  import type FolderPicker from './FolderPicker.svelte';
  import LazyMount from './LazyMount.svelte';
  import { lazyComponent } from '../lazy-component.svelte';
  const Picker = lazyComponent(() => import('./FolderPicker.svelte'));
  let props: ComponentProps<typeof FolderPicker> = $props();
</script>
<LazyMount lazy={Picker} what="the folder picker" quiet onerror={props.onclose} {props} />
