<script lang="ts">
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  // First-run wizard: welcome → root password → first workspace → tools → done.
  import FirstGoal from '../../lib/firstRun/FirstGoal.svelte';
  import Rehearsal from '../../lib/firstRun/Rehearsal.svelte';
  import ExitCounts from '../../lib/firstRun/ExitCounts.svelte';
  import ControlHelp from '../../lib/firstRun/ControlHelp.svelte';
  import { SETUP_GOAL_KEY, LEARNING_KEY, isGoal, recordExit, type Goal } from '../../lib/firstRun/starter';
  import { router } from '../../lib/router.svelte';
  import { tick } from 'svelte';
  import { api, setToken, ApiError } from '../../lib/api/client';
  import type { LoginResp, Workspace } from '../../lib/api/types';
  import { auth, ONBOARDING_RESUME_KEY } from '../../lib/stores/auth.svelte';
  import { lsGet, lsSet, ssGet, ssSet, ssRemove } from '../../lib/storage';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { isAgentCliTool } from '../../lib/providerRegistry';
  import type { FsBrowse } from '../../lib/api/types';

  // A reload after the root account exists resumes here (auth boot reads the
  // tab's saved step); the account is signed in already, so Finish skips it.
  const resumed = auth.onboardingResumeStep !== null;
  const previous = resumed ? ssGet(SETUP_GOAL_KEY) : null;
  let goal = $state<Goal | ''>(isGoal(previous) ? previous : '');
  let completed = false;
  function recordIncomplete() {
    if (completed) return;
    const counts = recordExit(lsGet(LEARNING_KEY), step);
    if (counts) lsSet(LEARNING_KEY, counts);
  }
  let step = $state(auth.onboardingResumeStep ?? 0);
  $effect(() => {
    if (step >= 2 && (rootLogin || resumed)) ssSet(ONBOARDING_RESUME_KEY, String(step));
  });
  let card = $state<HTMLElement | null>(null);
  $effect(() => {
    const currentStep = step;
    void tick().then(() => {
      if (step === currentStep) card?.querySelector<HTMLElement>('h1')?.focus();
    });
  });
  let password = $state('');
  let password2 = $state('');
  let displayName = $state('');
  let wsName = $state('');
  let wsPath = $state('');
  let skipWorkspace = $state(false);
  let busy = $state(false);
  let error = $state('');
  // Root creation is irreversible; retain its result if optional workspace
  // setup fails so Retry cannot attempt to create the account again.
  let rootLogin = $state<LoginResp | null>(null);

  /** Length in code points — the daemon counts `chars()`, so an emoji is one
   *  character here too (UTF-16 `length` counted it as two and enabled the
   *  button for a password the server then refused). */
  const pwLen = $derived([...password].length);
  const strength = $derived.by(() => {
    let score = 0;
    if (pwLen >= 10) score++;
    if (pwLen >= 14) score++;
    if (/[A-Z]/.test(password) && /[a-z]/.test(password)) score++;
    if (/\d/.test(password)) score++;
    if (/[^A-Za-z0-9]/.test(password)) score++;
    return score; // 0..5
  });
  const strengthLabel = $derived(
    ['too short', 'weak', 'fair', 'good', 'strong', 'excellent'][strength] ?? 'weak',
  );
  const pwValid = $derived(pwLen >= 10 && password === password2);

  // ClickHouse powers usage tracking; surface whether it's already present so
  // the user knows what to expect (install happens from the Usage dashboard
  // after setup, since it needs an authenticated session).
  const clickhouse = $derived(auth.meta?.tools?.find((t) => t.name === 'clickhouse'));

  // Detected agent CLIs (every known family — a Muse-only machine has one).
  // Otto can't run an agent session without one, so the tool-check step calls
  // this out specifically — the first-run coach on the Agents page then walks
  // the user to a launched agent.
  const agentTools = $derived((auth.meta?.tools ?? []).filter((t) => isAgentCliTool(t.name)));
  const hasAgentCli = $derived(agentTools.some((t) => t.found));

  /** Create the root account (once) and authenticate with it. Runs when the
   *  password step is confirmed, so the workspace step can browse and check
   *  folders on the daemon (`/fs/browse` needs a signed-in user). */
  async function ensureRoot(): Promise<LoginResp> {
    if (!rootLogin) {
      try {
        rootLogin = await api.post<LoginResp>('/onboarding/root', {
          password,
          display_name: displayName.trim() === '' ? null : displayName.trim(),
        });
      } catch (e) {
        // The account may exist even if its response was lost. Authenticate
        // with the just-entered credentials; never replace an existing root.
        if (e instanceof ApiError && e.status !== 409 && e.status < 500) throw e;
        try {
          rootLogin = await api.post<LoginResp>('/auth/login', { username: 'root', password });
        } catch {
          // A 409 whose credentials don't sign in means another root already
          // exists (set up elsewhere): retrying here can never succeed, so the
          // step offers the sign-in screen instead of an "already onboarded" loop.
          if (e instanceof ApiError && e.status === 409) rootTaken = true;
          throw e;
        }
      }
    }
    setToken(rootLogin.token);
    return rootLogin;
  }

  /** A raw fetch failure ("Load failed" / "Failed to fetch") means the daemon
   *  isn't answering — say that, not the browser's words. */
  function failureText(e: unknown): string {
    if (!(e instanceof ApiError)) return 'Otto’s background service isn’t responding — it may still be starting. Try again in a moment.';
    return e.message;
  }

  let pwError = $state('');
  let rootTaken = $state(false);
  async function confirmPassword(): Promise<void> {
    if (busy || !pwValid) return;
    busy = true;
    pwError = '';
    rootTaken = false;
    try {
      await ensureRoot();
      // Anonymous metadata omits provider details. Refresh after sign-in so
      // the optional tool check reflects this machine.
      void auth.refreshMeta();
      step = 2;
    } catch (e) {
      pwError = rootTaken
        ? 'A root account already exists on this Otto daemon. Sign in with its password instead.'
        : `Couldn’t create the account: ${failureText(e)}`;
    } finally {
      busy = false;
    }
  }

  // Workspace folder: picked from the daemon's file system, and checked
  // before moving on — a typo used to surface only as a failed "Finish".
  let browsing = $state(false);
  let pathError = $state('');
  let checkingPath = $state(false);
  async function confirmWorkspace(): Promise<void> {
    if (checkingPath) return;
    checkingPath = true;
    pathError = '';
    const pendingPath = wsPath.trim();
    try {
      const view = await api.get<FsBrowse>(`/fs/browse?path=${encodeURIComponent(pendingPath)}`);
      if (step !== 2 || pendingPath !== wsPath.trim()) return;
      wsPath = view.path;
      skipWorkspace = false;
      step = 3;
    } catch (e) {
      if (step !== 2 || pendingPath !== wsPath.trim()) return;
      pathError = `Otto can’t open that folder: ${loadErrorText(e)}. Check the path, or choose it with Browse.`;
    } finally {
      checkingPath = false;
    }
  }

  async function finish(): Promise<void> {
    if (busy) return;
    busy = true;
    error = '';
    let login: LoginResp | null = null;
    try {
      // Resumed after a reload: the account exists and this tab is signed in.
      if (!resumed || rootLogin) login = await ensureRoot();
    } catch (e) {
      error = failureText(e);
      busy = false;
      return;
    }
    // The workspace is OPTIONAL: a failure here must not block Finish (it
    // used to keep failing, with the error on the tool-check step). Finish
    // anyway and say how to recover — the Agents first-run coach creates one.
    let wsFailed: unknown = null;
    if (!skipWorkspace && wsName.trim() !== '' && wsPath.trim() !== '') {
      try {
        await api.post<Workspace>('/workspaces', { name: wsName.trim(), root_path: wsPath.trim() });
      } catch (e) {
        wsFailed = e;
      }
    }
    try {
      ssRemove(ONBOARDING_RESUME_KEY);
      auth.onboardingResumeStep = null;
      if (auth.meta) auth.meta.needs_onboarding = false;
      if (login) await auth.acceptLogin(login);
      else await auth.boot();
      completed = true;
      if (goal) router.go('walkthroughs/getting-started');
      else ssRemove(SETUP_GOAL_KEY);
    } catch (e) {
      error = failureText(e);
      busy = false;
      return;
    }
    if (wsFailed) {
      toasts.error('Setup finished, but the workspace wasn’t created', `${failureText(wsFailed)} — create it from the Agents page.`);
    }
    busy = false;
  }

  // a11y-6-01: announce at the state edge — a status element inserted
  // together with its text is not read by VoiceOver/WebKit.
  $effect(() => { if (rootLogin) announce('Root account created.'); });
</script>

<svelte:window onpagehide={recordIncomplete} />

<div class="ob-wrap">
  <div class="ob-card card" bind:this={card}>
    <div class="ob-progress" role="img" aria-label={`Setup step ${step + 1} of 5`}>
      {#each Array(5) as _, i (i)}
        <span class="ob-dot" class:done={i <= step}></span>
      {/each}
    </div>

    {#if step === 0}
      <div class="ob-body">
        <div class="ob-mark">Otto</div>
        <h1 tabindex="-1">Welcome to Otto</h1>
        <p>
          Choose a first task or explore Otto at your own pace. You can add agents and integrations later.
        </p>
        <FirstGoal {goal} optional onchange={v => (goal = v)} />
        <div class="ob-actions">
          <button class="btn primary" onclick={() => { ssSet(SETUP_GOAL_KEY, goal); step = 1; }}>Get started</button>
        </div>
        <details class="practice"><summary>Try a sample without an account</summary><Rehearsal /></details>
        <ExitCounts />
      </div>
    {:else if step === 1}
      <div class="ob-body">
        <h1 tabindex="-1">Set the root password</h1>
        <p>The root account manages users, workspaces, and daemon settings.</p>
        <!-- A real form: Enter in any field submits (it did nothing before). -->
        <form
          class="ob-form"
          onsubmit={(e) => {
            e.preventDefault();
            if (pwValid && !busy && !rootTaken) void confirmPassword();
          }}
        >

        <div class="field">
          <label for="ob-name">Display name <span class="dim">(optional)</span></label>
          <input dir="auto" id="ob-name" class="input" bind:value={displayName} placeholder="Root" />
        </div>
        <div class="field">
          <label for="ob-pass">Password</label>
          <input id="ob-pass" aria-describedby="ob-strength" class="input" type="password" bind:value={password} autocomplete="new-password" />
          <div class="strength">
            <div class="strength-bar">
              <div
                class="strength-fill s{strength}"
                style="width: {Math.min(100, strength * 20)}%"
              ></div>
            </div>
            <span id="ob-strength" class="hint">
              {pwLen < 10 ? `At least 10 characters (${pwLen}/10)` : strengthLabel}
            </span>
          </div>
        </div>
        <div class="field">
          <label for="ob-pass2">Confirm password</label>
          <input id="ob-pass2" aria-describedby="ob-mismatch" aria-invalid={password2.length > 0 && password !== password2} class="input" type="password" bind:value={password2} autocomplete="new-password" />
          <span id="ob-mismatch" class="hint err" role="status">{password2.length > 0 && password !== password2 ? "Passwords don’t match" : ''}</span>
        </div>

        {#if pwError}<div class="hint err" use:announceShown={{ text: pwError, assertive: true }}>{pwError}</div>
          <ControlHelp label="the password" control="ob-pass" text="Use at least 10 characters and enter the same password twice. If the account already exists, go to sign in and use the original password." />
        {/if}

        <div class="ob-actions">
          <button type="button" class="btn" disabled={busy} onclick={() => (step = 0)}>Back</button>
          {#if rootTaken}
            <button type="button" class="btn primary" onclick={() => void auth.boot()}>Go to sign in</button>
          {:else}
            <button type="submit" class="btn primary" disabled={!pwValid || busy}>
              {busy ? 'Creating the account…' : pwError ? 'Try again' : 'Create account'}<!-- ui-guards: allow — resubmits the form, not a failed load -->
            </button>
          {/if}
        </div>
        </form>
      </div>
    {:else if step === 2}
      <div class="ob-body">
        <h1 tabindex="-1">Create your first workspace</h1>
        {#if rootLogin || resumed}<p class="ob-done"><Icon name="check" size={12} /> Root account created.</p>{/if}
        <p>Choose a project folder on the Mac running Otto. You become its administrator. This creates no invitations. Members you add later may see shared repositories, sessions and workspace context according to their access. Choose a project folder rather than your home directory.</p>
        <form
          class="ob-form"
          onsubmit={(e) => {
            e.preventDefault();
            if (wsName.trim() !== '' && wsPath.trim() !== '' && !checkingPath) void confirmWorkspace();
          }}
        >

        <div class="field">
          <label for="ob-wsname">Name</label>
          <input dir="auto" id="ob-wsname" class="input" bind:value={wsName} placeholder="my-project" />
        </div>
        <div class="field">
          <label for="ob-wspath">Directory</label>
          <div class="ob-path-row">
            <input
              id="ob-wspath"
              dir="ltr"
              class="input mono ob-path-input"
              bind:value={wsPath}
              oninput={() => (pathError = '')}
              placeholder="/Users/you/code/my-project"
              spellcheck="false"
              aria-invalid={pathError !== ''}
              aria-describedby="ob-path-err"
            />
            <button type="button" class="btn" onclick={() => (browsing = true)}>Browse…</button>
          </div>
          <span id="ob-path-err" class="hint err" role="status">{pathError}</span>
          {#if pathError}
            <ControlHelp label="the directory" control="ob-wspath" text="Browse on the Mac running Otto. Select a folder that exists and is readable by the account running the background service. Use Skip to add it later." />
          {/if}
        </div>

        <div class="ob-actions">
          <!-- The root account exists from here on: going back to its password
               step could only suggest editing a password that is already set. -->
          {#if !rootLogin && !resumed}<button type="button" class="btn" onclick={() => (step = 1)}>Back</button>{/if}
          <button type="button" class="btn ghost" onclick={() => { skipWorkspace = true; step = 3; }}>Skip</button>
          <button
            type="submit"
            class="btn primary"
            disabled={wsName.trim() === '' || wsPath.trim() === '' || checkingPath}
          >
            {checkingPath ? 'Checking…' : 'Continue'}
          </button>
        </div>
        </form>
      </div>
    {:else if step === 3}
      <div class="ob-body">
        <h1 tabindex="-1">Usage tracking</h1>
        {#if error}<div class="hint err" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}
        <p>
          Otto can keep token counts, cost estimates and system metrics in local
          <strong>ClickHouse</strong>. The root account can see activity across users.
          Review retention in Usage. Continuing installs nothing.
        </p>

        <details class="practice">
          <summary>What optional diagnostics collect</summary>
          <p>Turning on application telemetry in Usage → Diagnostics downloads a collector from GitHub. Timings stay in local ClickHouse. Traces exclude prompts, file contents, request bodies and credentials. This is separate from usage tracking.</p>
        </details>
        <div class="tools">
          <div class="tool-row">
            <span class="tool-status" class:ok={clickhouse?.found}>
              {#if clickhouse?.found}<Icon name="check" size={12} />{:else}<Icon name="x" size={12} />{/if}
            </span>
            <span class="mono">clickhouse</span>
            <span class="grow"></span>
            <span class="dim">{clickhouse?.found ? (clickhouse.version ?? 'found') : 'not installed'}</span>
          </div>
        </div>
        <p class="hint-line">
          {#if clickhouse?.found}
            Detected — usage tracking will turn on automatically.
          {:else}
            You can install it later from <strong>Usage → Install ClickHouse</strong>.
          {/if}
        </p>

        <div class="ob-actions">
          <button type="button" class="btn" disabled={busy} onclick={() => (step = 2)}>Back</button>
          <button class="btn primary" disabled={busy} onclick={() => (step = 4)}>Continue</button>
          <button class="btn ghost" disabled={busy} onclick={finish}>Finish without tool check</button>
        </div>
      </div>
    {:else}
      <div class="ob-body">
        <h1 tabindex="-1">Tool check</h1>
        <p>Otto spawns these CLIs on your behalf. Missing tools can be installed later.</p>

        <div class="tools">
          {#each auth.meta?.tools ?? [] as t (t.name)}
            <div class="tool-row">
              <span class="tool-status" class:ok={t.found}>
                {#if t.found}<Icon name="check" size={12} />{:else}<Icon name="x" size={12} />{/if}
              </span>
              <span class="mono">{t.name}</span>
              <span class="grow"></span>
              <span class="dim">{t.found ? (t.version ?? 'found') : 'not found'}</span>
            </div>
          {:else}
            <div class="dim">Tool detection unavailable.</div>
          {/each}
        </div>

        <p class="hint-line">
          {#if goal === 'question'}
            A local Git check works without signing in to an agent. You can add the repository after setup.
          {:else if hasAgentCli}
            Otto found an agent CLI. Check its sign-in before starting work.
          {:else}
            No coding-agent CLI yet. Install one
            (<span class="mono">npm i -g @anthropic-ai/claude-code</span>) — Otto will guide the
            rest from the Agents page.
          {/if}
        </p>

        {#if error}<div class="hint err" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}

        <div class="ob-actions">
          <button type="button" class="btn" disabled={busy} onclick={() => (step = 3)}>Back</button>
          <button class="btn primary" disabled={busy} onclick={finish}>
            {busy ? 'Setting up…' : 'Finish setup'}
          </button>
        </div>
      </div>
    {/if}
  </div>
</div>

{#if browsing}
  <FolderPicker
    title="Choose the workspace folder"
    start={wsPath.trim()}
    onpick={(path) => {
      wsPath = path;
      pathError = '';
      if (wsName.trim() === '') wsName = path.split('/').filter(Boolean).pop() ?? '';
      browsing = false;
    }}
    onclose={() => (browsing = false)}
  />
{/if}

<style>
  .practice { margin-block: 14px; line-height: 1.5; font-size: var(--fs-s); }
  .practice summary { cursor: pointer; }
  .ob-path-row {
    display: flex;
    gap: 6px;
  }
  .ob-path-input {
    flex: 1;
    min-width: 0;
  }
  .ob-wrap {
    height: 100%;
    display: grid;
    place-items: safe center;
    overflow-y: auto;
    padding-block: 16px;
    background: var(--bg);
  }
  .ob-card {
    width: 440px;
    max-width: calc(100vw - 32px);
    padding: 22px 28px 28px;
  }
  .ob-progress {
    display: flex;
    gap: 6px;
    justify-content: center;
    margin-bottom: 16px;
  }
  .ob-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--surface-2);
    border: 1px solid var(--border);
    transition: background var(--dur-enter) ease-out;
  }
  .ob-dot.done {
    background: var(--accent-text);
    border-color: transparent;
  }
  .ob-mark {
    font-size: var(--fs-hero);
    font-weight: 600;
    letter-spacing: -0.01em;
    text-align: center;
    margin-bottom: 4px;
    background: linear-gradient(120deg, var(--accent), color-mix(in srgb, var(--accent) 50%, var(--text)));
    -webkit-background-clip: text;
    background-clip: text;
    color: transparent;
  }
  h1 {
    font-size: var(--fs-xl);
    margin: 0 0 4px;
    text-align: center;
  }
  .ob-body > p {
    margin: 0 0 18px;
    font-size: var(--fs-m);
    color: var(--text-dim);
    text-align: center;
    line-height: 1.55;
  }
  .ob-actions {
    flex-wrap: wrap;
    display: flex;
    justify-content: center;
    gap: 8px;
    margin-top: 18px;
  }
  .strength {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .strength-bar {
    flex: 1;
    height: 4px;
    border-radius: 2px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .strength-fill {
    height: 100%;
    border-radius: 2px;
    background: var(--status-exited);
    transition: background var(--dur-enter) ease-out;
  }
  .strength-fill.s2 {
    background: var(--status-warn);
  }
  .strength-fill.s3 {
    background: var(--status-warn);
  }
  .strength-fill.s4,
  .strength-fill.s5 {
    background: var(--status-working);
  }
  .hint.err {
    color: var(--danger);
  }
  .ob-done {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
  }
  .ob-done :global(svg) {
    color: var(--success);
  }
  .hint-line {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: center;
    margin: 10px 0 0;
    line-height: 1.5;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .tools {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-bottom: 8px;
  }
  .tool-row {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 30px;
    padding: 4px 10px;
    border-radius: var(--radius-s);
  }
  .tool-row > .dim {
    min-width: 0;
    overflow-wrap: anywhere;
    text-align: end;
  }
  .tool-row > .mono {
    flex-shrink: 0;
    direction: ltr;
    unicode-bidi: isolate;
  }
  .tool-row:nth-child(odd) {
    background: var(--surface-2);
  }
  .tool-status {
    display: grid;
    place-items: center;
    width: 18px;
    height: 18px;
    flex-shrink: 0;
    border-radius: 50%;
    background: color-mix(in srgb, var(--status-exited) 18%, transparent);
    color: var(--danger);
  }
  .tool-status.ok {
    background: color-mix(in srgb, var(--status-working) 18%, transparent);
    color: var(--success);
  }
  .ob-form {
    display: contents;
  }
</style>
