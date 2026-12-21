<script lang="ts">
  // The PR workspace's quick file access, under the PR list: every file of the
  // PR in front with its Viewed tick, +/− and comment count. A click jumps to
  // the file in the Code tab (bringing that tab to the front); the tick is the
  // same Viewed mark as the diff's (shared through prFilesBridge, persisted
  // per file content). Made for reading a big PR one file at a time: a
  // progress line, "Next unviewed", "Hide viewed", and the row of the file at
  // the top of the diff follows the reader. The tree is DiffFileTree, the same
  // one as the diff's own navigator rail. ⌘/Ctrl-click picks files, and the
  // ✦ button or a row's menu asks the PR's agent thread to explain them.
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { plural } from '../../lib/plural';
  import { copyWithToast } from '../../lib/clipboard';
  import { router } from '../../lib/router.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { buildIdeRoute } from './gitQuickJump';
  import DiffFileTree from './DiffFileTree.svelte';
  import { buildNavTree, nextUnviewed as nextUnviewedOf, type NavDir } from './diff-pr';
  import { prFilesBridge, prFilesKey } from './prFilesBridge.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { prAgentBridge } from './pr-agent-bridge.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import type { FileDiff } from '../../lib/api/types';
  import {
    groupFilesBySubsystem,
    identifyGeneratedAndSourcePairs,
    loadFileGroupMode,
    saveFileGroupMode,
    verifySubsystemActionRevision,
    type FileGroupMode,
    type SubsystemGroupingResult,
  } from './prFileGrouping';

  interface Props {
    repoId: string;
    number: number;
    collapsed: boolean;
    ontogglecollapsed: () => void;
  }
  let { repoId, number, collapsed, ontogglecollapsed }: Props = $props();

  const key = $derived(prFilesKey(repoId, number));
  const feed = $derived(prFilesBridge.feed?.key === key ? prFilesBridge.feed : null);

  const HIDE_KEY = 'otto_pr_files_hide_viewed';
  let hideViewed = $state((() => { try { return localStorage.getItem(HIDE_KEY) === '1'; } catch { return false; } })());
  function toggleHideViewed(): void {
    hideViewed = !hideViewed;
    try { localStorage.setItem(HIDE_KEY, hideViewed ? '1' : '0'); } catch { /* not persisted */ }
  }
  let groupMode = $state<FileGroupMode>(loadFileGroupMode());
  function toggleGroupMode(): void {
    groupMode = groupMode === 'subsystem' ? 'path' : 'subsystem';
    saveFileGroupMode(groupMode);
  }
  let filter = $state('');
  const commentedOnly = $derived(prFilesBridge.commentedKey === key);
  $effect(() => {
    const owner = key;
    if (collapsed) return;
    return () => {
      if (prFilesBridge.commentedKey === owner) prFilesBridge.commentedKey = null;
    };
  });
  function toggleCommented(): void {
    const source = feed;
    if (!source) return;
    const path = commentedOnly ? source.current : order.find((p) =>
      (!shown || shown.has(p)) && source.commentCounts.has(p));
    prFilesBridge.commentedKey = commentedOnly ? null : key;
    if (path) open(path);
  }

  const files = $derived(feed?.files ?? []);
  const showFilter = $derived((feed?.unfilteredCount ?? files.length) > 8 || !!filter);
  const repoPath = $derived(
    git.allRepos.find((r) => r.id === repoId)?.path ?? git.repos.find((r) => r.id === repoId)?.path ?? null,
  );
  const commentedCount = $derived(
    feed ? files.reduce((n, f) => n + ((feed.commentCounts.get(f.path) ?? 0) > 0 ? 1 : 0), 0) : 0,
  );
  const tree = $derived(buildNavTree(files));
  /** Files left by the name filter and "Hide viewed" (null = every file). The
   *  current file stays while it is open, even once ticked. */
  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    if (!feed || (!q && !hideViewed)) return null;
    return new Set(files.filter((f) =>
      (!hideViewed || !feed.viewed.has(f.path) || f.path === feed.current)
      && (!q || f.path.toLowerCase().includes(q))).map((f) => f.path));
  });

  const scoped = $derived(shown ? files.filter((f) => shown?.has(f.path)) : files);
  const limited = $derived((feed?.unfilteredCount ?? files.length) !== scoped.length);
  const viewedCount = $derived(feed ? scoped.reduce((n, f) => n + (feed.viewed.has(f.path) ? 1 : 0), 0) : 0);
  const subsystemGrouping = $derived(
    groupMode === 'subsystem'
      ? groupFilesBySubsystem(scoped, {
          headSha: feed?.headSha ?? null,
          viewed: feed?.viewed,
          commentCounts: feed?.commentCounts,
        })
      : null,
  );
  const generatedReport = $derived(
    identifyGeneratedAndSourcePairs(scoped, { headSha: feed?.headSha ?? null }),
  );
  const generatedPairByPath = $derived(
    new Map(generatedReport.pairs.map((p) => [p.generatedPath, p])),
  );

  function open(path: string): void {
    void prFilesBridge.open(key, path);
  }
  /** The files in tree order (what "next" means to someone reading the tree). */
  const order = $derived.by(() => {
    const out: string[] = [];
    const walk = (d: NavDir): void => {
      for (const sub of d.dirs) walk(sub);
      for (const f of d.files) out.push(f.path);
    };
    walk(tree);
    return out;
  });
  /** The first unviewed file after the current one, in tree order (wrapping). */
  const nextUnviewed = $derived(feed ? nextUnviewedOf(order, feed.viewed, feed.current) : null);
  /** Tick the current file viewed and move on — the one-file-at-a-time loop. */
  function viewedAndNext(): void {
    if (!feed) return;
    const cur = feed.current;
    if (cur && !feed.viewed.has(cur)) feed.toggleViewed(cur);
    if (nextUnviewed && nextUnviewed !== cur) open(nextUnviewed);
  }

  // Files picked for "Explain" (this PR's only).
  let picked = $state.raw<ReadonlySet<string>>(new Set());
  $effect(() => { void key; picked = new Set(); });
  function togglePick(path: string): void {
    const next = new Set(picked);
    if (!next.delete(path)) next.add(path);
    picked = next;
  }
  function explain(paths: string[]): void {
    if (paths.length > 0) prAgentBridge.ask(repoId, number, { kind: 'files', paths });
  }
  /** The ✦ button: the picked files, else the file the reader is on. */
  const explainTarget = $derived(picked.size > 0 ? [...picked] : feed?.current ? [feed.current] : []);
  async function applyScopedViewed(
    viewed: boolean,
    capturedScope: readonly FileDiff[],
    capturedGrouping: SubsystemGroupingResult | null,
    capturedHead: string | null,
  ): Promise<void> {
    const liveFeed = feed;
    if (!liveFeed) return;
    const liveHead = liveFeed.headSha ?? null;
    // OT-14.12: Check revision pin captured when the actions menu opened so a
    // push to H2 that added new unreviewed files is never silently marked viewed.
    const groupingToCheck =
      capturedGrouping ??
      groupFilesBySubsystem(capturedScope, { headSha: capturedHead });
    if (capturedHead && liveHead && capturedHead !== liveHead) {
      const verdict = verifySubsystemActionRevision(
        groupingToCheck,
        liveHead,
        viewed ? 'marking files viewed' : 'resetting viewed marks',
      );
      if (verdict.needsReconfirmation) {
        const ok = await confirmer.ask(
          `${verdict.detail} Only the ${plural(capturedScope.length, 'file')} present at ${capturedHead.slice(0, 7)} will be updated.`,
          {
            title: verdict.headline,
            confirmLabel: verdict.confirmLabel,
            cancelLabel: 'Cancel',
          },
        );
        if (!ok) return;
      }
    }
    const latestFeed = feed;
    if (!latestFeed) return;
    const capturedPaths = new Set(capturedScope.map((f) => f.path));
    const targetFiles = latestFeed.files.filter((f) => capturedPaths.has(f.path));
    if (targetFiles.length === 0) return;
    if (latestFeed.setAllViewed) {
      latestFeed.setAllViewed(viewed, targetFiles);
      return;
    }
    for (const f of targetFiles) {
      if (latestFeed.viewed.has(f.path) !== viewed) latestFeed.toggleViewed(f.path);
    }
  }
  function headerMenu(e: MouseEvent): void {
    if (!feed) return;
    // Snapshot scope, grouping, and revision when opening the menu (OT-14.12).
    const capturedScope = [...scoped];
    const capturedGrouping = subsystemGrouping;
    const capturedHead = feed.headSha ?? null;
    const allViewed = capturedScope.length > 0 && viewedCount === capturedScope.length;
    ctxMenu.show(e, [
      {
        label: limited ? 'Mark filtered files viewed' : 'Mark all viewed',
        icon: 'check',
        disabled: capturedScope.length === 0 || allViewed,
        action: () => void applyScopedViewed(true, capturedScope, capturedGrouping, capturedHead),
      },
      {
        label: limited ? 'Reset viewed in filter' : 'Reset viewed',
        icon: 'undo',
        disabled: viewedCount === 0,
        action: () => void applyScopedViewed(false, capturedScope, capturedGrouping, capturedHead),
      },
    ]);
  }
  function fileMenu(e: MouseEvent, path: string): void {
    const isViewed = feed?.viewed.has(path) ?? false;
    const ideRoute = buildIdeRoute(repoPath, path);
    const items: MenuItem[] = [
      { label: isViewed ? 'Mark as unviewed' : 'Mark as viewed', icon: 'check', action: () => feed?.toggleViewed(path) },
      { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(path, 'Path') },
      ...(ideRoute ? [{ label: 'Open in IDE', icon: 'ide' as const, action: () => router.go(ideRoute) }] : []),
      { separator: true },
      { label: 'Explain this file', icon: 'sparkle', hint: 'agent', action: () => explain([path]) },
      ...(picked.size > 0 ? [{ label: `Explain the ${plural(picked.size, 'selected file')}`, icon: 'sparkle' as const, hint: 'agent', action: () => explain([...picked]) }] : []),
      { separator: true },
      { label: picked.has(path) ? 'Unselect' : 'Select', hint: '⌘-click', action: () => togglePick(path) },
      ...(picked.size > 0 ? [{ label: 'Clear the selection', action: () => (picked = new Set()) }] : []),
    ];
    ctxMenu.show(e, items);
  }

</script>

<section class="pfp" class:collapsed aria-label="Files in pull request #{number}">
  <div class="pfp-head">
    <button class="pfp-title" aria-expanded={!collapsed} title={collapsed ? 'Show the files' : 'Hide the files'} onclick={ontogglecollapsed}>
      <Icon name={collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
      <span>Files</span>
    </button>
    {#if feed}
      <span class="pfp-count" title="{viewedCount} of {plural(scoped.length, 'file')} viewed">{viewedCount}/{scoped.length} {limited ? 'in filter' : 'viewed'}</span>
      <span class="pfp-progress" aria-hidden="true"><span style="inline-size:{scoped.length ? (viewedCount / scoped.length) * 100 : 0}%"></span></span>
      <span class="grow"></span>
      <button class="pfp-icon" aria-label="Mark viewed and go to the next unviewed file" title="Mark viewed · next unviewed file"
        disabled={!nextUnviewed} onclick={viewedAndNext}>
        <Icon name="check" size={13} />
      </button>
      <button class="pfp-icon" aria-label="Next unviewed file" title="Next unviewed file" disabled={!nextUnviewed}
        onclick={() => nextUnviewed && open(nextUnviewed)}>
        <Icon name="arrowDown" size={13} />
      </button>
      <button class="pfp-icon" data-testid="pfp-explain" disabled={explainTarget.length === 0} onclick={() => explain(explainTarget)}
        aria-label={picked.size > 0 ? `Explain the ${plural(picked.size, 'selected file')}` : 'Explain the current file'}
        title={picked.size > 0 ? `Explain the ${plural(picked.size, 'selected file')} with the PR’s agent` : 'Explain the current file with the PR’s agent (⌘-click files to pick several)'}>
        <Icon name="sparkle" size={13} />
      </button>
      <button class="pfp-icon" aria-pressed={groupMode === 'subsystem'} aria-label={groupMode === 'subsystem' ? 'Group files by path' : 'Group files by subsystem'}
        title={groupMode === 'subsystem' ? 'Switch to path tree' : 'Group files by subsystem'} onclick={toggleGroupMode}>
        <Icon name="layers" size={13} />
      </button>
      <button class="pfp-icon" aria-pressed={hideViewed} aria-label={hideViewed ? 'Show viewed files' : 'Hide viewed files'}
        title={hideViewed ? 'Show viewed files' : 'Hide viewed files'} onclick={toggleHideViewed}>
        <Icon name={hideViewed ? 'eyeOff' : 'eye'} size={13} />
      </button>
      <button type="button" class="pfp-icon" aria-haspopup="menu" aria-label="Files actions" title={limited ? 'Mark or reset filtered files' : 'Mark all viewed / Reset viewed'} onclick={headerMenu}>
        <Icon name="more" size={13} />
      </button>
    {/if}
  </div>

  {#if !collapsed}
    {#if !feed || (feed.loading && files.length === 0) || (feed.error && files.length === 0)}
      <LoadState what="the files" loading={!feed || (!!feed.loading && !feed.error)} error={feed?.error ?? null} empty onretry={feed?.onretry} />
    {:else}
      {#if feed.error}
        <LoadState variant="compact" what="the files" error={feed.error} empty={false} onretry={feed.onretry} />
      {/if}
      {#if showFilter || commentedCount > 0 || commentedOnly}
        <div class="pfp-filter">
          {#if showFilter}
            <div class="side-search"><Icon name="search" size={14} /><input class="pfp-filter-input" type="search" dir="ltr" placeholder="Filter files" aria-label="Filter files" bind:value={filter} /></div>
          {/if}
          {#if commentedCount > 0 || commentedOnly}
            <button
              type="button"
              class="chip pfp-commented"
              aria-pressed={commentedOnly}
              onclick={toggleCommented}
              title={commentedOnly ? 'Show all files' : 'Show only files with inline comments'}
            >
              <Icon name="comment" size={12} /> Commented only <span class="num">({commentedCount})</span>
            </button>
          {/if}
        </div>
      {/if}
      <div class="pfp-list">
        {#if shown?.size === 0 || (commentedOnly && !files.length)}
          <p class="pfp-note">{filter ? 'No file matches.' : commentedOnly ? 'No commented files match.' : 'Every file is viewed.'}</p>
        {:else if groupMode === 'subsystem' && subsystemGrouping}
          <div class="pfp-subsystems" data-testid="pr-files-by-subsystem">
            {#each subsystemGrouping.groups as grp (grp.id)}
              <div class="pfp-sub-group">
                <div class="pfp-sub-head">
                  <span class="pfp-sub-name">{grp.name}</span>
                  <span class="pfp-count">{grp.viewedCount}/{grp.files.length}</span>
                </div>
                {#each grp.files as f (f.path)}
                  {@const genPair = generatedPairByPath.get(f.path) ?? null}
                  {@const srcHint = genPair ? (genPair.matchedSourcesInPr.length > 0 ? genPair.matchedSourcesInPr.join(', ') : genPair.sourcePaths.join(', ')) : ''}
                  <button
                    type="button"
                    class="pfp-sub-file"
                    class:current={feed.current === f.path}
                    class:viewed={feed.viewed.has(f.path)}
                    onclick={() => open(f.path)}
                    oncontextmenu={(e) => { e.preventDefault(); fileMenu(e, f.path); }}
                  >
                    <span class="pfp-sub-path mono" dir="ltr" title={srcHint ? `${f.path} ← ${srcHint}` : f.path}>
                      {f.path}{#if srcHint}<span class="pfp-sub-src"> ← {srcHint}</span>{/if}
                    </span>
                    {#if genPair}<Badge tone={genPair.status === 'paired' ? 'ok' : 'warn'} label="Gen" title={srcHint ? `${genPair.status === 'paired' ? 'Source' : 'Expected source'}: ${srcHint}` : 'Generated file'} />{/if}
                  </button>
                {/each}
              </div>
            {/each}
          </div>
        {:else}
          <DiffFileTree {tree} matchSet={shown} viewed={feed.viewed} commentCounts={feed.commentCounts} current={feed.current}
            showStatus onjump={open} ontoggleviewed={(p) => feed.toggleViewed(p)} {picked} onpick={togglePick} onfilemenu={fileMenu} />
        {/if}
      </div>
    {/if}
  {/if}
</section>

<style>
  .pfp {
    display: flex;
    flex-direction: column;
    min-height: 0;
    height: 100%;
    container: pr-files / inline-size;
    border-block-start: 1px solid var(--separator);
  }
  .pfp.collapsed { height: auto; }
  .pfp-head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 6px 8px;
    min-width: 0;
  }
  @container pr-files (max-width: 334px) {
    .pfp-head { flex-wrap: wrap; gap: var(--sp-1); }
    .pfp-head .grow { flex-basis: 100%; }
    .pfp-head .pfp-progress { flex: 1; }
    .pfp-head .pfp-icon { flex: 1 0 24px; }
  }
  .pfp-title {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    color: var(--text);
    font-size: var(--fs-s);
    font-weight: 600;
    padding: 2px 4px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .pfp-title:hover { background: var(--hover); }
  .pfp-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .pfp-progress {
    flex: 0 1 60px;
    min-width: 24px;
    height: 4px;
    border-radius: 2px;
    background: var(--surface-3);
    overflow: hidden;
  }
  .pfp-progress > span { display: block; height: 100%; background: var(--success); }
  .grow { flex: 1; }
  .pfp-icon {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    width: 24px;
    height: 24px;
    background: none;
    border: none;
    color: var(--text-dim);
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .pfp-icon:hover:not(:disabled) { background: var(--hover); color: var(--text); }
  .pfp-icon:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .pfp-icon[aria-pressed='true'] { color: var(--accent-text); }
  .pfp-filter { flex: none; padding: 0 8px 6px; display: flex; flex-direction: column; gap: 6px; }
  .pfp-commented { align-self: flex-start; }
  .pfp-list { flex: 1; min-height: 0; overflow-y: auto; padding-block-end: 6px; }
  .pfp-subsystems { display: flex; flex-direction: column; gap: 8px; padding-inline: 8px; }
  .pfp-sub-group { display: flex; flex-direction: column; gap: 2px; }
  .pfp-sub-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; padding-block: 2px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); text-transform: uppercase; letter-spacing: .06em; }
  .pfp-sub-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pfp-sub-file { display: flex; align-items: center; justify-content: space-between; gap: 6px; width: 100%; border: none; background: none; padding: 4px 6px; border-radius: var(--radius-s); color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer; }
  .pfp-sub-file:hover { background: var(--hover); }
  .pfp-sub-file.current { background: var(--accent-soft); color: var(--accent-text); }
  .pfp-sub-file.viewed { color: var(--text-dim); }
  .pfp-sub-path { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pfp-sub-src { color: var(--text-dim); }
  .pfp-note { margin: 0; padding: 8px 12px; font-size: var(--fs-s); color: var(--text-dim); }
  @media (pointer: coarse) {
    .pfp-head { flex-wrap: wrap; }
    .pfp-head .grow { flex-basis: 100%; }
    .pfp-head .pfp-progress { flex: 1; }
    .pfp-icon { flex: 1 0 36px; height: 44px; }
    .pfp-commented { min-block-size: var(--hit-min); }
  }
</style>
