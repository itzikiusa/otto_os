<script lang="ts">
  // One Threads row on the shared lib/components/InboxRow, the same look as an
  // Agents row: an icon coloured by the status, the title, then one quiet line
  // — the status WORD and what it is about ("Needs you: wants to run make",
  // "Working: running tests, 4 min", "Idle: finished 2 min ago"), the project
  // when it isn't the workspace's own name, the branch when it fits whole
  // (worktree icon in a worktree) and the agent's glyph.
  // A subagent (a thread working under this one, folded under it by default)
  // is two lines: title, then its word · glyph. The words are fixed
  // (threadInbox.ts): Needs you · Working · Failed · Limited · Done · Idle for
  // a thread; Working · Needs you · Done · Failed · Stopped for a subagent —
  // and a thread whose subagent needs you says "Needs you" itself.
  // Pin / beside / ⋯ appear on hover or focus over line 3's end; on touch they
  // live in the row's long-press menu (use:rowMenu).
  import { getContext } from 'svelte';
  import { runtimeDrafts } from '../../lib/stores/runtimeDrafts.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import Icon from '../../lib/components/Icon.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import { agoText, sessionDetail, sessionRowIcon } from '../../lib/sessionRow';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Session } from '../../lib/api/types';
  import { agentThreadBadge, personalAgentName } from '../../lib/personalAgentBadges';
  import { harnessLabel, isPlainShellSession, projectName } from './threadsHelpers';
  import { worktreeProjects } from './worktreeProjects.svelte';
  import { threads } from './threadsStore.svelte';
  import { isRuntimeThread, runtimeThreads } from './runtime/runtimeThreads.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import { councilOf } from './runtime/council';
  import { inboxClass, statusWord, subagentWord, threadInboxClass, threadScrollRoot } from './threadInbox';
  import { isFlowRootSession } from '../../lib/factoryRuns.ts';
  import { flowPresetName, threadOrigin, threadParentId } from './threadOrigins';
  import { threadsChrome } from './threadsChrome.svelte';
  import { wordTone } from '../../lib/statusWords';
  import { childRollup, familyCountLabel } from './runtime/childThreads';
  import { inboxLive } from './threadInbox.svelte';
  import { threadMeta } from './threadMeta.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { knownThread, THREAD_FOLDS, type ThreadFolds } from './threadReveal';
  import { THREAD_SELECTION, type ThreadSelection } from './threadSidebarSelection.svelte';
  import { threadRowState, threadStateById } from './threadNav.svelte';
  import { externalSessionKind, nativeTaskKind } from './threadDelegation';
  import { openThreadNativeTask, threadNativeTasks } from './threadDelegation.svelte';
  import { openLinkedThread } from './openLinkedThread';

  interface Props {
    session: Session;
    variant: 'pinned' | 'active' | 'history';
    child?: boolean;
    onrowclick: (e: MouseEvent, s: Session) => void;
    onreopen: (s: Session, beside: boolean) => void;
    onmenu: (e: MouseEvent, s: Session) => void;
    onselect?: () => void;
    /** Threads nested under this one (threadFamilies.ts): fold, count, aggregate status; or detached from its parent. */
    family?: { kids: string[]; detached: boolean; folded: boolean; ontoggle: () => void };
  }

  let { session: s, variant, child = false, onrowclick, onreopen, onmenu, onselect, family }: Props = $props();

  const folds = getContext<ThreadFolds>(THREAD_FOLDS);
  const selection = getContext<ThreadSelection>(THREAD_SELECTION);
  const checked = $derived(selection?.checked(s));
  const history = $derived(variant === 'history' || s.archived);
  let rowEl = $state<HTMLDivElement | null>(null);
  $effect(() => {
    const node = rowEl;
    if (!node || threadsChrome.threadReveal?.id !== s.id || threads.focusedSessionId !== s.id) return;
    const frame = requestAnimationFrame(() => {
      const rect = node.getClientRects()[0];
      if (!rect) return;
      // Animating a distant result mounts and discards every intervening
      // screen of rows. Move directly there, keep short reveals smooth.
      // A row can remount as a reply arrives. scrollIntoView also pans
      // the browser away from a zoomed composer while someone is typing.
      const root = threadScrollRoot(node);
      if (!root) return;
      // A pending reveal can run one frame after Home/End has already
      // moved the keyboard cursor. Keep the focused row on screen until
      // the person opens it, even though the previous thread is still active.
      const cursor = document.activeElement?.closest('[data-thread-row-id]');
      if (cursor && cursor !== node && root.contains(cursor)) return;
      const area = root.getBoundingClientRect();
      const top = rect.top < area.top ? rect.top - area.top : Math.max(0, rect.bottom - area.bottom);
      if (Math.abs(top) > 0.5) root.scrollBy({ top, behavior: Math.abs(top) > 2 * area.height ? 'auto' : scrollBehavior() });
    });
    return () => cancelAnimationFrame(frame);
  });
  const st = $derived(threadRowState(s));
  const pinned = $derived(threads.isPinned(s.id));
  const selected = $derived(threads.focusedSessionId === s.id && !threads.newDraftMode);
  const inPane = $derived(threads.paneIds.includes(s.id) && !threads.newDraftMode);
  /** Finished a turn while you looked elsewhere (cleared when focused). */
  const unread = $derived(!selected && st.key !== 'needs-you' && threadMeta.unread(s.id, ws.unread[s.id] === true || runtimeThreads.unread[s.id] === true));

  const native = threadNativeTasks(() => s.id, () => inPane);
  const nativeTasks = $derived(native.tasks);
  const parentId = $derived(child ? threadParentId(s) : null);
  const external = $derived(child ? externalSessionKind(s.provider, parentId ? knownThread(parentId)?.provider : undefined) : null);
  const folded = $derived(family?.folded ?? folds.isFolded(s.id));
  const foldFamily = (): void => {
    if (family) family.ontoggle();
    else folds.toggleFamily(s.id);
  };
  const toggleFromRow = (e: MouseEvent): void => {
    if (e.target instanceof Element && e.target.closest('[data-family-count]')) foldFamily();
    else onrowclick(e, s);
  };

  function openNative(id: string, label: string): void {
    openThreadNativeTask(s.id, id, label);
    onselect?.();
  }

  const kids = $derived(family ? family.kids : []);
  /** Its subagents rolled up (runtime/childThreads.ts `childRollup`, the one source). */
  const subs = $derived(
    kids.length === 0
      ? null
      : childRollup(kids.map((id) => ({ title: ws.getSession(id)?.title ?? runtimeThreads.get(id)?.title ?? '', word: subagentWord(threadStateById(id)?.key, { limited: threadStateById(id)?.label === 'Limited', quiet: threadStateById(id)?.label === 'Quiet' }) }))),
  );
  const subNeeds = $derived(!history && !!subs && subs.needsYou > 0);
  const cls = $derived(history ? 'rest' : threadInboxClass(
    subNeeds ? 'needs' : inboxClass(st.key, unread, inboxLive.kindsOf(s.id).length),
    native.hasAgentWork,
  ));
  const runtime = $derived(isRuntimeThread(s));
  $effect(() => {
    // What it asks for needs the request itself (one queued read); a
    // working row's start comes from the row itself (inboxLive.workingSince).
    if (runtime && cls === 'needs') inboxLive.ensure(s.id);
  });
  const word = $derived(
    s.archived ? (threadOrigin(s) === 'factory' && runtimeThreads.get(s.id)?.last_turn_status === 'completed' ? 'Done' : 'Closed') :
    child ? subagentWord(cls === 'working' ? 'working' : st.key, { limited: st.label === 'Limited', quiet: st.label === 'Quiet' }) :
    cls === 'needs' ? 'Needs you' :
    cls === 'rest' ? (history || st.key === 'stale' ? null : st.label) :
    statusWord(cls, { limited: st.label === 'Limited', quiet: st.label === 'Quiet' }),
  );
  const age = $derived(rel(s.last_active_at, { long: true }));
  /** The words after the status, the same as in an Agents row. */
  const detail = $derived.by(() => {
    if (history || child || !word) return null;
    const since = cls === 'working' && st.key !== 'stale' ? inboxLive.workingSince(s.id, s.meta as Record<string, unknown> | null) : null;
    return sessionDetail(s, cls === 'rest' ? 'other' : cls, {
      task: cls === 'working' ? inboxLive.doingOf(s.id) : null,
      request: inboxLive.requestOf(s.id),
      workedMs: since ? nowMinute() - since : 0,
      lastActive: cls === 'needs' || cls === 'working' ? '' : age,
    }) ?? (subNeeds ? (subs?.needing ?? null) : cls === 'rest' ? agoText(age) : null);
  });
  const tone = $derived(wordTone(word));

  const meta = $derived(s.meta as Record<string, unknown> | undefined);
  /** A personal agent's thread is under the agent's name, never its folder's id. */
  const agentName = $derived(personalAgentName(meta, s.title));
  /** (Its folder is `…/personal/<agent id>`: never shown.) */
  const project = $derived(agentName ?? projectName(s.cwd));
  /** The heading above already names a project called like its workspace; a
   *  personal agent's name always shows. */
  const ownProject = $derived(!!agentName || ws.workspaceById.get(s.workspace_id)?.name !== project);
  /** A personal agent's thread says what started it (lib/personalAgentBadges.ts). */
  const badge = $derived(agentThreadBadge(meta));
  /** A Factory run's threads: the lead names its flow (the project is Factory's to show); its agents sit under it. */
  const inRun = $derived(threadOrigin(s) === 'factory');
  const flowName = $derived(!child && inRun ? (flowPresetName(s) ?? null) : null);
  const isRunAgent = $derived(inRun && !isFlowRootSession(s));
  // The branch: the thread's own (a worktree's), else its repo's checked-out
  // one. History rows ask for nothing.
  // A worktree (worktreeProjects) says its branch with the worktree icon.
  const linked = $derived(worktreeProjects.of(s.cwd));
  const worktreeBranch = $derived(typeof meta?.worktree_branch === 'string' && meta.worktree_branch.trim() ? meta.worktree_branch.trim() : (linked?.branch ?? null));
  const repo = $derived(history || worktreeBranch ? null : threadRepos.forInbox(s.cwd, s.workspace_id));
  useRepoStatuses(() => [repo?.id]);
  const branch = $derived(
    worktreeBranch ??
      (['git_branch', 'branch'].map((k) => meta?.[k]).find((v): v is string => typeof v === 'string' && v.trim() !== '') ||
        (repo ? (git.statusById[repo.id]?.branch ?? null) : null)),
  );

  // Repeated models need the same seat number here as in the switcher.
  const seat = $derived(child ? councilOf(runtimeThreads.get(s.id)) : null);
  const label = $derived(!seat ? s.title : seat.role === 'synthesis' ? 'Comparison' : `${seat.seat} · ${s.title.replace(/^.* · /, '')}`);
  const tip = $derived([s.title, project, external?.title ?? harnessLabel(s.provider), isRunAgent ? 'Agent of a Factory run' : null, branch ? `on ${branch}` : null, subNeeds ? `Needs you: ${subs?.needing || 'a subagent'}` : st.key !== 'idle' ? st.hint ?? st.label : null].filter(Boolean).join(' · '));

  const testid = $derived(
    variant === 'pinned' ? `thread-pinned-${s.id}` : variant === 'history' ? `thread-history-${s.id}` : `thread-row-${s.id}`,
  );
</script>

{#snippet providerMark()}
  {#if hasProviderIcon(s.provider)}
    <span class="tr-prov" title={harnessLabel(s.provider)}><ProviderIcon provider={s.provider} size={12} /></span>
  {:else}
    <span class="tr-prov tr-prov-name">{harnessLabel(s.provider)}</span>
  {/if}
{/snippet}

<div class="tsr-wrap" bind:this={rowEl} data-thread-row-id={s.id} data-thread-nav-id={s.archived ? undefined : s.id}>
  <InboxRow
  compact
  title={label}
  icon={sessionRowIcon(!isPlainShellSession(s), cls === 'needs')}
  {detail}
  project={child || inRun || !ownProject ? null : project}
  {word}
  {tone}
  time={age}
  {tip}
  childKind={external?.kind}
  strong={cls === 'needs' || cls === 'done'}
  {selected}
  inPane={inPane || (!threads.newDraftMode && folded && folds.holdsFocus(s.id))}
  {checked}
  {testid}
  statusTestid="thread-status-{s.id}"
  state={history ? 'history' : cls === 'working' && st.key !== 'stale' ? 'working' : st.key}
  {cls}
  fold={kids.length + nativeTasks.length > 0 ? { folded, label: `the subagents of ${s.title}`, testid: `thread-family-fold-${s.id}`, ontoggle: foldFamily } : undefined}
  onclick={toggleFromRow}
  oncontextmenu={(e) => onmenu(e, s)}
>
  {#snippet context()}
    {#if badge}<span class="tr-context-tag"><Badge label={badge.label} title={badge.title} testid="thread-badge-{s.id}" /></span>{/if}
    {#if flowName}<span class="tr-context-tag tr-flow"><Badge label={flowName} title="Flow: {flowName}" testid="thread-flow-badge-{s.id}" /></span>{/if}
    {#if family?.detached}<span class="tr-context-tag"><Badge label="detached" title="The thread that started it is closed or archived" testid="thread-detached-{s.id}" /></span>{/if}
  {/snippet}
  {#snippet titleEnd()}
    {#if kids.length + nativeTasks.length > 0}<span class="tr-kids" dir="auto" data-family-count title={folded ? 'Show subagents' : 'Fold subagents'} data-testid="thread-family-count-{s.id}">{familyCountLabel([...kids.map((id) => !!councilOf(runtimeThreads.get(id))), ...nativeTasks.map(() => false)])}</span>{/if}
  {/snippet}
  {#snippet place()}
    {#if !child && !inRun && branch}
      <Icon name={worktreeBranch ? 'worktree' : 'branch'} size={12} />
      <span class="tr-branch ellipsis" dir="ltr" data-worktree={worktreeBranch ? '' : undefined}>{branch}</span>
    {/if}
  {/snippet}
  {#snippet line3()}
    {#if runtime && !history && runtimeDrafts.hasContent(s.id)}<span class="tr-draft" data-testid="thread-draft-{s.id}">Draft</span>{/if}
    {#if external}
      <span class="tr-child-kind" title={external.title}>
        <ProviderIcon provider={s.provider} size={12} />
        <span class="ellipsis">{external.sidebarLabel}</span>
      </span>
    {:else}
      {@render providerMark()}
    {/if}
  {/snippet}
  {#snippet actions()}
    {#if checked === undefined}
    <button
      type="button"
      class="icon-btn"
      class:tr-pin-on={pinned}
      aria-label="{pinned ? 'Unpin' : 'Pin'} {s.title}"
      title={pinned ? 'Unpin thread' : 'Pin thread'}
      data-testid="thread-pin-{s.id}"
      onclick={() => threads.togglePin(s.id)}
    >
      <Icon name="star" size={12} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="Open {s.title} beside"
      title="Open beside (Split)"
      data-testid="thread-split-{s.id}"
      onclick={() => {
        if (external) {
          const id = s.id;
          void openLinkedThread(id, { split: true }).then(() => {
            if (threads.focusedSessionId === id) onselect?.();
          });
        } else if (history) onreopen(s, true);
        else {
          threads.openBeside(s.id);
          onselect?.();
        }
      }}
    >
      <Icon name="split" size={12} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="More actions for {s.title}"
      title="More actions"
      aria-haspopup="menu"
      onclick={(e) => onmenu(e, s)}
    >
      <Icon name="more" size={12} />
    </button>
    {/if}
  {/snippet}
  </InboxRow>
</div>

{#if !folded}
  {#each nativeTasks as task (task.id)}
    <InboxRow
      compact
      gutter
      childKind={nativeTaskKind.kind}
      title={task.label}
      word={task.word}
      tone={wordTone(task.word)}
      tip={`${nativeTaskKind.title} · ${task.label}`}
      testid={`thread-native-task-${s.id}-${task.id}`}
      onclick={() => openNative(task.itemId ?? task.id, task.label)}
    >
      {#snippet line3()}<span class="tr-child-kind">{nativeTaskKind.sidebarLabel}</span>{/snippet}
    </InboxRow>
  {/each}
{/if}

<style>
  .tsr-wrap {
    display: flex;
    align-items: center;
    min-width: 0;
  }
  .tsr-wrap > :global(.tr-row) {
    flex: 1;
    min-width: 0;
  }
  /* Leave the status word its own column, even for a long unbroken name.
     Only the thread title can wrap. Subagent rows stay one line. */
  .tsr-wrap :global(.tr-row.compact:not(.child) .tr-l2) {
    block-size: auto;
    min-block-size: 18px;
  }
  .tsr-wrap :global(.tr-row.compact:not(.child) .tr-title) {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    white-space: normal;
    overflow-wrap: anywhere;
    line-height: 1.35;
  }
  .tr-draft { flex: none; font-weight: 600; color: var(--accent-text); }
  .tr-branch { min-inline-size: 0; }
  .tr-prov { display: inline-flex; flex-shrink: 0; }
  .tr-child-kind {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    flex: none;
    max-inline-size: 40%;
    padding-inline: var(--sp-2);
    border-radius: var(--radius-s);
    background: var(--hover);
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .tr-context-tag {
    display: inline-flex;
    min-inline-size: 0;
    max-inline-size: 45%;
  }
  .tr-context-tag.tr-flow { max-inline-size: 100%; }
  .tr-kids {
    flex: none;
    cursor: pointer;
    border-radius: var(--radius-s);
    padding-inline: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .tr-kids:hover { background: var(--hover); color: var(--text); }
  .tsr-wrap :global(.tr-row.in-pane) { --tr-tint: var(--hover); }
  .tsr-wrap :global(.tr-row.child) { --tr-rail-color: var(--border-strong); }
  .tr-pin-on {
    color: var(--warning);
  }
  .tr-pin-on :global(svg path) {
    fill: currentColor;
  }
</style>
