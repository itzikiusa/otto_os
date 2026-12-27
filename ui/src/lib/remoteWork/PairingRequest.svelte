<script lang="ts">
  // Another Mac asks this one. The person here compares the code and says what
  // that Mac may do: nothing is chosen for them.
  import RelTime from '../components/RelTime.svelte';
  import MacProblem from './MacProblem.svelte';
  import { announceShown } from '../announce.svelte';
  import { CANT_SHARE, CONFIRM_HERE } from './model';
  import type { MacProblem as Problem } from './problems';
  import type { RemoteHost, RemotePendingClient, RemoteRights } from '../api/types';

  interface Props {
    request: RemotePendingClient;
    host: RemoteHost;
    busy: boolean;
    /** Null: refuse. */
    ondecide: (rights: RemoteRights | null) => void;
    /** Why the last answer was not taken. */
    problem?: Problem;
    ondismiss: () => void;
  }
  let { request: p, host, busy, ondecide, problem, ondismiss }: Props = $props();

  let control = $state(false);
  let commands = $state(false);
  /** Approved with control: macOS asks now. Not while something else is saved. */
  let asked = $state(false);
  $effect(() => { if (!busy) asked = false; });
  const none = $derived(!control && !commands);
  const canControl = $derived(host.control?.permissions?.supported !== false);
  const code = $derived(p.code.split('').join(' '));
</script>

<div class="ask" data-testid="remote-ask" use:announceShown={{ text: `${p.name} asks to use this Mac. Code ${code}.` }}>
  <div class="who">
    <span class="lead">{p.name} asks to use this Mac</span>
    <span class="about">From <bdi dir="ltr">{p.peer_ip}</bdi>, expires <RelTime iso={p.expires_at} long />. Go on only if that Mac shows this code:</span>
    <span class="code" dir="ltr" role="img" aria-label="Code {code}">{p.code.slice(0, 3)} {p.code.slice(3)}</span>
  </div>
  {#if host.can_manage}
    <fieldset disabled={busy}>
      <legend>What may it do here?</legend>
      <label class="right">
        <input type="checkbox" bind:checked={control} disabled={!canControl} />
        <span>Control this Mac
          <span class="about">{!canControl ? CANT_SHARE
            : `See the screen and use the mouse and keyboard, as you would.${host.control?.enabled ? '' : ' Works once you let your other Macs control this one, in Rooms.'}`}</span></span>
      </label>
      <label class="right">
        <input type="checkbox" bind:checked={commands} />
        <span>Run commands
          <span class="about">Builds and tests, each in a folder of its own.{host.enabled ? '' : ' Works once you let this Mac run work, in Settings → Remote computers.'}</span></span>
      </label>
    </fieldset>
    {#if busy && asked}<span class="about" use:announceShown={{ text: CONFIRM_HERE }}>{CONFIRM_HERE}</span>{/if}
    <div class="buttons">
      <button class="btn decision" disabled={busy} onclick={() => ondecide(null)}>Refuse</button>
      <button class="btn primary decision" disabled={busy || none} title={none ? 'First choose what it may do' : undefined}
        onclick={() => { asked = control; ondecide({ control, commands }); }}>The codes match, approve</button>
    </div>
  {:else}
    <span class="about">Approve or refuse it at this Mac.</span>
  {/if}
  {#if problem}<MacProblem {problem} {ondismiss} />{/if}
</div>

<style>
  .ask { display: flex; flex-direction: column; gap: var(--sp-5); padding: var(--sp-5); border-radius: var(--radius-m); background: var(--warning-soft); }
  .who { display: flex; flex-direction: column; gap: var(--sp-2); min-inline-size: 0; overflow-wrap: anywhere; }
  .lead { font-size: var(--fs-m); font-weight: 600; }
  .about { font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .code { font-family: var(--font-mono); font-size: var(--fs-hero); letter-spacing: 0.06em; }
  fieldset { display: flex; flex-direction: column; gap: var(--sp-4); margin: 0; padding: 0; border: 0; min-inline-size: 0; }
  legend { padding: 0; margin-block-end: var(--sp-4); font-size: var(--fs-s); font-weight: 600; }
  .right { display: flex; align-items: flex-start; gap: var(--sp-4); font-size: var(--fs-m); }
  .right input { flex: none; margin-block-start: 2px; }
  .right .about { display: block; }
  .buttons { display: flex; flex-wrap: wrap; gap: var(--sp-4); }
  @media (pointer: coarse) { .buttons .decision { min-block-size: var(--hit-min); } }
</style>
