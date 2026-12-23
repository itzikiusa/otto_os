<script lang="ts" module>
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const Dialog = lazyComponent(() => import('./PresetsDialog.svelte'));
  const UseDialog = lazyComponent(() => import('./UsePresetDialog.svelte'));
  const Question = lazyComponent(() => import('./ScriptQuestion.svelte'));
</script>

<script lang="ts">
  // Where the presets dialogs and the question before a new script open. The page and the docked panel each have
  // one of these; the first of them shows a dialog, never both.
  import { untrack } from 'svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { savedAccess } from '../../../lib/stores/apiClient/savedAccess.svelte';

  const me = {};
  $effect(() => { if (!savedAccess.host) savedAccess.host = me; });
  $effect(() => () => untrack(() => { if (savedAccess.host === me) { savedAccess.host = null; savedAccess.close(); } }));
  const close = (): void => savedAccess.close();
</script>

{#if savedAccess.host === me}
  {#if savedAccess.question}{#key savedAccess.question}<LazyMount lazy={Question} what="the script" quiet onerror={close} props={{ question: savedAccess.question }} />{/key}
  {:else if savedAccess.dialog}<LazyMount lazy={Dialog} what="the presets" quiet onerror={close} props={{ start: savedAccess.dialog, onclose: close }} />
  {:else if savedAccess.target}<LazyMount lazy={UseDialog} what="the presets" quiet onerror={close} props={{ collection: savedAccess.target, onclose: close }} />{/if}
{/if}
