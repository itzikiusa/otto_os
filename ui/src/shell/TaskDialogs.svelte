<script lang="ts">
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { plainError, signedOut } from '../lib/signedOut';
  import { signinRequests } from '../lib/stores/signinRequests.svelte';
  import { taskPicker } from '../lib/taskTargets.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { SigninHostChunk, WorkspaceTasksChunk, HandoverChunk, AttachIssueChunk, AttachProductStoryChunk } from './overlays.svelte';

  type Action = { kind: 'handover' | 'attach-issue' | 'attach-product'; sessionId: string };
  let { sessionAction, closeSessionAction }: { sessionAction: Action | null; closeSessionAction: () => void } = $props();

  // A failed action on a service that signed the person out offers the way back in.
  $effect(() => {
    toasts.recovery = (body) => {
      const out = signedOut(body);
      if (!out) return undefined;
      return {
        body: plainError(body),
        action: {
          label: 'Sign in',
          run: async () => {
            const { signins } = await import('../lib/stores/signins.svelte');
            if (!(await signins.openFor(out))) throw new Error('Only the person who added this sign-in can sign in.');
          },
        },
      };
    };
    return () => {
      toasts.recovery = null;
    };
  });
</script>

{#if signinRequests.sheet || signinRequests.form}
  <LazyMount lazy={SigninHostChunk} what="the sign-in" quiet onerror={() => { signinRequests.sheet = null; signinRequests.form = null; }} />
{/if}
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
