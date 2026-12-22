<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { api } from '../../../lib/api/client';
  import type { DiffResp, RuntimeReplay, Vault, VaultNote, VaultSwitchHit } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { threadOrigin, threadParentId } from '../threadOrigins';
  import { threadRepos } from '../threadRepos.svelte';
  import type { ComposerContext, DiffRepo } from './composerContext';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import {
    selectedDiff, selectedNote, selectedThread, validExcerpt,
    type ContextPreview, type SourceRequest, type SourceRow, type WorkspaceSource,
  } from './workspaceContext';

  let { workspaceId, cwd, sessionId, request, context, onclose, onpick }: {
    workspaceId: string;
    cwd?: string | null;
    sessionId?: string;
    request: SourceRequest;
    context: ComposerContext[];
    onclose: () => void;
    onpick: (item: ComposerContext) => void;
  } = $props();

  // Mounted on demand, keyed by draft + workspace. A list read fetches
  // titles and paths only. Read content once a person chooses a row.
  const uid = $props.id();
  const tabs = [
    { id: 'changes', label: 'Changes' },
    { id: 'threads', label: 'Threads' },
    { id: 'vault', label: 'Vault' },
  ] as const;
  let source = $state<WorkspaceSource>(untrack(() => request.source));
  let query = $state(untrack(() => request.query));
  let rows = $state.raw<SourceRow[]>([]);
  let vaults = $state.raw<Vault[]>([]);
  let selectedVault = $state<number | null>(null);
  let chosen = $state.raw<SourceRow | null>(null);
  let preview = $state.raw<ContextPreview | null>(null);
  let excerpt = $state('');
  let editor = $state<HTMLTextAreaElement | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let refresh = $state(0);
  let listTruncated = $state(false);
  const repo = $derived(source === 'changes' ? threadRepos.repoFor(cwd, workspaceId) : null);
  // Background status refreshes can replace a Repo object. A fresh object
  // for the same checkout must never overwrite an edited preview.
  const repoId = $derived.by(() => repo?.id);
  const vault = $derived(vaults.find(v => v.id === selectedVault) ?? vaults[0]);
  const vaultPath = $derived('/workspaces/' + encodeURIComponent(workspaceId) + '/vault/vaults');
  const filtered = $derived.by(() => {
    if (source === 'vault' || !query.trim()) return rows;
    const needle = query.trim().toLowerCase();
    return rows.filter(row => [row.label, row.key, row.detail].some(field => field.toLowerCase().includes(needle)));
  });
  const full = $derived(context.length >= 32 && !context.some(item => item.id === preview?.item.id));
  const tooLarge = $derived(!!excerpt.trim() && !validExcerpt(excerpt));
  const empty = $derived(source === 'changes' && !repo ? 'This folder has no linked repository.'
    : source === 'vault' && !vault ? 'This workspace has no Vault notes.'
    : query ? 'No matches. Try a different search.'
    : source === 'threads' ? 'No other active threads in this workspace.'
    : source === 'changes' ? 'No changed text files in this checkout.' : 'Search for a note in this vault.');

  function changeTab(id: WorkspaceSource): void {
    if (id === source) return;
    query = '';
    source = id;
    chosen = null;
    preview = null;
  }

  async function load(kind: WorkspaceSource, row: SourceRow | null, repository: DiffRepo | null,
    v: Vault | undefined, search: string, signal: AbortSignal): Promise<void> {
    const diffUrl = '/repos/' + encodeURIComponent(repository?.id ?? '') + '/diff?target=working';
    const notes = vaultPath + '/' + v?.id;
    if (row) {
      let next: ContextPreview;
      if (kind === 'threads') {
        const path = '/runtime-sessions/' + encodeURIComponent(row.key) + '/events?after_sequence=0&tail_turns=12&max_lines=200&compact=true';
        next = selectedThread(row, await api.get<RuntimeReplay>(path, signal));
      } else if (kind === 'changes' && repository) {
        const path = diffUrl + '&path=' + encodeURIComponent(row.key);
        next = selectedDiff(repository, row.key, await api.get<DiffResp>(path, signal));
      } else if (kind === 'vault' && v) {
        const path = notes + '/note?path=' + encodeURIComponent(row.key);
        next = selectedNote(v, row.key, await api.get<VaultNote>(path, signal));
      } else throw new Error('This source is no longer available. Choose another item.');
      if (signal.aborted) return;
      preview = next;
      excerpt = next.item.text;
      void tick().then(() => { if (!signal.aborted) editor?.focus(); });
      return;
    }
    let list: SourceRow[] = [];
    if (kind === 'threads') {
      await runtimeThreads.loadAll({ workspaces: [workspaceId], ttlMs: 15_000 });
      if (signal.aborted) return;
      list = runtimeThreads.rows()
        .filter(r => r.workspace_id === workspaceId && r.id !== sessionId && threadOrigin(r) === 'main' && !threadParentId(r))
        .map(r => ({ key: r.id, label: r.title || 'Untitled thread', detail: [r.provider, r.cwd].filter(Boolean).join(' · ') }));
    } else if (kind === 'changes' && repository) {
      const diff = await api.get<DiffResp>(diffUrl + '&summary=true', signal);
      if (signal.aborted) return;
      listTruncated = !!diff.truncated;
      list = diff.files.filter(f => !f.is_binary).map(f => ({
        key: f.path, label: f.path, detail: f.added == null || f.deleted == null ? 'Working changes' : `+${f.added} −${f.deleted}`,
      }));
    } else if (kind === 'vault') {
      if (!v) {
        const choices = await api.get<Vault[]>(vaultPath, signal);
        if (!signal.aborted) vaults = choices.filter(item => item.ws_id === workspaceId);
        return;
      }
      const hits = await api.get<VaultSwitchHit[]>(notes + '/switcher?q=' + encodeURIComponent(search), signal);
      list = hits.map(hit => ({ key: hit.path, label: hit.title || hit.path, detail: hit.path }));
    }
    if (!signal.aborted) rows = list;
  }

  $effect(() => {
    void refresh;
    const kind = source, row = chosen;
    const repository = repoId ? { id: repoId, name: untrack(() => repo?.name ?? '') } : null;
    const v = kind === 'vault' ? vault : undefined;
    const needle = kind === 'vault' && !row ? query.trim() : '';
    preview = null;
    excerpt = '';
    error = null;
    loading = true;
    if (!row) { rows = []; listTruncated = false; }
    if (kind === 'changes' && !repository) {
      if (!threadRepos.checked(cwd, workspaceId)) return;
      const issue = threadRepos.ottoFolder(cwd, workspaceId) ?? threadRepos.error(cwd, workspaceId);
      if (issue) { error = issue; loading = false; return; }
    }
    const ctl = new AbortController();
    const run = () => void load(kind, row, repository, v, needle, ctl.signal)
      .catch(e => { if (!ctl.signal.aborted) error = loadErrorText(e); })
      .finally(() => { if (!ctl.signal.aborted) loading = false; });
    const timer = setTimeout(run, needle ? 160 : 0);
    return () => { clearTimeout(timer); ctl.abort(); };
  });
</script>

<Modal title="Add workspace context" width={600} {onclose}>
  <div class="workspace-context" data-testid="workspace-context">
    <Tabs {tabs} value={source} onchange={changeTab} label="Context source" idBase={uid} />
    <div role="tabpanel" id="{uid}-panel-{source}" aria-labelledby="{uid}-tab-{source}" class="context-panel">
      {#if !chosen}
        {#if source === 'vault' && vaults.length > 1}
          <select class="input context-field" aria-label="Vault" value={vault?.id} onchange={(e) => { selectedVault = Number(e.currentTarget.value); query = ''; }}>
            {#each vaults as v (v.id)}<option value={v.id}>{v.name}</option>{/each}
          </select>
        {:else if source === 'changes' && cwd}
          <span class="note" dir="auto">{cwd}</span>
        {/if}
        <input class="input context-field" aria-label="Find context" type="search" dir="auto" autocomplete="off" bind:value={query}
          placeholder={source === 'vault' ? 'Find a note…' : source === 'threads' ? 'Find a thread…' : 'Filter changed files…'} />
      {/if}
      <LoadState variant="compact" what="workspace context" {loading} {error} empty={!chosen && !filtered.length}
        onretry={() => { if (source === 'changes' && !repo) threadRepos.retry(cwd, workspaceId); refresh++; }}>
        {#snippet emptyView()}<p class="note">{empty}</p>{/snippet}
        {#if preview}
          <strong dir="auto">{preview.item.label}</strong>
          <textarea class="input context-field excerpt" aria-label="Context to attach" bind:this={editor} bind:value={excerpt} rows={9} dir="auto" spellcheck="false"></textarea>
          {#if full}<p class="warning">Remove a context chip before adding another.</p>
          {:else if tooLarge}<p class="warning">Shorten the excerpt to 128 KiB or less.</p>
          {:else}
            <p class="note" dir="auto">{preview.limited ? 'Some content was omitted. ' : ''}Review the text before sharing. Only this excerpt will be attached.</p>
          {/if}
        {:else if !chosen}
          <div class="context-choices">
            {#each filtered.slice(0, 80) as row (row.key)}
              <button type="button" class="context-choice" onclick={() => chosen = row} title={row.label}>
                <span dir="auto">{row.label}</span><span class="note" dir="auto">{row.detail}</span>
              </button>
            {/each}
          </div>
          {#if filtered.length > 80 || listTruncated}<p class="note">Showing a partial list. Narrow the search or open the source to see more.</p>{/if}
        {/if}
      </LoadState>
    </div>
  </div>
  {#snippet footer()}
    {#if chosen}<button type="button" class="btn ghost" onclick={() => chosen = null}>Back</button>{/if}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={!preview || full || !excerpt.trim() || tooLarge}
      onclick={() => { if (preview && !full && validExcerpt(excerpt)) onpick({ ...preview.item, text: excerpt }); }}>Add to draft</button>
  {/snippet}
</Modal>

<style>
  .workspace-context, .context-panel { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-3); overflow-wrap: anywhere; }
  .context-choices { max-block-size: min(38dvh, 340px); overflow-y: auto; }
  .context-choice { display: flex; flex-direction: column; gap: var(--sp-1); text-align: start; inline-size: 100%; padding: var(--sp-2); background: transparent; color: var(--text); border: 0; border-radius: var(--radius-m); }
  .context-choice:hover, .context-choice:focus-visible { background: var(--hover); }
  .context-choice:focus-visible { outline-offset: -2px; }
  .note, .warning { color: var(--text-dim); font-size: var(--fs-s); margin: 0; }
  .warning { color: var(--warning); }
  .context-field { min-inline-size: 0; max-inline-size: 100%; }
  .excerpt { font: var(--fs-s)/1.5 var(--font-mono); max-block-size: 35dvh; min-block-size: 90px; resize: vertical; }
</style>
