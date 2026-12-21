<script lang="ts">
  // Keep BuildLog mounted under the sheet. Returning restores its exact
  // selected stage, line, folds and cursor, without invoking a job action.
  import { onDestroy, onMount, untrack } from 'svelte';
  import { api } from '../../../lib/api/client';
  import { gitApi } from '../../../lib/api/git';
  import { copyWithToast } from '../../../lib/clipboard';
  import type { CommitDetail, DiffResp, PrListResp, Repo, RepoFileAtRevResp } from '../../../lib/api/types';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { openExternal, safeHttpUrl } from '../../../lib/external';
  import { isBroadNonProjectRootClient } from '../../../lib/fileUri';
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import DiffViewer from '../../../lib/diff/DiffViewer.svelte';
  import { repoDiffFileLoader } from '../../../lib/diff/diff-load';
  import { jenkinsExtApi } from './jenkinsExtApi';
  import { fullRevision, relatedChanges, sameBuild, type BuildReference } from './buildRevision';

  let { reference: ref, onclose }: { reference: BuildReference; onclose: () => void } = $props();
  const sha = untrack(() => fullRevision(ref.revision));
  const scope = untrack(() => ws.currentId);
  const user = untrack(() => auth.me?.id);
  const allowed = $derived(!!scope && (!ref.workspace || ref.workspace === scope) && user === auth.me?.id &&
    scope === ws.currentId && auth.can('git', 'view') && auth.can('ci', 'view'));
  let list = $state.raw<Repo[]>([]);
  let selected = $state('');
  const repo = $derived(list.find(r => r.id === selected));
  let commit = $state.raw<CommitDetail | null>(null);
  let diff = $state.raw<DiffResp | null>(null);
  let assertionFile = $state.raw<RepoFileAtRevResp | null>(null);
  let assertionError = $state('');
  const compact = $derived(diff && diff.files.length === 1 && !diff.files[0].hunks_omitted &&
    !diff.truncated && (diff.total_added ?? 100) + (diff.total_deleted ?? 100) < 6);
  const assertionSnippet = $derived.by(() => {
    if (!ref.assertion || !assertionFile?.exists || assertionFile.binary || !assertionFile.content) return [];
    const lines = assertionFile.content.split('\n');
    const target = Math.max(1, Math.min(lines.length, ref.assertion.line));
    const from = Math.max(1, target - 8);
    const to = Math.min(lines.length, target + 8);
    return lines.slice(from - 1, to).map((text, idx) => ({
      no: from + idx,
      text,
      hit: from + idx === target,
    }));
  });
  let loading = $state(false);
  let error = $state('');
  let prs = $state.raw<PrListResp | null>(null);
  let looking = $state(false);
  let prError = $state('');
  let work: AbortController | undefined;

  onMount(() => { if (allowed && sha) void load(); });
  onDestroy(() => work?.abort());

  async function load(choice = selected) {
    work?.abort();
    const ctl = new AbortController();
    work = ctl;
    const { signal } = ctl;
    selected = choice;
    loading = true;
    looking = false;
    error = prError = assertionError = '';
    commit = prs = diff = assertionFile = null;
    if (!sha || !allowed || !scope) { loading = false; return; }
    let failure = 'Couldn’t verify the selected build. Check your Jenkins access.';
    try {
      const live = await jenkinsExtApi.verifyBuild(ref.controller, ref.job, ref.number, signal);
      if (signal.aborted || !allowed) return;
      if (!sameBuild(ref, live.detail)) {
        error = 'Jenkins now reports a different revision for this build. Return to the build and refresh it.';
        return;
      }
      failure = 'Couldn’t load the repositories in this workspace. Check your Git access.';
      const repos = await api.get<Repo[]>(`/workspaces/${encodeURIComponent(scope)}/repos`, signal, { noDedupe: true });
      if (signal.aborted || !allowed) return;
      list = repos.filter(r => r.workspace_id === scope && !isBroadNonProjectRootClient(r.path));
      if (!choice && list.length === 1) selected = list[0].id;
      const target = list.find(r => r.id === selected);
      if (!target) { selected = ''; return; }
      failure = 'This revision is unavailable here. Check access, choose another repository or fetch the missing commit in Git.';
      const data = await api.get<CommitDetail>(`/repos/${encodeURIComponent(target.id)}/commits/${encodeURIComponent(sha)}`, signal, { noDedupe: true });
      if (signal.aborted || !allowed) return;
      if (fullRevision(data.sha) !== sha) { error = 'Git returned a different revision. The change is hidden.'; return; }
      failure = 'Couldn’t load the change for this revision. Check your Git access.';
      const change = await api.get<DiffResp>(`/repos/${encodeURIComponent(target.id)}/diff?target=${encodeURIComponent(`commit:${sha}`)}`, signal, { noDedupe: true });
      if (signal.aborted || !allowed) return;
      diff = change;
      commit = data;
      // OT-25.07: load the exact assertion file at the pinned revision even if unchanged in this commit.
      if (ref.assertion) {
        try {
          const f = await gitApi.fileAtRev(target.id, ref.assertion.path, sha, signal);
          if (!signal.aborted && allowed) {
            assertionFile = f;
            if (!f.exists) assertionError = `${ref.assertion.path} was not found at ${sha.slice(0, 12)}.`;
          }
        } catch {
          if (!signal.aborted) assertionError = `Couldn’t read ${ref.assertion.path} at ${sha.slice(0, 12)}.`;
        }
      }
    } catch {
      if (!signal.aborted) error = failure;
    } finally {
      if (!signal.aborted) loading = false;
    }
  }

  async function findPrs() {
    const target = repo;
    if (!target || !allowed || !commit || looking || !work) return;
    const { signal } = work;
    looking = true;
    prError = '';
    try {
      const result = await api.get<PrListResp>(`/repos/${encodeURIComponent(target.id)}/prs?state=open&page=1&per_page=50`, signal, { noDedupe: true });
      if (!signal.aborted && allowed) prs = result;
    } catch {
      if (!signal.aborted) prError = 'Couldn’t read open pull requests. Check your account access.';
    } finally {
      if (!signal.aborted) looking = false;
    }
  }
</script>

<Modal title="Build change" width={910} {onclose}>
  {#snippet children()}
    <div class="review">
      <strong>{ref.controllerName} · {ref.job} #{ref.number}{ref.origin ? ' · ' + ref.origin : ''}</strong>
      <div class="mono" dir="ltr">{ref.branch?.replace(/^refs\/remotes\/origin\//, '')} · {ref.revision}</div>
      {#if ref.failed.length}<div class="failure">Failed · {ref.failed.join(' · ')}</div>{/if}
      <div class="dim">Return to {ref.stage}{ref.anchor ? ' · Log line ' + (ref.anchor.line + 1) : ''}</div>
      {#if !allowed}
        <div>Open this controller’s workspace with CI and Git view access to inspect the change.</div>
      {:else if !sha}
        <div>Jenkins supplied an incomplete revision. Copy the revision from the build and check it in Git.</div>
      {:else}
        {#if list.length > 1}
          <label>Local repository
            <select value={selected} onchange={event => void load(event.currentTarget.value)}>
              <option value="">Choose the repository that contains this revision</option>
              {#each list as item (item.id)}<option value={item.id}>{item.name} · {item.path}</option>{/each}
            </select>
          </label>
        {/if}
        {#if loading || error}
          <LoadState what="the build change" {loading} {error} empty variant="compact" onretry={() => void load()} />
        {:else if !list.length}
          <div>No repositories in this workspace. Add the local checkout in Git.</div>
        {:else if commit && repo}
          <div><strong>{repo.name}</strong> · {commit.subject}</div>
          {#if repo.git_account_id}
            {#if looking || prError}
              <LoadState what="related pull requests" loading={looking} error={prError} empty variant="compact" onretry={findPrs} />
            {:else if prs}
              {@const matches = relatedChanges(ref, prs.items)}
              <div class="related">
                {#each matches as row (row.pr.number)}
                  <div>{row.basis} ·
                    {#if safeHttpUrl(row.pr.url)}
                      <button class="btn link small" onclick={() => void openExternal(row.pr.url)} title="Open pull request in browser">#{row.pr.number} {row.pr.title} ↗</button>
                    {:else}#{row.pr.number} {row.pr.title}{/if}
                  </div>
                {:else}<span>No match among the open pull requests checked.</span>{/each}
                {#if prs.has_more}<span class="dim">Only the first {prs.items.length} open pull requests were checked.</span>{/if}
              </div>
            {:else}
              <button class="btn small ghost" onclick={findPrs}>Check open pull requests</button>
            {/if}
          {/if}
          {#if ref.assertion}
            <div class="assertion-source" data-testid="jk-assertion-source">
              <div class="assertion-head">
                <strong class="mono" dir="ltr">{ref.assertion.path}:{ref.assertion.line} @ {sha.slice(0, 12)}</strong>
                <button
                  type="button"
                  class="btn small ghost"
                  onclick={() => void copyWithToast(`git show ${sha}:${ref.assertion!.path}`, 'git show command')}
                >
                  Copy git show
                </button>
              </div>
              {#if ref.assertion.message}
                <div class="failure mono">{ref.assertion.message}</div>
              {/if}
              {#if assertionError}
                <div class="dim">{assertionError}</div>
              {:else if assertionSnippet.length > 0}
                <div class="code-box mono" dir="ltr">
                  {#each assertionSnippet as ln (ln.no)}
                    <div class="code-line" class:hit={ln.hit}>
                      <span class="lno">{ln.no}</span>
                      <span class="ltxt">{ln.text}</span>
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          {/if}
          {#if diff?.files.length}
            <div class="diff" class:compact={!!compact}><DiffViewer {diff} loadFile={repoDiffFileLoader(repo.id, `commit:${sha}`)} stateKey="ci:{repo.id}:{sha}" /></div>
          {:else}
            <div>No changed files in this revision.</div>
          {/if}
        {/if}
      {/if}
    </div>
  {/snippet}
  {#snippet footer()}
    <button class="btn primary" onclick={onclose}>Return to build #{ref.number}</button>
  {/snippet}
</Modal>

<style>
  .review { display: flex; flex-direction: column; gap: 8px; overflow-wrap: anywhere; }
  .mono, .dim, .related { font-size: var(--fs-s); }
  .failure { color: var(--danger); }
  .review > button { align-self: flex-start; }
  select { display: block; inline-size: 100%; margin-block-start: 4px; }
  .diff { display: flex; flex-direction: column; block-size: clamp(200px, 48vh, 500px); min-inline-size: 0; overflow: hidden; }
  .diff.compact { block-size: clamp(220px, 32vh, 320px); }
  .related { max-block-size: 18vh; overflow: auto; }
  .related button { max-inline-size: 100%; white-space: normal; text-align: start; block-size: auto; }
  .assertion-source {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .assertion-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .code-box {
    max-block-size: 240px;
    overflow: auto;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-xs);
    line-height: 1.5;
  }
  .code-line {
    display: grid;
    grid-template-columns: 4em minmax(0, 1fr);
    padding-inline: 6px;
    white-space: pre;
  }
  .code-line.hit {
    background: var(--danger-soft);
    font-weight: 600;
  }
  .lno {
    color: var(--text-dim);
    text-align: end;
    padding-inline-end: 8px;
    user-select: none;
  }
</style>
