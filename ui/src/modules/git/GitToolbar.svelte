<script lang="ts">
  import { plural } from '../../lib/plural';
  import { needResolution } from '../../lib/api/git';
  import { toastError } from '../../lib/toastError';
  // PageHeader manages overflow for Git's desktop verbs; phone uses the same
  // actions from its menu. Commit cards keep their compact Pull and Push.
  import { untrack } from 'svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { api } from '../../lib/api/client';
  import { gitApi } from '../../lib/api/git';
  import type { PullMode, PullModeResp, PushOutlook, RepoStatusResp, StashInfo } from '../../lib/api/types';
  import { toasts } from '../../lib/toast.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { runPull } from './pullFlow';
  import { createPushPreview } from './pushPreview.svelte';
  import { outlookTitle, runPush } from './pushFlow';
  import { gitBridge } from '../../lib/diff/gitBridge.svelte';
  import { recentOverview } from '../../lib/api/gitOverview';
  import { registry } from '../../lib/commands.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { changeCount, stateWords } from '../../lib/gitNextStep';
  import { toastStashDropped } from './stashUndo';
  import { useSideLists } from './sideLists.svelte';
  import { refNameProblem } from '../../lib/gitRefName';
  import { gitRepoCommands } from './gitCommands';
  import { claimVerb, gitBusy } from '../../lib/stores/gitBusy.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { keyContext } from '../../lib/keys';
  // Code-split: loaded on the first open, not with the toolbar.
  const StashBrowser = lazyComponent(() => import('./StashBrowser.svelte'));

  interface Props {
    repoId: string;
    status: RepoStatusResp;
    onstatus: (s: RepoStatusResp) => void;
    /** Called after an op that may have MOVED refs/history (fetch/pull/push/
     *  stash) so the parent can refresh the graph. */
    onrefresh?: () => void;
    variant?: 'header' | 'menu' | 'row' | 'sync';
    /** Accent Push on a clean branch with commits ready to publish. */
    accent?: boolean;
    oncompose?: () => void;
    /** Opens the stash browser OUTSIDE the toolbar (a dialog mounted in
     *  PageHeader's actions row would be measured and hidden with it). */
    onbrowsestashes?: () => void;
    /** Opens the Remotes dialog (used by the inline "No remote · Manage remotes…" hint). */
    onmanageremotes?: () => void;
    /** sync: false while the card beside it already offers Push (its primary). */
    push?: boolean;
    /** Header verbs to keep inline. The rest are available in the menu. */
    pinnedActions?: readonly string[];
    compact?: boolean;
  }
  let { repoId, status, onstatus, onrefresh, variant = 'row', accent = false, oncompose, push = true, pinnedActions = [], compact = false, onbrowsestashes, onmanageremotes }: Props = $props();

  // G-517: shared with every toolbar of this repo (lib/stores/gitBusy.svelte.ts).
  const held = $derived(gitBusy[repoId] ?? {});
  const remoteBusy = $derived(!!held.remote);
  const pushBusy = $derived(remoteBusy || held.local === 'commit');
  const localBusy = $derived(!!held.local);
  const running = (v: string): boolean => held.remote === v || held.local === v;
  const header = $derived(variant === 'header');
  const splitActions = $derived(header && (!compact || viewport.isDesktop));
  const menuOnly = $derived(variant === 'menu');
  const showVerb = (action: string): boolean => variant === 'sync' ||
    (pinnedActions.includes(action) && (header || ['fetch', 'pull', 'push', 'stash', 'pop'].includes(action)));

  // Nothing to push: the branch tracks an upstream and has no local commits on
  // top of it. (No upstream → the button is Publish, always available.)
  const nothingToPush = $derived(status.upstream != null && status.ahead === 0);
  // `git status` reports a detached HEAD as the branch "(detached)": there is
  // no branch to push or pull, so both would only fail with git's
  // "You are not currently on a branch".
  const detached = $derived(status.branch === '(detached)');
  const clean = $derived(status.changes.length === 0);
  const preview = createPushPreview(() => ({
    revision: git.refsRev[repoId], repoId, branch: status.branch, upstream: status.upstream, enabled: !detached,
  }));
  const pushTarget = $derived(preview.target);
  const noRemote = $derived(preview.noRemote);
  const NO_REMOTE = 'Add a remote first (⋯ → Remotes…)';
  const syncWhy = $derived(detached ? 'HEAD is detached — check out a branch first' : noRemote ? NO_REMOTE : undefined);

  const effectivePushDest = $derived(
    pushTarget
      ? `${pushTarget.remote}/${pushTarget.destination_ref.replace(/^refs\/heads\//, '')}`
      : (status.upstream ?? `origin/${status.branch}`),
  );
  const pushTargetDiffers = $derived(
    Boolean(pushTarget && status.upstream && effectivePushDest !== status.upstream),
  );
  // What Push sends, read when the button is hovered or focused (G-194); a new HEAD forgets it.
  let outlook = $state.raw<{ key: string; o: PushOutlook } | null>(null);
  const outlookKey = $derived(`${repoId}\0${status.branch}\0${status.ahead}\0${status.upstream}\0${git.refsRev[repoId]}`);
  const peekOutlook = (): void => { const key = outlookKey; const rid = repoId; if (outlook?.key !== key) void gitApi.pushOutlook(rid).then((o) => { if (outlookKey === key && repoId === rid) outlook = { key, o }; }, () => {}); };
  const pushTitle = $derived.by(() => {
    if (syncWhy) return syncWhy;
    if (status.upstream) {
      if (status.ahead > 0) {
        return pushTargetDiffers
          ? `Push ${plural(status.ahead, 'commit')} to ${effectivePushDest} (tracks ${status.upstream})`
          : `Push ${plural(status.ahead, 'commit')} to ${effectivePushDest}`;
      }
      return `Nothing to push — ${status.branch} has no commits that ${effectivePushDest} doesn’t`;
    }
    return `Publish ${status.branch} to ${effectivePushDest}`;
  });

  const pushPrimary = $derived(header && accent && clean && !detached && (status.upstream != null ? status.ahead > 0 : !!pushTarget));

  // The stash list: the graph reports its count (gitBridge); where the graph
  // isn't loaded (Pull requests, Review) the toolbar reads it once, and after its own ops.
  const stashCount = $derived(gitBridge.stashCount[repoId]);
  const nothingToPop = $derived(stashCount === 0);
  let stashes: StashInfo[] = [];
  let stashesSeq = 0;
  async function loadStashes(id = repoId): Promise<StashInfo[]> {
    const seq = typeof stashesSeq === 'number' ? ++stashesSeq : 0;
    const list = await api.get<StashInfo[]>(`/repos/${encodeURIComponent(id)}/stashes`);
    if (id === repoId && (typeof stashesSeq !== 'number' || seq === stashesSeq)) {
      stashes = list;
      gitBridge.stashCount[id] = list.length;
    }
    return list;
  }
  $effect(() => {
    const id = repoId;
    if (variant !== 'sync' && gitBridge.stashCount[id] === undefined) {
      // Opening a repo reads its overview, which carries the stash list.
      untrack(() => void (recentOverview(id)?.then((o) => o.stashes, () => null) ?? Promise.resolve(null)).then((list) => {
        if (!list) return loadStashes(id);
        if (id !== repoId) return;
        stashes = list;
        gitBridge.stashCount[id] = list.length;
      }).catch(() => {}));
    }
  });
  // A stash made, popped or dropped elsewhere: Pop and its count follow.
  useSideLists(() => repoId, (id) => (variant !== 'sync' && gitBridge.stashCount[id] !== undefined ? loadStashes(id) : undefined));
  /** The stash browser is open (files + patch, Apply / Pop / Drop). */
  let stashesOpen = $state(false);
  function browseStashes(): void {
    if (onbrowsestashes) onbrowsestashes();
    else stashesOpen = true;
  }

  async function doFetch(): Promise<void> {
    const target = repoId;
    const done = claimVerb(target, 'fetch');
    if (!done) return;
    try {
      const s = await git.fetchRepo(target);
      if (repoId === target) onstatus(s); // Store refsRev quietly refreshes the graph without a remount.
      // Say what the fetch found, not which remote we assume it hit.
      toasts.success(
        'Fetched',
        s.behind > 0
          ? `${plural(s.behind, 'new commit')} on ${s.upstream ?? 'the upstream'} — pull to bring them in`
          : s.upstream
            ? `${s.branch} is up to date with ${s.upstream}`
            : 'Remote branches and tags refreshed',
      );
    } catch (e) {
      toastError('Couldn’t fetch', e);
    } finally {
      done();
    }
  }

  // The repo's EFFECTIVE pull mode (its `pull.rebase`/`pull.ff` config), read once
  // per repo for the caret's "default" mark.
  let pullMode = $state<PullMode | null>(null);
  let pullModeFor = '';
  function loadPullMode(id: string): Promise<void> {
    if (pullModeFor === id) return Promise.resolve();
    pullModeFor = id;
    pullMode = null;
    return api
      .get<PullModeResp>(`/repos/${encodeURIComponent(id)}/pull-mode`)
      .then((r) => {
        if (pullModeFor === id) pullMode = r.mode;
      })
      .catch(() => {
        // Not sticky: the next time this repo is shown, read it again.
        if (pullModeFor === id) pullModeFor = '';
      });
  }

  /** G-032: stop the running fetch, pull or push (the op then fails as "cancelled"). */
  function cancelNetwork(): void {
    api.post(`/repos/${encodeURIComponent(repoId)}/cancel`).catch((e) => void toastError('Couldn’t cancel', e));
  }

  async function doPull(mode?: PullMode): Promise<void> {
    const target = repoId;
    const done = claimVerb(target, 'pull');
    if (!done) return;
    try {
      await runPull(target, (s) => { if (repoId === target) onstatus(s); }, { mode });
      if (repoId === target) onrefresh?.();
    } finally {
      done();
    }
  }

  function pullModeItems(): MenuItem[] {
    return (['merge', 'rebase', 'ff_only'] as const).map((m) => ({
      label: `Pull (${m === 'ff_only' ? 'fast-forward only' : m})`,
      icon: 'gitPull',
      hint: pullMode === m ? 'default' : undefined,
      disabled: remoteBusy || localBusy || !!syncWhy,
      title: syncWhy,
      action: () => void doPull(m),
    }));
  }
  function pullMenu(e: MouseEvent): void {
    if (noRemote) return;
    ctxMenu.showAt(e.currentTarget as HTMLElement, pullModeItems());
  }
  // The caret marks the repo's default mode: read it with the repo.
  $effect(() => {
    if (variant !== 'sync') void loadPullMode(repoId);
  });

  // ⌘K: the open repo's verbs (gitCommands.ts); Git's chords run them too.
  $effect(() => {
    if (variant === 'sync' || !isPageActive()) return;
    const s = {
      branch: status.branch, upstream: status.upstream, clean, noStash: nothingToPop,
      fetchWhy: noRemote ? NO_REMOTE : undefined, pullWhy: syncWhy, pushWhy: syncWhy ?? (nothingToPush ? pushTitle : undefined),
    };
    return registry.register('git-repo', gitRepoCommands(s, {
      fetch: doFetch, pull: () => doPull(), push: doPush, newBranch: () => doCreateBranch(),
      switchBranch: () => chooseBranchMenu(document.querySelector<HTMLElement>('.git-header .switch-branch:not([data-ph-hidden]), .git-header .ph-more'), true),
      stash: () => stashOp('save'), stashNamed: stashWithMessage, pop: () => stashOp('pop'), browseStashes,
      commit: () => git.requestWip(repoId), search: () => keyContext.pageFind?.(),
    }));
  });

  async function doPush(): Promise<void> {
    // No confirm: push is the most routine git action. A REJECTED push asks
    // Pull vs Force-with-lease (runPush) — force is never sent without that pick.
    const target = repoId;
    const done = claimVerb(target, 'push');
    if (!done) return;
    try {
      await runPush(target, { branch: status.branch, upstream: status.upstream }, (s) => { if (repoId === target) onstatus(s); }, { preview: pushTarget, sourceSha: outlook?.key === outlookKey ? outlook.o.target.source_sha : pushTarget?.source_sha });
      if (repoId === target) onrefresh?.();
    } finally {
      done();
    }
  }

  /** Detached HEAD inline recovery (and ⌘K "Switch branch…", `filter` always on):
   *  pick an existing local branch or create a new one. */
  async function chooseBranchMenu(anchor: HTMLElement | null, filter = false): Promise<void> {
    const owner = repoId;
    const result = await git.refs(owner).catch((err) => {
      if (anchor?.isConnected && owner === repoId) toastError('Couldn’t load branches', err);
      return null;
    });
    if (!result || owner !== repoId || (anchor && !anchor.isConnected)) return;
    const { refs } = result;
    const locals = refs?.local ?? [];
    const items: MenuItem[] = [
      { label: 'New branch from HEAD…', icon: 'plus', pinned: true, action: () => void doCreateBranch() },
      ...(locals.length > 0 ? [{ separator: true }] : []),
      ...locals.map((b) => ({
        label: b.name,
        checked: b.name === status.branch,
        disabled: b.name === status.branch,
        icon: 'branch' as const,
        action: () => {
          if (repoId !== owner) return;
          const done = claimVerb(owner, 'branch');
          if (!done) return;
          void git
            .checkout(owner, { branch: b.name })
            .then((s) => {
              if (repoId === owner) {
                onstatus(s);
                onrefresh?.();
              }
              toasts.success('Switched branch', b.name);
            })
            .catch((err) => toastError('Couldn’t switch branches', err))
            .finally(done);
        },
      })),
    ];
    ctxMenu.showAt(anchor, items, filter || locals.length > 8 ? { filter: true, filterPlaceholder: 'Filter branches…', maxVisible: 12 } : undefined);
  }

  // Same sheet the graph's "Create branch here…" uses.
  async function doCreateBranch(initial?: string): Promise<void> {
    const target = repoId;
    let taken: string[] = [];
    void git.refs(target).then((r) => { taken = (r.refs?.local ?? []).map((b) => b.name); });
    const raw = await confirmer.promptText(`New branch from ${status.branch}`, {
      title: 'Create branch',
      confirmLabel: 'Create',
      placeholder: 'feature/my-branch',
      initial,
      validate: (v) => refNameProblem(v, taken), // G-192: inline, before any request
    });
    const name = raw?.trim() ?? '';
    if (!name || repoId !== target) return;
    const done = claimVerb(target, 'branch');
    if (!done) return;
    let failed = false;
    try {
      const s = await git.checkout(target, { branch: name, create: true });
      if (repoId === target) {
        onstatus(s);
        onrefresh?.();
      }
      toasts.success('Branch created', name);
    } catch (e) {
      toastError('Couldn’t create the branch', e);
      failed = true;
    } finally {
      done();
    }
    // A bad or taken name: re-open with what was typed, not an empty field.
    if (failed && repoId === target) await doCreateBranch(name);
  }

  const DONE = { save: 'Stashed', pop: 'Stash popped', apply: 'Stash applied', drop: 'Stash dropped' } as const;
  /** save | pop (the newest) | pop/apply/drop one stash by its SHA. */
  async function stashOp(op: 'save' | 'pop' | 'apply' | 'drop', s?: StashInfo, save?: { message: string; include_untracked: boolean }): Promise<void> {
    const target = repoId;
    const done = claimVerb(target, op === 'save' ? 'stash' : 'pop');
    if (!done) return;
    try {
      const st = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(target)}/stash`, s ? { op, sha: s.sha } : { op, ...save });
      if (repoId === target) {
        onstatus(st);
        // The graph's STASHES section + stash node reload with it.
        onrefresh?.();
        void loadStashes(target).catch(() => {});
      }
      // A conflicting pop/apply is a 200 with unmerged paths (git keeps the
      // stash entry) — guide the user into the resolver instead of claiming success.
      const conflicts = st.changes.filter((c) => c.kind === 'conflicted').length;
      if (conflicts > 0 && op !== 'drop') {
        toasts.warn(`${DONE[op]} with conflicts`, `${needResolution(conflicts)} — open "Resolve conflicts". The stash entry was kept.`);
      } else if (op === 'drop' && s) {
        toastStashDropped(target, s, (u) => { if (repoId === target) { onstatus(u); onrefresh?.(); void loadStashes(target).catch(() => {}); } });
      } else {
        toasts.success(DONE[op], s?.ref);
      }
    } catch (e) {
      toastError(op === 'save' ? 'Couldn’t stash' : `Couldn’t ${op} the stash`, e);
    } finally {
      done();
    }
  }

  /** G-241: the Stash button stays one click; this names the stash and can leave new files out. */
  async function stashWithMessage(): Promise<void> {
    const target = repoId;
    const box = { label: 'Include untracked files', checked: true };
    const message = await confirmer.promptText('Stash the working changes as', {
      title: 'Stash changes', confirmLabel: 'Stash', placeholder: `WIP on ${status.branch}`, allowEmpty: true, checkbox: box,
    });
    if (message !== null && repoId === target) await stashOp('save', undefined, { message, include_untracked: box.checked });
  }

  /** Pop's caret: every stash (pop / apply / drop), then the browser. */
  async function stashMenu(e: MouseEvent): Promise<void> {
    const el = e.currentTarget as HTMLElement;
    const owner = repoId;
    const [list, m] = await Promise.all([loadStashes().catch(() => stashes), import('./StashBrowser.svelte')]);
    if (!el.isConnected || owner !== repoId) return;
    ctxMenu.showAt(el, m.stashMenuItems(list, (op, s) => void stashOp(op, s), browseStashes));
  }

  export function menuItems(): MenuItem[] {
    const inMenu = (action: string): boolean => menuOnly || !showVerb(action);
    const verbs: MenuItem[] = [
      ...(inMenu('fetch') ? [
        { label: 'Fetch', icon: 'fetch', disabled: remoteBusy || noRemote, title: noRemote ? NO_REMOTE : undefined, action: () => void doFetch() },
      ] : []),
      ...(inMenu('pull') ? [
        { label: 'Pull', icon: 'gitPull', disabled: remoteBusy || localBusy || !!syncWhy, title: syncWhy, action: () => void doPull() },
      ] : []),
      ...(!splitActions || inMenu('pull') ? [
        { label: 'Pull options', icon: 'chevronDown', disabled: remoteBusy || localBusy || !!syncWhy, title: syncWhy, children: pullModeItems() },
      ] : []),
      ...(push && inMenu('push') ? [
        { label: status.upstream ? 'Push' : 'Publish', icon: 'gitPush', disabled: pushBusy || nothingToPush || !!syncWhy, title: pushTitle, action: () => void doPush() },
      ] : []),
      ...(inMenu('stash') ? [
        { label: 'Stash', icon: 'gitStash', disabled: localBusy || clean, action: () => void stashOp('save') },
      ] : []),
      ...(inMenu('pop') ? [
        { label: 'Pop', icon: 'gitPop', disabled: localBusy || nothingToPop, action: () => void stashOp('pop') },
      ] : []),
      ...(!splitActions || inMenu('pop') ? [
        { label: stashCount ? `Browse stashes (${stashCount})…` : 'Browse stashes…', icon: 'eye', disabled: nothingToPop, action: browseStashes },
      ] : []),
    ];
    if (inMenu('changes') && !clean && oncompose) verbs.unshift({ label: 'Open changes', icon: 'commit', action: oncompose });
    const stashNamed: MenuItem = { label: 'Stash with message…', icon: 'stash', disabled: localBusy || clean, title: clean ? 'Nothing to stash — the working tree is clean' : 'Name the stash; choose whether untracked files go with it', action: () => void stashWithMessage() };
    return [
      ...verbs,
      ...(verbs.length ? [{ separator: true }] : []),
      ...(inMenu('switch') && !detached ? [{ label: 'Switch branch…', icon: 'branch' as const, disabled: localBusy, action: () => void chooseBranchMenu(document.querySelector<HTMLElement>('.git-header .ph-more'), true) }] : []),
      ...(inMenu('branch') ? [{ label: 'New branch…', icon: 'plus' as const, disabled: localBusy, action: () => void doCreateBranch() }] : []),
      ...(variant === 'sync' ? [] : [stashNamed]),
      { separator: true },
      {
        label: 'Auto-fetch', checked: git.autoFetchEnabled, action: () => git.setAutoFetch(!git.autoFetchEnabled),
        title: git.autoFetchEnabled
          ? `On — the selected repo every 60s, other recently used repos every ${Math.max(60, git.autoFetchIntervalSec)}s while Git is open and the window is focused`
          : 'Paused — a repo is still fetched once when you open it',
      },
    ];
  }
  /** The repo's state in words for the header ("↑2 not pushed · ↓1 to pull"). */
  // The file count rides the WIP row (and the commit card), not this line.
  const words = $derived.by(() => {
    const w = stateWords({ changes: 0, ahead: status.ahead, behind: status.behind, upstream: status.upstream, branch: detached ? null : status.branch });
    return status.changes.length > 0 && w === 'Clean' ? '' : w;
  });

</script>

{#snippet label(text: string, count?: string | number | null)}
  {#if compact}<span class="sr-only">{text}{count ? ` ${count}` : ''}</span>
  {:else if header || variant === 'row'}<span class="verb-caption">{text}{#if count}<span class="num">{count}</span>{/if}</span>
  {:else}{text}{#if count}<Badge><span class="num">{count}</span></Badge>{/if}{/if}
{/snippet}
{#snippet glyph(v: string, icon: 'refresh' | 'gitPull' | 'gitPush' | 'gitStash' | 'gitPop' | 'branch' | 'commit')}
  <span class="verb-icon">{#if running(v)}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>{:else}<Icon name={icon} size={variant === 'sync' ? 14 : 16} />{/if}</span>
{/snippet}

{#snippet verbs()}
  <!-- Auto-fetch lives in ⋯; paused is a lasting choice, so it says so here. -->
  {#if variant !== 'sync' && !git.autoFetchEnabled}
    {@const iconOnly = compact || variant === 'row'}
    <button
      type="button"
      class="{iconOnly ? 'icon-btn' : 'btn small ghost'} git-autofetch-paused"
      data-keep={iconOnly ? '' : undefined}
      data-icon="fetch"
      data-label="Resume auto-fetch"
      data-testid="git-autofetch-paused"
      aria-label="Auto-fetch paused. Resume auto-fetch"
      title="Auto-fetch is paused — a repo is still fetched once when you open it. Click to resume."
      onclick={() => git.setAutoFetch(true)}
    >
      {#if iconOnly}<Icon name="pause" size={16} />{/if}
      <span class:sr-only={iconOnly}>Auto-fetch paused</span>
    </button>
  {/if}
  {#if variant !== 'sync' && showVerb('fetch')}
    <button
      data-verb="fetch" aria-busy={running('fetch')}
      class="{compact ? 'icon-btn' : 'btn small ghost'} tbtn"
      data-overflow="3"
      data-icon="fetch"
      data-label="Fetch"
      aria-label={compact ? 'Fetch' : undefined}
      disabled={remoteBusy || noRemote}
      onclick={doFetch}
      class:auth-refused={git.fetchAuthRefused[repoId]}
      title={noRemote ? NO_REMOTE : git.fetchAuthRefused[repoId] ? 'Auto-fetch paused: the remote refused the sign-in — Fetch to try again' : 'Fetch from remote'}
    >{@render glyph('fetch', 'refresh')}{@render label(running('fetch') ? 'Fetching…' : 'Fetch')}</button>
  {/if}

  {#if showVerb('pull')}
  <!-- Pull: the repo's configured mode; the caret picks another one once. -->
  <span class="split" data-overflow="2" data-keep={splitActions ? '' : undefined}>
    <button
      data-verb="pull" aria-busy={running('pull')}
      class="{compact ? 'icon-btn' : 'btn small ghost'} tbtn"
      data-icon="gitPull"
      aria-label={compact ? 'Pull' : undefined}
      disabled={remoteBusy || localBusy || !!syncWhy}
      onclick={() => void doPull()}
      title={syncWhy ?? (status.behind > 0 ? `Pull ${plural(status.behind, 'commit')} from ${status.upstream}` : 'Pull from upstream using the repo’s configured mode')}
    >{@render glyph('pull', 'gitPull')}{@render label(running('pull') ? 'Pulling…' : 'Pull', status.behind > 0 ? `↓${status.behind}` : null)}</button>
    {#if splitActions}
      <button
        class="btn small ghost tbtn caret"
        disabled={remoteBusy || localBusy || !!syncWhy}
        aria-haspopup="menu"
        onclick={pullMenu}
        title={syncWhy ?? 'Pull with a different mode'}
        aria-label="Pull options"
      ><Icon name="chevronDown" size={12} /></button>
    {/if}
  </span>
  {/if}

  {#if push && showVerb('push')}
  <button
    data-verb="push" aria-busy={running('push')}
    class="{compact ? 'icon-btn' : 'btn small'} tbtn"
    class:ghost={!compact && !pushPrimary}
    class:primary={!compact && pushPrimary}
    data-keep={splitActions ? '' : undefined}
    data-icon="gitPush"
    data-overflow="2"
    aria-label={compact ? (status.upstream ? 'Push' : 'Publish') : undefined}
    disabled={pushBusy || nothingToPush || !!syncWhy}
    onclick={() => void doPush()}
    onpointerenter={peekOutlook}
    onfocus={peekOutlook}
    title={outlookTitle(pushTitle, outlook?.key === outlookKey && !syncWhy ? outlook.o : null)}
  >{@render glyph('push', 'gitPush')}{@render label(running('push') ? (status.upstream ? 'Pushing…' : 'Publishing…') : status.upstream ? 'Push' : 'Publish', status.ahead > 0 && status.upstream ? `↑${status.ahead}` : null)}</button>
  {/if}

  {#if held.remote && held.remote !== 'commit'}
    <button type="button" class="btn small ghost tbtn" data-testid="git-cancel-network" onclick={cancelNetwork} title="Stop the running {held.remote}">Cancel</button>
  {/if}

  {#if header && showVerb('branch')}
    <button type="button" class="{compact ? 'icon-btn' : 'btn small ghost'} tbtn"
      data-verb="branch" aria-busy={running('branch')} data-label="New branch…" data-icon="branch" data-overflow="2"
      aria-label="New branch" title="Create a branch from {status.branch} and switch to it"
      disabled={localBusy} onclick={() => void doCreateBranch()}
    >{@render glyph('branch', 'branch')}{@render label('Branch')}</button>
  {/if}

  {#if variant !== 'sync' && showVerb('stash')}
    <button
      data-verb="stash" aria-busy={running('stash')}
      class="{compact ? 'icon-btn' : 'btn small ghost'} tbtn"
      data-keep={splitActions ? '' : undefined}
      data-icon="gitStash"
      data-label="Stash"
      aria-label={compact ? 'Stash' : undefined}
      disabled={localBusy || clean}
      onclick={() => void stashOp('save')}
      title={clean ? 'Nothing to stash — the working tree is clean' : 'Stash working changes (including untracked files)'}
    >{@render glyph('stash', 'gitStash')}{@render label(running('stash') ? 'Stashing…' : 'Stash')}</button>
  {/if}

  {#if variant !== 'sync' && showVerb('pop')}
    <!-- Pop: the newest stash; the caret lists every stash (pop / apply / drop). -->
    <span class="split" data-keep={splitActions ? '' : undefined}>
      <button
        data-verb="pop" aria-busy={running('pop')}
        data-icon="gitPop"
        data-label="Pop"
        class="{compact ? 'icon-btn' : 'btn small ghost'} tbtn"
        aria-label={compact ? 'Pop' : undefined}
        disabled={localBusy || nothingToPop}
        onclick={() => void stashOp('pop')}
        title={nothingToPop ? 'There are no stashes' : 'Apply the newest stash and drop it'}
      >{@render glyph('pop', 'gitPop')}{@render label(running('pop') ? 'Popping…' : 'Pop', stashCount && stashCount > 1 ? stashCount : null)}</button>
      {#if splitActions}
        <button
          class="btn small ghost tbtn caret"
          disabled={localBusy || nothingToPop}
          aria-haspopup="menu"
          onclick={stashMenu}
          title={nothingToPop ? 'There are no stashes' : 'Pop, apply or drop a stash'}
          aria-label="Stashes"
          data-icon="gitStash"
          data-label="Stashes"
        ><Icon name="chevronDown" size={12} /></button>
      {/if}
    </span>
  {/if}
  {#if header && oncompose && showVerb('changes')}
    <button type="button" class="{compact ? 'icon-btn' : 'btn small ghost'} tbtn"
      data-verb="changes" data-label="Open changes" data-icon="commit" data-overflow="2"
      aria-label="Open changes" title="Open working changes ({changeCount(status)})" onclick={oncompose}
    >{@render glyph('changes', 'commit')}{@render label('Changes', changeCount(status))}</button>
  {/if}
{/snippet}

{#if stashesOpen}
  <LazyMount
    lazy={StashBrowser}
    what="the stash browser"
    quiet
    onerror={() => (stashesOpen = false)}
    props={{
      repoId,
      onclose: () => (stashesOpen = false),
      onchanged: (st: RepoStatusResp) => {
        onstatus(st);
        onrefresh?.();
        void loadStashes().catch(() => {});
      },
    }}
  />
{/if}

{#if variant !== 'sync'}
  <span class="sr-only" data-testid="git-state">{words}</span>
{/if}
{#if header}
  {#if !detached && showVerb('switch')}
    <button type="button" class="btn small ghost tbtn switch-branch" data-verb="switch" data-overflow="1"
      data-icon="branch" data-label="Switch branch…" disabled={localBusy} aria-haspopup="menu"
      aria-label="Switch branch, current branch {status.branch}"
      title="{status.branch}{status.upstream ? ' → ' + status.upstream : ''}{words ? ' · ' + words : ''}"
      onclick={(e) => void chooseBranchMenu(e.currentTarget.offsetWidth ? e.currentTarget : document.querySelector<HTMLElement>('.git-header .ph-more'), true)}
    ><Icon name="branch" size={16} /><span>Switch</span><Icon name="chevronDown" size={12} /></button>
  {/if}
  <!-- Inline sync recovery hints beside disabled Pull/Push (keeps both buttons visible). -->
  {#if detached}
    <button
      type="button"
      class="btn small ghost git-sync-hint"
      data-icon="branch"
      data-label="Choose branch…"
      data-testid="git-detached-hint"
      aria-haspopup="menu"
      disabled={localBusy}
      onclick={(e) => void chooseBranchMenu(e.currentTarget)}
      title="HEAD is detached — choose or create a branch to enable Pull and Push"
    >Detached HEAD · Choose branch…</button>
  {:else if noRemote && onmanageremotes}
    <button
      type="button"
      class="btn small ghost git-sync-hint"
      data-icon="globe"
      data-label="Manage remotes…"
      data-testid="git-no-remote-hint"
      onclick={onmanageremotes}
      title="No remote configured — add a remote to enable Fetch, Pull and Push"
    >No remote · Manage remotes…</button>
  {/if}
  {@render verbs()}
{:else if !menuOnly}
  <div class="verbs" class:phone-row={variant === 'row'} class:sync={variant === 'sync'} role="group" aria-label="Git" data-testid={variant === 'row' ? 'git-verbs-row' : 'git-verbs-sync'}>
    {@render verbs()}
  </div>
{/if}

<style>
  .switch-branch :global(svg:first-child) { color: var(--accent-text); }
  .verb-icon { display: inline-grid; place-items: center; flex: none; }
  :global(.git-header .ph-actions) .tbtn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    block-size: 30px;
    min-block-size: 30px;
    padding: 0 4px;
    line-height: 1;
    flex: none;
  }
  :global(.git-header .ph-actions) .verb-icon { inline-size: 16px; block-size: 16px; }
  :global(.git-header .ph-actions) .tbtn:global(.btn):not(.primary):not(.auth-refused) { color: var(--text); }
  .verb-caption {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    font-weight: 500;
    line-height: 16px;
  }
  .verb-caption .num { font-weight: 600; font-variant-numeric: tabular-nums; }
  :global(.git-header .ph-actions) .split:has(.caret:not(:disabled)):is(:hover, :focus-within) {
    background: var(--hover);
    border-radius: var(--radius-s);
  }
  :global(.git-header .ph-actions) .split .caret { position: relative; }
  :global(.git-header .ph-actions) .split .caret::before {
    content: '';
    position: absolute;
    inset-inline-start: 0;
    block-size: 14px;
    border-inline-start: 1px solid var(--separator);
  }
  @media (pointer: coarse) {
    :global(.git-header .ph-actions) .tbtn { min-inline-size: 44px; min-block-size: 44px; }
  }
  .git-autofetch-paused,
  .git-sync-hint {
    flex: none;
    color: var(--warning);
    white-space: nowrap;
  }
  .git-autofetch-paused:global(.icon-btn) { min-inline-size: 44px; min-block-size: 44px; }
  /* Quiet verbs use the shared header button dimensions. */
  .tbtn {
    color: var(--text-dim);
    white-space: nowrap;
  }
  .tbtn:global(.icon-btn) { padding: 0; }
  .tbtn:hover:not(:disabled) {
    color: var(--text);
  }
  .tbtn.primary, .tbtn.primary:hover:not(:disabled) { color: var(--accent-contrast); }
  .tbtn.auth-refused { color: var(--warning); }
  /* Pull / Pop split buttons: one unit — the halves share a square seam. */
  .split {
    display: inline-flex;
    align-items: center;
    flex: none;
  }
  .split .tbtn:first-child:not(:only-child) {
    padding-inline-end: 4px;
    border-start-end-radius: 0;
    border-end-end-radius: 0;
  }
  :global(.git-header .ph-actions) .split .tbtn.caret,
  .split .tbtn.caret {
    padding: 0 4px;
    border-start-start-radius: 0;
    border-end-start-radius: 0;
  }
  .verbs {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  /* Phone: a second row of finger-sized verbs under the header — icon over a
     short label, each an equal share of the width. */
  .verbs.phone-row {
    flex-shrink: 0;
    gap: 4px;
    overflow-x: auto;
    padding-block: 2px 4px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--separator);
  }
  .verbs.phone-row:empty { display: none; }
  .verbs.phone-row > .split {
    flex: 1 1 0;
    min-inline-size: min-content;
  }
  .verbs.phone-row .verb-caption { font-size: var(--fs-s); }
  .verbs.phone-row .tbtn {
    position: relative;
    flex: 1 1 0;
    min-inline-size: max-content;
    min-block-size: 44px;
    height: auto;
    padding: 2px 8px;
    flex-direction: column;
    gap: 2px;
    font-size: var(--fs-s);
  }
  @media (pointer: coarse) {
    .verbs.sync .tbtn {
      min-block-size: 44px;
    }
  }
</style>
