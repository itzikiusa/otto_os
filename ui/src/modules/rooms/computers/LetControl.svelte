<script lang="ts">
  // This Mac as one that your other Macs control: off until a person turns it on
  // here, then a list of what macOS still has to allow, each with its button.
  import { onMount } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import Switch from '../../../lib/components/Switch.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteAllowedClient, RemotePendingClient } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { isDesktopApp } from '../../../lib/desktop';
  import { usePagePoll } from '../../../lib/pagePoll.svelte';
  import { pollWhileVisible } from '../../../lib/poll';
  import { CANT_SHARE, CONFIRM_HERE } from '../../../lib/remoteWork/model';
  import MacProblem from '../../../lib/remoteWork/MacProblem.svelte';
  import PairingRequest from '../../../lib/remoteWork/PairingRequest.svelte';
  import { looseProblems, settledMac, withoutProblem, type MacProblems } from '../../../lib/remoteWork/problems';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { router } from '../../../lib/router.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import AppLimit from './AppLimit.svelte';
  import { computers } from './computers.svelte';
  import { checklist, LET_CONTROL, offText, openChecks, type CheckId, type CheckLine } from './model';

  const refresh = (): Promise<boolean> => computers.loadHost();
  // Not an effect: loadHost() reads what it then replaces.
  onMount(() => { void refresh(); });
  useResourceSync({ kinds: ['remote_work'], refetch: refresh });
  usePagePoll(refresh, 30_000);

  const host = $derived(computers.host);
  const c = $derived(host?.control ?? null);
  const busy = $derived(!!computers.busy);
  const here = $derived(!!host?.can_manage && !phoneDevice.isPairedPhone);
  const cannot = $derived(c?.permissions?.supported === false);
  const lines = $derived(c?.enabled && !cannot ? checklist(c, isDesktopApp) : []);
  const left = $derived(lines.filter((l) => !l.done && !l.optional).length);
  const shown = $derived(openChecks(lines));
  /** Not needed, so it does not stand in the way. */
  const later = $derived(left ? [] : lines.filter((l) => !l.done && !shown.includes(l)));
  /** The line whose button was pressed last. */
  let trying = $state<CheckId | ''>('');
  const allowed = $derived(host?.clients.filter((x) => x.can_control).length ?? 0);

  /** The apps being saved are more than before: macOS asks. Fewer: it does not. */
  let wider = $state(false);
  /** A change that macOS asks the person here about. */
  const confirming = $derived(busy && ((computers.busy === 'control' && !c?.enabled) || computers.busy === 'allow' || (computers.busy === 'apps' && wider) || (computers.busy === 'relock' && !!c?.relock)
    || !!host?.clients.some((x) => x.id === computers.busy && !x.can_control)));

  // While something is still to do, the list turns green by itself. What works
  // without it is only waited for once a person started it.
  const watching = $derived(left > 0 || !!host?.pending.length || lines.some((l) => l.id === trying && !l.done));
  $effect(() => {
    if (!watching) return;
    const poll = pollWhileVisible(refresh, { ms: 2000, immediate: false });
    return () => poll.stop();
  });

  async function act(what: string, failed: string, run: () => Promise<string>): Promise<boolean> {
    if (computers.busy) return false;
    const why = await run();
    if (why) toasts.error(failed, why);
    return !why;
  }

  let problems = $state.raw<MacProblems>({});
  const loose = $derived(host ? looseProblems(problems,
    [...host.pending, ...(c?.enabled ? host.clients : [])].map((x) => x.id),
    host.clients.filter((x) => !x.can_control).map((x) => x.id)) : []);
  const dismiss = (id: string): void => { problems = withoutProblem(problems, id); };

  /** As `act`, but what went wrong stays beside that Mac. */
  async function answer(x: { id: string; name: string }, title: string, asking: boolean, run: () => Promise<unknown>): Promise<boolean> {
    if (computers.busy) return false;
    dismiss(x.id);
    const text = await computers.change(x.id, run);
    if (text) problems = { ...problems, [x.id]: { name: x.name, title, text, asking } };
    return !text;
  }

  async function turn(on: boolean): Promise<void> {
    if (!c) return;
    if (on) {
      const ok = await confirmer.ask(
        `A Mac you approve can then see this Mac’s screen and use its mouse and keyboard, as if someone sat here. You approve each one with a code.${c.reachable ? '' : ' Otto also starts to answer on your network: others there can see its sign-in page.'}`,
        { title: 'Let your other Macs control this one?', confirmLabel: 'Turn on' });
      if (!ok) return;
    } else if (c.session) {
      const ok = await confirmer.ask(`${c.session.client_name} controls this Mac now and is disconnected.`,
        { title: 'Turn off control?', confirmLabel: 'Turn off', danger: true });
      if (!ok) return;
    }
    await act('control', on ? 'Couldn’t turn it on' : 'Couldn’t turn it off', () => computers.setHost('control', { control_enabled: on }));
  }

  async function restart(): Promise<void> {
    const ok = await confirmer.ask(
      'Agent sessions that run now are interrupted and can be resumed. This window connects again by itself.',
      { title: 'Restart Otto?', confirmLabel: 'Restart' });
    if (!ok) return;
    await act('restart', 'Couldn’t restart Otto', () => computers.change('restart', async () => {
      const { invoke } = await import('#desktop/core');
      await invoke<string>('daemon_restart');
      await auth.boot(true);
    }));
  }

  function fix(line: CheckLine): void {
    if (line.id === 'reach') {
      if (c?.restart_needed) void restart();
      else router.go('settings/daemon');
      return;
    }
    trying = line.id;
    const what = line.id === 'awake' ? 'stay_awake' : line.id === 'capture' || line.id === 'network' ? line.id : 'control';
    void act(line.id, 'Couldn’t open System Settings', () => computers.change(line.id, () => remoteWorkApi.askControl(what)));
  }

  async function decide(p: RemotePendingClient, rights: { control: boolean; commands: boolean } | null): Promise<void> {
    const done = await answer(p, `Couldn’t ${rights ? 'approve' : 'refuse'} ${p.name}`, true,
      () => (rights ? remoteWorkApi.approve(p.id, rights) : remoteWorkApi.deny(p.id)));
    if (!done || !rights) return;
    problems = settledMac(problems, p.name);
    toasts.success('Computer approved', p.name);
  }

  const allow = (x: RemoteAllowedClient): Promise<boolean> =>
    answer(x, `Couldn’t allow ${x.name}`, false, () => remoteWorkApi.setClient(x.id, { can_control: true }));

  async function remove(x: RemoteAllowedClient): Promise<void> {
    const ok = await confirmer.ask(
      `${x.name} can’t control this Mac any more${c?.session?.client_id === x.id ? ', and is disconnected now' : ''}.${x.can_work ? ' It can still run commands here.' : ' To allow it again, add this Mac there with a new code.'}`,
      { title: `Remove ${x.name}?`, confirmLabel: 'Remove', danger: true });
    if (!ok) return;
    await act(x.id, 'Couldn’t remove the computer', () => computers.change(x.id, () =>
      (x.can_work ? remoteWorkApi.setClient(x.id, { can_control: false }) : remoteWorkApi.removeClient(x.id))));
  }

  const setApps = (next: string[] | null): Promise<boolean> => {
    wider = !!c?.apps && (!next || next.some((id) => !c.apps?.includes(id)));
    return act('apps', 'Couldn’t change the apps', () => computers.setHost('apps', { control_apps: next }));
  };
  /** Kept once open, so that closing the part loses no choice. */
  let opened = $state(false);
</script>

<section aria-label="This Mac" data-testid="let-control">
  <LoadState what="the settings of this Mac" variant="compact" loading={computers.hostLoading} error={computers.hostError} empty={!host} onretry={() => void refresh()} rows={1}>
    {#if host && c}
      <div class="line">
        <div class="text">
          <span class="name">{LET_CONTROL}</span>
          <span class="about">
            {#if cannot}{CANT_SHARE}
            {:else if confirming}<span use:announceShown={{ text: CONFIRM_HERE }}>{CONFIRM_HERE}</span>
            {:else if !c.enabled || c.no_keychain}{offText(c, here)}
            {:else if c.stopped}Stopped. Nobody can control this Mac until you allow it again.
            {:else if left}{left === 1 ? 'One more step' : `${left} more steps`} on this Mac.
            {:else if shown.length}Ready over Tailscale. On the same network, one thing is missing.
            {:else if allowed}Ready. {allowed === 1 ? 'One Mac' : `${allowed} Macs`} can control this one.
            {:else if host.clients.length && here}Ready. Choose Allow next to a Mac below, or add another one from Rooms there.
            {:else}Ready. On your other Mac, open Rooms and choose Add a Mac.{/if}
          </span>
        </div>
        {#if c.enabled && c.stopped && here}
          <button type="button" class="btn" disabled={busy} onclick={() => void act('allow', 'Couldn’t allow it again', () => computers.change('allow', () => remoteWorkApi.allowControl()))}>Allow again</button>
        {/if}
        <Switch checked={c.enabled} label={LET_CONTROL} disabled={busy || (!c.enabled && (cannot || !here || c.no_keychain))}
          title={!c.enabled && !here ? 'Turn it on at this Mac' : undefined} onchange={(on) => void turn(on)} />
      </div>

      {#if c.session}
        <div class="line now" data-testid="controlled-now" use:announceShown={{ text: `${c.session.client_name} controls this Mac.` }}>
          <span class="text"><span class="name">{c.session.client_name} controls this Mac</span><span class="about">Since <RelTime iso={c.session.since} /></span></span>
          <button type="button" class="btn danger" disabled={busy} onclick={() => void act('stop', 'Couldn’t stop it', () => computers.change('stop', () => remoteWorkApi.stopControl()))}>Stop</button>
        </div>
      {/if}

      {#each host.pending as p (p.id)}
        <PairingRequest request={p} {host} {busy} ondecide={(rights) => void decide(p, rights)} problem={problems[p.id]} ondismiss={() => dismiss(p.id)} />
      {/each}
      {#each loose as [id, problem] (id)}<MacProblem {problem} ondismiss={() => dismiss(id)} />{/each}

      {#snippet checks(list: CheckLine[], label: string)}
        <ul class="checks" aria-label={label}>
          {#each list as l (l.id)}
            <li data-testid="check-{l.id}" data-done={l.done}>
              <span class="mark" class:done={l.done}><Icon name={l.done ? 'check' : 'dot'} size={14} /></span>
              <span class="text"><span class="name">{l.title}{#if l.optional && !l.done}{' '}<span class="about">· Optional</span>{/if}{#if l.done}<span class="sr-only"> (done)</span>{/if}</span>{#if !l.done}<span class="about">{l.hint}</span>{/if}</span>
              {#if !l.done && l.button && (here || l.id === 'reach')}
                <button type="button" class="btn small" disabled={busy} onclick={() => fix(l)} aria-label="{l.button} ({l.title})">{l.button}</button>
              {/if}
            </li>
          {/each}
        </ul>
      {/snippet}
      {#if c.enabled && shown.length}{@render checks(shown, 'What this Mac needs')}{/if}

      {#if c.enabled && host.clients.length}
        <ul aria-label="Macs allowed here">
          {#each host.clients as x (x.id)}
            <li>
              <span class="text"><span class="name">{x.name}</span>
                <span class="about">{x.can_control ? 'May control this Mac' : 'Runs commands only'} · last seen <RelTime iso={x.last_seen_at} /></span></span>
              {#if x.can_control}
                {#if !phoneDevice.isPairedPhone}<button type="button" class="btn small danger" disabled={busy} onclick={() => void remove(x)} aria-label="Remove {x.name}">Remove…</button>{/if}
              {:else if here}
                <button type="button" class="btn small" disabled={busy} onclick={() => void allow(x)} aria-label="Allow {x.name}">Allow</button>
              {/if}
              {#if !x.can_control && problems[x.id]}<MacProblem problem={problems[x.id]} ondismiss={() => dismiss(x.id)} />{/if}
            </li>
          {/each}
        </ul>
      {/if}

      {#if c.enabled && here}
        <details ontoggle={(e) => { if (e.currentTarget.open) opened = true; }}>
          <summary>More options</summary>
          <div class="more">
            {#if later.length}{@render checks(later, 'Worth turning on')}{/if}
            <div class="line">
              <span class="text"><span class="name">Lock again afterwards</span><span class="about">When you unlocked this Mac from afar, it locks as you disconnect.</span></span>
              <Switch checked={c.relock} label="Lock again afterwards" disabled={busy} onchange={(on) => void act('relock', 'Couldn’t change it', () => computers.setHost('relock', { control_relock: on }))} />
            </div>
            {#if opened}<AppLimit apps={c.apps} {busy} onsave={setApps} />{/if}
          </div>
        </details>
      {/if}
    {/if}
  </LoadState>
</section>

<style>
  section { display: flex; flex-direction: column; gap: var(--sp-5); padding: var(--sp-5) var(--sp-6); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  .line, li { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-4) var(--sp-5); min-inline-size: 0; }
  .now { padding: var(--sp-4) var(--sp-5); border-radius: var(--radius-m); background: var(--warning-soft); }
  .text { flex: 1 1 220px; display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; overflow-wrap: anywhere; }
  .name { font-size: var(--fs-m); font-weight: 500; }
  .about { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
  li { padding-block: var(--sp-4); border-block-start: 1px solid var(--separator); }
  .checks li { flex-wrap: nowrap; align-items: flex-start; }
  .mark { flex: none; display: inline-flex; margin-block-start: 1px; color: var(--text-dim); }
  .mark.done { color: var(--success); }
  summary { cursor: pointer; font-size: var(--fs-s); color: var(--text-dim); }
  .more { display: flex; flex-direction: column; gap: var(--sp-5); padding-block-start: var(--sp-5); }
  @media (pointer: coarse) { button { min-block-size: var(--hit-min); } }
</style>
