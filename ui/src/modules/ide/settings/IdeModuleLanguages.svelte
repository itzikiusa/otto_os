<script lang="ts">
  import { api } from '../../../lib/api/client';
  import type { IdeScannedRepo } from '../../../lib/api/types/ide-intelligence';
  import Badge from '../../../lib/components/Badge.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { ide } from '../ideStore.svelte';
  import { listingLanguages, repoLanguages, repoLanguageLabels, type RepoTech } from '../shell/bulkRepoModel';
  import { scanFolderPages } from '../shell/scanFolderPages';
  import type { IdeFsTreeResp } from '../store/ideTypes';

  let { path, refresh }: { path: string; refresh: number } = $props();
  let visible = $state(false);
  let languages = $state.raw<RepoTech[] | null>(null);
  let error = $state('');
  let retry = $state(0);
  let expanded = $state(false);
  let nestedRetry = $state(0);
  let nestedError = $state('');
  let nested = $state.raw<{ path: string; name: string; techs: RepoTech[] }[] | null>(null);
  const entries = $derived(ide.childrenByDir[path] ?? (path === ide.target.root ? ide.treeRootEntries : undefined));
  const local = $derived(ide.target.kind === 'local');

  // Only mounted and visible module rows request a profile. No project-open
  // directory walk or dependency on whether its tree node was expanded.
  function observe(node: HTMLElement) {
    const observer = new IntersectionObserver(([entry]) => {
      visible = !!entry?.isIntersecting;
    });
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }

  async function readLanguages(root: string, signal: AbortSignal): Promise<RepoTech[]> {
    try {
      const repo = await api.post<IdeScannedRepo>('/ide/projects/modules/languages', { kind: 'local', root }, signal);
      return repoLanguages(repo);
    } catch (e) {
      const status = (e as { status?: number } | null)?.status;
      if (signal.aborted || (status !== 404 && status !== 405 && status !== 501)) throw e;
      // Older daemons support listing the folder. Never retry access errors
      // through a different route.
      const query = new URLSearchParams({ kind: 'local', root, show_hidden: 'true' });
      const tree = await api.get<IdeFsTreeResp>(`/ide/fs/tree?${query}`, signal);
      return listingLanguages(tree.entries);
    }
  }

  $effect(() => {
    if (!visible) return;
    // Reload on explicit refresh or when an IDE file operation updates this
    // module's own listing. SDK selection lives in the parent's settings draft.
    void refresh;
    void retry;
    const currentEntries = entries;
    error = '';
    if (!local) {
      languages = currentEntries ? listingLanguages(currentEntries) : null;
      return;
    }
    const request = new AbortController();
    languages = null;
    void readLanguages(path, request.signal).then(result => {
      if (!request.signal.aborted) languages = result;
    }).catch(e => {
      if (!request.signal.aborted) error = loadErrorText(e);
    });
    return () => request.abort();
  });

  // Checking for child modules is explicit. It reuses the paged one-level
  // scanner, never attaching the results or changing project settings.
  $effect(() => {
    if (!expanded || !local) return;
    void refresh;
    void nestedRetry;
    const request = new AbortController();
    nested = null;
    nestedError = '';
    void scanFolderPages(path, request.signal).then(result => {
      if (!result || request.signal.aborted) return;
      nested = result.entries.flatMap(e => {
        const techs = result.techByPath[e.path];
        return techs?.length ? [{ path: e.path, name: e.name, techs }] : [];
      });
    }).catch(e => {
      if (!request.signal.aborted) nestedError = loadErrorText(e);
    });
    return () => request.abort();
  });
</script>

<div class="languages" use:observe data-testid="ide-module-languages">
  {#if error}
    <LoadState what="module languages" variant="compact" {error} empty onretry={() => retry++} />
  {:else if !languages}
    <span>{local ? 'Checking languages…' : 'Folder listing unavailable'}</span>
  {:else if !languages.length}
    <span>No recognized manifest</span>
  {:else}
    {#each languages as lang (lang)}
      <Badge tone="neutral" variant="outline" label={repoLanguageLabels[lang]} />
    {/each}
  {/if}
  {#if local}
    <button type="button" class="btn small ghost" aria-expanded={expanded}
      onclick={() => (expanded = !expanded)}>{expanded ? 'Hide submodules' : 'Check submodules'}</button>
  {/if}
</div>
{#if local && expanded}
  <LoadState what="submodules" variant="compact" error={nestedError} empty={!nested?.length}
    loading={nested === null && !nestedError} onretry={() => nestedRetry++}>
    {#snippet emptyView()}<span class="empty">No recognized manifests in immediate subfolders.</span>{/snippet}
    <ul>
      {#each nested ?? [] as child (child.path)}
        <li title={child.path}><bdi>{child.name}</bdi> · {child.techs.map(t => repoLanguageLabels[t]).join(', ')}</li>
      {/each}
    </ul>
  </LoadState>
{/if}

<style>
  .languages, .empty, ul { color: var(--text-dim); font-size: var(--fs-xs); }
  .languages { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
  ul { max-block-size: 28dvh; overflow-y: auto; margin: 4px 0; padding-inline-start: 18px; overflow-wrap: anywhere; }
</style>
