<script lang="ts">
  // The CI/CD page's connections dialog for its Argo CD provider (../providers.ts;
  // DESIGN §8 "Connection"): list, add, edit, remove and test Argo CD servers.
  // The API token (a local account's, `argocd account generate-token`, not an
  // SSO session) goes straight to the daemon (Keychain) and is never shown
  // again; Test reports the version, the account Argo CD saw and whether it may
  // sync. A failed test shows inline with Retry. Admins manage; View may test.
  // The same shape as the Jenkins controllers dialog.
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
  import { argocdApi } from '../../../lib/api/argocd';
  import type { ArgoCdConnection, ArgoCdProof, ArgoCdTestResp, Environment } from '../../../lib/api/types';

  interface Props {
    /** The CI page's Argo CD connections (providers.ts list). */
    connections: ArgoCdConnection[];
    /** Open straight on the Add form. */
    startAdding?: boolean;
    editId?: string;
    onchange: () => void;
    onclose: () => void;
  }
  let { connections, startAdding = false, editId, onchange, onclose }: Props = $props();

  const ENVS: Environment[] = ['dev', 'staging', 'prod'];
  const canAdmin = $derived(auth.can('ci', 'admin'));

  // null = the list; 'new' = add form; a connection = edit form.
  let editing = $state.raw<ArgoCdConnection | 'new' | null>(null);
  let name = $state('');
  let url = $state('');
  let token = $state('');
  let env = $state<Environment>('dev');
  let allowPrivate = $state(false);
  let picker = $state<ReturnType<typeof SigninPicker> | null>(null);
  let signinProblem = $state('');
  let busy = $state(false);
  let error = $state('');

  const testRev = new Map<string, number>();
  let tests = $state.raw<Record<string, ArgoCdTestResp | 'running'>>({});

  function openForm(c: ArgoCdConnection | 'new'): void {
    editing = c;
    error = '';
    token = '';
    name = c === 'new' ? '' : c.name;
    url = c === 'new' ? '' : c.url;
    env = c === 'new' ? 'dev' : c.environment;
    allowPrivate = c === 'new' ? false : c.allow_private;
  }
  untrack(() => {
    if (!canAdmin) return;
    const target = connections.find(c => c.id === editId);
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
  const canSave = $derived(!busy && name.trim() !== '' && url.trim() !== '' && (editing !== 'new' || token.trim() !== '') && !needsToken && !signinProblem);

  async function test(c: ArgoCdConnection): Promise<void> {
    const rev = (testRev.get(c.id) ?? 0) + 1;
    testRev.set(c.id, rev);
    tests = { ...tests, [c.id]: 'running' };
    try {
      // Await first: a spread of `tests` taken before the await would drop other rows' results.
      const r = await argocdApi.testConnection(c.id);
      if (rev === testRev.get(c.id)) tests = { ...tests, [c.id]: r };
    } catch (e) {
      if (rev !== testRev.get(c.id)) return;
      tests = { ...tests, [c.id]: { ok: false, latency_ms: 0, message: loadErrorText(e), can_sync: 'unknown' } };
    }
  }

  async function save(): Promise<void> {
    if (busy) return;
    busy = true;
    error = '';
    try {
      const body = { name: name.trim(), url: url.trim(), environment: env, allow_private: allowPrivate, ...(token.trim() ? { token: token.trim() } : {}) };
      const saved =
        editing === 'new'
          ? await argocdApi.createConnection({ ...body, token: token.trim() })
          : await argocdApi.updateConnection((editing as ArgoCdConnection).id, body);
      // The connection is stored either way; a sign-in that isn't says so on its own.
      await picker?.save(saved.id).catch((e: unknown) => toastError('Couldn’t set the sign-in', e));
      toasts.success(editing === 'new' ? 'Connection added' : 'Connection saved', saved.name);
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
  async function remove(c: ArgoCdConnection): Promise<void> {
    if (removingIds.has(c.id)) return;
    removingIds.add(c.id);
    try {
      const ok = await confirmer.ask(
        `Remove “${c.name}”? Otto forgets the Argo CD server and deletes its API token from the Keychain. Nothing changes in Argo CD.`,
        { title: 'Remove connection', confirmLabel: 'Remove', danger: true },
      );
      if (!ok) return;
      await argocdApi.deleteConnection(c.id);
      toasts.success('Connection removed', c.name);
      onchange();
    } catch (e) {
      toasts.error('Couldn’t remove the connection', loadErrorText(e));
    } finally {
      removingIds.delete(c.id);
    }
  }

  const proofLabel = (p: ArgoCdProof): string => (p === 'yes' ? 'yes' : p === 'no' ? 'no' : 'not proven');
</script>

<Modal title={editing === null ? 'Argo CD connections' : editing === 'new' ? 'Add Argo CD connection' : 'Edit connection'} width={600} {onclose}>
  <div class="jc" data-testid="argocd-connections">
    {#if editing === null}
      {#if connections.length === 0}
        <EmptyState
          icon="helm"
          title="No Argo CD connection yet"
          body="Add an Argo CD server with a local account’s API token."
          actionLabel={canAdmin ? 'Add connection' : undefined}
          onaction={canAdmin ? () => openForm('new') : undefined}
        />
      {:else}
        <ul class="list" aria-label="Connections">
          {#each connections as c (c.id)}
            {@const t = tests[c.id]}
            <li class="jc-row" data-testid="argocd-connection-row">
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
              <div class="meta mono" dir="ltr">{c.url}{c.has_token ? '' : ' · no token'}</div>
              {#if t && t !== 'running' && !t.ok}
                <div data-testid="argocd-test-result">
                  <LoadState variant="compact" what="the connection test" errorTitle="Connection test failed" error={t.message} empty onretry={() => void test(c)}>
                    {#snippet errorActions()}{#if t.problem === 'gated' && canAdmin}<button type="button" class="btn small" onclick={() => openForm(c)}>Choose a sign-in…</button>{/if}{/snippet}
                  </LoadState>
                </div>
              {:else if t && t !== 'running'}
                <div class="result" data-testid="argocd-test-result" use:announceShown={{ text: t.message }}>
                  <p class="msg">{t.message}</p>
                  <dl class="facts">
                    <dt>Version</dt><dd>{t.version ?? 'hidden'}</dd>
                    <dt>Signed in as</dt><dd>{t.username ?? 'unknown'}</dd>
                    <dt>May sync</dt><dd class="proof {t.can_sync}">{proofLabel(t.can_sync)}</dd>
                  </dl>
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    {:else}
      <div class="field">
        <span class="field-label">Provider</span>
        <span class="provider" data-testid="ci-provider">Argo CD</span>
      </div>
      <p class="hint">Everyone with CI access in this Otto can use this server with this token: View can read, Edit can sync and roll back.</p>
      <div class="field">
        <label for="ac-name">Name</label>
        <input id="ac-name" class="input" dir="auto" bind:value={name} placeholder="argocd-prod" />
      </div>
      <div class="field">
        <label for="ac-url">URL</label>
        <input id="ac-url" class="input mono" dir="ltr" bind:value={url} placeholder="https://argocd.example.com/" autocapitalize="off" spellcheck={false} />
      </div>
      <div class="field">
        <label for="ac-token">API token</label>
        <input
          id="ac-token"
          class="input mono"
          dir="ltr"
          type="password"
          autocomplete="off"
          bind:value={token}
          placeholder={editing === 'new' || needsToken ? 'argocd account generate-token --account <name>' : 'Leave empty to keep the stored token'}
        />
        {#if needsToken}
          <span class="hint danger">The address changed: paste the API token again. Otto sends a stored token only to the address it was saved for.</span>
        {:else}
          <span class="hint">A local account with the apiKey capability (not an SSO login). Kept in the macOS Keychain; Otto never shows it again.</span>
        {/if}
      </div>
      {#key editing}
        <SigninPicker bind:this={picker} bind:problem={signinProblem} kind="argocd" consumerId={editing === 'new' ? null : editing.id} {url} disabled={busy} />
      {/key}
      <div class="field">
        <span class="field-label" id="ac-env-label">Environment</span>
        <div class="env-row" role="radiogroup" aria-labelledby="ac-env-label">
          {#each ENVS as e (e)}
            <button type="button" class="env-chip" class:selected={env === e} class:prod={e === 'prod'} role="radio" aria-checked={env === e} tabindex={env === e ? 0 : -1} onkeydown={radioKey} onclick={() => (env = e)}>{e}</button>
          {/each}
        </div>
        {#if env === 'prod'}<span class="hint danger">Production servers get the red treatment, and Sync, Roll back, Stop and resource actions ask you to type the application name.</span>{/if}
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
      {#if canAdmin && connections.length > 0}
        <button type="button" class="btn primary" onclick={() => openForm('new')}>Add connection</button>
      {/if}
    {:else}
      <button type="button" class="btn ghost" disabled={busy} onclick={() => (editing = null)}>Back</button>
      <span class="spacer"></span>
      <button type="button" class="btn primary" disabled={!canSave} title={busy || canSave ? undefined : needsToken ? 'Paste the API token again first' : signinProblem || 'Fill in the name, URL and API token'} onclick={() => void save()} data-testid="argocd-save">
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
