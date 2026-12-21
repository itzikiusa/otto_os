<script lang="ts">
  import { api } from '../../lib/api/client';
  import type { RepoStatusResp } from '../../lib/api/types';
  import { git } from '../../lib/stores/git.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  let { repoId, status }: { repoId: string; status: RepoStatusResp } = $props();

  // OT-13.07: Preview submodule gitlink pointer changes (including unstaged
  // advances) with nested commit summaries directly in the WIP changes view.
  interface DaemonSubmodulePointerPreview {
    path: string;
    old_sha: string;
    new_sha: string;
    direction: string;
    staged: boolean;
    nested_commits: { sha: string; short_sha: string; author: string; subject: string }[];
    commit_count: number;
    summary: string;
  }
  let submodulePreviews = $state.raw<DaemonSubmodulePointerPreview[]>([]);
  $effect(() => {
    const id = repoId;
    const changeCountNow = status.changes.length;
    void git.liveRev[id];
    if (changeCountNow === 0) {
      submodulePreviews = [];
      return;
    }
    const ctl = new AbortController();
    api
      .get<DaemonSubmodulePointerPreview[]>(`/repos/${encodeURIComponent(id)}/submodules/pointer-preview`, ctl.signal)
      .then((rows) => {
        if (!ctl.signal.aborted && id === repoId) submodulePreviews = rows ?? [];
      })
      .catch(() => {
        if (!ctl.signal.aborted && id === repoId) submodulePreviews = [];
      });
    return () => ctl.abort();
  });
</script>

{#if submodulePreviews.length > 0}
  <div class="wp-submodules" data-testid="wip-submodule-previews" aria-label="Submodule pointer changes">
    {#each submodulePreviews as sub (`${sub.path}:${sub.staged}`)}
      <div class="wp-sub-card">
        <div class="wp-sub-head">
          <Icon name="branch" size={12} />
          <span class="mono">{sub.path}</span>
          <span class="mono dim">{sub.old_sha.slice(0, 7)} → {sub.new_sha.slice(0, 7)}</span>
          <span class="dim">({sub.staged ? 'staged' : 'unstaged'} · {sub.direction})</span>
        </div>
        {#if sub.nested_commits.length > 0}
          <ul class="wp-sub-commits">
            {#each sub.nested_commits.slice(0, 5) as nc (nc.sha)}
              <li><span class="mono">{nc.short_sha}</span> {nc.subject} <span class="dim">({nc.author})</span></li>
            {/each}
          </ul>
        {/if}
      </div>
    {/each}
  </div>
{/if}

<style>
  .wp-submodules {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 6px 10px;
  }
  .wp-sub-card {
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    font-size: var(--fs-xs);
  }
  .wp-sub-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .wp-sub-commits {
    margin: 4px 0 0;
    padding-inline-start: 16px;
    display: grid;
    gap: 2px;
  }
</style>
