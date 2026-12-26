<script lang="ts">
  // "Let this Mac run work": this Mac as a worker for other Macs. Off until a
  // person turns it on here; every computer is approved here, by its code.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import Switch from '../../../lib/components/Switch.svelte';
  import SettingsGroup from '../SettingsGroup.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteAllowedClient, RemoteHost, RemoteHostJob, RemotePendingClient } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { usePagePoll } from '../../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { router } from '../../../lib/router.svelte';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { groupedFingerprint } from '../../../lib/remoteWork/model';

  /** `onremoved`: a computer's folders are being deleted. */
  let { onremoved }: { onremoved: () => void } = $props();

  let host = $state.raw<RemoteHost | null>(null);
  let loading = $state(true);
  let error = $state('');
  let busy = $state('');
  let seq = 0;

  const onPhone = $derived(phoneDevice.isPairedPhone);
  const jobLimits = [1, 2, 3, 4, 5, 6, 7, 8];
  const cpuLimits = $derived.by(() => {
    const cores = host?.cores ?? 0;
    const steps = [1, 2, 4, 6, 8, 10, 12, 16, 20, 24, 28, 32].filter((n) => n <= cores);
    const now = host?.cpu_limit ?? 0;
    return now && !steps.includes(now) ? [...steps, now].sort((a, b) => a - b) : steps;
  });

  async function load(quiet = false): Promise<boolean> {
    const mine = ++seq;
    if (!quiet) loading = true;
    try {
      const next = await remoteWorkApi.host();
      if (mine !== seq) return true;
      host = next;
      error = '';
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
  usePagePoll(refresh, 30_000);

  async function act(id: string, failed: string, run: () => Promise<unknown>): Promise<boolean> {
    if (busy) return false;
    busy = id;
    try {
      await run();
      return true;
    } catch (e) {
      toasts.error(failed, loadErrorText(e));
      return false;
    } finally {
      busy = '';
      await load(true);
    }
  }

  async function turn(on: boolean): Promise<void> {
    if (!host) return;
    const running = host.jobs.length;
    const ok = on
      ? await confirmer.ask(
          'Other Macs that you approve here can then run any command on this Mac, with your user account. A command can write only to its own folder, and can’t read your keys, the Keychain or Otto’s data. It can read your other files and use the network, so approve only Macs you trust. While this is on, this Mac announces its name on the local network.',
          { title: 'Let this Mac run work?', confirmLabel: 'Turn on' })
      : await confirmer.ask(
          running
            ? `${running === 1 ? 'A command that runs' : `${running} commands that run`} here now will end. Approved computers stay in the list and can’t start anything.`
            : 'Approved computers stay in the list and can’t start anything until you turn it on again.',
          { title: 'Stop running work here?', confirmLabel: 'Turn off', danger: running > 0 });
    if (!ok) return;
    await act('host', on ? 'Couldn’t turn it on' : 'Couldn’t turn it off', async () => { host = await remoteWorkApi.setHost({ enabled: on }); });
  }

  const limit = (patch: { max_jobs?: number; cpu_limit?: number }) =>
    act('limits', 'Couldn’t change the limit', async () => { host = await remoteWorkApi.setHost(patch); });

  async function decide(p: RemotePendingClient, yes: boolean): Promise<void> {
    const done = await act(p.id, yes ? 'Couldn’t approve the computer' : 'Couldn’t refuse the computer',
      () => (yes ? remoteWorkApi.approve(p.id) : remoteWorkApi.deny(p.id)));
    if (done && yes) toasts.success('Computer approved', `${p.name} can run work on this Mac.`);
  }

  async function remove(c: RemoteAllowedClient): Promise<void> {
    const ok = await confirmer.ask(
      `${c.name} can’t run anything here any more. What it runs now ends, and its folders on this Mac are deleted.`,
      { title: `Remove ${c.name}?`, confirmLabel: 'Remove', danger: true });
    if (!ok) return;
    if (await act(c.id, 'Couldn’t remove the computer', () => remoteWorkApi.removeClient(c.id))) {
      toasts.success('Computer removed', c.name);
      onremoved();
    }
  }

  async function stop(j: RemoteHostJob): Promise<void> {
    const ok = await confirmer.ask(`This ends “${j.command}” and everything it started. ${j.client_name} sees that it was stopped here.`,
      { title: 'Stop this command?', confirmLabel: 'Stop', danger: true });
    if (ok) await act(j.id, 'Couldn’t stop the command', () => remoteWorkApi.stopJob(j.id));
  }
</script>

<SettingsGroup title="Let this Mac run work" testid="remote-worker">
  <LoadState what="this Mac’s settings for remote work" variant="compact" {loading} {error} empty={!host} onretry={() => void load()} rows={2}>
    {#if host}
      <div class="rw-row">
        <div class="rw-main">
          <span class="rw-name">Other Macs can run commands here</span>
          <span class="rw-dim">
            {#if !host.supported}
              Needs the macOS sandbox to confine commands. It isn’t available on this computer.
            {:else if onPhone && !host.enabled}
              Turn it on at the Mac itself.
            {:else if !host.enabled}
              Builds and tests of your other Mac, in a folder of their own. Each Mac needs your approval here.
            {:else}
              {host.name} accepts work from {host.clients.length ? 'the computers below' : 'computers you approve'}.
            {/if}
          </span>
        </div>
        <Switch checked={host.enabled} label="Let this Mac run work"
          disabled={!!busy || onPhone || !host.supported || (!host.enabled && !host.can_manage)}
          title={!host.enabled && !host.can_manage ? 'Turn it on at this Mac' : undefined}
          onchange={(on) => void turn(on)} />
      </div>

      {#each host.pending as p (p.id)}
        <div class="rw-ask" data-testid="remote-ask" use:announceShown={{ text: `${p.name} asks to run work on this Mac. Code ${p.code.split('').join(' ')}.` }}>
          <div class="rw-askbody">
            <span class="rw-name">{p.name} wants to run commands on this Mac</span>
            <span class="rw-dim">From <bdi dir="ltr">{p.peer_ip}</bdi>, expires <RelTime iso={p.expires_at} long />. Approve only if that Mac shows this code:</span>
            <span class="rw-code" dir="ltr" role="img" aria-label="Code {p.code.split('').join(' ')}">{p.code.slice(0, 3)} {p.code.slice(3)}</span>
          </div>
          {#if host.can_manage}
            <div class="rw-actions">
              <button class="btn" disabled={!!busy} onclick={() => void decide(p, false)}>Refuse</button>
              <button class="btn primary" disabled={!!busy} onclick={() => void decide(p, true)}>The codes match, approve</button>
            </div>
          {:else}
            <span class="rw-dim">Approve or refuse it at this Mac.</span>
          {/if}
        </div>
      {/each}

      {#if host.enabled}
        {#if host.addresses.length}
          <div class="rw-kv">
            <span class="rw-k">Address</span>
            <span class="rw-v">
              {#each host.addresses as a (a)}
                <span class="rw-copy"><bdi class="mono" dir="ltr">{a}</bdi>
                  <button class="icon-btn" aria-label="Copy {a}" title="Copy address" onclick={() => void copyWithToast(a, 'Address')}><Icon name="copy" size={13} /></button></span>
              {/each}
            </span>
          </div>
          {#if host.fingerprint}
            {@const fp = host.fingerprint}
            <div class="rw-kv">
              <span class="rw-k">Fingerprint</span>
              <span class="rw-v"><span class="rw-copy"><bdi class="mono rw-fp" dir="ltr">{groupedFingerprint(fp)}</bdi>
                <button class="icon-btn" aria-label="Copy the fingerprint" title="Copy fingerprint" onclick={() => void copyWithToast(fp, 'Fingerprint')}><Icon name="copy" size={13} /></button></span></span>
            </div>
          {/if}
        {:else}
          <div class="rw-row" data-testid="remote-no-listener">
            <div class="rw-main">
              <span class="rw-name rw-warn"><Icon name="warning" size={13} /> No other Mac can reach this one yet</span>
              <span class="rw-dim">Otto answers only on this Mac. Turn on the network listener in Settings → Daemon.</span>
            </div>
            <button class="btn" onclick={() => router.go('settings/daemon')}>Open Daemon settings</button>
          </div>
        {/if}
        <div class="rw-row">
          <label class="rw-main" for="rw-jobs">
            <span class="rw-name">Commands at the same time</span>
            <span class="rw-dim">More wait their turn. One project runs one command at a time.</span>
          </label>
          <select id="rw-jobs" class="input" disabled={!!busy || onPhone} value={host.max_jobs} onchange={(e) => void limit({ max_jobs: Number(e.currentTarget.value) })}>
            {#each jobLimits as n (n)}<option value={n}>{n}</option>{/each}
          </select>
        </div>
        <div class="rw-row">
          <label class="rw-main" for="rw-cpu">
            <span class="rw-name">Processors per command</span>
            <span class="rw-dim">Build tools are told this number. Commands also run at low priority, so your own work goes first.</span>
          </label>
          <select id="rw-cpu" class="input" disabled={!!busy || onPhone} value={host.cpu_limit} onchange={(e) => void limit({ cpu_limit: Number(e.currentTarget.value) })}>
            <option value={0}>Half ({Math.max(1, Math.floor(host.cores / 2))})</option>
            {#each cpuLimits as n (n)}<option value={n}>{n}</option>{/each}
          </select>
        </div>
      {/if}

      {#if host.clients.length}
        <div role="list" aria-label="Computers that may run work here">
          {#each host.clients as c (c.id)}
            <div class="rw-row rw-item" role="listitem">
              <div class="rw-main">
                <span class="rw-name">{c.name}</span>
                <span class="rw-dim">Last seen <RelTime iso={c.last_seen_at} />{#if c.last_ip}{' · '}<bdi dir="ltr">{c.last_ip}</bdi>{/if} · approved <RelTime iso={c.created_at} /></span>
              </div>
              {#if !onPhone}<button class="btn small danger" disabled={!!busy} onclick={() => void remove(c)} aria-label="Remove {c.name}">Remove…</button>{/if}
            </div>
          {/each}
        </div>
      {:else if host.enabled && !host.pending.length}
        <p class="rw-dim rw-p">No computer is approved yet. On your other Mac, open Settings → Remote computers and choose Add computer.</p>
      {/if}

      {#if host.jobs.length}
        <div role="list" aria-label="Commands other computers run here">
          {#each host.jobs as j (j.id)}
            <div class="rw-row rw-item" role="listitem">
              <div class="rw-main">
                <span class="rw-name mono rw-cmd" dir="ltr" title={j.command}>{j.command}</span>
                <span class="rw-dim">{j.client_name} · {j.repo_name} · {#if j.started_at}started <RelTime iso={j.started_at} />{:else}waiting since <RelTime iso={j.created_at} />{/if}</span>
              </div>
              <Badge tone={j.started_at ? 'info' : 'neutral'} live={!!j.started_at} label={j.started_at ? 'Running' : 'Waiting'} />
              <button class="btn small danger" disabled={!!busy} onclick={() => void stop(j)}>Stop…</button>
            </div>
          {/each}
        </div>
      {/if}
    {/if}
  </LoadState>
</SettingsGroup>

<style>
  .rw-warn { color: var(--warning); }
  .rw-ask {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: var(--radius-m);
    background: var(--warning-soft);
  }
  .rw-askbody { display: flex; flex-direction: column; gap: 4px; min-inline-size: 0; overflow-wrap: anywhere; }
  .rw-code { font-family: var(--font-mono); font-size: var(--fs-hero); letter-spacing: 0.06em; }
  .rw-fp { font-size: var(--fs-xs); }
</style>
