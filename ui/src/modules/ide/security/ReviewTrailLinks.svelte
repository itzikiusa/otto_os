<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { onDestroy, untrack } from 'svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import type { PrSummary } from '../../../lib/api/types';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { router } from '../../../lib/router.svelte';
  import { reportBacklink } from '../../../lib/reportBacklinkStore.svelte';
  import { sha256Hex } from '../../../lib/sha256';
  import { readTrail } from './reviewTrail';
  import JiraIssueStatus from './JiraIssueStatus.svelte';

  let { projectId, scanId, fingerprint, pr, remember, disabled }: {
    projectId: string; scanId: string; fingerprint: string;
    pr?: { repo_id: string; number: number };
    remember: () => () => void;
    disabled: boolean;
  } = $props();

  const owner = untrack(() => auth.me?.id);
  const workspace = untrack(() => ws.currentId);
  const identity = untrack(() => sha256Hex(JSON.stringify([projectId, scanId, fingerprint])));
  const { issue, build } = untrack(() => readTrail(owner, workspace, identity));
  const active = $derived(owner === auth.me?.id && workspace === ws.currentId);
  const controller = new AbortController();
  onDestroy(() => controller.abort());
  let pending = $state(false);
  let message = $state('');
  let buildStatus = $state('');
  let prStatus = $state('');
  const ready = () => active && !controller.signal.aborted && !disabled;

  // Cached references are navigation hints. Only an explicit read can
  // establish provider status, and it never changes the saved decision.
  async function check(kind: 'build' | 'pr') {
    if (!ready() || pending) return;
    pending = true;
    message = '';
    const signal = controller.signal;
    try {
      if (kind === 'build' && build && auth.can('ci', 'view')) {
        buildStatus = '';
        const { jenkinsApi } = await import('../../../lib/api/jenkins');
        if (!ready()) return;
        const c = await jenkinsApi.getController(build.controllerId);
        if (!ready()) return;
        if (c.id !== build.controllerId || (c.workspace_id && c.workspace_id !== workspace)) {
          message = 'This build is unavailable in this workspace.';
          return;
        }
        const { detail } = await jenkinsApi.verifyBuild(c.id, build.job, build.number, signal);
        if (!ready() || !auth.can('ci', 'view')) return;
        if (detail.number !== build.number) { message = 'Jenkins returned a different build.'; return; }
        buildStatus = (detail.building ? 'Running' : detail.result || 'Unknown') + ' · Checked ' + formatDateTime(Date.now());
      } else if (kind === 'pr' && pr && auth.can('git', 'view')) {
        prStatus = '';
        const target = pr;
        const result = await api.get<PrSummary>('/repos/' + encodeURIComponent(target.repo_id) + '/prs/' + target.number, signal, { noDedupe: true });
        if (!ready() || target !== pr || !auth.can('git', 'view')) return;
        if (result.number !== target.number) { message = 'Git returned a different pull request.'; return; }
        const label = result.state === 'merged' ? 'Merged' : result.state === 'declined' ? 'Closed without merge'
          : result.state === 'open' ? (result.draft ? 'Draft' : 'Open') : 'Unknown';
        prStatus = label + ' · Checked ' + formatDateTime(Date.now()) + ' · Review unchanged';
      }
    } catch (e) {
      if (ready()) message = e instanceof ApiError && [403, 404].includes(e.status)
        ? 'This item is unavailable. Check access or whether it still exists.'
        : 'Couldn’t check the status. Try again when the service is available.';
    } finally { pending = false; }
  }

  async function open(kind: 'issue' | 'build' | 'pr') {
    if (!ready() || pending) return;
    pending = true;
    message = '';
    let undo: (() => void) | undefined;
    const before = () => {
      if (!ready()) return false;
      undo = remember();
      return true;
    };
    let opened = false;
    try {
      if (kind === 'issue' && issue && auth.can('issues', 'view')) {
        opened = await reportBacklink.openIssue(issue.accountId, issue.key, before);
      } else if (kind === 'build' && build && auth.can('ci', 'view')) {
        opened = await reportBacklink.openBuild(build.controllerId, build.job, build.number, before);
      } else if (kind === 'pr' && pr && auth.can('git', 'view') && before()) {
        reportBacklink.remember(pr.repo_id, pr.number);
        opened = await router.goChecked('git/' + encodeURIComponent(pr.repo_id) + '/pr/' + pr.number);
        if (!opened) reportBacklink.clear();
      }
    } finally {
      if (!opened) {
        undo?.();
        if (ready()) message = kind === 'issue'
          ? 'No single matching Jira story is available in this workspace. You can still check the issue status.'
          : 'Couldn’t open this item. Check access and try again.';
      }
      pending = false;
    }
  }
</script>

{#if active && (issue || build || pr)}
  <div class="links" role="group" aria-label="Linked work">
    <span>Report <bdi>{scanId}</bdi> · Linked work</span>
    {#if issue && auth.can('issues', 'view')}
      <div class="line">
        <strong>Jira <bdi>{issue.key}</bdi></strong>
        {#if auth.can('product', 'view')}
          <button type="button" class="btn small" disabled={disabled || pending} onclick={() => open('issue')}>Open story</button>
        {/if}
      </div>
      <JiraIssueStatus account={issue.accountId} issueKey={issue.key} />
    {:else if issue}
      <span>Jira issue unavailable</span>
    {/if}
    {#if build && auth.can('ci', 'view')}
      <div class="line">
        <strong>Jenkins #{build.number} · <bdi>{build.job}</bdi></strong>
        <button type="button" class="btn small" disabled={disabled || pending} onclick={() => open('build')}>Open build</button>
        <button type="button" class="btn small" disabled={disabled || pending} onclick={() => check('build')}>Check build status</button>
      </div>
      <span aria-live="polite">{buildStatus || 'Build status not checked'}</span>
    {:else if build}
      <span>Jenkins build unavailable</span>
    {/if}
    {#if pr && auth.can('git', 'view')}
      <div class="line">
        <button type="button" class="btn small" disabled={disabled || pending} onclick={() => open('pr')}>Open PR #{pr.number}</button>
        <button type="button" class="btn small" disabled={disabled || pending} onclick={() => check('pr')}>Check PR status</button>
      </div>
      <span aria-live="polite">{prStatus || 'PR status not checked'}</span>
    {/if}
    {#if issue || build}<span>Jira and build references are local to this tab.</span>{/if}
    <span role="status">{pending ? 'Loading linked work…' : message}</span>
  </div>
{/if}

<style>
  .links { display: grid; gap: var(--sp-2); min-inline-size: 0; overflow-wrap: anywhere; }
  .links span { color: var(--text-dim); }
  .line { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  @media (pointer: coarse) {
    button:global(.btn.small) { min-block-size: 44px; }
    button:global(.btn.small)::after { inset: 0; }
  }
</style>
