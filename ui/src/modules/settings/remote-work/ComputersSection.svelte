<script lang="ts">
  // "Computers that run work": the Macs this one may send commands to, with
  // how busy each is now.
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import SettingsGroup from '../SettingsGroup.svelte';
  import AddComputerModal from '../../../lib/remoteWork/AddComputerModal.svelte';
  import RunOnMac from '../../../lib/remoteWork/RunOnMac.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteComputer } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { usePagePoll } from '../../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { computerWord, loadLine } from '../../../lib/remoteWork/model';

  let list = $state.raw<RemoteComputer[]>([]);
  let loading = $state(true);
  let error = $state('');
  let adding = $state(false);
  let running = $state(false);
  let busy = $state(false);
  let seq = 0;
  const onPhone = $derived(phoneDevice.isPairedPhone);

  async function load(quiet = false): Promise<boolean> {
    const mine = ++seq;
    if (!quiet) loading = true;
    try {
      const next = await remoteWorkApi.computers();
      if (mine === seq) { list = next; error = ''; }
      return true;
    } catch (e) {
      if (mine === seq) error = loadErrorText(e);
      return false;
    } finally {
      if (mine === seq) loading = false;
    }
  }
  $effect(() => { void load(); });
  const refresh = () => (busy ? Promise.resolve(true) : load(true));
  useResourceSync({ kinds: ['remote_work'], refetch: refresh });
  usePagePoll(refresh, 20_000);

  async function act(failed: string, run: () => Promise<unknown>): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      await run();
    } catch (e) {
      toasts.error(failed, loadErrorText(e));
    } finally {
      busy = false;
      await load(true);
    }
  }

  async function rename(c: RemoteComputer): Promise<void> {
    const name = (await confirmer.promptText('Name shown on this Mac', { title: 'Rename computer', confirmLabel: 'Rename', initial: c.name }))?.trim();
    if (name && name !== c.name) await act('Couldn’t rename the computer', () => remoteWorkApi.changeComputer(c.id, { name }));
  }

  async function move(c: RemoteComputer): Promise<void> {
    const address = (await confirmer.promptText('The pairing stays: Otto sends nothing unless the same Mac answers there.', {
      title: `New address of ${c.name}`, confirmLabel: 'Save', initial: c.address, placeholder: 'https://studio.local:7701',
    }))?.trim();
    if (address && address !== c.address) await act('Couldn’t change the address', () => remoteWorkApi.changeComputer(c.id, { address }));
  }

  async function remove(c: RemoteComputer): Promise<void> {
    const ok = await confirmer.ask(
      `This Mac forgets its access to ${c.name}. If ${c.name} answers, it forgets this Mac too and deletes the copies it holds. Results you already have stay here.`,
      { title: `Remove ${c.name}?`, confirmLabel: 'Remove', danger: true });
    if (ok) await act('Couldn’t remove the computer', () => remoteWorkApi.removeComputer(c.id));
  }

  function menu(e: MouseEvent, c: RemoteComputer): void {
    ctxMenu.show(e, [
      { label: 'Rename…', icon: 'edit', action: () => void rename(c) },
      { label: 'Change address…', icon: 'external', action: () => void move(c) },
      { separator: true },
      { label: 'Remove…', icon: 'trash', danger: true, action: () => void remove(c) },
    ]);
  }
</script>

<SettingsGroup title="Computers that run work" testid="remote-computers-list">
  {#snippet actions()}
    {#if !onPhone}
      <div class="rw-actions">
        {#if list.length}<button class="btn small" onclick={() => (running = true)}><Icon name="play" size={12} /> Run a command…</button>{/if}
        <button class="btn small" onclick={() => (adding = true)}>Add computer…</button>
      </div>
    {/if}
  {/snippet}
  <LoadState what="the computers" variant="compact" {loading} {error} empty={!list.length} onretry={() => void load()} rows={2}>
    {#snippet emptyView()}
      <EmptyState icon="play" variant="panel" title="No computer runs work for this Mac"
        body="Send builds and tests to another Mac with Otto. On that Mac, turn on “Let this Mac run work”, then add it here.">
        {#if !onPhone}<button class="btn" onclick={() => (adding = true)}>Add computer…</button>{/if}
      </EmptyState>
    {/snippet}
    <div role="list" aria-label="Computers that run work">
      {#each list as c (c.id)}
        {@const word = computerWord(c)}
        <div class="rw-row rw-item" role="listitem">
          <div class="rw-main">
            <span class="rw-name">{c.name} <Badge tone={word.tone} label={word.label} status={c.state} />{#if c.least_busy && list.length > 1}<Badge tone="info" variant="outline" label="Least busy" />{/if}</span>
            {#if c.status}<span class="rw-dim">{loadLine(c.status)}</span>
            {:else if c.detail}<span class="rw-dim" class:rw-bad={c.state === 'identity_changed'}>{c.detail}</span>{/if}
            <span class="rw-dim"><bdi dir="ltr">{c.address}</bdi>{#if c.state !== 'online'}{' · '}{#if c.last_seen_at}last seen <RelTime iso={c.last_seen_at} />{:else}not seen yet{/if}{/if}</span>
          </div>
          {#if !onPhone}
            <button class="icon-btn" disabled={busy} aria-label="More actions for {c.name}" title="More actions" aria-haspopup="menu" onclick={(e) => menu(e, c)}><Icon name="more" size={14} /></button>
          {/if}
        </div>
      {/each}
    </div>
  </LoadState>
</SettingsGroup>

{#if adding}<AddComputerModal onclose={() => (adding = false)} onadded={() => void load(true)} />{/if}
{#if running}<RunOnMac onclose={() => (running = false)} />{/if}

<style>
  .rw-bad { color: var(--danger); }
</style>
