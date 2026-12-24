<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  // The body of History's Detail pane (arch-1-09: split out of GraphView.svelte):
  // the WIP staging panel when the working-tree row is selected, otherwise the
  // selected commit's header (sha, refs, subject, author, the "on <branch>"
  // hint) over its summary-first diff. GraphView owns the pane (DetailPane:
  // its title, Close and width) and the selection (graphSelection.svelte.ts).
  import type { CommitInfo, RepoStatusResp } from '../../../lib/api/types';
  import { rel } from '../../../lib/stores/now.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { gitApi } from '../../../lib/api/git';
  import { forgeLabel, prStepPossible } from '../../../lib/gitNextStep';
  import { router } from '../../../lib/router.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import WipPanel from '../WipPanel.svelte';
  import GraphCommitDiff from '../graph-commit-diff.svelte';
  import RefChip from './RefChip.svelte';
  import { forgeOf, linkIssues } from '../forgeLinks';
  import { openExternal } from '../../../lib/external';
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
    summaryOnly: boolean;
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
    summaryOnly,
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
    return Number.isNaN(d.getTime()) ? '' : formatDateTime(d);
  }

  // The list row carries only the subject; the body comes from the commit's
  // own record (G-159), read once per sha.
  let detail = $state.raw<{ sha: string; body: string } | null>(null);
  $effect(() => {
    const sha = selectedCommit?.sha;
    if (!sha) return;
    void gitApi.commitDetail(repoId, sha).then(
      (d) => { if (selectedCommit?.sha === sha) detail = { sha, body: d.body }; },
      () => {},
    );
  });

  /** Split optional multi-line commit message/body from the subject. */
  const commitMessage = $derived.by(() => {
    if (!selectedCommit) return { subject: '', body: '' };
    const extraBody = detail?.sha === selectedCommit.sha ? detail.body.trim() : '';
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
        <h2 class="detail-subject" dir="auto">{#each linkIssues(commitMessage.subject, forgeOf(repo?.remote_url, repo?.forge ?? repo?.provider)) as part, i (i)}{#if part.href}<a class="issue-link" href={part.href} title="Open {part.href}" onclick={(e) => { e.preventDefault(); void openExternal(part.href); }}>{part.text}</a>{:else}{part.text}{/if}{/each}</h2>
        {#if commitMessage.body}
          <pre class="detail-body">{commitMessage.body}</pre>
        {/if}
        <div class="detail-meta">
          <button
            type="button"
            class="mono detail-sha"
            title="Copy {selectedCommit.short_sha} (Shift-click to copy full SHA {selectedCommit.sha})"
            aria-label="Copy commit SHA {selectedCommit.short_sha}"
            onclick={(e) => copySha(e, selectedCommit)}
          ><Icon name="copy" size={12} />{selectedCommit.short_sha}</button>
          <span class="detail-author" title={selectedCommit.author}>{selectedCommit.author}</span>
          <span class="dim detail-date" title={fmtDateTitle(selectedCommit.date)}>{fmtDate(selectedCommit.date)}</span>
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
            {#if selectedBranch && !chips.some((c) => c.label === selectedBranch)}
              <span class="on-branch-hint" title="On branch {selectedBranch}">
                <Icon name="branch" size={12} /><span class="chip-label">{selectedBranch}</span>
              </span>
            {/if}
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
      </div>
    </div>

    <!-- Diff area: summary-first, per-file lazy (see graph-commit-diff). -->
    <GraphCommitDiff {repoId} sha={diffSha} held={diffHeld} {summaryOnly} {onresume} {onfiletools} />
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
  .detail-panel > :global(.wip-panel) { flex: 1; height: auto; }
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
    max-block-size: 42%;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 12px 14px 8px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
  }
  .detail-header-main {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .detail-sha {
    flex-shrink: 0;
    min-block-size: 26px;
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    padding: 1px 4px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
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
    padding: 2px 0;
    max-height: 160px;
    overflow: auto;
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
    flex: 1 1 160px;
    flex-wrap: wrap;
    min-width: 0;
    max-block-size: 12em; /* six rows of chips before it scrolls */
    overflow-y: auto;
  }
  .detail-refs:empty { display: none; }
  .detail-refs :global(.ref-chip), .detail-refs :global(.chip-label) {
    max-inline-size: 100%;
    min-width: 0;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .issue-link { color: var(--accent-text); }
  .detail-subject {
    margin: 0;
    font-size: var(--fs-xl);
    font-weight: 600;
    color: var(--text);
    line-height: 1.35;
    overflow-wrap: anywhere;
  }
  .detail-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding-block-start: 4px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .detail-author {
    overflow-wrap: anywhere;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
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
