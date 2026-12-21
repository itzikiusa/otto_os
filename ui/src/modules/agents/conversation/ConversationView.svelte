<script lang="ts" module>
  import type { Repo } from '../../../lib/api/types';
  import { appLive } from '../../../lib/live';
  export interface ConversationViewProps {
    sessionId: string;
    workspaceId: string;
    readonly?: boolean;
    /** Active panes resume on mount; passive tiles only read/keep alive. */
    resumeOnOpen?: boolean;
    /** Host surface: `'threads'` uses `ThreadPane`'s header and ready state. */
    surface?: 'agents' | 'threads';
    ontoggleterminal?: () => void;
    onopeninspector?: (tab: 'changes' | 'files') => void;
    onnewthread?: (opts: {
      beside: boolean;
      prompt?: string;
      mode?: 'full' | 'accept-edits' | 'plan';
    }) => void;
    onsidechat?: (question: string) => void; // `/btw <question>` → a side chat (Threads)
    branchHint?: string | null; // host-known branch when the transcript carries none
  }
  // Workspace repos (for `#123` → the GitHub PR / issue URL), fetched once per
  // workspace per app run — a light GET, never the git store's heavier load.
  // A FAILED lookup is not cached (see the effect), and an events reconnect /
  // resync drops the cache and bumps `reposEpoch` so open views refetch —
  // repos added meanwhile, or a lookup that failed during a daemon restart.
  const reposByWs = new Map<string, Promise<Repo[]>>();
  let reposEpoch = $state(0);
  appLive.onResync(() => {
    reposByWs.clear();
    reposEpoch += 1;
  });
</script>

<script lang="ts">
  import { conversationWindow } from './conversationWindow.svelte';
  import { toastError } from '../../../lib/toastError'; import { usePageActive } from '../../../lib/pageActive.svelte'; import { pagePollWhileVisible } from '../../../lib/pagePoll.svelte';
  // The agent session as a Claude/Codex-app-style conversation, rebuilt from
  // the provider's transcript on disk (docs/design/conversation-view.md §5.2).
  // Newest page first + "Load earlier" (scroll-anchored), auto-follow at the
  // bottom with a "N new messages" jump pill otherwise, live tail via
  // `transcript_appended`. Rev 6 (chat v2): the conversation uses the pane's
  // width (gutters scale with it; only prose keeps a measure), you and the
  // agent read as two speakers (blue bubble / green response), settled work
  // folds, and a Detail pane previews files, code and diffs next to the chat
  // (a right sheet when the pane is narrow). Everything sheds chrome by the PANE's
  // width.
  import { setContext, tick, untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import TurnItem from './TurnItem.svelte';
  import { modelChangeFlags, turnEdits, turnMatchesOptimistic, turnText } from './turnQueries';
  import Composer from './Composer.svelte';
  import ConversationHeader from './ConversationHeader.svelte';
  import ConversationThreadChrome from './ConversationThreadChrome.svelte';
  import LiveDraft from './LiveDraft.svelte';
  import LiveStatus from './LiveStatus.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { transcript, type TranscriptSource } from '../../../lib/stores/transcript.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { plural } from '../../../lib/plural';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { activity } from '../../../lib/stores/activity.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  // The file / diff preview (with its renderers) loads on first open, not with the chat.
  const PreviewPanel = lazyComponent(() => import('./PreviewPanel.svelte'));
  import { api } from '../../../lib/api/client';
  import { openExternal } from '../../../lib/external';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { router } from '../../../lib/router.svelte';
  import { events } from '../../../lib/events.svelte';
  import { sessionState } from '../../../lib/status';
  import { groupTurns, activeQueued, changedDiff, changedFiles, dayKey, fmtCost, fmtDay, fmtDuration, fmtTokens, pendingTool, providerName } from './format';
  import { registerFindProvider } from '../../../lib/findProviders';
  import { appModifier, isMacPlatform, keyContext } from '../../../lib/keys';
  import type { SessionStatus, TranscriptProvider, Turn } from '../../../lib/api/types';
  import type { RenderItem } from './format';
  import { CONV_CTX, type ConvContext, type PreviewReq } from './context';
  import { resolveSessionThreadConfig } from '../../../lib/providerModels';
  import {
    buildConversationMenuItems,
    runApprovedPlanImplementation,
    UNAVAILABLE_TRANSCRIPT_COPY,
  } from './conversationMenu';
  import { copyLoadedTranscriptMarkdown, downloadLoadedTranscriptMarkdown } from './exportMarkdown';
  import {
    findAdjacentUserTurn,
    flashUserTurnBubble,
  } from './conversationScrollHelpers';
  import { conversationTurnFocus } from './conversationTurnFocus.svelte';

  let {
    sessionId,
    workspaceId,
    readonly = false,
    resumeOnOpen = true,
    surface = 'agents',
    ontoggleterminal,
    onopeninspector,
    onnewthread,
    onsidechat,
    branchHint = null,
  }: ConversationViewProps = $props();

  const src = $derived<TranscriptSource>({ sessionId });

  const conv = $derived(transcript.conversation(src));

  // Context for the tree (images, file opens, lazy subagents). Kept as one
  // reactive object so nested components see prop changes without re-mounting.
  const ctx: ConvContext = $state(
    untrack(() => ({
      conv: transcript.conversation(src),
      sessionId: null,
      readonly,
      provider: 'claude' as const,
      queuedLive: [],
      cwd: null,
      expandAll: false,
      revealId: null,
      openPreview: (req: PreviewReq) => openPreview(req),
      openUrl: (url: string, inApp?: boolean) => openUrl(url, inApp),
      issueUrl: (n: number, kind?: 'pr' | 'issue') => issueUrl(n, kind),
      reusePrompt: null,
    })),
  );
  setContext(CONV_CTX, ctx);
  let lastQueuedTurns: Turn[] | null = null;
  $effect(() => {
    ctx.conv = conv;
    ctx.workspaceId = workspaceId;
    ctx.sessionId = sessionId ?? null;
    ctx.readonly = readonly || !sessionId;
    ctx.provider =
      conv.transcript?.provider ??
      ((sessionId ? (ws.getSession(sessionId)?.provider as TranscriptProvider | undefined) : undefined) ?? 'claude');
    ctx.cwd = conv.transcript?.cwd || (sessionId ? ws.getSession(sessionId)?.cwd : null) || null;
    ctx.reusePrompt = canCompose && sessionId ? reusePrompt : null;
    const curTurns = conv.turns;
    if (curTurns !== lastQueuedTurns) {
      lastQueuedTurns = curTurns;
      const queued = activeQueued(curTurns).map((q) => q.text), prev = untrack(() => ctx.queuedLive);
      if (queued.length !== prev.length || queued.some((q, i) => q !== prev[i])) ctx.queuedLive = queued;
    }
  });

  // The lease owns initial/reconnect reads and releases them on source change.
  $effect(() => {
    const source = src;
    const c = conv; // Reacquire after daemon/user identity invalidates the conversation.
    const activeOpen = resumeOnOpen;
    return untrack(() => {
      const release = transcript.acquireView(source);
      if (activeOpen) void c.touch({view: false});
      return release;
    });
  });
  // Board-task nudges for the composer status line.
  $effect(() => {
    const sid = sessionId;
    const wid = workspaceId;
    if (sid && wid) return untrack(() => activity.watch(wid, sid));
  });

  const t = $derived(conv.transcript);
  let listEl = $state<HTMLDivElement | null>(null);
  let colEl = $state<HTMLDivElement | null>(null);
  const reading = conversationWindow({
    get conv() { return conv; },
    get scope() { return { workspaceId, surface }; },
    get listEl() { return listEl; },
    get colEl() { return colEl; },
  });
  ctx.detail = reading.detail;
  ctx.setDetail = reading.setDetail;
  const { loadLater, loadEarlier, scrollToBottomAll, bindScrollTouch } = reading;
  const items = $derived(reading.items);
  const hasLater = $derived(reading.hasLater);
  const status = $derived<SessionStatus>(sessionId ? (ws.statusMap[sessionId] ?? ws.getSession(sessionId)?.status ?? 'idle') : 'exited');
  const live = $derived(!!sessionId && (status === 'working' || status === 'running'));
  const canCompose = $derived(!!sessionId && !readonly && ws.myRole !== 'viewer');
  const showSystem = $derived(transcript.showSystem);
  let convW = $state(0);

  // ---- side panel: file / code / diff previews --------------------------------
  let preview = $state.raw<PreviewReq | null>(null);
  function openPreview(req: PreviewReq): void {
    preview = req;
  }
  function closePreview(): void {
    preview = null;
    listEl?.focus({ preventScroll: true });
  }

  // ---- links ------------------------------------------------------------------
  function openUrl(url: string, inApp = false): void {
    if (!inApp) {
      void openExternal(url);
      return;
    }
    void (async () => {
      try {
        const { browser } = await import('../../../lib/stores/browser.svelte');
        await browser.loadTabs(workspaceId);
        router.go('browser');
        await browser.openTab(url);
      } catch (e) {
        toastError('Couldn’t open it in Otto’s browser', e);
      }
    })();
  }
  let repos = $state.raw<Repo[]>([]);
  $effect(() => {
    const id = workspaceId;
    void reposEpoch;
    if (!id) return;
    let p = reposByWs.get(id);
    if (!p) {
      const fetched: Promise<Repo[]> = api
        .get<Repo[]>(`/workspaces/${encodeURIComponent(id)}/repos`)
        .catch(() => {
          // Best-effort (only `#123` links need it): render without links now,
          // but never memoize the failure — the next view retries.
          if (reposByWs.get(id) === fetched) reposByWs.delete(id);
          return [] as Repo[];
        });
      p = fetched;
      reposByWs.set(id, p);
    }
    let alive = true;
    void p.then((r) => {
      if (alive) repos = r;
    });
    return () => {
      alive = false;
    };
  });
  const GITHUB_REMOTE_RE = /github\.com[:/]([\w.-]+)\/([\w.-]+?)(?:\.git)?\/?$/i;
  const issueBaseUrl = $derived.by((): string | null => {
    const cwd = ctx.cwd ?? '';
    let best: Repo | null = null;
    for (const r of repos) if (r.remote_url && (cwd === r.path || cwd.startsWith(`${r.path.replace(/\/$/, '')}/`)) && (!best || r.path.length > best.path.length)) best = r;
    const m = best?.remote_url ? GITHUB_REMOTE_RE.exec(best.remote_url) : null;
    return m ? `https://github.com/${m[1]}/${m[2]}` : null;
  });
  const issueUrl = (n: number, kind: 'pr' | 'issue' = 'pr'): string | null =>
    issueBaseUrl ? `${issueBaseUrl}/${kind === 'pr' ? 'pull' : 'issues'}/${n}` : null;
  function reusePrompt(text: string): void {
    if (!sessionId) return;
    const sid = sessionId;
    const existing = transcript.draft(sid).trim();
    const apply = () => {
      transcript.setDraft(sid, text);
      void tick().then(() => {
        const ta = document.querySelector<HTMLTextAreaElement>(`.conv[data-session="${CSS.escape(sid)}"] .composer textarea`);
        ta?.focus();
        ta?.setSelectionRange(text.length, text.length);
      });
    };
    if (existing && existing !== text.trim()) {
      void confirmer
        .ask('Your composer already has text. Replace it with this earlier message?', {
          title: 'Replace unsent draft?',
          confirmLabel: 'Replace draft',
        })
        .then((ok) => {
          if (ok) apply();
        });
      return;
    }
    apply();
  }
  // The session is alive (has a PTY) — the tail is worth keeping warm.
  const alive = $derived(!!sessionId && status !== 'exited' && status !== 'reconnectable');
  /** Suspended (PTY freed, still resumable via the provider id) — the state a
   *  session lands in ~8 min after its chat was left (idle-suspend sweep). */
  const suspended = $derived(
    !!sessionId &&
      status === 'reconnectable' &&
      ws.getSession(sessionId)?.provider_session_id != null,
  );

  // ---- live state at the foot of the chat -------------------------------------
  const sessionProvider = $derived((sessionId ? ws.getSession(sessionId)?.provider : null) ?? null);
  const effectiveProvider = $derived(t?.provider ?? sessionProvider ?? 'claude');
  const agentName = $derived(providerName(effectiveProvider));
  const rawWorking = $derived(!!sessionId && status === 'working');
  /** The shared session vocabulary (lib/status): while the events socket is
   *  down a "working" claim may be minutes old, so the foot of the chat says
   *  "Reconnecting…" — no spinner, no elapsed clock, no live pulse. */
  const sessionInfo = $derived(
    sessionState(sessionId ? ws.getSession(sessionId) : null, status, false, { stale: events.state !== 'connected' }),
  );
  const stale = $derived(rawWorking && sessionInfo.key === 'stale');
  const optPrompt = $derived(sessionId ? transcript.optimisticPrompt(sessionId) : null);
  $effect(() => {
    const sid = sessionId;
    const opt = optPrompt;
    if (!sid || !opt) return;
    const needle = opt.text.slice(0, 48);
    if (needle && conv.turns.some((turn) => turnMatchesOptimistic(turn, needle))) {
      transcript.clearOptimisticPrompt(sid);
    }
  });
  const displayItems = $derived.by(() => {
    if (!optPrompt || hasLater) return items;
    const needle = optPrompt.text.slice(0, 48);
    if (needle && items.some((it) => it.role === 'user' && it.turns.some((turn) => turnMatchesOptimistic(turn, needle)))) {
      return items;
    }
    const synthetic = groupTurns([
      {
        id: 'optimistic-user',
        role: 'user',
        ts: optPrompt.ts,
        blocks: [{ kind: 'text', md: optPrompt.text }],
        duration_ms: null,
        model: null,
        system: [],
        reasoning_steps: 0,
      },
    ]);
    return [...items, ...synthetic];
  });
  // Threads shows an assistant turn's model only where it changed (T3 nightly).
  const modelShownAt = $derived(modelChangeFlags(displayItems));
  const lastItem = $derived(hasLater ? undefined : displayItems[displayItems.length - 1]);
  /** The newest call still without a result — the current step while working,
   *  or (session alive but quiet) what the agent is blocked on: a permission
   *  prompt / question on the terminal screen. */
  const pendingCall = $derived(pendingTool(lastItem));
  const turnSettled = $derived(
    !optPrompt && lastItem?.role === 'assistant' && lastItem.turns[lastItem.turns.length - 1]?.duration_ms != null && pendingCall == null,
  );
  const working = $derived(rawWorking && !turnSettled);
  const waiting = $derived(alive && !working && pendingCall != null);
  /** Your last message's time — the working line's elapsed clock. */
  const lastPromptTs = $derived.by(() => {
    for (let i = displayItems.length - 1; i >= 0; i--) if (displayItems[i].role === 'user') return displayItems[i].ts;
    return null;
  });
  function openTerminal(): void {
    if (ontoggleterminal) {
      ontoggleterminal();
      return;
    }
    if (sessionId) ws.navigateToSession(sessionId); // no host toggle (Threads side chat)
  }
  // Screen-reader announcements: only the moments that matter (working,
  // finished, needs you) — not every streamed frame or tool row.
  let announce = $state('');
  let wasWorking = false;
  $effect(() => {
    const w = working;
    if (wasWorking && !w) announce = untrack(() => waiting) ? `${untrack(() => agentName)} is waiting for you` : `${untrack(() => agentName)} finished responding`;
    else if (!wasWorking && w) announce = `${untrack(() => agentName)} is working`;
    wasWorking = w;
  });

  // Liveness: keep the server tail armed only while mounted, active, and alive.
  const TOUCH_EVERY_MS = 60_000;
  const isPageActive = usePageActive();
  $effect(() => {
    if (!alive) return;
    const c = conv;
    const p = pagePollWhileVisible(() => void c.touch(), { ms: TOUCH_EVERY_MS, jitter: 0, immediate: false }, isPageActive);
    return () => p.stop();
  });
  // Retry empty/unavailable transcript reads only while alive and active.
  const RETRY_EVERY_MS = 5_000;
  const FAST_RETRY_EVERY_MS = 1_200;
  $effect(() => {
    if (!isPageActive() || !alive || !t?.unavailable_reason || conv.loading) return;
    const c = conv;
    const delay = optPrompt || working ? FAST_RETRY_EVERY_MS : RETRY_EVERY_MS;
    const id = setTimeout(() => c.requestRefresh(), delay);
    return () => clearTimeout(id);
  });

  // ---- live draft (sub-turn streaming off the terminal screen) --------------
  // Shown only while the agent is WORKING and the draft is not already folded.
  const lastAssistantText = $derived.by(() => {
    for (let i = conv.turns.length - 1; i >= 0; i--) {
      const turn = conv.turns[i];
      if (turn.role !== 'assistant') continue;
      const texts = turn.blocks.filter((b) => b.kind === 'text').map((b) => (b as { md: string }).md);
      return texts.join('\n');
    }
    return '';
  });
  const draft = $derived(working ? conv.liveDraft : '');
  // ---- search within the loaded conversation ---------------------------------
  let searchOpen = $state(false);
  let query = $state('');
  // What the hits are computed against: `query` settled for SEARCH_DEBOUNCE_MS
  // (Enter flushes it), so a keystroke doesn't rescan megabytes of tool text.
  let searchQ = $state('');
  const SEARCH_DEBOUNCE_MS = 150;
  $effect(() => {
    const q = query;
    if (q === untrack(() => searchQ)) return;
    if (!q) {
      searchQ = '';
      return;
    }
    const id = setTimeout(() => (searchQ = q), SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(id);
  });
  let headRef = $state<ReturnType<typeof ConversationHeader> | null>(null);
  let hitIdx = $state(0);
  /** Earlier pages are not loaded, so search covers only what is (the
   *  conversation's loaded turns) — the UI says so instead of a bare "No
   *  matches" that reads as "not in this conversation". */
  const partialSearch = $derived(!!t?.has_earlier);
  const searchLabel = $derived(partialSearch ? 'Search loaded messages' : 'Search this conversation');
  const hits = $derived.by(() => {
    const q = searchQ.trim().toLowerCase();
    if (!q) return [] as string[];
    return conv.turns.filter((turn) => turnText(turn).includes(q)).map((turn) => turn.id);
  });
  const hitSet = $derived(new Set(hits));
  const noMatches = $derived(!!query && searchQ === query && hits.length === 0);
  $effect(() => {
    void hits.length;
    hitIdx = 0;
  });
  function jumpTo(i: number): void {
    if (!hits.length) return;
    turnFocus.clear();
    hitIdx = ((i % hits.length) + hits.length) % hits.length;
    const id = hits[hitIdx];
    ctx.revealId = id;
    const at = conv.turns.findIndex((turn) => turn.id === id);
    reading.reveal(at);
    void tick().then(() => {
      const el = listEl?.querySelector(`[data-turn-id="${CSS.escape(id)}"]`);
      el?.scrollIntoView({ block: 'center' });
      reading.release();
    });
  }
  const turnFocus = conversationTurnFocus({ get sessionId() { return sessionId; }, get conv() { return conv; }, get listEl() { return listEl; }, allGroups, reveal: (idx, id) => { ctx.revealId = id; reading.reveal(idx); }, release: () => reading.release(), loadEarlier: () => void loadEarlier() });

  // ---- jump between your prompts (⌥↑ / ⌥↓) ------------------------------------
  /** Scroll to the previous (-1) / next (+1) of YOUR messages relative to the
   *  one nearest the top of the viewport. */
  function jumpPrompt(dir: -1 | 1): void {
    const target = findAdjacentUserTurn(listEl, dir);
    if (!target) {
      if (dir < 0 && t?.has_earlier) void loadEarlier();
      return;
    }
    flashUserTurnBubble(target);
    reading.release();
  }
  // ⌘F over the whole loaded chat (lib/findProviders.ts). Only MAX_MOUNTED
  // turns are in the DOM, so a long chat's older turns were invisible to
  // find-in-page. Past that size the provider searches every loaded turn
  // (grouped as rendered: one row per TurnItem) and reveals a hit by moving
  // the mounted window, like the chat's own search does. Below it every turn
  // is mounted and the plain DOM walk is exact.
  let findGroups: { turns: Turn[]; items: RenderItem[] } = { turns: [], items: [] };
  function allGroups(): RenderItem[] {
    const turns = conv.turns;
    if (findGroups.turns !== turns) findGroups = { turns, items: groupTurns(turns) };
    return findGroups.items;
  }
  $effect(() =>
    registerFindProvider({
      root: () => listEl,
      active: () => conv.turns.length > reading.limit,
      count: () => allGroups().length,
      text: (i) => allGroups()[i]?.turns.map(turnText).join('\n') ?? '',
      reveal: async (i) => {
        const head = allGroups()[i]?.turns[0];
        const at = head ? conv.turns.indexOf(head) : -1;
        // Its work may be folded: open that response's fold so the hit shows.
        ctx.revealId = allGroups()[i]?.id ?? null;
        reading.reveal(at);
        await tick();
        reading.release();
      },
      rowElement: (i) => {
        const id = allGroups()[i]?.id;
        return id ? (listEl?.querySelector(`[data-turn-id="${CSS.escape(id)}"]`) ?? null) : null;
      },
    }),
  );
  let searchReturnFocus: HTMLElement | null = null;
  // The app keymap handles Cmd+F in capture phase. Register the focused
  // conversation there so it does not also open the global find overlay.
  function claimFind(e: FocusEvent): void {
    if (e.target instanceof Element && e.target.closest('.cm-editor, .xterm')) return;
    keyContext.openFind = openSearch;
  }
  function releaseFind(e?: FocusEvent): void {
    if (e?.relatedTarget instanceof Node && (e.currentTarget as HTMLElement).contains(e.relatedTarget)) return;
    if (keyContext.openFind === openSearch) keyContext.openFind = null;
  }
  $effect(() => () => releaseFind());
  function openSearch(): void {
    if (!searchOpen) searchReturnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    searchOpen = true;
    void tick().then(() => headRef?.selectInput());
  }
  function closeSearch(): void {
    searchOpen = false;
    query = '';
    if (searchReturnFocus?.isConnected) searchReturnFocus.focus();
  }
  function onSearchKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeSearch();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (searchQ !== query) {
        // Typed faster than the debounce: search now, land on the first hit.
        searchQ = query;
        jumpTo(0);
        return;
      }
      jumpTo(hitIdx + (e.shiftKey ? -1 : 1));
    }
  }
  function onConvKey(e: KeyboardEvent): void {
    if (e.defaultPrevented) return;
    if (appModifier(e, false, isMacPlatform()) && e.key.toLowerCase() === 'f' && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      e.stopPropagation();
      openSearch();
    } else if ((e.metaKey || e.ctrlKey) && e.key === 'ArrowDown' && !(e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLInputElement)) {
      // ⌘↓ — jump to the latest message (the pill's shortcut).
      e.preventDefault();
      scrollToBottomAll();
    } else if (e.altKey && !e.metaKey && !e.ctrlKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !(e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLInputElement)) {
      // ⌥↑ / ⌥↓ — your previous / next message.
      e.preventDefault();
      jumpPrompt(e.key === 'ArrowUp' ? -1 : 1);
    } else if (e.key === 'Escape' && preview && !searchOpen && !(e.target instanceof Element && e.target.closest('[role="dialog"]'))) {
      // (A full-view modal owns its own Esc.)
      e.preventDefault();
      closePreview();
    }
  }
  const currentHit = $derived(hits[hitIdx] ?? null);

  async function resume(): Promise<void> {
    if (!sessionId) return;
    try {
      await ws.restartSession(sessionId);
    } catch (e) {
      toastError('Couldn’t resume', e);
    }
  }

  const unavailable = $derived(
    t?.unavailable_reason ? UNAVAILABLE_TRANSCRIPT_COPY[t.unavailable_reason] : null,
  );
  const transientUnavailable = $derived(
    t?.unavailable_reason === 'no_provider_session_id' ||
      t?.unavailable_reason === 'codex_rollout_unresolved',
  );
  const shortThreadCwd = $derived.by(() => {
    const raw = (ctx.cwd ?? '').replace(/\/+$/, '');
    if (!raw) return 'workspace';
    const segs = raw.split('/').filter(Boolean);
    return segs[segs.length - 1] ?? raw;
  });
  const sessionCfg = $derived(
    resolveSessionThreadConfig(sessionId ? ws.getSession(sessionId) : null, t?.model ?? null),
  );
  const showPlanActionBar = $derived(
    canCompose &&
      !!sessionId &&
      sessionCfg.interactionMode === 'plan' &&
      !working &&
      !waiting &&
      displayItems.length > 0 &&
      displayItems[displayItems.length - 1]?.role === 'assistant',
  );
  let implementingPlan = $state(false);
  async function implementPlanHere(): Promise<void> {
    if (!sessionId || implementingPlan) return;
    implementingPlan = true;
    try { await runApprovedPlanImplementation(sessionId); } finally { implementingPlan = false; }
  }

  export function triggerSearch(): void { openSearch(); }
  export function triggerOptionsMenu(e: MouseEvent | KeyboardEvent): void { openHeadMenu(e); }

  const narrowHead = $derived(convW > 0 && convW <= 260);
  function openHeadMenu(e: MouseEvent | KeyboardEvent): void {
    ctxMenu.show(
      e,
      buildConversationMenuItems({
        includeSearch: narrowHead || surface === 'threads',
        showSystem,
        expandAll: Boolean(ctx.expandAll),
        hasChanges,
        onOpenSearch: openSearch,
        onToggleSystem: () => transcript.setShowSystem(!showSystem),
        onToggleExpandAll: () => (ctx.expandAll = !ctx.expandAll),
        onOpenAllChanges: openAllChanges,
        onCopyMarkdown: conv.turns.length > 0 ? () => void copyLoadedTranscriptMarkdown({ title: t?.title ?? null, provider: effectiveProvider, model: t?.model, cwd: t?.cwd ?? ctx.cwd, turns: conv.turns }) : undefined,
        onExportMarkdown: conv.turns.length > 0 ? () => void downloadLoadedTranscriptMarkdown({ title: t?.title ?? null, provider: effectiveProvider, model: t?.model, cwd: t?.cwd ?? ctx.cwd, turns: conv.turns }) : undefined,
        onPrevPrompt: () => jumpPrompt(-1),
        onNextPrompt: () => jumpPrompt(1),
        onJumpLatest: scrollToBottomAll,
        onRefresh: () => void conv.load(),
      }),
    );
  }
  // ── All changes: every file the loaded conversation edited or wrote ────────
  const hasChanges = $derived(conv.turns.some(turnEdits));
  function openAllChanges(): void {
    const files = changedFiles(conv.turns.filter(turnEdits).flatMap((t) => t.blocks));
    if (!files.length) return;
    openPreview({ kind: 'diff', title: `All changes · ${files.length} ${files.length === 1 ? 'file' : 'files'}`, diff: changedDiff(files) });
  }

  const statsText = $derived.by(() => {
    if (!t || t.unavailable_reason) return '';
    const st = t.stats;
    const parts = [plural(st.turns, 'turn'), plural(st.tool_calls, 'tool')];
    if (st.cost_usd != null) parts.push(fmtCost(st.cost_usd));
    if (st.input_tokens != null || st.output_tokens != null) parts.push(`${fmtTokens(st.input_tokens)}↑ ${fmtTokens(st.output_tokens)}↓`);
    if (st.duration_ms != null) parts.push(fmtDuration(st.duration_ms));
    return parts.join(' · ');
  });
  function bindConvKeys(node: HTMLElement): { destroy(): void } {
    node.addEventListener('keydown', onConvKey);
    return { destroy: () => node.removeEventListener('keydown', onConvKey) };
  }
</script>

<div class="conv" bind:clientWidth={convW} data-session={sessionId} data-ws={workspaceId} data-surface={surface} data-readonly={ctx.readonly} data-loaded={t != null} use:bindConvKeys onfocusin={claimFind} onfocusout={releaseFind}>
  <ConversationHeader
    bind:this={headRef}
    {surface}
    {effectiveProvider}
    titleText={t?.title ?? (conv.loading ? 'Loading conversation…' : 'Conversation')}
    titleTooltip={[t?.title, t?.model, statsText].filter(Boolean).join(' · ')}
    {statsText}
    {narrowHead}
    {hasChanges}
    {searchOpen}
    {query}
    {searchLabel}
    {partialSearch}
    hitsCount={hits.length}
    {hitIdx}
    {noMatches}
    loadingEarlier={conv.loadingEarlier}
    onquerychange={(q) => (query = q)}
    onsearchkey={onSearchKey}
    onprevhit={() => jumpTo(hitIdx - 1)}
    onnexthit={() => jumpTo(hitIdx + 1)}
    onopensearch={openSearch}
    onclosesearch={closeSearch}
    onopenchanges={openAllChanges}
    onopenmenu={openHeadMenu}
    onloadearlier={() => void loadEarlier()}
  />

  <div class="conv-main">
  <div class="conv-chat">
  <!-- The scroller's frame: the jump pill anchors to ITS bottom edge, so it
       always sits just above the composer whatever the composer's height. -->
  <div class="conv-frame">
  <!-- The wheel/touch/key listeners only record that the reader scrolled (so
       the first-mount settle stops re-pinning); they never act on the input. -->
  <div class="conv-list" bind:this={listEl} use:bindScrollTouch role="region" aria-label="Conversation with {agentName}">
    <div class="conv-col" bind:this={colEl}>
    {#if conv.error && !t && !displayItems.length}
      <LoadState what="the conversation" error={conv.error} empty onretry={() => void conv.load()} />
    {:else if conv.loading && !t && !displayItems.length}
      <!-- a11y-6-02: the shared Skeleton owns the (delayed) "Loading" status;
           the chat-shaped placeholder below is decoration. -->
      <Skeleton rows={0} label="the conversation" />
      <div class="skeleton" aria-hidden="true">
        <div class="sk sk-user chat-bubble-end"></div>
        <div class="sk sk-agent"></div>
        <div class="sk sk-line"></div>
        <div class="sk sk-line short"></div>
        <div class="sk sk-steps"></div>
        <div class="sk sk-line"></div>
      </div>
    {:else if unavailable && !(transientUnavailable && (displayItems.length > 0 || working || surface === 'threads'))}
      <div data-unavailable={t?.unavailable_reason}>
        <EmptyState
          icon="terminal"
          title={unavailable.title}
          body={unavailable.body}
          actionLabel={sessionId ? 'Open terminal' : undefined}
          actionIcon="terminal"
          actionKind="secondary"
          onaction={sessionId ? openTerminal : undefined}
        />
      </div>
    {:else if surface === 'threads' && !displayItems.length && !working && !draft}
      <ConversationThreadChrome
        variant="ready"
        {effectiveProvider}
        {agentName}
        {shortThreadCwd}
        {canCompose}
        onreuseprompt={reusePrompt}
      />
    {:else if t && !displayItems.length && !working && !draft}
      <EmptyState icon="comment" title="No messages yet" body={canCompose ? `Send ${agentName} a message below — the conversation shows up here as it works.` : 'Nothing was recorded in this conversation.'} />
    {:else if t || displayItems.length > 0 || working}
      {#if t?.has_earlier && reading.start === 0}
        <div class="earlier">
          <button class="btn small ghost" disabled={conv.loadingEarlier} onclick={() => void loadEarlier()}>
            {conv.loadingEarlier ? 'Loading earlier messages…' : 'Load earlier messages'}
          </button>
        </div>
      {/if}
      {#each displayItems as item, i (item.id)}
        {@const day = dayKey(item.ts)}
        {#if day && day !== dayKey(displayItems[i - 1]?.ts ?? null)}
          <div class="day" role="separator" aria-label={fmtDay(item.ts)} data-day={day}><span>{fmtDay(item.ts)}</span></div>
        {/if}
        <TurnItem
          {item}
          live={working && !stale && !hasLater && i === displayItems.length - 1 && item.role === 'assistant'}
          active={alive && !hasLater && i === displayItems.length - 1 && item.role === 'assistant'}
          waiting={waiting && i === displayItems.length - 1}
          hit={!!searchQ && hitSet.has(item.id)}
          current={item.id === currentHit || item.id === turnFocus.focusedId}
          quiet={surface === 'threads'} showModel={surface !== 'threads' || modelShownAt[i]}
        />
      {/each}
      {#if draft && !hasLater}
        <LiveDraft text={draft} lastText={lastAssistantText} />
      {/if}
      {#if !hasLater && working}
        <LiveStatus mode="working" {agentName} pending={pendingCall} writing={!!draft} since={lastPromptTs} {stale} staleHint={sessionInfo.hint} />
      {:else if !hasLater && waiting}
        <LiveStatus mode="waiting" {agentName} pending={pendingCall} onterminal={canCompose ? openTerminal : null} />
      {/if}
      {#if hasLater}
        <div class="earlier">
          <button class="btn small ghost" onclick={loadLater} data-later={conv.turns.length - reading.end}>
            Load later ({conv.turns.length - reading.end} more)
          </button>
        </div>
      {/if}
      {#if conv.liveArtifacts.length}
        <div class="live-artifacts">
          {#each conv.liveArtifacts as a (a.id)}
            <button
              class="chip live-artifact"
              dir="ltr"
              title={a.url ?? a.path ?? a.label}
              onclick={() => (a.url ? openUrl(a.url) : a.path ? openPreview({ kind: 'file', path: a.path }) : undefined)}
            ><Icon name={a.url ? 'link' : 'file'} size={12} /> {a.label}</button>
          {/each}
        </div>
      {/if}
      {#if conv.error}<LoadState what="messages" variant="compact" error={conv.error} onretry={() => void conv.load()} />{/if}
    {/if}
    </div>
  </div>

  {#if reading.showPill}
    <button class="jump-pill new-pill" onmousedown={(e) => e.preventDefault()} onclick={scrollToBottomAll} data-unread={reading.unread} title="Jump to the latest message (⌘↓)">
      <Icon name="arrowDown" size={12} /> {reading.pillText}
    </button>
  {/if}
  </div>

  {#if showPlanActionBar}
    <ConversationThreadChrome
      variant="plan-bar"
      {implementingPlan}
      canSpawnThread={!!onnewthread}
      onimplementhere={() => void implementPlanHere()}
      onimplementbeside={() =>
        onnewthread?.({
          beside: true,
          mode: 'full',
          prompt: 'Implement the proposed plan from the sibling thread step by step.',
        })}
    />
  {/if}

  {#if canCompose && sessionId}
    {#key sessionId}
    <Composer
      {sessionId}
      {status}
      provider={effectiveProvider}
      {agentName}
      {pendingCall}
      {waiting}
      onresume={() => void resume()}
      cwd={ws.getSession(sessionId)?.cwd ?? ''}
      branch={conv.liveBranch ?? branchHint}
      model={t?.model ?? null}
      termStatus={conv.liveStatus}
      termInput={conv.liveInput}
      statsSummary={statsText}
      ondiff={() => {
        if (onopeninspector) onopeninspector('changes');
        else if (hasChanges) openAllChanges();
        else toasts.info('No file edits recorded in this conversation yet');
      }}
      onfiles={onopeninspector ? () => onopeninspector('files') : undefined}
      ontoggleterminal={ontoggleterminal ?? openTerminal}
      onnewthread={onnewthread ? (beside) => onnewthread({ beside }) : undefined}
      {onsidechat} variant={surface === 'threads' ? 'threads' : 'default'}
    />
    {/key}
  {/if}
  </div>
  <!-- The Detail pane (PreviewPanel → DetailPane): beside the chat while it
       keeps its floor, else a right sheet. Its chunk loads on first open. -->
  {#if preview}
    {#if PreviewPanel.component}
      <PreviewPanel.component req={preview} onclose={closePreview} />
    {:else if PreviewPanel.error}
      <LoadState what="the preview" variant="compact" empty error={PreviewPanel.error} onretry={() => PreviewPanel.retry()} />
    {/if}
  {/if}
  </div>
  <div class="sr-only" aria-live="polite">{announce}</div>
</div>

<style>
  .conv {
    /* Default reading measure; Threads overrides it to use its whole pane. */
    --chat-measure: 1440px;
    --prose-measure: 104ch;
    /* Two speakers: you = blue (accent), the agent = NEUTRAL (patterns §2: never a status
       colour). `--agent` is the neutral tint source; the agent's rule is --border-strong. */
    --you: var(--accent);
    --agent: var(--text-dim);
    /* Code surfaces + an editor-like palette from the theme's own tones (no hex for code). */
    --code-bg: color-mix(in srgb, var(--surface-2) 70%, var(--bg));
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    min-width: 0;
    position: relative;
    background: var(--bg);
    color: var(--text);
    /* The chat sheds chrome by its OWN width — it renders full-window in a tab
       and 200px wide in a tiled pane, and the window said nothing about that.
       Breakpoints mirror the `@container` blocks below + `narrowHead` above. */
    container-type: inline-size;
  }
  /* Threads: one centred 760 px column (messages and composer; type in ThreadPane.svelte). */
  .conv[data-surface='threads'] {
    --chat-measure: calc(760px + 2 * var(--sp-6));
    --prose-measure: none;
  }
  .conv-main {
    flex: 1;
    min-height: 0;
    display: flex;
    position: relative;
  }
  /* A phone in landscape can have less than 200px above the keyboard.
     Keep the active search, approval and model controls available. */
  :global(html[data-kb-short]) .conv > :global(.conv-head:not(:has(.search))) {
    display: none;
  }
  .conv-chat {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    /* Turns shed chrome by the CHAT column's width (it narrows beside the
       panel); the header still answers to the whole pane. */
    container-type: inline-size;
  }
  .conv-frame {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    position: relative;
  }
  .conv-list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    overflow-anchor: none;
  }
  /* The app focus ring, drawn inside the scroller so the pane edge can't clip it. */
  .conv-list:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  /* The message column: the pane's width with gutters that grow with it
     (12 px in a tile → 40 px full-screen); centred only past --chat-measure. */
  /* Block (not flex) on purpose: a live delta grows only the LAST item, and
     block layout re-lays that item, where a 300-child flex column re-runs
     the flex algorithm over every item (measurable per delta in WebKit). */
  .conv-col {
    max-width: var(--chat-measure);
    margin-inline: auto;
    padding-block: 10px 24px;
    padding-inline: clamp(12px, 3.2cqi, 40px);
    display: flow-root;
    min-width: 0;
  }
  @container (max-width: 480px) {
    .conv-col {
      padding-block: 6px 16px;
    }
  }  /* Day dividers ("Today", "Yesterday", "Mon, Sep 28"). */
  .day {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-block: 10px 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 600;
    letter-spacing: .06em;
  }
  .day::before,
  .day::after {
    content: '';
    flex: 1;
    height: 1px;
    background: var(--border);
  }
  .earlier {
    display: flex;
    justify-content: center;
    padding: 4px 0 8px;
  }
  .skeleton {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding-block: 8px;
  }
  .sk {
    height: 14px;
    background: var(--surface-2);
  }
  /* The user skeleton takes the shared bubble shape (.chat-bubble-end). */
  .sk:not(.chat-bubble-end) {
    border-radius: var(--radius-s);
  }
  .sk-user {
    align-self: flex-end;
    width: 42%;
    height: 38px;
    background: color-mix(in srgb, var(--you) 14%, var(--surface-2));
  }
  .sk-agent {
    width: 120px;
    height: 22px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--agent) 14%, var(--surface-2));
  }
  .sk-line {
    width: 92%;
  }
  .sk-line.short {
    width: 60%;
  }
  .sk-steps {
    width: 70%;
    height: 22px;
  }
  @media (prefers-reduced-motion: no-preference) {
    .sk {
      animation: otto-pulse 1.4s ease-in-out infinite;
    }
  }
  
  .live-artifacts {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 6px 0;
  }
  .live-artifact {
    color: var(--text);
    unicode-bidi: isolate;
  }
  .jump-pill {
    position: absolute;
    bottom: 12px;
    inset-inline-start: 50%;
    transform: translateX(-50%);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: var(--surface);
    color: var(--text);
    border: 1px solid var(--border-strong);
    border-radius: 999px;
    padding-block: 4px; padding-inline: 10px 12px;
    font-size: var(--fs-xs);
    font-weight: 600;
    cursor: pointer;
    box-shadow: var(--glass-shadow);
    white-space: nowrap;
  }
  :global([dir='rtl']) .jump-pill {
    transform: translateX(50%);
  }
  .jump-pill:hover {
    background: var(--hover);
  }
  .jump-pill:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
</style>
