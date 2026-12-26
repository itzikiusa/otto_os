<script lang="ts">
  // The CI page's connections dialog for its Jenkins provider (../providers.ts;
  // design jenkins-devops.md §4 "Layer 4"): list, add,
  // edit, remove and test Jenkins controllers. The API token goes straight to
  // the daemon (Keychain) and is never shown again; Test reports the version,
  // the user Jenkins authenticated and what that user may do. A failed test
  // shows inline with Retry. Admins manage; everyone with View may test.
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import SigninPicker from '../../../lib/components/signin/SigninPicker.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { radioKey } from '../../../lib/radioKey';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toastError } from '../../../lib/toastError';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import { JENKINS_DEFAULT_VERSION_PATTERN, type Environment, type JenkinsController, type JenkinsProof, type JenkinsTestResp } from '../../../lib/api/types';

  interface Props {
    /** The CI page's Jenkins connections (providers.ts list). */
    connections: JenkinsController[];
    /** Open straight on the Add form. */
    startAdding?: boolean;
    editId?: string;
    onchange: () => void;
    onclose: () => void;
  }
  let { connections: controllers, startAdding = false, editId, onchange, onclose }: Props = $props();

  const ENVS: Environment[] = ['dev', 'staging', 'prod'];
  const canAdmin = $derived(auth.can('ci', 'admin'));

  // null = the list; 'new' = add form; a controller = edit form.
  let editing = $state.raw<JenkinsController | 'new' | null>(null);
  let name = $state('');
  let url = $state('');
  let username = $state('');
  let token = $state('');
  let env = $state<Environment>('dev');
  let allowPrivate = $state(false);
  let versionPattern = $state('');
  let prodPattern = $state('prod');
  let picker = $state<ReturnType<typeof SigninPicker> | null>(null);
  let signinProblem = $state('');
  let busy = $state(false);
  let error = $state('');

  const testRev = new Map<string, number>();
  let tests = $state.raw<Record<string, JenkinsTestResp | 'running'>>({});

  function openForm(c: JenkinsController | 'new'): void {
    editing = c;
    error = '';
    token = '';
    name = c === 'new' ? '' : c.name;
    url = c === 'new' ? '' : c.url;
    username = c === 'new' ? '' : c.username;
    env = c === 'new' ? 'dev' : c.environment;
    allowPrivate = c === 'new' ? false : c.allow_private;
    versionPattern = c === 'new' ? '' : (c.version_pattern ?? '');
    prodPattern = c === 'new' ? 'prod' : (c.prod_pattern ?? 'prod');
  }
  untrack(() => {
    if (!canAdmin) return;
    const target = controllers.find(c => c.id === editId);
    if (target) openForm(target);
    else if (startAdding) openForm('new');
  });

  /** A loopback / LAN host needs the private-address opt-in: suggest it. */
  const looksPrivate = $derived(
    /^https?:\/\/(localhost|127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|\[::1\])/i.test(url.trim()),
  );
  const originOf = (u: string): string | null => {
    try {
      return new URL(u.trim()).origin;
    } catch {
      return null;
    }
  };
  /** A stored token is sent only to the address it was saved for: a new one needs it pasted again. */
  const needsToken = $derived(
    editing !== null && editing !== 'new' && token.trim() === '' && originOf(url) !== null && originOf(url) !== originOf(editing.url),
  );
  const canSave = $derived(
    !busy && name.trim() !== '' && url.trim() !== '' && username.trim() !== '' && (editing !== 'new' || token.trim() !== '') && !needsToken && !signinProblem,
  );

  async function test(c: JenkinsController): Promise<void> {
    const rev = (testRev.get(c.id) ?? 0) + 1;
    testRev.set(c.id, rev);
    tests = { ...tests, [c.id]: 'running' };
    try {
      // Await first: `{ ...tests, [id]: await … }` would spread a snapshot
      // taken before the await and drop the other rows' concurrent results.
      const r = await jenkinsApi.testController(c.id);
      if (rev === testRev.get(c.id)) tests = { ...tests, [c.id]: r };
    } catch (e) {
      if (rev !== testRev.get(c.id)) return;
      tests = {
        ...tests,
        [c.id]: { ok: false, latency_ms: 0, message: loadErrorText(e), permissions: { read: 'unknown', build: 'unknown', replay: 'unknown', administer: 'unknown' }, plugins: { graph_view: 'unknown', stage_view: 'unknown' } },
      };
    }
  }

  async function save(): Promise<void> {
    if (busy) return;
    busy = true;
    error = '';
    try {
      const body = {
        name: name.trim(),
        url: url.trim(),
        username: username.trim(),
        environment: env,
        allow_private: allowPrivate,
        version_pattern: versionPattern.trim(),
        prod_pattern: prodPattern.trim(),
        ...(token.trim() ? { token: token.trim() } : {}),
      };
      const saved =
        editing === 'new'
          ? await jenkinsApi.createController({ ...body, token: token.trim() })
          : await jenkinsApi.updateController((editing as JenkinsController).id, body);
      // The controller is stored either way; a sign-in that isn't says so on its own.
      await picker?.save(saved.id).catch((e: unknown) => toastError('Couldn’t set the sign-in', e));
      toasts.success(editing === 'new' ? 'Controller added' : 'Controller saved', saved.name);
      editing = null;
      token = '';
      onchange();
      void test(saved);
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  const removingIds = new Set<string>();
  async function remove(c: JenkinsController): Promise<void> {
    if (removingIds.has(c.id)) return;
    removingIds.add(c.id);
    try {
      const ok = await confirmer.ask(
        `Remove “${c.name}”? Otto forgets the controller and deletes its API token from the Keychain. Nothing changes in Jenkins.`,
        { title: 'Remove controller', confirmLabel: 'Remove', danger: true },
      );
      if (!ok) return;
      await jenkinsApi.deleteController(c.id);
      toasts.success('Controller removed', c.name);
      onchange();
    } catch (e) {
      toasts.error('Couldn’t remove the controller', loadErrorText(e));
    } finally {
      removingIds.delete(c.id);
    }
  }

  const PERMS: [keyof JenkinsTestResp['permissions'], string][] = [
    ['read', 'Read'],
    ['build', 'Build'],
    ['replay', 'Replay'],
    ['administer', 'Administer'],
  ];
  const proofLabel = (p: JenkinsProof): string => (p === 'yes' ? 'yes' : p === 'no' ? 'no' : 'not proven');
</script>

<Modal title={editing === null ? 'CI connections' : editing === 'new' ? 'Add connection' : 'Edit connection'} width={600} {onclose}>
  <div class="jc" data-testid="jenkins-controllers">
    {#if editing === null}
      {#if controllers.length === 0}
        <EmptyState
          icon="pipeline"
          title="No CI connection yet"
          body="Add a Jenkins controller with a user and an API token."
          actionLabel={canAdmin ? 'Add connection' : undefined}
          onaction={canAdmin ? () => openForm('new') : undefined}
        />
      {:else}
        <ul class="list" aria-label="Connections">
          {#each controllers as c (c.id)}
            {@const t = tests[c.id]}
            <li class="jc-row" data-testid="jenkins-controller-row">
              <div class="head">
                <span class="name">{c.name}</span>
                <EnvBadge env={c.environment} />
                <span class="spacer"></span>
                <button type="button" class="btn" disabled={t === 'running'} onclick={() => void test(c)}>{t === 'running' ? 'Testing…' : 'Test'}</button>
                {#if canAdmin}
                  <button type="button" class="btn ghost icon" aria-label="Edit {c.name}" title="Edit" onclick={() => openForm(c)}><Icon name="edit" size={13} /></button>
                  <button type="button" class="btn ghost icon" aria-label="Remove {c.name}" title="Remove" onclick={() => void remove(c)}><Icon name="trash" size={13} /></button>
                {/if}
              </div>
              <div class="meta mono" dir="ltr">{c.username} · {c.url}</div>
              {#if t && t !== 'running' && !t.ok}
                <div data-testid="jenkins-test-result">
                  <LoadState variant="compact" what="the connection test" errorTitle="Connection test failed" error={t.message} empty onretry={() => void test(c)}>
                    {#snippet errorActions()}{#if t.problem === 'gated' && canAdmin}<button type="button" class="btn small" onclick={() => openForm(c)}>Choose a sign-in…</button>{/if}{/snippet}
                  </LoadState>
                </div>
              {:else if t && t !== 'running'}
                <div class="result" data-testid="jenkins-test-result" use:announceShown={{ text: t.message }}>
                  <p class="msg">{t.message}</p>
                    <dl class="facts">
                      <dt>Version</dt><dd>{t.version ?? 'hidden'}</dd>
                      <dt>Signed in as</dt><dd>{t.user?.full_name || t.user?.id || c.username}</dd>
                      {#each PERMS as [k, label] (k)}
                        <dt>{label}</dt><dd class="proof {t.permissions[k]}">{proofLabel(t.permissions[k])}</dd>
                      {/each}
                      <dt>Graph View</dt><dd class="proof {t.plugins.graph_view}">{proofLabel(t.plugins.graph_view)}</dd>
                      <dt>Stage View</dt><dd class="proof {t.plugins.stage_view}">{proofLabel(t.plugins.stage_view)}</dd>
                    </dl>
                    {#if t.probe_job}<p class="hint">Build and Replay were checked on {t.probe_job}.</p>{/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    {:else}
      <div class="field">
        <span class="field-label">Provider</span>
        <span class="provider" data-testid="ci-provider">Jenkins</span>
      </div>
      <p class="hint" data-testid="jenkins-shared-note">Everyone with CI access in this Otto can use this controller with this token: View can read, Edit can build.</p>
      <div class="field">
        <label for="jc-name">Name</label>
        <input id="jc-name" class="input" dir="auto" bind:value={name} placeholder="ci-prod" />
      </div>
      <div class="field">
        <label for="jc-url">URL</label>
        <input id="jc-url" class="input mono" dir="ltr" bind:value={url} placeholder="https://ci.example.com/" autocapitalize="off" spellcheck={false} />
      </div>
      <div class="field">
        <label for="jc-user">Username</label>
        <input id="jc-user" class="input mono" dir="ltr" bind:value={username} autocapitalize="off" autocomplete="off" spellcheck={false} />
        <span class="hint">A dedicated Jenkins user with only Overall/Read, Job/Read, Job/Build and, if you want Replay, Run/Replay.</span>
      </div>
      <div class="field">
        <label for="jc-token">API token</label>
        <input
          id="jc-token"
          class="input mono"
          dir="ltr"
          type="password"
          autocomplete="off"
          bind:value={token}
          placeholder={editing === 'new' || needsToken ? 'Jenkins → your name → Security → API Token' : 'Leave empty to keep the stored token'}
        />
        {#if needsToken}
          <span class="hint danger" data-testid="jenkins-token-again">The address changed: paste the API token again. Otto sends a stored token only to the address it was saved for.</span>
        {:else}
          <span class="hint">Kept in the macOS Keychain; Otto never shows it again.</span>
        {/if}
      </div>
      {#key editing}
        <SigninPicker bind:this={picker} bind:problem={signinProblem} kind="jenkins" consumerId={editing === 'new' ? null : editing.id} {url} disabled={busy} />
      {/key}
      <div class="field">
        <span class="field-label" id="jc-env-label">Environment</span>
        <div class="env-row" role="radiogroup" aria-labelledby="jc-env-label">
          {#each ENVS as e (e)}
            <button type="button" class="env-chip" class:selected={env === e} class:prod={e === 'prod'} role="radio" aria-checked={env === e} tabindex={env === e ? 0 : -1} onkeydown={radioKey} onclick={() => (env = e)}>{e}</button>
          {/each}
        </div>
        {#if env === 'prod'}<span class="hint danger">Production controllers get the red treatment, and Build, Abort and Replay ask you to type the job name.</span>{/if}
      </div>
      <div class="field">
        <label for="jc-version">Version pattern</label>
        <input id="jc-version" class="input mono" dir="ltr" bind:value={versionPattern} placeholder={JENKINS_DEFAULT_VERSION_PATTERN} autocapitalize="off" autocomplete="off" spellcheck={false} />
        <span class="hint">Optional. The regex that reads a build’s version (its <code>version</code> group) from the name, description or parameters; empty uses the default.</span>
      </div>
      <div class="field">
        <label for="jc-prod-pattern">Production input steps</label>
        <input id="jc-prod-pattern" class="input mono" dir="ltr" autocomplete="off" spellcheck="false" bind:value={prodPattern} placeholder="prod" />
        <span class="hint">Words, comma-separated: an approval whose message or stage contains one asks for the job name. Empty = only on a production controller.</span>
      </div>
      <label class="check">
        <input type="checkbox" bind:checked={allowPrivate} />
        <span>Allow a private or local address{#if looksPrivate && !allowPrivate}<span class="hint">{' '}— this URL needs it</span>{/if}</span>
      </label>
      {#if error}<div class="err" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}
    {/if}
  </div>

  {#snippet footer()}
    {#if editing === null}
      <span class="spacer"></span>
      <button type="button" class="btn" onclick={onclose}>Done</button>
      {#if canAdmin && controllers.length > 0}
        <button type="button" class="btn primary" onclick={() => openForm('new')}>Add connection</button>
      {/if}
    {:else}
      <button type="button" class="btn ghost" disabled={busy} onclick={() => (editing = null)}>Back</button>
      <span class="spacer"></span>
      <button type="button" class="btn primary" disabled={!canSave} title={busy || canSave ? undefined : needsToken ? 'Paste the API token again first' : signinProblem || 'Fill in the name, URL, username and API token'} onclick={() => void save()} data-testid="jenkins-save">
        {busy ? 'Saving…' : 'Save & test'}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  /* The form spaces its fields itself. */
  .field {
    margin: 0;
  }
  .jc {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .provider {
    font-size: var(--fs-m);
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-height: min(480px, 60vh);
    overflow-y: auto;
  }
  .jc-row {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .name {
    font-weight: 500;
    font-size: var(--fs-m);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .result {
    margin-block-start: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--success-soft);
    display: flex;
    flex-direction: column;
    gap: 6px;
    align-items: flex-start;
  }
  .msg {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 2px 12px;
    margin: 0;
    font-size: var(--fs-s);
  }
  .facts dt {
    color: var(--text-dim);
  }
  .facts dd {
    margin: 0;
  }
  .proof.yes {
    color: var(--success);
  }
  .proof.no {
    color: var(--danger);
  }
  .proof.unknown {
    color: var(--text-dim);
  }
  .hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    margin: 0;
  }
  .hint.danger {
    color: var(--danger);
  }
  .env-row {
    display: flex;
    gap: 6px;
  }
  .env-chip {
    height: 24px;
    padding: 0 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
    cursor: pointer;
    text-transform: capitalize;
  }
  .env-chip.selected {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
    font-weight: 500;
  }
  .env-chip.prod.selected {
    background: var(--danger-soft);
    border-color: var(--danger);
    color: var(--danger);
  }
  .check {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    font-size: var(--fs-s);
  }
  .err {
    color: var(--danger);
    font-size: var(--fs-s);
    white-space: pre-wrap;
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
