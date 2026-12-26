<script lang="ts">
  // Add a computer that runs work: find it (this network, Tailscale or an
  // address), compare a code here and there, and wait for the person at that Mac.
  // Its yes alone adds nothing: whoever answers at an address could say that.
  import { onDestroy } from 'svelte';
  import Modal from '../components/Modal.svelte';
  import Icon from '../components/Icon.svelte';
  import LoadState from '../components/LoadState.svelte';
  import { daemonOrigin } from '../api/client';
  import { phoneApi } from '../api/phone';
  import { remoteWorkApi } from '../api/remoteWork';
  import type { RemoteAsking, RemoteNearby } from '../api/types';
  import { announce } from '../announce.svelte';
  import { loadErrorText } from '../loadError';
  import { secondsLeft } from '../phonePair';
  import { pollWhileVisible } from '../poll';
  import { tailnetDirect } from '../remoteComputer';
  import { now } from '../stores/now.svelte';
  import { groupedFingerprint } from './model';

  interface Props {
    onclose: () => void;
    onadded: () => void;
  }
  let { onclose, onadded }: Props = $props();

  let address = $state('');
  let fingerprint = $state('');
  let asking = $state.raw<RemoteAsking | null>(null);
  let starting = $state(false);
  let error = $state('');
  let answering = $state(false);
  let differed = $state(false);
  /** Counts answers given here: a poll that began before one is out of date. */
  let answers = 0;

  let nearby = $state.raw<RemoteNearby[]>([]);
  let looking = $state(true);
  let lookError = $state('');
  let tailnet = $state.raw<{ origin: string; name: string }[]>([]);
  let closed = false;

  async function look(): Promise<void> {
    looking = true;
    lookError = '';
    // Tailscale is one more way in; without it there is just nothing to list.
    void phoneApi.status()
      .then((s) => { if (!closed) tailnet = s.logged_in ? tailnetDirect(s, daemonOrigin()) : []; })
      .catch(() => {});
    try {
      const found = await remoteWorkApi.nearby();
      if (!closed) nearby = found;
    } catch (e) {
      if (!closed) lookError = loadErrorText(e);
    } finally {
      if (!closed) looking = false;
    }
  }
  $effect(() => {
    void look();
    return () => { closed = true; };
  });

  async function ask(to: string, fp?: string | null, name?: string | null): Promise<void> {
    if (starting || !to.trim()) return;
    starting = true;
    error = '';
    differed = false;
    try {
      const a = await remoteWorkApi.ask(to.trim(), fp?.trim(), name);
      if (closed) return takeBack(a.id);
      asking = a;
      announce(`Code ${a.code.split('').join(' ')}. Compare it with the code on ${a.name}.`);
    } catch (e) {
      if (closed) return;
      error = loadErrorText(e);
      announce(error, { assertive: true });
    } finally {
      starting = false;
    }
  }

  const open = (a: RemoteAsking | null): boolean => a?.status === 'waiting' || a?.status === 'allowed';
  const waiting = $derived(asking && open(asking) ? asking.id : null);

  // Closed before the end: the other Mac must not keep a computer nobody added.
  function takeBack(id: string): void {
    void remoteWorkApi.confirm(id, false).catch(() => {});
  }
  onDestroy(() => { if (waiting) takeBack(waiting); });

  /** The newest state, from a poll or as the answer to a confirmation. */
  function take(a: RemoteAsking): void {
    const news = a.status !== asking?.status;
    asking = a;
    if (!news) return;
    if (a.status === 'allowed') {
      if (!a.confirmed) announce(`${a.name} accepted this Mac. Confirm here that the codes match.`);
    } else if (a.status === 'approved') {
      announce(`${a.name} accepted this Mac.`);
      onadded();
    } else if (a.status !== 'waiting') {
      announce(ended(a).title, { assertive: true });
    }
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
      if (open(a)) announce(a.status === 'allowed' ? `Adding ${a.name}.` : `Now approve this Mac on ${a.name}.`);
    } catch (e) {
      if (closed) return;
      error = loadErrorText(e);
      announce(error, { assertive: true });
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
    if (differed) return { title: 'Nothing was set up', body: `The codes differed, so another computer may have answered instead of ${a.name}. Check the address and the network before you ask again.` };
    if (a.status === 'denied') return { title: `${a.name} refused`, body: 'The person at that Mac refused this one. Nothing was set up.' };
    if (a.status === 'expired') return { title: 'Time ran out', body: `Compare the codes and approve this Mac on ${a.name} within five minutes of asking.` };
    return { title: 'Pairing did not finish', body: a.error ?? 'The other Mac stopped answering.' };
  }

  const left = $derived(secondsLeft(asking?.expires_at, now()));
  const clock = (s: number): string => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
</script>

<Modal title="Add a computer that runs work" width={520} {onclose}>
  <div class="ac">
    {#if !asking}
      <p class="dim">On the other Mac, open Otto’s Settings → Remote computers and turn on “Let this Mac run work”. Then choose it here.</p>
      <section aria-labelledby="ac-near">
        <h3 id="ac-near">On this network</h3>
        <LoadState what="Macs on this network" variant="compact" loading={looking} error={lookError} empty={!nearby.length} onretry={() => void look()} rows={2}>
          {#snippet emptyView()}
            <p class="dim">No Mac offers to run work here. <button class="btn small" onclick={() => void look()}><Icon name="refresh" size={12} /> Look again</button></p>
          {/snippet}
          <ul>
            {#each nearby as n (n.address)}
              <li>
                <span class="who"><strong>{n.name}</strong><bdi class="dim" dir="ltr">{n.address}</bdi></span>
                {#if n.paired}<span class="dim">Added</span>
                {:else}<button class="btn" disabled={starting} onclick={() => void ask(n.address, n.fingerprint, n.name)} aria-label="Ask {n.name}">Ask…</button>{/if}
              </li>
            {/each}
          </ul>
        </LoadState>
      </section>
      {#if tailnet.length}
        <section aria-labelledby="ac-tail">
          <h3 id="ac-tail">In your tailnet</h3>
          <ul>
            {#each tailnet as t (t.origin)}
              <li>
                <span class="who"><strong>{t.name}</strong><bdi class="dim" dir="ltr">{t.origin}</bdi></span>
                <button class="btn" disabled={starting} onclick={() => void ask(t.origin, null, t.name)} aria-label="Ask {t.name}">Ask…</button>
              </li>
            {/each}
          </ul>
        </section>
      {/if}
      <form onsubmit={(e) => { e.preventDefault(); void ask(address, fingerprint); }}>
        <h3>By address</h3>
        <div class="field">
          <label for="ac-address">Address</label>
          <input id="ac-address" class="input" dir="ltr" inputmode="url" autocomplete="off" autocapitalize="off" spellcheck="false"
            placeholder="studio.local or https://192.168.1.20:7701" bind:value={address} />
        </div>
        <div class="field">
          <label for="ac-fp">Fingerprint (optional)</label>
          <input id="ac-fp" class="input mono" dir="ltr" autocomplete="off" autocapitalize="off" spellcheck="false" bind:value={fingerprint} />
          <span class="hint">Shown on the other Mac. With it, Otto also checks the identity before it asks. The code protects you without it.</span>
        </div>
        <button class="btn" type="submit" disabled={starting || !address.trim()}>{starting ? 'Asking…' : 'Ask this computer'}</button>
      </form>
      {#if error}<p class="problem" data-testid="ask-error"><Icon name="warning" size={13} /> <span>{error}</span></p>{/if}
    {:else if waiting}
      <div class="mid">
        <p class="lead">
          {#if asking.confirmed}{asking.status === 'allowed' ? `Adding ${asking.name}…` : `Now approve this Mac on ${asking.name}`}
          {:else if asking.status === 'allowed'}{asking.name} accepted. Did it show this code?
          {:else}Does {asking.name} show this code?{/if}
        </p>
        <span class="code" dir="ltr" role="img" aria-label="Code {asking.code.split('').join(' ')}">{asking.code.slice(0, 3)} {asking.code.slice(3)}</span>
        <p class="dim">
          {#if asking.confirmed}You confirmed the code here. Approve it there too: Settings → Remote computers in Otto on that Mac.
          {:else}Look at that Mac: Settings → Remote computers in Otto. Another code means that a different computer answered, or that something between the two Macs is interfering. It is added only after you confirm.{/if}
        </p>
        <p class="dim">{clock(left)} left</p>
        <details><summary>Identity of {asking.name}</summary><bdi class="mono fp" dir="ltr">{groupedFingerprint(asking.fingerprint)}</bdi></details>
        {#if error}<p class="problem" data-testid="confirm-error"><Icon name="warning" size={13} /> <span>{error}</span></p>{/if}
      </div>
    {:else if asking.status === 'approved'}
      <div class="mid">
        <span class="ok"><Icon name="check" size={24} /></span>
        <p class="lead">{asking.name} runs work for this Mac</p>
        <p class="dim">Use “Run on another Mac…” in the IDE’s run menu, or “Run a command…” here. Agents can ask for it too, and you approve each run.</p>
      </div>
    {:else}
      {@const end = ended(asking)}
      <div class="mid">
        <p class="lead">{end.title}</p>
        <p class="dim">{end.body}</p>
      </div>
    {/if}
  </div>
  {#snippet footer()}
    {#if asking?.status === 'approved'}
      <button class="btn primary" onclick={onclose}>Done</button>
    {:else}
      <button class="btn" onclick={onclose}>{asking?.confirmed && waiting ? 'Stop waiting' : 'Cancel'}</button>
      {#if waiting && !asking?.confirmed}
        <button class="btn" disabled={answering} onclick={() => void answer(false)}>They differ</button>
        <button class="btn primary" disabled={answering} onclick={() => void answer(true)}>The codes match</button>
      {:else if asking && !waiting}
        <button class="btn primary" onclick={() => { asking = null; error = ''; void look(); }}>Ask again</button>
      {/if}
    {/if}
  {/snippet}
</Modal>

<style>
  .ac { display: flex; flex-direction: column; gap: 16px; }
  h3 { margin: 0 0 8px; font-size: var(--fs-s); font-weight: 600; color: var(--text); }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 8px; }
  li { display: flex; align-items: center; gap: 10px; min-inline-size: 0; }
  .who { display: flex; flex-direction: column; flex: 1; min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-m); }
  .who strong { font-weight: 500; }
  .dim { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .mid { display: flex; flex-direction: column; align-items: center; gap: 8px; text-align: center; padding-block: 12px; }
  .lead { margin: 0; font-size: var(--fs-l); font-weight: 500; }
  .code { font-family: var(--font-mono); font-size: var(--fs-hero); letter-spacing: 0.06em; }
  .fp { font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .ok { color: var(--success); }
  .problem { display: flex; align-items: baseline; gap: 6px; margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
  details { font-size: var(--fs-s); color: var(--text-dim); }
  summary { cursor: pointer; }
</style>
