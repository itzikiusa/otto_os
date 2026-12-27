<script lang="ts">
  // Add one of your Macs: choose it, compare six digits on both, done. Its yes
  // alone adds nothing: whoever answers at an address could say that.
  import { onDestroy, onMount } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { announce, announceShown } from '../../../lib/announce.svelte';
  import { daemonOrigin } from '../../../lib/api/client';
  import { phoneApi } from '../../../lib/api/phone';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteAsking } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { secondsLeft } from '../../../lib/phonePair';
  import { pollWhileVisible } from '../../../lib/poll';
  import { tailnetDirect } from '../../../lib/remoteComputer';
  import { now } from '../../../lib/stores/now.svelte';
  import { computers } from './computers.svelte';
  import { foundMacs, LET_CONTROL, type FoundMac } from './model';

  interface Props {
    onclose: () => void;
    /** The person is done; the id of the computer that was added. */
    onadded: (id: string | null) => void;
  }
  let { onclose, onadded }: Props = $props();

  let nearby = $state.raw<FoundMac[]>([]);
  let tailnet = $state.raw<FoundMac[]>([]);
  let looking = $state(true);
  let lookError = $state('');
  let address = $state('');
  let asking = $state.raw<RemoteAsking | null>(null);
  /** The Mac that is being asked now. */
  let starting = $state('');
  let answering = $state(false);
  let differed = $state(false);
  let error = $state('');
  let closed = false;
  /** Counts answers given here: a poll that began before one is out of date. */
  let answers = 0;

  const found = $derived(foundMacs(nearby, tailnet));

  async function look(): Promise<void> {
    looking = true;
    lookError = '';
    // Tailscale is one more way to find a Mac; without it there is nothing to add.
    const away = phoneApi.status()
      .then((s) => { if (!closed) tailnet = s.logged_in ? tailnetDirect(s, daemonOrigin()).map((t) => ({ name: t.name, address: t.origin, fingerprint: null, added: computers.list.some((c) => c.address === t.origin) })) : []; })
      .catch(() => {});
    try {
      const list = await remoteWorkApi.nearby();
      await away;
      if (!closed) nearby = list.map((n) => ({ name: n.name, address: n.address, fingerprint: n.fingerprint, added: n.paired }));
    } catch (e) {
      if (!closed) lookError = loadErrorText(e);
    } finally {
      if (!closed) looking = false;
    }
  }
  onMount(() => { void look(); });

  const open = (a: RemoteAsking | null): boolean => a?.status === 'waiting' || a?.status === 'allowed';
  const waiting = $derived(asking && open(asking) ? asking.id : null);

  // Closed before the end: the other Mac must not keep a computer nobody added.
  function takeBack(id: string): void {
    void remoteWorkApi.confirm(id, false).catch(() => {});
  }
  onDestroy(() => {
    closed = true;
    if (waiting) takeBack(waiting);
  });

  async function ask(to: string, fingerprint: string | null = null, name: string | null = null): Promise<void> {
    if (starting || !to.trim()) return;
    starting = to;
    error = '';
    differed = false;
    try {
      const a = await remoteWorkApi.ask(to.trim(), fingerprint, name);
      if (closed) return takeBack(a.id);
      asking = a;
      announce(`Code ${a.code.split('').join(' ')}. Compare it with the code on ${a.name}.`);
    } catch (e) {
      if (!closed) error = loadErrorText(e);
    } finally {
      starting = '';
    }
  }

  function take(a: RemoteAsking): void {
    const news = a.status !== asking?.status;
    asking = a;
    if (!news) return;
    if (a.status === 'approved') announce(`${a.name} was added.`);
    else if (!open(a)) announce(ended(a).title, { assertive: true });
    else if (!a.confirmed) announce(`${a.name} accepted this Mac. Say here whether the codes match.`);
  }

  async function answer(matches: boolean): Promise<void> {
    if (!asking || answering) return;
    answering = true;
    error = '';
    answers += 1;
    try {
      const a = await remoteWorkApi.confirm(asking.id, matches);
      if (closed) return;
      differed = !matches;
      take(a);
    } catch (e) {
      if (!closed) error = loadErrorText(e);
    } finally {
      answers += 1;
      answering = false;
    }
  }
  $effect(() => {
    const id = waiting;
    if (!id) return;
    const poll = pollWhileVisible(async () => {
      const before = answers;
      const a = await remoteWorkApi.asking(id);
      if (closed || asking?.id !== id || before !== answers) return;
      take(a);
    }, { ms: 1500, hidden: 3000 });
    return () => poll.stop();
  });

  function ended(a: RemoteAsking): { title: string; body: string } {
    if (differed) return { title: 'Nothing was added', body: `The codes differ, so another computer may have answered instead of ${a.name}. Check that both Macs are on a network you trust, then ask again.` };
    if (a.status === 'denied') return { title: `${a.name} refused`, body: 'Someone at that Mac refused this one. Nothing was added.' };
    if (a.status === 'expired') return { title: 'Time ran out', body: `Compare the codes and approve this Mac on ${a.name} within five minutes.` };
    return { title: `Couldn’t add ${a.name}`, body: a.error ?? 'The other Mac stopped answering.' };
  }

  const left = $derived(secondsLeft(asking?.expires_at, now()));
  const clock = (s: number): string => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
</script>

<Modal title="Add a Mac" width={480} {onclose}>
  <div class="add">
    {#if !asking}
      <p class="about">On the other Mac, open Rooms in Otto and turn on “{LET_CONTROL}”. Then choose it here.</p>
      <LoadState what="your Macs" variant="compact" loading={looking} error={lookError} empty={!found.length} onretry={() => void look()} rows={2}>
        {#snippet emptyView()}<p class="about none">No Mac found yet.</p>{/snippet}
        <ul aria-label="Macs found">
          {#each found as m (m.address)}
            <li>
              <Icon name="ide" size={16} />
              <span class="who">{m.name}</span>
              {#if m.added}<span class="about">Added</span>
              {:else}<button type="button" class="btn" disabled={!!starting} onclick={() => void ask(m.address, m.fingerprint, m.name)} aria-label="Add {m.name}">{starting === m.address ? 'Asking…' : 'Add'}</button>{/if}
            </li>
          {/each}
        </ul>
      </LoadState>
      <div><button type="button" class="btn small" disabled={looking} onclick={() => void look()}><Icon name="refresh" size={12} /> Look again</button></div>
      <details>
        <summary>Not in the list?</summary>
        <form onsubmit={(e) => { e.preventDefault(); void ask(address); }}>
          <div class="field">
            <label for="add-mac-address">Address of the other Mac</label>
            <input id="add-mac-address" class="input" dir="ltr" inputmode="url" autocomplete="off" autocapitalize="off" spellcheck="false"
              placeholder="100.101.102.103" bind:value={address} />
            <span class="hint">Away from home, use its Tailscale address. The Tailscale menu on that Mac shows it.</span>
          </div>
          <button type="submit" class="btn" disabled={!!starting || !address.trim()}>{starting && starting === address ? 'Asking…' : 'Add this address'}</button>
        </form>
      </details>
    {:else if waiting}
      <div class="mid">
        <p class="lead">
          {#if asking.confirmed}{asking.status === 'allowed' ? `Adding ${asking.name}…` : `Now approve this Mac on ${asking.name}`}
          {:else}Does {asking.name} show this code?{/if}
        </p>
        <span class="code" dir="ltr" role="img" aria-label="Code {asking.code.split('').join(' ')}">{asking.code.slice(0, 3)} {asking.code.slice(3)}</span>
        <p class="about">
          {#if asking.confirmed}In Rooms on that Mac, choose “Control this Mac” and approve.
          {:else}Look at Rooms in Otto on that Mac. If it shows another code, a different computer answered.{/if}
        </p>
        <p class="about">{clock(left)} left</p>
      </div>
    {:else if asking.status === 'approved'}
      <div class="mid">
        <span class="ok"><Icon name="check" size={24} /></span>
        <p class="lead">{asking.name} was added</p>
        <p class="about">It is now in My computers. You won’t need a code again.</p>
      </div>
    {:else}
      {@const end = ended(asking)}
      <div class="mid">
        <p class="lead">{end.title}</p>
        <p class="about">{end.body}</p>
      </div>
    {/if}
    {#if error}<p class="problem" data-testid="add-mac-error" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={13} /> <span>{error}</span></p>{/if}
  </div>
  {#snippet footer()}
    {#if asking?.status === 'approved'}
      <button type="button" class="btn primary" onclick={() => onadded(asking?.computer_id ?? null)}>Done</button>
    {:else}
      <button type="button" class="btn" onclick={onclose}>{asking?.confirmed && waiting ? 'Stop waiting' : 'Cancel'}</button>
      {#if waiting && !asking?.confirmed}
        <button type="button" class="btn" disabled={answering} onclick={() => void answer(false)}>They differ</button>
        <button type="button" class="btn primary" disabled={answering} onclick={() => void answer(true)}>The codes match</button>
      {:else if asking && !waiting}
        <button type="button" class="btn primary" onclick={() => { asking = null; error = ''; void look(); }}>Ask again</button>
      {/if}
    {/if}
  {/snippet}
</Modal>

<style>
  .add { display: flex; flex-direction: column; gap: var(--sp-6); }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-4); }
  li { display: flex; align-items: center; gap: var(--sp-4); min-inline-size: 0; }
  .who { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-m); font-weight: 500; }
  .about { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  details { font-size: var(--fs-s); }
  summary { cursor: pointer; color: var(--text-dim); }
  form { display: flex; flex-direction: column; align-items: flex-start; gap: var(--sp-4); padding-block-start: var(--sp-5); }
  form .field { inline-size: 100%; }
  .mid { display: flex; flex-direction: column; align-items: center; gap: var(--sp-4); text-align: center; padding-block: var(--sp-5); }
  .lead { margin: 0; font-size: var(--fs-l); font-weight: 500; }
  .code { font-family: var(--font-mono); font-size: var(--fs-hero); letter-spacing: 0.06em; }
  .ok { color: var(--success); }
  .problem { display: flex; align-items: baseline; gap: var(--sp-3); margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
</style>
