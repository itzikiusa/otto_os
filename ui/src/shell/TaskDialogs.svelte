<script lang="ts">
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { taskPicker } from '../lib/taskTargets.svelte';
  import { WorkspaceTasksChunk, HandoverChunk, AttachIssueChunk, AttachProductStoryChunk } from './overlays.svelte';

  type Action = { kind: 'handover' | 'attach-issue' | 'attach-product'; sessionId: string };
  let { sessionAction, closeSessionAction }: { sessionAction: Action | null; closeSessionAction: () => void } = $props();
</script>

{#if taskPicker.scope}
  {#key taskPicker.scope}
    <LazyMount lazy={WorkspaceTasksChunk} what="workspace tasks" quiet props={{ scope: taskPicker.scope }} onerror={() => (taskPicker.scope = null)} />
  {/key}
{/if}

<!-- Focused-session action modals opened from the palette (mirror SessionView). -->
<!-- These dialogs load on first open (their chunks are shared with the
     Agents page, which the main window has already warmed by then). -->
{#if sessionAction?.kind === 'handover'}
  {@const id = sessionAction.sessionId}
  <LazyMount lazy={HandoverChunk} what="the handover dialog" quiet onerror={closeSessionAction} props={{ sessionId: id, onclose: closeSessionAction }} />
{:else if sessionAction?.kind === 'attach-issue'}
  {@const id = sessionAction.sessionId}
  <LazyMount lazy={AttachIssueChunk} what="the attach-issue dialog" quiet onerror={closeSessionAction} props={{ sessionId: id, onclose: closeSessionAction }} />
{:else if sessionAction?.kind === 'attach-product'}
  {@const id = sessionAction.sessionId}
  <LazyMount lazy={AttachProductStoryChunk} what="the attach-story dialog" quiet onerror={closeSessionAction} props={{ sessionId: id, onclose: closeSessionAction }} />
{/if}
