<script lang="ts">
  import { onDestroy } from 'svelte';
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
  import { useSideLists } from './sideLists.svelte';

  interface Props {
    repoId: string;
    onclose: () => void;
  }
  let { repoId, onclose }: Props = $props();

  let remotes = $state.raw<RemoteInfo[]>([]);
  let loading = $state(true);
  let busy = $state('');
  let error = $state<string | null>(null);
  /** The initial list load failed — rendered as an error with Retry instead of
   *  the misleading "This repository has no remotes" empty state. */
  let loadFailed = $state(false);
  let loadRev = $state(0);
  let loadSeq = 0;
  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    ++loadSeq;
    ++testRev;
  });

  $effect(() => {
    const id = repoId;
    void loadRev;
    const seq = ++loadSeq;
    loading = true;
    loadFailed = false;
    api
      .get<RemoteInfo[]>(`/repos/${encodeURIComponent(id)}/remotes`)
      .then((rows) => {
        if (destroyed || seq !== loadSeq || repoId !== id) return;
        remotes = rows;
        error = null;
      })
      .catch((e: unknown) => {
        if (destroyed || seq !== loadSeq || repoId !== id) return;
        error = loadErrorText(e);
        loadFailed = true;
      })
      .finally(() => {
        if (!destroyed && seq === loadSeq) loading = false;
      });
  });

  // `git remote …` in a terminal or another window: only the list changes; what
  // is typed in the form, its test result and its error stay.
  useSideLists(() => repoId, async (id) => {
    const seq = ++loadSeq;
    const rows = await api.bg.get<RemoteInfo[]>(`/repos/${encodeURIComponent(id)}/remotes`);
    if (destroyed || seq !== loadSeq || repoId !== id || busy) return;
    if (JSON.stringify(rows) !== JSON.stringify(remotes)) remotes = rows;
    if (loadFailed) {
      loadFailed = false;
      error = null;
    }
  }, () => busy !== '' || loading);

  /** `label` is the success title; `verb` names the failure ("Couldn’t add the
   *  remote"). `inline`: the failure shows only under the form (G-206). */
  async function send(req: RemoteOpReq, label: string, verb: string, inline = false, targetRepo = repoId): Promise<boolean> {
    if (busy || destroyed || repoId !== targetRepo) return false;
    busy = req.name;
    error = null;
    try {
      const next = await api.post<RemoteInfo[]>(`/repos/${encodeURIComponent(targetRepo)}/remotes`, req);
      if (req.name === 'origin' || req.new_name === 'origin') invalidatePr(targetRepo);
      git.bumpRefs(targetRepo); // the toolbar re-reads whether any remote exists
      if (destroyed || repoId !== targetRepo) return true;
      ++loadSeq;
      loading = false;
      remotes = next;
      loadFailed = false;
      toasts.success(label, req.new_name ?? req.name);
      return true;
    } catch (e) {
      if (destroyed || repoId !== targetRepo) return false;
      error = loadErrorText(e);
      if (!inline) toastError(`Couldn’t ${verb}`, e);
      return false;
    } finally {
      if (!destroyed && busy === req.name) busy = '';
    }
  }

  // G-206: one add form (name, URL, optional push URL); a rejected add keeps
  // what was typed. G-207: Test runs a non-prompting ls-remote first.
  let form = $state({ name: '', url: '', push: '' });
  let check = $state.raw<RemoteCheckResp | 'busy' | null>(null);
  const CHECK_TEXT: Record<string, string> = {
    reachable: 'Reachable',
    auth: 'Needs sign-in or access',
    not_found: 'Repository not found',
    unreachable: 'Host unreachable',
  };

  let testRev = 0;
  function clearTest() {
    testRev++;
    check = null;
  }
  async function testUrl(): Promise<void> {
    const targetRepo = repoId;
    const rev = ++testRev;
    check = 'busy';
    try {
      const result = await api.post<RemoteCheckResp>(`/repos/${encodeURIComponent(targetRepo)}/remote-check`, { url: form.url.trim() });
      if (!destroyed && rev === testRev && repoId === targetRepo) check = result;
    } catch (e) {
      if (!destroyed && rev === testRev && repoId === targetRepo) check = { result: 'error', message: loadErrorText(e) };
    }
  }

  async function addRemote(): Promise<void> {
    const { name, url, push } = { name: form.name.trim(), url: form.url.trim(), push: form.push.trim() };
    if (!name || !url || busy) return;
    const targetRepo = repoId;
    if (!(await send({ op: 'add', name, url }, 'Remote added', 'add the remote', true, targetRepo))) return;
    if (destroyed || repoId !== targetRepo) return;
    form = { name: '', url: '', push: '' };
    clearTest();
    if (push && !(await send({ op: 'set_push_url', name, url: push }, 'Push URL set', 'set the push URL', true, targetRepo))) {
      if (!destroyed && repoId === targetRepo) error = `${name} was added, but the push URL was not saved. Use Edit push URL before pushing. ${error}`;
    }
  }

  async function renameRemote(r: RemoteInfo): Promise<void> {
    if (busy) return;
    const targetRepo = repoId;
    const next = await confirmer.promptText(`New name for \`${r.name}\`. Branches tracking it follow the rename.`, {
      title: 'Rename remote',
      confirmLabel: 'Rename',
      initial: r.name,
      validate: (v) => (/^[A-Za-z0-9._/-]+$/.test(v.trim()) && !v.trim().startsWith('-') ? null : 'Letters, digits, . _ / - only'),
    });
    if (!next || next.trim() === r.name || destroyed || busy || repoId !== targetRepo) return;
    await send({ op: 'rename', name: r.name, new_name: next.trim() }, 'Remote renamed', 'rename the remote', false, targetRepo);
  }

  async function editUrl(r: RemoteInfo, push = false): Promise<void> {
    if (busy) return;
    const targetRepo = repoId;
    const initial = push ? r.push_url ?? r.fetch_url : r.fetch_url;
    const url = await confirmer.promptText(push ? `Where should pushes to \`${r.name}\` go? Fetch keeps its current URL.` : `New URL for \`${r.name}\``, {
      title: push ? 'Edit push URL' : 'Edit remote URL',
      confirmLabel: 'Save',
      initial,
    });
    if (!url?.trim() || url.trim() === initial || destroyed || busy || repoId !== targetRepo) return;
    await send({ op: push ? 'set_push_url' : 'set_url', name: r.name, url: url.trim() }, 'Remote updated', 'update the remote', false, targetRepo);
  }

  async function removeRemote(r: RemoteInfo): Promise<void> {
    if (busy) return;
    const targetRepo = repoId;
    const ok = await confirmer.ask(`Remove remote \`${r.name}\`? Local branches are kept.`, {
      title: 'Remove remote',
      confirmLabel: 'Remove',
      danger: true,
    });
    if (!ok || destroyed || busy || repoId !== targetRepo) return;
    await send({ op: 'remove', name: r.name }, 'Remote removed', 'remove the remote', false, targetRepo);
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
          {@const separate = r.push_url && r.push_url !== r.fetch_url}
          <li class="rp-row">
            <div class="rp-id">
              <bdi class="rp-name">{r.name}</bdi>
              <button type="button" class="icon-btn" onclick={() => void copyWithToast(r.fetch_url, `${r.name} URL`)}
                title="Copy URL ({r.fetch_url})" aria-label="Copy {r.name} remote URL">
                <Icon name="copy" size={14} />
              </button>
            </div>
            <div class="rp-endpoint">
              <span>{separate ? 'Fetch' : 'Fetch and push'}</span>
              <bdi class="mono rp-url" dir="ltr">{r.fetch_url}</bdi>
            </div>
            {#if separate}
              <div class="rp-endpoint">
                <span>Push</span>
                <bdi class="mono rp-url" dir="ltr">{r.push_url}</bdi>
              </div>
            {/if}
            <div class="rp-actions">
              <button class="btn ghost small" disabled={!!busy} onclick={() => renameRemote(r)}>Rename</button>
              <button class="btn ghost small" disabled={!!busy} onclick={() => editUrl(r)}>Edit URL</button>
              <button class="btn ghost small" disabled={!!busy} onclick={() => editUrl(r, true)}>Edit push URL</button>
              <button class="btn ghost small danger" disabled={!!busy} onclick={() => removeRemote(r)}>Remove</button>
            </div>
          </li>
        {/each}
      </ul>
    {/if}

    {#if !loading && !loadFailed}
      <form id="rp-add-{repoId}" class="rp-add" aria-label="Add remote" onsubmit={(e) => { e.preventDefault(); void addRemote(); }}>
        <label class="rp-field">Remote name
          <input class="rp-in" dir="ltr" placeholder="upstream" disabled={!!busy} bind:value={form.name} />
        </label>
        <div class="rp-fetch">
          <label class="rp-field">Fetch URL
            <input class="rp-in" dir="ltr" placeholder="https://github.com/owner/repo.git" disabled={!!busy} bind:value={form.url} oninput={clearTest} />
          </label>
          <button type="button" class="btn small" disabled={!!busy || !form.url.trim() || check === 'busy'} title={form.url.trim() ? undefined : 'Enter a URL first'} onclick={testUrl}>{check === 'busy' ? 'Testing…' : 'Test'}</button>
        </div>
        {#if check && check !== 'busy'}
          {@const said = `${CHECK_TEXT[check.result] ?? 'Couldn’t connect'}${check.result !== 'reachable' && check.message ? ` — ${check.message}` : ''}`}
          <span class="rp-check" class:ok={check.result === 'reachable'} use:announceShown={said}>{said}</span>
        {/if}
        <label class="rp-field">Push URL (optional)
          <input class="rp-in" dir="ltr" placeholder="Same as fetch URL" disabled={!!busy} bind:value={form.push} />
        </label>
      </form>
    {/if}

    {#if error && !loadFailed}
      <p class="rp-err" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={12} /> {error}</p>
    {/if}
  </div>

  {#snippet footer()}
    <button class="btn ghost" onclick={onclose}>Close</button>
    <button class="btn primary" type="submit" form="rp-add-{repoId}" disabled={!!busy || !form.name.trim() || !form.url.trim()} title={form.name.trim() && form.url.trim() ? undefined : 'Enter a name and a URL first'}>Add remote</button>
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
  .rp-row { padding-block-end: 12px; border-block-end: 1px solid var(--separator); }
  .rp-id, .rp-fetch, .rp-actions { display: flex; align-items: center; gap: 6px; }
  .rp-actions { flex-wrap: wrap; margin-block-start: 6px; }
  .rp-actions .danger { margin-inline-start: auto; }
  .rp-name { font-size: var(--fs-m); font-weight: 600; overflow-wrap: anywhere; }
  .rp-endpoint { display: grid; grid-template-columns: 92px 1fr; gap: 8px; padding-block: 4px; }
  .rp-endpoint, .rp-empty { font-size: var(--fs-s); color: var(--text-dim); margin: 0; }
  .rp-url { color: var(--text); overflow-wrap: anywhere; user-select: text; }
  .rp-add { display: grid; gap: 10px; }
  .rp-field { display: grid; gap: 4px; flex: 1; min-width: 0; color: var(--text); font-size: var(--fs-s); }
  .rp-fetch { align-items: end; }
  .rp-in, .rp-fetch button { min-height: 32px; }
  .rp-in {
    min-width: 0;
    padding: 6px 8px;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-m);
  }
  @media (pointer: coarse) {
    .rp-in, .rp button { min-height: 44px; }
  }
  .rp-check {
    font-size: var(--fs-xs);
    color: var(--warning);
    overflow-wrap: anywhere;
  }
  .rp-check.ok {
    color: var(--success);
  }
  .rp-err {
    overflow-wrap: anywhere;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
</style>
