<script lang="ts">
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  // Site credentials for the in-app browser: list/add/edit/delete + a
  // confirm-gated reveal. The password is NEVER in the list/edit payload —
  // `BrowserCredential` has no password field at all (mirrors
  // `otto_state::browser_credentials::BrowserCredential`); the only place a
  // plaintext password ever appears client-side is the one-shot reveal
  // banner below, and it is never logged or persisted (no localStorage, no
  // console.log — just the in-memory `revealed` state, cleared on dismiss).
  //
  // Mounted from the Browser toolbar in a workspace-scoped modal.

  import { onDestroy } from 'svelte';
  import * as browserApi from '../../lib/api/browser';
  import type { BrowserCredential } from '../../lib/api/types';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { getCollator } from '../../lib/intlCache';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { savedChange } from '../../lib/heldRow';
  import { keepIfSame } from '../../lib/quietRead';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import ChangedElsewhere from '../../lib/components/ChangedElsewhere.svelte';

  let { workspaceId }: { workspaceId: string } = $props();

  let creds: BrowserCredential[] = $state.raw([]);
  let loading = $state(true);
  /** Cause of the last failed list load (inline + Retry; a toast is for actions). */
  let loadError = $state('');

  // ── Add/Edit form (shared modal) ────────────────────────────────────────
  let formOpen = $state(false);
  let editing: BrowserCredential | null = $state.raw(null);
  let fDomain = $state('');
  let fUsername = $state('');
  let fPassword = $state('');
  let fAllowAgentUse = $state(false);
  let fNotes = $state('');
  let saving = $state(false);

  // ── Reveal ───────────────────────────────────────────────────────────────
  /** The one credential whose password is currently shown, plus the value
   *  itself — cleared on dismiss or after 30 s so it doesn't linger in DOM. */
  const REVEAL_AUTO_HIDE_MS = 30_000;
  let revealed: { id: string; password: string } | null = $state.raw(null);
  let revealingId: string | null = $state(null);
  let revealTimer: ReturnType<typeof setTimeout> | null = null;

  function clearRevealTimer(): void {
    if (revealTimer) {
      clearTimeout(revealTimer);
      revealTimer = null;
    }
  }
  onDestroy(clearRevealTimer);

  let loadSeq = 0;
  $effect(() => {
    const id = workspaceId;
    if (id) void load(id);
    return () => {
      loadSeq += 1;
    };
  });

  // Added, edited or removed in another window or by an agent.
  useResourceSync({ kinds: ['browser_credential'], ignoreOwn: true, refetch: () => load(workspaceId, true) });

  /** The sign-in in the form was saved or deleted in another window. */
  const change = $derived(formOpen ? savedChange(creds, editing, (c) => JSON.stringify([c.username, c.allow_agent_use, c.notes])) : null);

  async function load(id = workspaceId, quiet = false): Promise<void> {
    const mine = ++loadSeq;
    if (!quiet) loading = true;
    try {
      const next = await browserApi.listCredentials(id);
      if (mine !== loadSeq || id !== workspaceId) return;
      creds = keepIfSame(creds, next);
      loadError = '';
    } catch (e) {
      if (mine !== loadSeq || id !== workspaceId || (quiet && creds.length)) return;
      loadError = loadErrorText(e);
    } finally {
      if (mine === loadSeq) loading = false;
    }
  }

  function openAdd(): void {
    editing = null;
    fDomain = '';
    fUsername = '';
    fPassword = '';
    fAllowAgentUse = false;
    fNotes = '';
    formOpen = true;
  }

  function openEdit(c: BrowserCredential): void {
    editing = c;
    fDomain = c.domain;
    fUsername = c.username;
    fPassword = '';
    fAllowAgentUse = c.allow_agent_use;
    fNotes = c.notes;
    formOpen = true;
  }

  function closeForm(): void {
    formOpen = false;
    fPassword = '';
    fieldErrors = {};
  }

  /** Field errors shown inline under each field (components.md: never a
   *  toast for a field error); a field's entry clears when it is edited. */
  let fieldErrors = $state.raw<Partial<Record<'domain' | 'username' | 'password', string>>>({});

  async function save(): Promise<void> {
    const errs: typeof fieldErrors = {};
    if (!editing && !fDomain.trim()) errs.domain = 'Enter the site’s domain, like example.com.';
    if (!fUsername.trim()) errs.username = 'Enter the username to fill in.';
    if (!editing && !fPassword) errs.password = 'Enter the password to store in the Keychain.';
    fieldErrors = errs;
    if (Object.keys(errs).length) return;
    saving = true;
    try {
      if (editing) {
        const updated = await browserApi.updateCredential(editing.id, {
          username: fUsername.trim(),
          allow_agent_use: fAllowAgentUse,
          notes: fNotes,
          ...(fPassword ? { password: fPassword } : {}),
        });
        creds = creds.map((c) => (c.id === updated.id ? updated : c));
        toasts.success('Credential updated', `${updated.domain} · ${updated.username}`);
      } else {
        const created = await browserApi.createCredential(workspaceId, {
          domain: fDomain.trim(),
          username: fUsername.trim(),
          password: fPassword,
          allow_agent_use: fAllowAgentUse,
          notes: fNotes,
        });
        const col = getCollator();
        creds = [...creds, created].sort(
          (a, b) => col.compare(a.domain, b.domain) || col.compare(a.username, b.username),
        );
        toasts.success('Credential saved', `${created.domain} · ${created.username}`);
      }
      closeForm();
    } catch (e) {
      toastError('Couldn’t save', e);
    } finally {
      saving = false;
    }
  }

  async function remove(c: BrowserCredential): Promise<void> {
    const ok = await confirmer.ask(
      `Delete the credential for "${c.username}" on ${c.domain}? This also removes it from the Keychain.`,
      { title: 'Delete credential', confirmLabel: 'Delete', danger: true },
    );
    if (!ok) return;
    try {
      await browserApi.deleteCredential(c.id);
      creds = creds.filter((x) => x.id !== c.id);
      if (revealed?.id === c.id) dismissReveal();
      toasts.success('Credential deleted', `${c.domain} · ${c.username}`);
    } catch (e) {
      toastError('Couldn’t delete', e);
    }
  }

  async function reveal(c: BrowserCredential): Promise<void> {
    const ok = await confirmer.ask(
      `Show the password for "${c.username}" on ${c.domain}? Make sure no one else can see your screen.`,
      { title: 'Reveal password', confirmLabel: 'Reveal', danger: true },
    );
    if (!ok) return;
    revealingId = c.id;
    try {
      const resp = await browserApi.revealCredential(c.id);
      clearRevealTimer();
      revealed = { id: c.id, password: resp.password };
      revealTimer = setTimeout(dismissReveal, REVEAL_AUTO_HIDE_MS);
    } catch (e) {
      toastError('Couldn’t reveal', e);
    } finally {
      revealingId = null;
    }
  }

  function dismissReveal(): void {
    clearRevealTimer();
    revealed = null;
  }

  async function copyRevealed(): Promise<void> {
    if (!revealed) return;
    try {
      await copyTextOrThrow(revealed.password);
      toasts.success('Copied', 'Password copied to clipboard.');
    } catch {
      toasts.error('Couldn’t copy', 'Select the password and copy it manually.');
    }
  }
</script>

<div class="panel">
  <div class="panel-head">
    <div class="sub">
      Stored in the macOS Keychain — Otto never keeps the password itself in
      its database.
    </div>
    <button class="btn primary" onclick={openAdd}><Icon name="plus" size={14} /> Add credential</button>
  </div>

  <LoadState what="credentials" {loading} error={loadError} empty={creds.length === 0} onretry={() => void load()}>
    {#snippet emptyView()}<EmptyState icon="key" title="No saved site credentials" body="Add a credential to fill a sign-in form when you choose." />{/snippet}
    <ul class="list">
      {#each creds as c (c.id)}
        <li class="cp-row">
          <div class="body">
            <div class="domain-line">
              <span class="domain">{c.domain}</span>
              {#if c.allow_agent_use}
                <Badge tone="accent" label="Agents may use" title="Agent sessions may autofill this credential" />
              {/if}
            </div>
            <div class="username">{c.username}</div>
            {#if c.notes}<div class="notes">{c.notes}</div>{/if}
            {#if revealed?.id === c.id}
              <div class="reveal-banner">
                <code class="reveal-value">{revealed.password}</code>
                <button class="btn small" onclick={copyRevealed}>Copy</button>
                <button class="btn small" onclick={dismissReveal}>Hide</button>
              </div>
            {/if}
          </div>
          <div class="actions">
            <button
              class="icon-btn"
              title="Reveal password" aria-label="Reveal password"
              disabled={revealingId === c.id}
              onclick={() => reveal(c)}
            >
              <Icon name="eye" size={13} />
            </button>
            <button class="icon-btn" title="Edit credential" aria-label="Edit credential" onclick={() => openEdit(c)}>
              <Icon name="edit" size={13} />
            </button>
            <button class="icon-btn" title="Delete credential" aria-label="Delete credential" onclick={() => remove(c)}>
              <Icon name="trash" size={13} />
            </button>
          </div>
        </li>
      {/each}
    </ul>
  </LoadState>
</div>

{#if formOpen}
  <Modal title={editing ? 'Edit credential' : 'Add credential'} onclose={closeForm}>
    {#snippet children()}
      <div class="form">
        <ChangedElsewhere {change} noun="credential" />
        {#if !editing}
          <label>
            <span>Domain</span>
            <input dir="auto" type="text" bind:value={fDomain} placeholder="example.com" spellcheck="false"
              aria-invalid={fieldErrors.domain ? 'true' : undefined} aria-describedby={fieldErrors.domain ? 'cred-domain-err' : undefined}
              oninput={() => (fieldErrors = { ...fieldErrors, domain: undefined })} />
            {#if fieldErrors.domain}<span class="field-error" id="cred-domain-err">{fieldErrors.domain}</span>{/if}
          </label>
        {:else}
          <label>
            <span>Domain</span>
            <input dir="auto" type="text" value={editing.domain} disabled />
          </label>
        {/if}
        <label>
          <span>Username</span>
          <input dir="auto" type="text" bind:value={fUsername} spellcheck="false"
            aria-invalid={fieldErrors.username ? 'true' : undefined} aria-describedby={fieldErrors.username ? 'cred-user-err' : undefined}
            oninput={() => (fieldErrors = { ...fieldErrors, username: undefined })} />
          {#if fieldErrors.username}<span class="field-error" id="cred-user-err">{fieldErrors.username}</span>{/if}
        </label>
        <label>
          <span>{editing ? 'New password (leave blank to keep current)' : 'Password'}</span>
          <input type="password" bind:value={fPassword} autocomplete="new-password"
            aria-invalid={fieldErrors.password ? 'true' : undefined} aria-describedby={fieldErrors.password ? 'cred-pass-err' : undefined}
            oninput={() => (fieldErrors = { ...fieldErrors, password: undefined })} />
          {#if fieldErrors.password}<span class="field-error" id="cred-pass-err">{fieldErrors.password}</span>{/if}
        </label>
        <label>
          <span>Notes</span>
          <textarea class="grow" style:--min-rows={3} dir="auto" bind:value={fNotes}></textarea>
        </label>
        <label class="checkbox">
          <input type="checkbox" bind:checked={fAllowAgentUse} />
          <span>Allow agent sessions to autofill this credential</span>
        </label>
        {#if fAllowAgentUse}
          <p class="warning">
            An unattended agent session running in this workspace will be able to use this
            credential to sign in on your behalf. Only enable this for accounts you’re
            comfortable an agent acting autonomously could access.
          </p>
        {/if}
      </div>
    {/snippet}
    {#snippet footer()}
      <button class="btn" onclick={closeForm} disabled={saving}>Cancel</button>
      <button class="btn primary" onclick={save} disabled={saving || change === 'deleted'}>
        {saving ? 'Saving…' : 'Save'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .field-error {
    display: block;
    margin: 2px 0 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .panel {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    padding: 0.8rem;
  }
  .panel-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 0.6rem;
  }
  .sub {
    color: var(--text-dim);
    font-size: var(--fs-s);
    margin-top: 0.2rem;
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }
  .cp-row {
    display: flex;
    gap: 0.5rem;
    padding: 0.6rem 0.7rem;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    align-items: flex-start;
  }
  .body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 0.2rem;
  }
  .domain-line {
    display: flex;
    align-items: center;
    gap: 0.4rem;
  }
  .domain {
    font-weight: 600;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .username {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .notes {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: pre-wrap;
  }
  .reveal-banner {
    margin-top: 0.35rem;
    display: flex;
    align-items: center;
    gap: 0.4rem;
    padding: 0.35rem 0.5rem;
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .reveal-value {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    user-select: all;
    word-break: break-all;
  }
  .actions {
    display: flex;
    gap: 0.2rem;
    flex-shrink: 0;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
  }
  .form label {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .form label.checkbox {
    flex-direction: row;
    align-items: center;
    gap: 0.4rem;
    color: var(--text);
  }
  .form input[type='text'],
  .form input[type='password'],
  .form textarea {
    width: 100%;
    box-sizing: border-box;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: 0.4rem 0.55rem;
    font: inherit;
    font-size: var(--fs-s);
  }
  .form input:disabled {
    opacity: var(--disabled-opacity);
  }
  .warning {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--warning);
    background: var(--warning-soft);
    border-radius: var(--radius-s);
    padding: 0.4rem 0.55rem;
  }
  input:focus-visible, textarea:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
</style>
