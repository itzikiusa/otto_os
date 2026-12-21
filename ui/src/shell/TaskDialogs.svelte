<script lang="ts">
  import { auth } from '../lib/stores/auth.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { listenTasks } from './taskWindows';
  import { untrack } from 'svelte';
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { taskPicker } from '../lib/taskTargets.svelte';
  import { WorkspaceTasksChunk, HandoverChunk, AttachIssueChunk, AttachProductStoryChunk } from './overlays.svelte';

  const actions = {
    handover: { lazy: HandoverChunk, what: 'the handover dialog' },
    'attach-issue': { lazy: AttachIssueChunk, what: 'the attach-issue dialog' },
    'attach-product': { lazy: AttachProductStoryChunk, what: 'the attach-story dialog' },
  };
  type Action = { kind: keyof typeof actions; sessionId: string };
  let { sessionAction, closeSessionAction }: { sessionAction: Action | null; closeSessionAction: () => void } = $props();
  $effect(() => {
    const user = auth.me?.id, workspace = ws.current?.id;
    if (!user || !workspace) return;
    const current = () => auth.me?.id === user && ws.current?.id === workspace;
    return untrack(() => listenTasks({ user, workspace }, current));
  });
</script>

{#if taskPicker.scope}
  {#key taskPicker.scope}
    <LazyMount lazy={WorkspaceTasksChunk} what="workspace tasks" quiet props={{ scope: taskPicker.scope }} onerror={() => (taskPicker.scope = null)} />
  {/key}
{/if}

<!-- Focused-session action modals opened from the palette (mirror SessionView). -->
<!-- These dialogs load on first open (their chunks are shared with the
     Agents page, which the main window has already warmed by then). -->
{#if sessionAction}
  {@const action = actions[sessionAction.kind]}
  {#key action}
    <LazyMount lazy={action.lazy} what={action.what} quiet onerror={closeSessionAction}
      props={{ sessionId: sessionAction.sessionId, onclose: closeSessionAction }} />
  {/key}
{/if}
