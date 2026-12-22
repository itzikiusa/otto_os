<script lang="ts">
  // The start composer's + menu and file previews. Media follows the
  // destination agent's capabilities. Text becomes removable context.
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import RuntimeComposerImages from './RuntimeComposerImages.svelte';
  import { pickFiles } from './textFiles';
  import type { StageAttachments } from './stageAttachments.svelte';

  let { part, files, busy = false, onmention, onemoji, onterminal, oncontext, onfactory }: {
    part: 'picker' | 'list';
    files: StageAttachments;
    busy?: boolean;
    onmention?: () => void;
    onemoji?: () => void;
    onterminal?: () => void;
    oncontext?: () => void;
    onfactory?: () => void;
  } = $props();
  let input = $state<HTMLInputElement | null>(null);

  function open(e: MouseEvent): void {
    const can = files.can;
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'File or folder', icon: 'file', hint: '@', action: onmention },
      ...(can.images || can.files ? [{ label: can.files ? (can.images ? 'Image or PDF…' : 'PDF…') : 'Image…', icon: 'image', action: () => pickFiles(input, can) }] : []),
      { label: 'Text or code file…', icon: 'file', hint: 'up to 128 KiB', action: () => pickFiles(input) },
      ...(oncontext ? [{ label: 'Add workspace context…', icon: 'folder', action: oncontext }] : []),
      { label: 'Insert emoji…', icon: 'smile', hint: ':', action: onemoji },
      ...(onfactory || onterminal ? [{ separator: true }] : []),
      ...(onfactory ? [{ label: 'Send to Factory…', icon: 'layers', disabled: files.pending > 0, title: files.pending ? 'Wait for the attachment to finish reading' : 'Open a new work item with this draft: agents take it from spec to pull request', action: onfactory }] : []),
      ...(onterminal ? [{ label: 'Start in terminal…', icon: 'terminal', action: onterminal }] : []),
    ]);
  }

  function read(el: HTMLInputElement): void {
    void files.add([...(el.files ?? [])]);
    el.value = '';
  }
</script>

{#if part === 'list'}
  {#if files.picked.length}<RuntimeComposerImages images={files.picked} onremove={(i) => files.remove(files.picked[i])} />{/if}
{:else}
  <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="Attach" title="Attach a file or choose how to start"
    data-testid="new-thread-attach" disabled={busy} onclick={open}><Icon name="plus" size={16} /></button>
  <input bind:this={input} type="file" multiple hidden data-testid="new-thread-attach-input" onchange={(e) => read(e.currentTarget)} />
{/if}
