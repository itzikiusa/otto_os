<script lang="ts">
  // Where a sign-in stands and the one thing that moves it on: approve on the
  // phone (with the number to enter), type the code, open the page, choose how
  // to sign in, allow a host, change the password. The same card in Settings,
  // in the sheet a "Sign in" button opens, and on a phone. Otto never answers
  // the second factor itself: this card says what the person has to do.
  import { signinsApi } from '../../api/signins';
  import type { Signin } from '../../api/types';
  import { announceShown } from '../../announce.svelte';
  import { confirmer } from '../../confirm.svelte';
  import { router } from '../../router.svelte';
  import { nextSteps, type SigninStep } from '../../signinModel';
  import { phoneDevice } from '../../stores/phoneDevice.svelte';
  import { signins } from '../../stores/signins.svelte';
  import Icon from '../Icon.svelte';
  import RelTime from '../RelTime.svelte';

  interface Props {
    signin: Signin;
    /** Show the page here instead of in the sheet. */
    onpage?: () => void;
    /** The page is on screen already. */
    pageOpen?: boolean;
  }
  let { signin: s, onpage, pageOpen = false }: Props = $props();

  void phoneDevice.ensure();
  let code = $state('');
  let provider = $state('');
  const busy = $derived(signins.busy.has(s.id));
  const uid = $props.id();

  // A paired phone may sign in and answer, not change what is stored.
  const OWNER_ONLY: SigninStep[] = ['choose_provider', 'allow_host', 'update_password', 'edit', 'browser_settings'];
  const steps = $derived(
    nextSteps(s).filter(
      (x) => !(phoneDevice.isPairedPhone && OWNER_ONLY.includes(x)) && !(x === 'open_page' && pageOpen),
    ),
  );
  const first = $derived(steps.find((x) => x !== 'cancel' && x !== 'code' && x !== 'choose_provider'));
  const two = $derived(s.state === 'waiting_2fa' ? s.two_factor : null);

  const LABEL: Record<SigninStep, string> = {
    code: 'Send code',
    open_page: 'Open the page',
    choose_provider: 'Continue',
    allow_host: 'Allow this host…',
    update_password: 'Update password…',
    edit: 'Edit sign-in…',
    browser_settings: 'Browser settings',
    sign_in: 'Sign in',
    cancel: 'Cancel',
  };
  const label = (step: SigninStep): string => (step === 'sign_in' && s.state === 'failed' ? 'Try again' : LABEL[step]);

  const headline = $derived.by(() => {
    if (two?.kind === 'number') return 'Enter this number on your phone';
    if (two?.kind === 'push') return 'Approve the request on your phone';
    if (two?.kind === 'code') return two.refused ? 'That code was not accepted' : 'Enter the code';
    if (s.state === 'signing_in') return 'Signing in…';
    if (s.state === 'needs_you') return s.message ?? 'Open the page to go on.';
    if (s.state === 'failed') return s.message ?? 'The sign-in failed.';
    if (s.state === 'signed_in') return 'Signed in';
    return s.renewing ? 'Renewing the session…' : (s.message ?? 'Not signed in yet.');
  });
  const detail = $derived.by(() => {
    if (two?.kind === 'number') return 'Your authenticator app asks for it.';
    if (two?.kind === 'push') return 'Your authenticator app shows it. Approve it only if it came just now.';
    if (two?.kind === 'code') return two.refused ? 'Enter a new one.' : 'From your authenticator app or a message. Otto types it once and keeps no copy.';
    if (s.state === 'signing_in') return 'Otto fills in the page. You only confirm the second factor.';
    return '';
  });
  const spoken = $derived(two?.kind === 'number' ? `${headline}: ${two.number ?? ''}` : headline);

  async function run(step: SigninStep): Promise<void> {
    if (step === 'cancel') await signins.cancel(s.id);
    else if (step === 'sign_in') await signins.start(s.id);
    else if (step === 'open_page') (onpage ?? (() => signins.open(s.id, { page: true })))();
    else if (step === 'edit' || step === 'update_password') signins.edit(s.id, step === 'edit' ? undefined : 'password');
    else if (step === 'browser_settings') {
      signins.close();
      router.go('settings/browser');
    } else if (step === 'allow_host') await allowHost();
    else if (step === 'choose_provider') await changeAndStart({ provider });
    else await sendCode();
  }

  async function changeAndStart(body: { provider?: string; hosts?: string[] }): Promise<void> {
    if (await signins.act(s.id, 'Couldn’t change the sign-in', () => signinsApi.update(s.id, body))) await signins.start(s.id);
  }

  async function allowHost(): Promise<void> {
    const host = s.at_host;
    if (!host) return;
    const ok = await confirmer.ask(
      'Otto will type your password there. Allow it only if this is the sign-in page of your organization.',
      { title: `Allow ${host}?`, confirmLabel: 'Allow and sign in', danger: true, detail: { label: 'Host', text: host, audience: `The password of ${s.credential?.username ?? 'this sign-in'} is sent to this host.` } },
    );
    if (ok) await changeAndStart({ hosts: [...new Set([...s.hosts, host])] });
  }

  const codeReady = $derived(/^[a-z0-9]{4,12}$/i.test(code.replace(/[\s-]/g, '')));
  async function sendCode(): Promise<void> {
    if (!codeReady || busy) return;
    const typed = code;
    code = '';
    await signins.act(s.id, 'Couldn’t send the code', () => signinsApi.code(s.id, typed));
  }
</script>

<div class="signin-card {s.state}" data-testid="signin-card" data-state={s.state}>
  {#key spoken}
    <div class="words" use:announceShown={{ text: spoken, assertive: s.state === 'waiting_2fa' }}>
      {#if two?.kind === 'number'}
        <p class="number" dir="ltr" data-testid="signin-number">{two.number ?? '—'}</p>
      {/if}
      <p class="headline" dir="auto">{headline}</p>
      {#if detail}<p class="detail">{detail}</p>{/if}
      {#if two && s.at_host}<p class="detail">Asked by <span class="mono" dir="ltr" data-testid="signin-host">{s.at_host}</span></p>{/if}
      {#if s.state === 'needs_you' && s.reason === 'host_not_allowed' && s.at_host}<p class="detail mono" dir="ltr" data-testid="signin-host">{s.at_host}</p>{/if}
      {#if s.error_code}<p class="detail mono" dir="ltr">{s.error_code}</p>{/if}
      {#if s.state === 'signed_in' && s.expires_at}<p class="detail">The session ends <RelTime iso={s.expires_at} long />. Otto renews it while it can.</p>{/if}
    </div>
  {/key}

  {#if steps.includes('code')}
    <form class="code" onsubmit={(e) => { e.preventDefault(); void sendCode(); }}>
      <label class="sr-only" for="{uid}-code">Code</label>
      <input
        id="{uid}-code"
        class="input mono code-input"
        dir="ltr"
        bind:value={code}
        autocomplete="one-time-code"
        inputmode="numeric"
        maxlength="14"
        placeholder="123 456"
        data-testid="signin-code"
      />
      <button type="submit" class="btn primary" disabled={!codeReady || busy}>{busy ? 'Sending…' : 'Send code'}</button>
    </form>
  {/if}

  {#if steps.includes('choose_provider')}
    <fieldset class="options">
      <legend>Sign in with</legend>
      {#each s.options as name, i (`${i}:${name}`)}
        <label><input type="radio" name="{uid}-provider" value={name} bind:group={provider} /> <span dir="auto">{name}</span></label>
      {/each}
    </fieldset>
  {/if}

  {#if steps.some((x) => x !== 'code')}
    <div class="actions">
      {#if steps.includes('choose_provider')}
        <button type="button" class="btn primary" disabled={!provider || busy} onclick={() => void run('choose_provider')}>{LABEL.choose_provider}</button>
      {/if}
      {#each steps.filter((x) => x !== 'code' && x !== 'choose_provider') as step (step)}
        <button
          type="button"
          class="btn"
          class:primary={step === first && !steps.includes('code') && !steps.includes('choose_provider') && s.state !== 'waiting_2fa'}
          class:ghost={step === 'cancel'}
          disabled={busy}
          onclick={() => void run(step)}
          data-testid="signin-{step}"
        >{#if step === 'open_page'}<Icon name="globe" size={13} />{/if}{label(step)}</button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .signin-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding: var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    min-inline-size: 0;
  }
  .signin-card.waiting_2fa,
  .signin-card.needs_you {
    background: var(--warning-soft);
    border-color: color-mix(in srgb, var(--warning) 40%, transparent);
  }
  .signin-card.failed {
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 35%, transparent);
  }
  .words {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .number {
    font-size: var(--fs-hero);
    font-weight: 600;
    line-height: 1.1;
    font-variant-numeric: tabular-nums;
  }
  .headline {
    font-size: var(--fs-m);
    font-weight: 500;
    line-height: 1.45;
  }
  .detail {
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .code {
    display: flex;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .code-input {
    inline-size: 12ch;
    flex: 0 1 180px;
    font-size: var(--fs-l);
  }
  .options {
    border: 0;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    font-size: var(--fs-m);
  }
  .options legend {
    padding: 0;
    margin-block-end: var(--sp-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .options label {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (pointer: coarse) {
    .options label {
      min-block-size: var(--hit-min);
    }
    .code-input {
      min-block-size: var(--hit-min);
    }
  }
</style>
