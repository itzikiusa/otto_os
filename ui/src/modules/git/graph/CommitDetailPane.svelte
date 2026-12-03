<script lang="ts">
  // The body of History's Detail pane (arch-1-09: split out of GraphView.svelte):
  // the WIP staging panel when the working-tree row is selected, otherwise the
  // selected commit's header (sha, refs, subject, author, the "on <branch>"
  // hint) over its summary-first diff. GraphView owns the pane (DetailPane:
  // its title, Close and width) and the selection (graphSelection.svelte.ts).
  import type { CommitInfo, RepoStatusResp } from '../../../lib/api/types';
  import { rel } from '../../../lib/stores/now.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { forgeLabel, prStepPossible } from '../../../lib/gitNextStep';
  import { router } from '../../../lib/router.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import WipPanel from '../WipPanel.svelte';
  import GraphCommitDiff from '../graph-commit-diff.svelte';
  import RefChip from './RefChip.svelte';
  import type { RefChip as Chip } from '../ref-menus';

  interface Props {
    repoId: string;
    status: RepoStatusResp;
    onstatus: (s: RepoStatusResp) => void;
    onresolve?: () => void;
    /** The pane is a sheet (a phone, a narrow tablet): the WIP list opens no diff by itself. */
    compact: boolean;
    wipSelected: boolean;
    selectedSha: string | null;
    selectedCommit: CommitInfo | null;
    /** The selected commit's ref chips (GraphView's `chipsFor`). */
    chips: Chip[];
    stashLabel: (sha: string) => string;
    /** The branch the highlighted spine resolves to, if any. */
    selectedBranch: string | null;
    diffSha: string | null;
    diffHeld: boolean;
    onresume: () => void;
    onfiletools: (e: MouseEvent, path: string) => void;
    oncommitmenu?: (e: MouseEvent, commit: CommitInfo) => void;
    oncommitted: (sha: string) => void;
  }
  let {
    repoId,
    status,
    onstatus,
    onresolve,
    compact,
    wipSelected,
    selectedSha,
    selectedCommit,
    chips,
    stashLabel,
    selectedBranch,
    diffSha,
    diffHeld,
    onresume,
    onfiletools,
    oncommitmenu,
    oncommitted,
  }: Props = $props();

  const repo = $derived(git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId) ?? null);
  // A pushed, clean HEAD: the commit card's next step (Create / Open pull
  // request) above its detail. Push and Publish are the header's verbs.
  const CommitCardLazy = lazyComponent(() => import('../CommitCard.svelte'));
  const showStep = $derived(!!repo && chips.some((c) => c.current) && prStepPossible({
    changes: status.changes.length, branch: status.branch, upstream: status.upstream, ahead: status.ahead,
    remote: !!repo.remote_url, forge: !!forgeLabel(repo), prNumber: null,
  }));

  /** The shared relative-time label (content.md §7), compact for dense rows. */
  function fmtDate(iso: string): string {
    return rel(iso, { compact: true });
  }
  function fmtDateTitle(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? '' : d.toLocaleString();
  }

  /** Split optional multi-line commit message/body from the subject. */
  const commitMessage = $derived.by(() => {
    if (!selectedCommit) return { subject: '', body: '' };
    const extraBody = (selectedCommit as CommitInfo & { body?: string | null }).body?.trim() ?? '';
    const nl = selectedCommit.subject.indexOf('\n');
    if (nl === -1) return { subject: selectedCommit.subject, body: extraBody };
    const head = selectedCommit.subject.slice(0, nl).trim();
    const rest = selectedCommit.subject.slice(nl + 1).trim();
    return { subject: head, body: [rest, extraBody].filter(Boolean).join('\n\n') };
  });

  function copySha(e: MouseEvent, c: CommitInfo): void {
    const value = e.shiftKey ? c.sha : c.short_sha;
    void copyWithToast(value, e.shiftKey ? 'full SHA' : 'SHA');
  }
</script>

<div class="detail-panel">
  {#if wipSelected}
    <!-- Every change counts as included (the message is drafted only on request), the first
         file's diff opens beside the list (an inline pane). The pane's Close
         closes it. -->
    <WipPanel {repoId} {status} {onstatus} {oncommitted} {onresolve} remote={!!repo?.remote_url} selectFirst={!compact} includeAll />
  {:else if selectedSha === null}
    <div class="detail-empty">
      <span class="detail-empty-label">COMMIT</span>
      <span class="dim detail-empty-hint">select a commit</span>
    </div>
  {:else if selectedCommit !== null}
    {#if showStep && repo}
      <LazyMount lazy={CommitCardLazy} what="the next step" quiet props={{ repo, layout: 'step', onopenpr: (n: number) => router.go(`git/${repoId}/pr/${n}`) }} />
    {/if}
    <div class="detail-header">
      <div class="detail-header-main">
        <!-- One line that never wraps: sha, then the refs (each ellipsizes its
             own label, the group shrinks first). -->
        <div class="detail-title-row">
          <button
            type="button"
            class="mono detail-sha"
            title="Copy {selectedCommit.short_sha} (Shift-click to copy full SHA {selectedCommit.sha})"
            aria-label="Copy commit SHA {selectedCommit.short_sha}"
            onclick={(e) => copySha(e, selectedCommit)}
          >{selectedCommit.short_sha}</button>
          <span class="detail-refs">
            {#each chips as chip}
              <RefChip
                {chip}
                label={chip.kind === 'stash' ? stashLabel(selectedCommit.sha) : chip.label}
                title={chip.worktree && !chip.current
                  ? `Worktree · ${chip.label}`
                  : chip.current
                    ? `Checked out · ${chip.label}`
                    : chip.label}
              />
            {/each}
          </span>
          {#if oncommitmenu}
            <button
              type="button"
              class="icon-btn detail-more"
              aria-haspopup="menu"
              aria-label="Commit actions"
              title="Commit actions"
              onclick={(e) => oncommitmenu?.(e, selectedCommit)}
            ><Icon name="more" size={14} /></button>
          {/if}
        </div>
        <div class="detail-subject">{commitMessage.subject}</div>
        {#if commitMessage.body}
          <pre class="detail-body">{commitMessage.body}</pre>
        {/if}
        <div class="detail-meta">
          <span class="detail-author">{selectedCommit.author}</span>
          <span class="dim detail-dot">·</span>
          <span class="dim detail-date" title={fmtDateTitle(selectedCommit.date)}>{fmtDate(selectedCommit.date)}</span>
          {#if selectedBranch && !chips.some((c) => c.label === selectedBranch)}
            <span class="on-branch-hint" title="On branch {selectedBranch}">
              <Icon name="branch" size={12} /><span class="chip-label">{selectedBranch}</span>
            </span>
          {/if}
        </div>
      </div>
    </div>

    <!-- Diff area: summary-first, per-file lazy (see graph-commit-diff). -->
    <GraphCommitDiff {repoId} sha={diffSha} held={diffHeld} {onresume} {onfiletools} />
  {/if}
</div>

<style>
  .detail-panel {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    background: var(--surface);
  }
  .detail-empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    height: 100%;
    gap: 6px;
  }
  .detail-empty-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    color: var(--text-dim);
    text-transform: uppercase;
  }
  .detail-empty-hint {
    font-size: var(--fs-s);
  }
  .detail-header {
    flex-shrink: 0;
    padding: 10px 12px 8px;
    border-bottom: 1px solid var(--border);
    background: var(--surface-2);
  }
  .detail-header-main {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .detail-title-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .detail-sha {
    flex-shrink: 0;
    padding: 1px 4px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    font-weight: 600;
    letter-spacing: .06em;
    cursor: pointer;
  }
  .detail-sha:hover {
    background: var(--accent-soft);
  }
  .detail-sha:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .detail-more {
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .detail-body {
    margin: 2px 0 0;
    padding: 6px 8px;
    max-height: 160px;
    overflow: auto;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .detail-refs {
    display: flex;
    align-items: center;
    gap: 4px;
    flex: 1;
    min-width: 0;
    overflow: hidden;
  }
  .detail-refs :global(.ref-chip) {
    flex-shrink: 1;
    min-width: 0;
  }
  .detail-subject {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    line-height: 1.35;
    word-break: break-word;
  }
  .detail-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-size: var(--fs-xs);
  }
  .detail-author {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .detail-dot {
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .detail-date {
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  /* "on <branch>" hint in the open commit's detail header. */
  .on-branch-hint {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    min-width: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--surface-2);
    white-space: nowrap;
  }
  .chip-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }

</style>
