<script lang="ts">
  // The one Terminal under a conversation holds two shells: the thread's own
  // and the folder's (tabs you name, split and kill). This picks which shows;
  // the one you leave keeps running.
  import { threadsChrome } from './threadsChrome.svelte';
  import { threads } from './threadsStore.svelte';

  /** `threadId`: whose shell "This thread" opens; null leaves only the folder's. */
  let { threadId, shows }: { threadId: string | null; shows: 'thread' | 'folder' } = $props();

  function show(next: 'thread' | 'folder'): void {
    if (next === shows || !threadId) return;
    if (threads.isTerminalOpen(threadId) !== (next === 'thread')) threads.toggleTerminal(threadId);
    threadsChrome.setTerminal(next === 'folder');
  }
</script>

{#if threadId}
  <div class="segmented ts" role="group" aria-label="Terminal shown" data-testid="terminal-switch">
    <button type="button" aria-pressed={shows === 'thread'} title="The shell of this thread" onclick={() => show('thread')}>This thread</button>
    <button type="button" aria-pressed={shows === 'folder'} title="Shells in this folder, shared by its threads" onclick={() => show('folder')}>Folder</button>
  </div>
{/if}

<style>
  .ts { flex: none; }
  @media (pointer: coarse) {
    .ts > button { min-block-size: 44px; }
  }
</style>
