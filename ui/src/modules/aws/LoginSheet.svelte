<script lang="ts">
  // "Sign in" sheet: hosts the `aws sso login --profile …` PTY session the
  // daemon spawned (`POST /aws/accounts/{id}/login`) in a live <Terminal>, and
  // polls `/test` every 3 s until credentials work — then refreshes the account's
  // permission probe and closes itself.
  import { onDestroy } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import { api } from '../../lib/api/client';
  import { awsApi } from '../../lib/api/aws';
  import { awsLoadText } from './loadText';
  import { aws } from '../../lib/stores/aws.svelte';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { toasts } from '../../lib/toast.svelte';

  interface Props {
    accountId: string;
    sessionId: string;
    onclose: () => void;
  }
  let { accountId, sessionId, onclose }: Props = $props();
  const pageActive = usePageActive();

  const account = $derived(aws.account(accountId));
  let lastMsg = $state('Waiting for the browser sign-in to complete…');
  let done = $state(false);
  let closeTimer: ReturnType<typeof setTimeout> | null = null;
  let closed = false;

  const poller = pagePollWhileVisible(
    async () => {
      if (closed || done) return;
      try {
        const r = await awsApi.test(accountId);
        if (closed || done) return;
        if (r.ok) {
          done = true;
          poller.stop();
          lastMsg = `Signed in${r.identity ? ` as ${r.identity.arn}` : ''}.`;
          toasts.success('AWS sign-in complete', account?.name ?? accountId);
          void aws.loadPermissions(accountId, true);
          closeTimer = setTimeout(() => {
            if (!closed) onclose();
          }, 900);
          return;
        }
        lastMsg = r.login_required ? 'Still waiting for sign-in…' : r.message;
      } catch (e) {
        if (closed) return;
        lastMsg = awsLoadText(e);
      }
    },
    { ms: 3000, immediate: false },
    pageActive,
  );

  onDestroy(() => {
    closed = true;
    poller.stop();
    if (closeTimer) clearTimeout(closeTimer);
    // Clean up orphan `aws sso login` PTY session if the user closed/cancelled early.
    if (!done && sessionId) {
      void api.del(`/sessions/${encodeURIComponent(sessionId)}`).catch(() => {});
    }
  });
</script>

<Modal title={`Sign in — ${account?.name ?? 'AWS'}`} width={760} {onclose}>
  <p class="hint">
    Follow the prompt below (it opens your browser for AWS SSO). This window closes by itself
    once the credentials work.
  </p>
  <div class="term">
    {#key sessionId}
      <LazyTerminal {sessionId} preferDom autoFocus showToolbar={false} />
    {/key}
  </div>
  <p class="status" class:ok={done} aria-live="polite">{lastMsg}</p>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .hint {
    margin: 0 0 8px;
    font-size: var(--fs-m);
    color: var(--text-dim);
  }
  .term {
    height: min(360px, 50vh);
    min-height: 200px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    background: var(--term-bg);
  }
  .status {
    margin: 8px 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .status.ok {
    color: var(--success);
  }
</style>
