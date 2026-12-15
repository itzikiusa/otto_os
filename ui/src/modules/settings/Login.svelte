<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ApiError, daemonOrigin } from '../../lib/api/client';

  let { onremote }: { onremote?: (event: MouseEvent) => void } = $props();

  let username = $state('');
  let password = $state('');
  let error = $state('');
  let busy = $state(false);

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (busy) return;
    busy = true;
    error = '';
    try {
      await auth.login(username, password);
    } catch (err) {
      // Only a network failure is "unreachable": a 429 / 403 is the daemon
      // answering, and saying so tells the person what to do next.
      error = !(err instanceof ApiError)
        ? 'Couldn’t sign in — daemon unreachable?'
        : err.status === 401
          ? 'Wrong username or password.'
          : err.status === 429
            ? 'Too many sign-in attempts. Wait a minute, then try again.'
            : err.status === 403
              ? 'This account can’t sign in here (disabled, or not allowed from this address).'
              : `Couldn’t sign in (${err.status}). ${err.message}`;
    } finally {
      busy = false;
    }
  }
</script>

<div class="login-wrap">
  <form class="login-card card" onsubmit={submit}>
    <div class="login-mark">Otto</div>
    <p class="login-sub">Sign in to <bdi dir="ltr">{daemonOrigin()}</bdi></p>

    <div class="field">
      <label for="login-user">Username</label>
      <input dir="auto" id="login-user" class="input" bind:value={username} autocomplete="username" />
    </div>
    <div class="field">
      <label for="login-pass">Password</label>
      <input
        id="login-pass"
        class="input"
        type="password"
        bind:value={password}
        autocomplete="current-password"
      />
    </div>

    {#if error}<div class="login-error" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}

    <button class="btn primary login-btn" type="submit" disabled={busy || !username || !password}>
      {busy ? 'Signing in…' : 'Sign In'}
    </button>
    {#if onremote}<button class="btn login-btn" type="button" disabled={busy} onclick={onremote}>Connect to another Otto…</button>{/if}
  </form>
</div>

<style>
  .login-wrap {
    height: 100%;
    display: grid;
    place-items: center;
    background: var(--bg);
    overflow-y: auto;
  }
  .login-card {
    width: 320px;
    max-width: calc(100vw - 32px);
    padding: 28px 24px 24px;
    display: flex;
    flex-direction: column;
  }
  .login-mark {
    font-size: var(--fs-hero);
    font-weight: 600;
    letter-spacing: -0.01em;
    text-align: center;
  }
  .login-sub {
    overflow-wrap: anywhere;
    margin: 4px 0 20px;
    text-align: center;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .login-error {
    margin-bottom: 10px;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .login-btn {
    margin-top: 4px;
  }
</style>
