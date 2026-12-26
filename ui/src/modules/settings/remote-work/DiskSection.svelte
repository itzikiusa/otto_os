<script lang="ts">
  // Everything remote work keeps on this Mac's disk, as a worker and as a
  // sender: measured only when asked, deleted only after a yes.
  import Badge from '../../../lib/components/Badge.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import SettingsGroup from '../SettingsGroup.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteHostFolder } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { formatBytes } from '../../../lib/metric-format';
  import { folderText } from '../../../lib/remoteWork/model';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../../lib/toast.svelte';

  let folders = $state.raw<RemoteHostFolder[] | null>(null);
  let measuring = $state(false);
  let deleting = $state(false);
  let error = $state('');

  const onPhone = $derived(phoneDevice.isPairedPhone);
  const total = $derived((folders ?? []).reduce((n, f) => n + f.bytes, 0));

  async function measure(): Promise<void> {
    if (measuring) return;
    measuring = true;
    error = '';
    try {
      folders = await remoteWorkApi.disk();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      measuring = false;
    }
  }
  /** Measure again, when it is on the page. */
  export function refresh(): void {
    if (folders) void measure();
  }

  async function clean(f?: RemoteHostFolder): Promise<void> {
    const text = f && folderText(f);
    const ok = await confirmer.ask(
      text?.warning ?? 'Everything here that nothing uses now is deleted: copies of projects, build caches, and the output and result files other computers have not fetched yet. The next runs send all files again and build from the start. Your own projects are not touched.',
      { title: text ? `Delete ${text.name}?` : 'Delete all of it?', confirmLabel: 'Delete', danger: true });
    if (!ok || deleting) return;
    deleting = true;
    try {
      folders = await remoteWorkApi.clean(f);
      error = '';
    } catch (e) {
      toasts.error('Couldn’t delete the files', loadErrorText(e));
    } finally {
      deleting = false;
    }
  }
</script>

<SettingsGroup title="Disk space" testid="remote-disk">
  <div class="rw-row">
    <div class="rw-main">
      <span class="rw-name">Kept on this Mac for remote work</span>
      <span class="rw-dim">
        {#if !folders}Copies of projects, build caches and outputs. They make the next run fast.
        {:else if folders.length}{formatBytes(total)} in {folders.length === 1 ? 'one folder' : `${folders.length} folders`}
        {:else}Nothing is stored.{/if}
      </span>
    </div>
    {#if folders?.length && !onPhone}<button class="btn small danger" disabled={deleting || measuring} onclick={() => void clean()}>Delete all…</button>{/if}
    <button class="btn small" disabled={measuring || deleting} onclick={() => void measure()}>{measuring ? 'Measuring…' : folders ? 'Measure again' : 'Show'}</button>
  </div>
  {#if error}
    <LoadState what="the disk space" variant="compact" {error} empty onretry={() => void measure()} />
  {/if}
  {#if folders?.length}
    <div role="list" aria-label="Folders remote work keeps on this Mac">
      {#each folders as f (`${f.kind}/${f.client_id}/${f.repo_key}`)}
        {@const text = folderText(f)}
        <div class="rw-row rw-item" role="listitem">
          <div class="rw-main"><span class="rw-name">{text.name}</span><span class="rw-dim">{text.about}</span></div>
          <span class="rw-num">{formatBytes(f.bytes)}</span>
          {#if f.in_use}<Badge tone="info" label="In use" />{/if}
          {#if !onPhone && (!f.in_use || f.kind === 'runs')}<button class="btn small danger" disabled={deleting || measuring} onclick={() => void clean(f)} aria-label="Delete {text.name}, {text.about}">Delete…</button>{/if}
        </div>
      {/each}
    </div>
  {/if}
</SettingsGroup>

<style>
  .rw-num { font-size: var(--fs-s); font-variant-numeric: tabular-nums; }
</style>
