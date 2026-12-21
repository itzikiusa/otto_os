<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import type { JenkinsController, JenkinsJobViewExt } from '../../../lib/api/types';
  import type { ScopedQueue } from './jenkinsFollowers';
  import type { JenkinsBuildStore } from './jenkinsBuildStore.svelte';

  let {
    note,
    jobError,
    jobView,
    ctrl,
    buildStore,
    canEdit,
    canBuildRetrying,
    retryCanBuild,
    visibleQueued,
    follow,
    onretry,
  }: {
    note: string;
    jobError: string;
    jobView: JenkinsJobViewExt | null;
    ctrl: JenkinsController;
    buildStore: JenkinsBuildStore;
    canEdit: boolean;
    canBuildRetrying: boolean;
    retryCanBuild: () => Promise<void>;
    visibleQueued: ScopedQueue | null;
    follow: (job: string, item: number, controller: string) => void;
    onretry: () => void;
  } = $props();
</script>

{#if note}
  <p class="queued" data-testid="jk-note"><Icon name="info" size={13} /> <span>{note}</span></p>
{/if}
{#if jobError && buildStore.view}
  <div class="inline-banner" data-testid="jk-job-error-banner">
    <LoadState variant="compact" what="the build list" error={jobError} empty={false} {onretry} />
  </div>
{/if}
{#if canEdit && jobView?.can_build_error}
  <div class="inline-banner" data-testid="jk-canbuild-error">
    <LoadState variant="compact" what="Build permission" loading={canBuildRetrying} error={canBuildRetrying ? '' : jobView.can_build_error} empty={false} onretry={() => void retryCanBuild()} />
  </div>
{/if}
{#if buildStore.missed > 0 && buildStore.view}
  <p class="queued" title={buildStore.missedError} use:announceShown={{ text: `Reconnecting to ${ctrl.name}` }} data-testid="jk-reconnecting"><span class="spinner" style:--spinner-size="12px" aria-hidden="true"></span> Reconnecting to {ctrl.name}… The build below is as of the last answer.</p>
{/if}
{#if visibleQueued}
  <p class="queued" data-testid="jk-queued">
    <Icon name="clock" size={13} />
    {#if visibleQueued.timedOut}
      <span>Still queued after 10 min ({visibleQueued.state.why ?? 'waiting for an executor'}).</span>
      <button type="button" class="btn link small" onclick={() => follow(visibleQueued.job, visibleQueued.queueId, visibleQueued.controllerId)}>Check again</button>
    {:else}
      <span>Queued: {visibleQueued.state.why ?? 'waiting for an executor'}</span>
    {/if}
  </p>
{/if}

<style>
  .inline-banner { padding: 4px 16px; border-bottom: 1px solid var(--separator); }
  .queued { display: flex; align-items: center; gap: 6px; margin: 0; padding: 8px 16px; font-size: var(--fs-s); color: var(--text-dim); border-bottom: 1px solid var(--separator); }
</style>
