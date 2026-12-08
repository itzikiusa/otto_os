<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  // Remote CRUD for one repo (`GET|POST /repos/{id}/remotes`). URLs arrive with
  // any `user:password@` userinfo already stripped by the daemon, so nothing
  // credentialed is ever rendered here. Push/checkout still use `origin`
  // explicitly — renaming or removing it does not re-point them.
  import type { RemoteCheckResp, RemoteInfo, RemoteOpReq } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { git } from '../../lib/stores/git.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { invalidatePr } from './pr-cache';

  interface Props {
    repoId: string;
    onclose: () => void;
  }
  let { repoId, onclose }: Props = $props();

  let remotes = $state<RemoteInfo[]>([]);
  let loading = $state(true);
  let busy = $state('');
  let error = $state<string | null>(null);
  /** The initial list load failed — rendered as an error with Retry instead of
   *  the misleading "This repository has no remotes" empty state. */
  let loadFailed = $state(false);
  let loadRev = $state(0);

  $effect(() => {
    const id = repoId;
    void loadRev;
    loading = true;
    loadFailed = false;
    api
      .get<RemoteInfo[]>(`/repos/${id}/remotes`)
      .then((rows) => {
        remotes = rows;
        error = null;
      })
      .catch((e: unknown) => {
        error = loadErrorText(e);
        loadFailed = true;
      })
      .finally(() => {
        loading = false;
      });
  });

  /** `label` is the success title; `verb` names the failure ("Couldn’t add the
   *  remote"). `inline`: the failure shows only under the form (G-206). */
  async function send(req: RemoteOpReq, label: string, verb: string, inline = false): Promise<boolean> {
    busy = req.name;
    error = null;
    try {
      remotes = await api.post<RemoteInfo[]>(`/repos/${repoId}/remotes`, req);
      if (req.name === 'origin' || req.new_name === 'origin') invalidatePr(repoId);
      git.bumpRefs(repoId); // the toolbar re-reads whether any remote exists
      loadFailed = false;
      toasts.success(label, req.new_name ?? req.name);
      return true;
    } catch (e) {
      error = loadErrorText(e);
      if (!inline) toastError(`Couldn’t ${verb}`, e);
      return false;
    } finally {
      busy = '';
    }
  }

  // G-206: one add form (name, URL, optional push URL); a rejected add keeps
  // what was typed. G-207: Test runs a non-prompting ls-remote first.
  let form = $state({ name: '', url: '', push: '' });
  let check = $state<RemoteCheckResp | 'busy' | null>(null);
  const CHECK_TEXT: Record<string, string> = {
    reachable: 'Reachable',
    auth: 'Needs sign-in or access',
    not_found: 'Repository not found',
    unreachable: 'Host unreachable',
  };

  async function testUrl(): Promise<void> {
    check = 'busy';
    try {
      check = await api.post<RemoteCheckResp>(`/repos/${repoId}/remote-check`, { url: form.url.trim() });
    } catch (e) {
      check = { result: 'error', message: loadErrorText(e) };
    }
  }

  async function addRemote(): Promise<void> {
    const { name, url, push } = { name: form.name.trim(), url: form.url.trim(), push: form.push.trim() };
    if (!name || !url) return;
    if (!(await send({ op: 'add', name, url }, 'Remote added', 'add the remote', true))) return;
    form = { name: '', url: '', push: '' };
    check = null;
    if (push) await send({ op: 'set_push_url', name, url: push }, 'Push URL set', 'set the push URL');
  }

  async function renameRemote(r: RemoteInfo): Promise<void> {
    const next = await confirmer.promptText(`New name for \`${r.name}\`. Branches tracking it follow the rename.`, {
      title: 'Rename remote',
      confirmLabel: 'Rename',
      initial: r.name,
      validate: (v) => (/^[A-Za-z0-9._/-]+$/.test(v.trim()) && !v.trim().startsWith('-') ? null : 'Letters, digits, . _ / - only'),
    });
    if (!next || next.trim() === r.name) return;
    await send({ op: 'rename', name: r.name, new_name: next.trim() }, 'Remote renamed', 'rename the remote');
  }

  async function editUrl(r: RemoteInfo): Promise<void> {
    const url = await confirmer.promptText(`New URL for \`${r.name}\``, {
      title: 'Edit remote URL',
      confirmLabel: 'Save',
      initial: r.fetch_url,
    });
    if (!url || url === r.fetch_url) return;
    await send({ op: 'set_url', name: r.name, url }, 'Remote updated', 'update the remote');
  }

  async function removeRemote(r: RemoteInfo): Promise<void> {
    const ok = await confirmer.ask(`Remove remote \`${r.name}\`? Local branches are kept.`, {
      title: 'Remove remote',
      confirmLabel: 'Remove',
      danger: true,
    });
    if (!ok) return;
    await send({ op: 'remove', name: r.name }, 'Remote removed', 'remove the remote');
  }
</script>

<Modal title="Remotes" width={520} {onclose}>
  <div class="rp">
    {#if loading}
      <Skeleton rows={2} height={38} />
    {:else if loadFailed}
      <LoadState variant="compact" what="remotes" error={error || 'No details were reported.'} empty onretry={() => loadRev++} />
    {:else if remotes.length === 0}
      <p class="rp-empty">This repository has no remotes. Add one to fetch, pull or push.</p>
    {:else}
      <ul class="rp-list">
        {#each remotes as r (r.name)}
          <li class="rp-row">
            <div class="rp-id">
              <span class="rp-name">{r.name}</span>
              <span class="mono rp-url" title={r.fetch_url}>{r.fetch_url}</span>
              {#if r.push_url && r.push_url !== r.fetch_url}
                <span class="mono rp-url" title={r.push_url}>push: {r.push_url}</span>
              {/if}
            </div>
            <button
              type="button"
              class="icon-btn"
              onclick={() => void copyWithToast(r.fetch_url, `${r.name} URL`)}
              title="Copy URL ({r.fetch_url})"
              aria-label="Copy {r.name} remote URL"
            >
              <Icon name="copy" size={13} />
            </button>
            <button class="btn ghost small" disabled={busy === r.name} onclick={() => renameRemote(r)}>
              Rename
            </button>
            <button class="btn ghost small" disabled={busy === r.name} onclick={() => editUrl(r)}>
              Edit URL
            </button>
            <button
              class="btn ghost small danger"
              disabled={busy === r.name}
              onclick={() => removeRemote(r)}
            >
              Remove
            </button>
          </li>
        {/each}
      </ul>
    {/if}

    {#if !loading && !loadFailed}
      <form id="rp-add-{repoId}" class="rp-add" aria-label="Add remote" onsubmit={(e) => { e.preventDefault(); void addRemote(); }}>
        <input class="rp-in name" dir="ltr" aria-label="Remote name" placeholder="Name (upstream)" bind:value={form.name} />
        <input class="rp-in" dir="ltr" aria-label="Fetch URL" placeholder="https://github.com/owner/repo.git" bind:value={form.url} oninput={() => (check = null)} />
        <input class="rp-in" dir="ltr" aria-label="Push URL (optional)" placeholder="Push URL (optional)" bind:value={form.push} />
        <button type="button" class="btn small" disabled={!form.url.trim() || check === 'busy'} onclick={testUrl}>{check === 'busy' ? 'Testing…' : 'Test'}</button>
        {#if check && check !== 'busy'}
          {@const said = `${CHECK_TEXT[check.result] ?? 'Couldn’t connect'}${check.result !== 'reachable' && check.message ? ` — ${check.message}` : ''}`}
          <span class="rp-check" class:ok={check.result === 'reachable'} use:announceShown={said}>{said}</span>
        {/if}
      </form>
    {/if}

    {#if error && !loadFailed}
      <p class="rp-err" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={12} /> {error}</p>
    {/if}
  </div>

  {#snippet footer()}
    <button class="btn ghost" onclick={onclose}>Close</button>
    <button class="btn primary" type="submit" form="rp-add-{repoId}" disabled={!!busy || !form.name.trim() || !form.url.trim()}>Add remote</button>
  {/snippet}
</Modal>

<style>
  .rp {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .rp-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .rp-row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .rp-id {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    min-width: 0;
  }
  .rp-name {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .rp-url {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rp-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .rp-add {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .rp-in {
    flex: 1 1 12rem;
    min-width: 0;
    padding: 6px 8px;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
  }
  .rp-in.name {
    flex: 0 1 9rem;
  }
  .rp-check {
    flex-basis: 100%;
    font-size: var(--fs-xs);
    color: var(--warning);
    overflow-wrap: anywhere;
  }
  .rp-check.ok {
    color: var(--success);
  }
  .rp-err {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
</style>
