<script lang="ts">
  // ⌘T sheet: workspace (current / none), provider (from /meta.providers),
  // title, cwd.
  import { onDestroy, tick } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError } from '../../lib/toastError'; import { loadErrorText } from '../../lib/loadError';
  import ModelPicker from '../../lib/components/ModelPicker.svelte';
  import AccountPicker from '../../lib/components/AccountPicker.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import FolderPicker from '../../lib/components/LazyFolderPicker.svelte';

  const NetworkProfilePickerLazy = lazyComponent(() => import('../connections/NetworkProfilePicker.svelte'));
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import ContextPreview from './ContextPreview.svelte';
  import DirList from './DirList.svelte';
  import { plural } from '../../lib/plural';
  import { startChatPane } from './chatPane';
  import McpProfilePicker from './McpProfilePicker.svelte';
  import { api } from '../../lib/api/client';
  import { checkFolder } from '../../lib/folderCheck';
  import { radioKey } from '../../lib/radioKey';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { allProviders, inferProviderFamily, isRuntimeProvider, providerReadiness, providerSubtitle } from '../../lib/providers';

  /** Per-provider ceiling on one batch — a typo in the stepper shouldn't be able
   *  to fork 200 agent processes at once. */
  const MAX_PER_PROVIDER = 20;

  interface Props {
    onclose: () => void;
    /** Pre-select "No workspace" (the palette / sidebar "New session (no
     *  workspace)" entry points). */
    initialScratch?: boolean;
  }
  let { onclose, initialScratch = false }: Props = $props();

  // Workspace-less ("scratch") session: lives in the daemon's hidden scratch
  // workspace instead of the current one, so it needs no workspace at all.
  // Forced on when the user has no workspace to put the session in. The prop
  // is an initial value only — the segmented control owns it from then on.
  // svelte-ignore state_referenced_locally
  let scratch = $state(initialScratch);
  const scratchMode = $derived(scratch || ws.current === null);
  /** Default cwd of a workspace-less session: the daemon user's home. */
  const scratchHome = $derived(ws.scratch?.root_path ?? '~');
  /** Whether a typed cwd is the home folder itself (trust + sandbox then cover
   *  everything under it — see the notice under the field). */
  const isHome = (p: string): boolean => {
    const t = p.trim().replace(/\/+$/, '');
    return t === '~' || (ws.scratch !== null && t === ws.scratch.root_path);
  };
  /** Switch between the current workspace and no workspace, carrying the cwd
   *  along when it still sits on the previous mode's default. */
  function setScratch(on: boolean): void {
    const prev = on ? (ws.current?.root_path ?? '') : scratchHome;
    const next = on ? scratchHome : (ws.current?.root_path ?? '');
    if (cwd.trim() === '' || cwd === prev) {
      cwd = next;
      initialCwd = next.trim();
    }
    scratch = on;
  }

  // Tiles for what is installed and enabled here (or chosen); the rest behind "More providers".
  let moreOpen = $state(false);
  let kind = $state<'terminal' | 'chat'>('terminal');
  const allP = $derived(
    kind === 'chat'
      ? allProviders().filter((p) => p !== 'shell' && isRuntimeProvider(p, auth.meta))
      : allProviders(),
  );
  const tile = (p: string): boolean => providerReadiness(p).available || (counts[p] ?? 0) > 0 || p === provider;
  const providers = $derived(moreOpen ? allP : allP.filter(tile));
  const hiddenCount = $derived(allP.filter((p) => !tile(p)).length);
  // Effective default agent: this workspace's override, else the global default
  // (a workspace-less session has no workspace setting to consult).
  const wsDefault = $derived(
    !scratchMode && typeof ws.current?.settings?.default_provider === 'string'
      ? (ws.current.settings.default_provider as string)
      : '',
  );
  const defaultProvider = $derived(wsDefault || (auth.meta?.default_provider ?? ''));
  // The PRIMARY provider: what the radiogroup / arrow keys select, and what the
  // model picker, context preview and browser toggle apply to. Always one of
  // the providers with a non-zero count (see `bump`).
  let provider = $state('');
  // How many sessions to start per provider. The card click keeps its old
  // exclusive-select behaviour (one claude); the ± stepper is what turns this
  // into a batch — "2 codex and 3 claude and 1 shell" in one go, which until
  // now was only reachable by typing it at the command palette or repeating
  // this sheet once per session.
  let counts = $state<Record<string, number>>({});
  // Model pinned for THIS session only ('' = provider default). Reset on
  // provider switch — model ids are provider-specific.
  let model = $state('');
  let accountIds = $state<Record<string, string>>({});
  let networkProfileId = $state('');
  const networkWorkspace = $derived(scratchMode ? SCRATCH_WORKSPACE_ID : ws.current!.id);
  $effect(() => { void networkWorkspace; networkProfileId = ''; });
  let title = $state('');
  /** Optional opening message (A6) — delivered by the daemon once the CLI is ready. */
  let prompt = $state('');
  let cwd = $state('');
  let initialCwd = '';
  let cwdInputEl = $state<HTMLInputElement | null>(null);
  /** Inline reason a typed working folder was refused (missing / a file). */
  let cwdError = $state('');
  let checkingCwd = $state(false);
  let submitSeq = 0;
  let modalOpen = true;
  onDestroy(() => { modalOpen = false; submitSeq += 1; });
  let browser = $state(false);
  let mcpProfileIds = $state<string[]>([]); // [] = the default MCP profile
  let busy = $state(false);
  interface PendingSpawn {
    provider: string;
    title: string;
    cwd: string;
    run: () => Promise<{id: string}>;
  }
  // Only failures survive an attempt; callbacks capture the submitted request.
  let pendingSpawns = $state<PendingSpawn[]>([]);
  let batchFailures = $state<string[]>([]);
  let batchSuccesses = $state<string[]>([]);
  let preserveBatchSuccesses = $state(false);
  let batchProgress = $state<{ done: number; total: number } | null>(null);
  let savedTerminalCounts: Record<string, number> | null = null;
  let savedTerminalProvider = '';
  let savedTerminalModel = '';

  function pickDefaultFrom(candidates: string[]): string {
    const available = candidates.filter((p) => providerReadiness(p).available);
    const def = defaultProvider && available.includes(defaultProvider) ? defaultProvider : null;
    const last = prefs.provider && available.includes(prefs.provider) ? prefs.provider : null;
    return def ?? last ?? (available.includes('claude') ? 'claude' : available[0]) ?? candidates[0] ?? '';
  }

  function switchKind(next: 'terminal' | 'chat'): void {
    if (kind === next) return;
    if (next === 'chat') {
      savedTerminalCounts = { ...counts };
      savedTerminalProvider = provider;
      savedTerminalModel = model;
      const chatCandidates: string[] = allProviders().filter((p) => p !== 'shell' && isRuntimeProvider(p, auth.meta));
      const valid = provider && chatCandidates.includes(provider) && providerReadiness(provider).available ? provider : pickDefaultFrom(chatCandidates);
      if (valid !== provider) selectPrimary(valid);
      counts = valid ? { [valid]: 1 } : {};
    } else {
      if (savedTerminalProvider) selectPrimary(savedTerminalProvider);
      model = savedTerminalModel;
      if (savedTerminalCounts) { counts = { ...savedTerminalCounts }; savedTerminalCounts = null; }
    }
    kind = next;
  }
  function revealCwdError(message: string): void {
    cwdError = message; optionsOpen = true;
    void tick().then(() => { cwdInputEl?.focus(); cwdInputEl?.select(); });
  }
  function editFailedLaunches(): void {
    if (busy || pendingSpawns.length === 0) return;
    const nextCounts: Record<string, number> = {};
    for (const spawn of pendingSpawns) nextCounts[spawn.provider] = (nextCounts[spawn.provider] ?? 0) + 1;
    const first = pendingSpawns[0];
    counts = nextCounts;
    if (first.provider) selectPrimary(first.provider);
    if (first.cwd) cwd = first.cwd;
    pendingSpawns = []; batchFailures = []; preserveBatchSuccesses = batchSuccesses.length > 0;
  }
  // Daemon-side folder picker for the working directory (and the extra-dirs
  // field): pointing a session at a folder outside the workspace should not
  // require creating a workspace for it, or typing an absolute path by hand.
  let browsing: 'cwd' | 'extra' | null = $state(null);

  // Per-device memory of the last sheet (Browser toggle + last picked agent; accounts stay ephemeral).
  const PREFS_KEY = 'otto_new_session_prefs';
  type Prefs = { provider?: string; browser?: boolean };
  function loadPrefs(): Prefs {
    try {
      const raw = localStorage.getItem(PREFS_KEY);
      const v: unknown = raw ? JSON.parse(raw) : null;
      return v && typeof v === 'object' ? (v as Prefs) : {};
    } catch {
      return {};
    }
  }
  function savePrefs(p: Prefs): void {
    try {
      localStorage.setItem(PREFS_KEY, JSON.stringify(p));
    } catch {
      /* private window / blocked storage: nothing is remembered */
    }
  }
  const prefs = loadPrefs();
  browser = prefs.browser === true;

  const countOf = (p: string): number => counts[p] ?? 0;
  const total = $derived(Object.values(counts).reduce((a, b) => a + b, 0));
  /** Distinct providers in the batch, in the grid's own order. */
  const chosen = $derived(providers.filter((p) => countOf(p) > 0));
  /** "3 claude, 2 codex, 1 shell" — the batch, spelled out. */
  const batchSummary = $derived(chosen.map((p) => `${counts[p]} ${p}`).join(', '));
  /** Spoken only once the user steps a count (± on a card), so opening the
   *  sheet or picking a provider doesn't announce "1 claude session". */
  let countsTouched = $state(false);
  const countAnnounce = $derived(
    countsTouched
      ? chosen.map((p) => `${counts[p]} ${p} ${counts[p] === 1 ? 'session' : 'sessions'}`).join(', ') || 'No sessions selected'
      : '',
  );

  /** Set the count for one provider, keeping `provider` on something selected. */
  function bump(p: string, delta: number): void {
    if (delta > 0 && !providerReadiness(p).available) return;
    countsTouched = true;
    const n = Math.min(MAX_PER_PROVIDER, Math.max(0, countOf(p) + delta));
    const next = { ...counts };
    if (n === 0) delete next[p];
    else next[p] = n;
    counts = next;
    if (n > 0) {
      // Adding to a provider makes it primary only when the current primary
      // isn't in the batch at all — bumping codex shouldn't silently retarget
      // the model picker away from the claude the user just configured.
      if (countOf(provider) === 0) selectPrimary(p);
    } else if (p === provider) {
      // The primary was zeroed out: fall back to whatever is still selected.
      const fallback = providers.find((q) => (next[q] ?? 0) > 0);
      if (fallback) selectPrimary(fallback);
    }
  }

  /** Switch the primary provider without touching the batch counts. */
  function selectPrimary(p: string): void {
    if (p !== provider) model = '';
    provider = p;
  }

  // Recently used working directories, newest first: every distinct cwd across
  // this workspace's sessions, with the workspace root first — or, for a
  // workspace-less session, the home folder then the scratch sessions' cwds.
  // Offered as a datalist on the cwd field so the common case is one keystroke.
  const recentDirs = $derived.by((): string[] => {
    const seen: string[] = [];
    const push = (d: string | null | undefined): void => {
      if (d && !seen.includes(d)) seen.push(d);
    };
    const inScope = (s: { workspace_id: string }): boolean =>
      (s.workspace_id === SCRATCH_WORKSPACE_ID) === scratchMode;
    push(scratchMode ? scratchHome : ws.current?.root_path);
    for (const s of [...ws.sessions].reverse()) if (inScope(s)) push(s.cwd);
    return seen.slice(0, 12);
  });

  // Extra directories the agent is allowed to access beyond cwd. The backend
  // turns each entry in meta.extra_dirs into a `--add-dir <path>` arg for the CLI.
  let extraDirs = $state<string[]>([]);
  let dirDraft = $state('');

  // Provider picker keyboard nav: the cards are an ARIA radiogroup with a roving
  // tabindex, so Tab moves to the next FIELD (Title) while Left/Right (and
  // Up/Down) move the selection between providers — like a native radio group.
  let cardEls = $state<HTMLButtonElement[]>([]);
  let gridEl = $state<HTMLDivElement | null>(null);

  // On open, pull keyboard focus into the selected card. Without this, focus
  // stays wherever it was before ⌘T — usually the xterm textarea, so arrows
  // (and everything else) kept going to the terminal instead of this sheet.
  let didAutofocus = false;
  $effect(() => {
    if (didAutofocus || provider === '') return;
    didAutofocus = true;
    queueMicrotask(() => cardEls[providers.indexOf(provider)]?.focus());
  });

  // Sheet-level keys: ⌘/Ctrl+Enter starts the session from anywhere in the
  // modal (unless a nested surface like FolderPicker or ContextPreview owns focus).
  let previewBoxEl = $state<HTMLDivElement | null>(null);
  function onGlobalKeydown(e: KeyboardEvent): void {
    if (browsing !== null) return;
    const t = e.target as HTMLElement | null;
    if (optionsOpen && showPreview && previewBoxEl && t && previewBoxEl.contains(t)) return;
    // ⌘↩ anywhere; ↩ on a provider tile (not its − / +: that steps the count), in the first message (⇧↩ = new line) or the title.
    const plainEnter = e.key === 'Enter' && !e.shiftKey && !e.isComposing && !!t && (t.id === 'ns-prompt' || t.id === 'ns-title' || (!!gridEl?.contains(t) && t.getAttribute('role') === 'radio'));
    if (((e.metaKey || e.ctrlKey) && e.key === 'Enter') || plainEnter) {
      e.preventDefault();
      if (!busy && !checkingCwd && (total > 0 || kind === 'chat')) void create();
    }
  }

  /** Click / arrow selection: exclusive, exactly as before the batch stepper
   *  existed — picking codex means "one codex", not "codex on top of claude".
   *  Adding to a batch is the explicit ± affordance. */
  function selectProvider(p: string, focus = false): void {
    selectPrimary(p);
    counts = { [p]: 1 };
    if (focus) {
      const idx = providers.indexOf(p);
      queueMicrotask(() => cardEls[idx]?.focus());
    }
  }

  /** The radiogroup's own keys: only on a focused provider CARD (a radio). Keys
   *  on a card's ± buttons bubble here too, and arrows there used to re-select
   *  (wiping the batch) while +/- bumped the primary instead of that card. */
  function onProviderKeydown(e: KeyboardEvent): void {
    const card = (e.target as HTMLElement | null)?.closest('[role="radio"]');
    if (!card) return;
    const p = providers[cardEls.indexOf(card as HTMLButtonElement)];
    if (p) providerKeys(e, p);
  }

  /** Arrow / Home / End move the exclusive choice from `from`; +/- step the
   *  batch count of `from` (the focused card, or the primary sheet-wide). */
  function providerKeys(e: KeyboardEvent, from: string): void {
    const avail = providers.filter((p) => providerReadiness(p).available);
    const idx = providers.indexOf(from);
    if (idx < 0 || avail.length === 0) return;
    const availIdx = Math.max(0, avail.indexOf(from));
    let nextProvider = avail[availIdx];
    switch (e.key) {
      case 'ArrowRight':
      case 'ArrowDown':
        nextProvider = avail[(availIdx + 1) % avail.length];
        break;
      case 'ArrowLeft':
      case 'ArrowUp':
        nextProvider = avail[(availIdx - 1 + avail.length) % avail.length];
        break;
      case 'Home':
        nextProvider = avail[0];
        break;
      case 'End':
        nextProvider = avail[avail.length - 1];
        break;
      case '+':
      case '=':
        e.preventDefault();
        bump(providers[idx], 1);
        return;
      case '-':
      case '_':
        e.preventDefault();
        bump(providers[idx], -1);
        return;
      default:
        return; // let other keys (Tab, Enter, Space) behave normally
    }
    e.preventDefault();
    if (kind === 'terminal' && total > 1) {
      // Preserve a configured multi-session batch while moving keyboard focus across providers.
      selectPrimary(nextProvider);
      const nextIdx = providers.indexOf(nextProvider);
      queueMicrotask(() => cardEls[nextIdx]?.focus());
    } else {
      selectProvider(nextProvider, true);
    }
  }

  // Browser tools attach the `otto-browser` MCP server through each CLI's own
  // config (claude: .mcp.json, agy: .agents/mcp_config.json, codex: per-spawn
  // `-c` overrides). Other providers don't load it, so the toggle is hidden.
  const BROWSER_PROVIDERS = ['claude', 'codex', 'agy'];
  const providerFamily = $derived(inferProviderFamily(provider, auth.meta));
  const supportsBrowser = $derived(BROWSER_PROVIDERS.includes(providerFamily));
  /** A pinned model is provider-specific, so it only applies to a batch that
   *  targets ONE provider (any number of sessions of it). */
  const supportsModel = $derived(chosen.length <= 1);

  // Context preview: claude/codex families (including custom wrappers like
  // `claudework`) materialize an Otto context; plain shells get nothing.
  const supportsContext = $derived(providerFamily === 'claude' || providerFamily === 'codex');
  let showPreview = $state(false);

  // The stage (A4): Terminal (here) or Chat (a structured thread in Threads),
  // an optional first message, Start; the rest behind Options, each changed
  // choice shown as a chip so a default never costs a row.
  let optionsOpen = $state(false);
  /** Always shown (disabled for a plain shell): switching tiles never resizes the sheet. */
  const noPrompt = $derived(kind === 'terminal' && !chosen.some((p) => p !== 'shell'));
  const optionChips = $derived(
    [
      scratchMode && ws.current ? 'No workspace' : null,
      model ? `Model: ${model}` : null,
      kind === 'terminal' && Object.values(accountIds).some(Boolean) ? 'Account chosen' : null,
      kind === 'terminal' && networkProfileId ? 'Network profile' : null,
      title.trim() ? `Title: ${title.trim()}` : null,
      cwd.trim() && cwd.trim() !== (scratchMode ? scratchHome : ws.current?.root_path) ? `Folder: ${cwd.trim()}` : null,
      kind === 'terminal' && extraDirs.length ? `+${plural(extraDirs.length, 'folder')}` : null,
      kind === 'terminal' && browser ? 'Browser tools' : null,
      kind === 'terminal' && mcpProfileIds.length ? 'MCP profile' : null,
    ].filter((c): c is string => c !== null),
  );
  /** Chat: a structured thread, opened as a chat pane here beside the terminals (chatPane.ts). */
  async function startChat(snap?: { workspaceId: string; provider: string; cwd: string; home?: string; title: string; model: string; prompt: string }): Promise<void> {
    busy = true;
    const args = snap ?? { workspaceId: scratchMode ? SCRATCH_WORKSPACE_ID : (ws.currentId ?? SCRATCH_WORKSPACE_ID), provider, cwd: cwd.trim(), home: ws.scratch?.root_path, title: title.trim(), model, prompt: prompt.trim() };
    const ok = await startChatPane({ ...args, meta: auth.meta });
    busy = false;
    if (!ok) return;
    prompt = title = '';
    if (typeof dirDraft === 'string') dirDraft = '';
    if (typeof initialCwd === 'string' && initialCwd !== '') cwd = initialCwd;
    extraDirs = []; // a terminal option: nothing left to discard
    void requestClose();
  }

  $effect(() => {
    if (provider === '' && providers.length > 0) {
      // Preselect the configured default agent when it's still available;
      // when none is set, prefer claude (the historical default, matching the
      // channel bridge), then fall back to the first available provider.
      const available = providers.filter((p) => providerReadiness(p).available);
      const def = defaultProvider && available.includes(defaultProvider) ? defaultProvider : null;
      const last = prefs.provider && available.includes(prefs.provider) ? prefs.provider : null;
      const initial = def ?? last ?? (available.includes('claude') ? 'claude' : available[0]);
      if (initial) selectProvider(initial);
    }
    if (cwd === '') {
      const defCwd = scratchMode ? scratchHome : (ws.current?.root_path ?? '');
      if (defCwd) {
        cwd = defCwd;
        if (initialCwd === '') initialCwd = defCwd.trim();
      }
    }
  });

  async function create(): Promise<void> {
    if (busy || checkingCwd) return;
    if (kind === 'chat') {
      if (!provider || (typeof isRuntimeProvider === 'function' && !isRuntimeProvider(provider, auth.meta))) {
        toasts.error('Choose a Chat provider', 'Pick an available agent that supports structured Chat.');
        return;
      }
      if (!providerReadiness(provider).available) {
        toasts.error(`Couldn’t start ${provider}`, providerReadiness(provider).message);
        return;
      }
      // Snapshot form fields BEFORE async folder check so edits during checkFolder cannot race (#13).
      const chatHome = ws.scratch?.root_path;
      const rawChatDir = cwd.trim();
      let chatDir = rawChatDir;
      if (chatHome && (chatDir === '~' || chatDir.startsWith('~/'))) chatDir = chatHome + chatDir.slice(1);
      const chatSnap = {
        workspaceId: scratchMode ? SCRATCH_WORKSPACE_ID : (ws.currentId ?? SCRATCH_WORKSPACE_ID),
        provider,
        cwd: rawChatDir,
        home: chatHome,
        title: title.trim(),
        model,
        prompt: prompt.trim(),
      };
      if (checkingCwd) return;
      const seq = typeof submitSeq === 'number' ? ++submitSeq : 0;
      if (chatDir !== '') {
        checkingCwd = true;
        cwdError = '';
        try {
          const check = await checkFolder(chatDir, (url) => api.get(url));
          if ((typeof modalOpen === 'boolean' && !modalOpen) || (typeof submitSeq === 'number' && seq !== submitSeq)) return;
          if (!check.ok) {
            if (typeof revealCwdError === 'function') revealCwdError(check.message);
            else cwdError = check.message;
            return;
          }
        } finally {
          checkingCwd = false;
        }
      }
      if ((typeof modalOpen === 'boolean' && !modalOpen) || (typeof submitSeq === 'number' && seq !== submitSeq)) return;
      return void startChat(chatSnap);
    }
    if (pendingSpawns.length) { await retryFailed(); return; }
    if (total === 0) return;
    const unavailable = chosen.find((p) => !providerReadiness(p).available);
    if (unavailable) { toasts.error(`Couldn’t start ${unavailable}`, providerReadiness(unavailable).message); return; }
    // Snapshot form fields BEFORE async folder check so edits during checkFolder cannot race.
    const dirs = [...extraDirs];
    const pending = dirDraft.trim();
    if (pending !== '' && !dirs.includes(pending)) dirs.push(pending);
    const base = title.trim(), firstMessage = prompt.trim();
    let dir = cwd.trim();
    const home = ws.scratch?.root_path;
    if (home && (dir === '~' || dir.startsWith('~/'))) dir = home + dir.slice(1);
    const snapScratch = scratchMode;
    const snapWsId = ws.currentId;
    const snapModel = supportsModel && model.trim() !== '' ? model.trim() : null;
    const snapAccounts = { ...accountIds };
    const snapNet = networkProfileId;
    const snapBrowser = browser;
    const snapMcp = [...mcpProfileIds];
    const spawns = chosen.flatMap((p) => Array.from({ length: counts[p] }, () => p));
    if (checkingCwd) return;
    const termSeq = typeof submitSeq === 'number' ? ++submitSeq : 0;
    if (dir !== '') {
      checkingCwd = true;
      cwdError = '';
      try {
        const check = await checkFolder(dir, (url) => api.get(url));
        if ((typeof modalOpen === 'boolean' && !modalOpen) || (typeof submitSeq === 'number' && termSeq !== submitSeq)) return;
        if (!check.ok) {
          if (typeof revealCwdError === 'function') revealCwdError(check.message);
          else cwdError = check.message;
          return;
        }
      } finally {
        checkingCwd = false;
      }
    }
    if ((typeof modalOpen === 'boolean' && !modalOpen) || (typeof submitSeq === 'number' && termSeq !== submitSeq)) return;
    const options = { scratch: snapScratch };
    pendingSpawns = spawns.map((p, i) => {
      const meta: Record<string, unknown> = {};
      if (snapAccounts[p]) meta.account_id = snapAccounts[p];
      if (snapNet) meta.network_profile_id = snapNet;
      if (snapBrowser && BROWSER_PROVIDERS.includes(inferProviderFamily(p, auth.meta))) meta.browser = true;
      if (dirs.length > 0) meta.extra_dirs = [...dirs];
      if (snapMcp.length && p !== 'shell') meta.mcp_profiles = [...snapMcp];
      const sessionTitle = base === '' ? null : spawns.length > 1 ? `${base} ${i + 1}` : base;
      const request = { provider: p, title: sessionTitle, cwd: dir === '' ? null : dir, model: snapModel };
      return { provider: p, title: sessionTitle ?? p, cwd: dir, run: async () => {
        if (!options.scratch && ws.currentId !== snapWsId) throw new Error('Return to the original workspace to retry this session.');
        if (!providerReadiness(p).available) throw new Error(providerReadiness(p).message);
        return firstMessage !== '' && p !== 'shell'
          ? ws.openSessionWithPrompt({ ...request, prompt: firstMessage, meta }, options)
          : ws.createSessionQuiet({ ...request, kind: 'agent', meta: Object.keys(meta).length ? meta : null }, options);
      } };
    });
    if (typeof preserveBatchSuccesses !== 'undefined' && preserveBatchSuccesses) {
      preserveBatchSuccesses = false;
    } else {
      batchSuccesses = [];
    }
    await retryFailed();
  }

  async function retryFailed(): Promise<void> {
    if (busy || pendingSpawns.length === 0) return;
    busy = true;
    const submitted = pendingSpawns;
    const failed: PendingSpawn[] = [], failures: string[] = [], created: string[] = [];
    batchProgress = submitted.length > 1 ? { done: 0, total: submitted.length } : null;
    try {
      for (const spawn of submitted) {
        try {
          const session = await spawn.run();
          created.push(session.id);
        } catch (error) {
          failed.push(spawn);
          failures.push(`${spawn.title} (${spawn.provider}): ${loadErrorText(error)}`);
        }
        if (batchProgress) batchProgress = { done: created.length + failed.length, total: submitted.length };
      }
      pendingSpawns = failed;
      batchFailures = failures;
      batchSuccesses = [...batchSuccesses, ...created];
      if (created.length > 0) savePrefs({ provider, browser });
      if (batchSuccesses.length > 1) ws.setViewMode('tiled');
      for (const id of created.slice(0, -1)) ws.openSession(id);
      if (created.length > 0) ws.navigateToSession(created[created.length - 1]);
      if (failed.length > 0) {
        toasts.error(batchSuccesses.length ? 'Some sessions didn’t start' : 'Couldn’t create session', failures.join('\n'));
        return;
      }
      onclose();
    } catch (error) {
      toastError('Couldn’t create session', error);
    } finally {
      busy = false;
      batchProgress = null;
    }
  }

  /** Esc / backdrop / ✕: an opening message or title typed here must not
   *  vanish on a stray key — ask first when something was entered. */
  async function requestClose(): Promise<boolean> {
    if (typeof busy !== 'undefined' && busy) return false;
    const cwdEdited = typeof initialCwd === 'string' && initialCwd !== '' && cwd.trim() !== '' && cwd.trim() !== initialCwd;
    const extraDraftEdited = typeof kind === 'string' && kind === 'terminal' && typeof dirDraft === 'string' && dirDraft.trim() !== '';
    const edited = prompt.trim() !== '' || title.trim() !== '' || extraDirs.length > 0 || ((cwdEdited || extraDraftEdited) && typeof confirmer !== 'undefined');
    if (edited) {
      const ok = await confirmer.ask('The title, opening message and folders you entered will be lost.', {
        title: 'Discard this new session?',
        confirmLabel: 'Discard',
        cancelLabel: 'Keep editing',
        danger: true,
      });
      if (!ok) return false;
    }
    if (typeof modalOpen === 'boolean') modalOpen = false;
    if (typeof submitSeq === 'number') submitSeq += 1;
    onclose();
    return true;
  }
</script>

<svelte:window onkeydown={onGlobalKeydown} />

<Modal title="New session" onclose={requestClose} dismissable={!busy}>
  <!-- Terminal (the agent's own CLI, here) or Chat (a structured thread in Threads: ONE, so no batch counts). -->
  <div class="seg kind-seg" role="radiogroup" aria-label="Session kind" data-testid="ns-kind">
    {#each [['terminal', 'Terminal'], ['chat', 'Chat']] as [k, label] (k)}
      <button type="button" class="seg-btn" class:active={kind === k} role="radio" aria-checked={kind === k} tabindex={kind === k ? 0 : -1} onkeydown={radioKey} onclick={() => switchKind(k as 'terminal' | 'chat')}>{label}</button>
    {/each}
  </div>
  <div class="field">
    <div id="ns-provider-label" class="provider-label">
      Provider{#if kind === 'terminal'}{' '}<span class="dim">· use − / + on a card to start several at once</span>{/if}
    </div>
    <div
      bind:this={gridEl}
      class="provider-grid"
      role="radiogroup"
      tabindex="-1"
      aria-labelledby="ns-provider-label"
      onkeydown={onProviderKeydown}
    >
      {#each providers as p, i (p)}
        <div class="provider-card" role="none" class:selected={countOf(p) > 0} class:primary={provider === p}>
          <button
            bind:this={cardEls[i]}
            class="card-main"
            role="radio"
            aria-checked={provider === p}
            disabled={!providerReadiness(p).available}
            title={providerReadiness(p).message}
            tabindex={provider === p ? 0 : -1}
            onclick={() => selectProvider(p)}
          >
            <span class="provider-name">
              <ProviderIcon provider={p} size={14} />
              {p}
              {#if p === defaultProvider}<span class="default-badge">default</span>{/if}
            </span>
            <span class="provider-desc">
              {providerSubtitle(p)}
            </span>
          </button>
          <div class="count-ctl" role="group" id={`ns-steppers-${i}`} aria-label={`${p} sessions`} style:display={kind === 'chat' ? 'none' : null}>
            <button
              type="button"
              class="cbtn"
              disabled={countOf(p) === 0}
              aria-label={`One less ${p} session`}
              title={`One less ${p} session`}
              onclick={() => bump(p, -1)}
            ><Icon name="minus" size={12} /></button>
            <span class="count" class:zero={countOf(p) === 0} aria-hidden="true">{countOf(p)}</span>
            <button
              type="button"
              class="cbtn"
              disabled={countOf(p) >= MAX_PER_PROVIDER || !providerReadiness(p).available}
              aria-label={`One more ${p} session`}
              title={`One more ${p} session`}
              onclick={() => bump(p, 1)}
            ><Icon name="plus" size={12} /></button>
          </div>
        </div>
      {/each}
    </div>
    <!-- The radiogroup must own radios only (VoiceOver listed the ± buttons
         among the choices: "radio group, 12 items"). Each card's stepper stays
         in the card visually but is reparented here in the accessibility tree,
         a sibling group outside the radiogroup. -->
    <div role="group" aria-label="Sessions per provider" aria-owns={providers.map((_, i) => `ns-steppers-${i}`).join(' ')}></div>
    {#if hiddenCount > 0}<button type="button" class="btn small ghost more-prov" aria-expanded={moreOpen} data-testid="ns-more-providers" onclick={() => (moreOpen = !moreOpen)}>{moreOpen ? 'Fewer providers' : `More providers (${hiddenCount})`} <Icon name={moreOpen ? 'chevronDown' : 'chevronRight'} size={12} /></button>{/if}
    {#if total > 1}
      <span class="hint batch">Starting {total} sessions — {batchSummary}</span>
    {/if}
    <!-- One always-mounted announcement for the whole batch ("2 codex sessions,
         1 claude session") instead of a bare number per card. -->
    <span class="sr-only" role="status">{countAnnounce}</span>
  </div>

  <div class="field">
      <label for="ns-prompt">First message <span class="dim">(optional)</span></label>
      <textarea dir="auto"
        id="ns-prompt"
        class="input prompt-input"
        rows="3"
        bind:value={prompt}
        disabled={noPrompt}
        placeholder={noPrompt ? 'A plain shell takes no first message.' : 'What should the agent start on? Sent once it is ready.'}
      ></textarea>
      <span class="hint">
        {total > 1 ? 'Sent to every agent in this batch. ' : ''}{viewport.isPhone ? '' : '⏎ starts · ⇧⏎ new line · ⌘↩ from anywhere.'}
      </span>
    </div>


  <!-- Everything else keeps its default until asked for: Options (Terminal + Chat model/folder/title). -->
  <div class="opts-row">
    <button type="button" class="btn small ghost" aria-expanded={optionsOpen} data-testid="ns-options" onclick={() => { optionsOpen = !optionsOpen; if (!optionsOpen) showPreview = false; }}>
      <Icon name={optionsOpen ? 'chevronDown' : 'chevronRight'} size={12} /> Options
    </button>
    {#if !optionsOpen}
      {#each optionChips as chip (chip)}<span class="opt-chip">{chip}</span>{/each}
    {/if}
  </div>
  {#if optionsOpen}
  <!-- Workspace: the current one, or none (a workspace-less session in the daemon's hidden scratch workspace); with no workspace only "No workspace", pre-selected. -->
  <div class="field">
    <div id="ns-ws-label" class="provider-label">Workspace</div>
    <div class="seg" role="radiogroup" aria-labelledby="ns-ws-label">
      {#if ws.current}
        <button
          type="button"
          class="seg-btn"
          class:active={!scratchMode}
          role="radio" aria-checked={!scratchMode} tabindex={scratchMode ? -1 : 0} onkeydown={radioKey}
          title={ws.current.root_path}
          onclick={() => setScratch(false)}
        >
          {ws.current.name}
        </button>
      {/if}
      <button
        type="button"
        class="seg-btn"
        class:active={scratchMode}
        role="radio" aria-checked={scratchMode} tabindex={scratchMode || !ws.current ? 0 : -1} onkeydown={radioKey}
        title="Not tied to any workspace — starts in your home folder by default"
        onclick={() => setScratch(true)}
      >
        No workspace
      </button>
    </div>
    {#if scratchMode}
      <span class="hint">
        Listed under “No workspace” in the sidebar; archive, resume and hand over like any other session.
      </span>
    {/if}
  </div>

  {#if kind === 'terminal'}
    {#each chosen.filter((p) => p === 'claude' || p === 'codex') as accountProvider (accountProvider)}
      <AccountPicker provider={accountProvider} value={accountIds[accountProvider] || ''}
        workspaceId={scratchMode ? SCRATCH_WORKSPACE_ID : ws.current!.id}
        onchange={(id) => (accountIds[accountProvider] = id)} />
    {/each}
  {/if}
  {#if supportsModel}
    <ModelPicker {provider} value={model} onchange={(m) => (model = m)} />
  {/if}

  {#if kind === 'terminal' && auth.can('connections', 'view')}
    <LazyMount lazy={NetworkProfilePickerLazy} what="network profile picker" quiet props={{ workspaceId: networkWorkspace, value: networkProfileId, onchange: (id: string) => (networkProfileId = id), editable: auth.can('connections', 'edit') && (scratchMode || ws.myRole !== 'viewer'), disabled: busy }} />
  {/if}


  <div class="field">
    <label for="ns-title">Title <span class="dim">(optional)</span></label>
    <input dir="auto" id="ns-title" class="input" bind:value={title} placeholder="Auto-named from your theme (Settings → Session Names)" />
    {#if total > 1 && title.trim() !== ''}
      <span class="hint">Numbered per session — “{title.trim()} 1” … “{title.trim()} {total}”.</span>
    {/if}
  </div>

  <div class="field">
    <label for="ns-cwd">Working folder</label>
    <div class="dir-add">
      <input dir="ltr"
        bind:this={cwdInputEl}
        id="ns-cwd"
        class="input mono"
        bind:value={cwd}
        oninput={() => (cwdError = '')}
        aria-invalid={cwdError !== ''}
        aria-describedby={cwdError ? 'ns-cwd-err' : undefined}
        spellcheck="false"
        list="ns-recent-dirs"
        placeholder="/absolute/path/to/folder"
      />
      <button type="button" class="btn" title="Browse for a working folder" onclick={() => (browsing = 'cwd')}>Browse…</button>
    </div>
    <datalist id="ns-recent-dirs">
      {#each recentDirs as d (d)}<option value={d}></option>{/each}
    </datalist>
    <span class="hint">
      Any folder on this machine — it does not have to be inside a workspace.
      {scratchMode ? 'Defaults to your home folder.' : 'Defaults to the workspace root.'}
    </span>
    <span id="ns-cwd-err" class="hint cwd-err" role="status">{cwdError}</span>
    {#if isHome(cwd)}
      <!-- Trust and the sandbox follow the session cwd (not the workspace):
           a home-rooted session is trusted for, and may write under, all of ~. -->
      <span class="hint home-notice">
        Home folder: the agent is trusted for, and may write anywhere under, ~
      </span>
    {/if}
  </div>

  {#if kind === 'terminal'}
  <div class="field">
    <label for="ns-extra-dir">Additional directories <span class="dim">(optional)</span></label>
    <DirList bind:dirs={extraDirs} bind:draft={dirDraft} inputId="ns-extra-dir" onbrowse={() => (browsing = 'extra')} />
    <span class="hint">Extra repos the agent may access (passed as <code>--add-dir</code>).</span>
  </div>

  {#if supportsBrowser}
    <label class="toggle-row">
      <input type="checkbox" bind:checked={browser} />
      <span class="toggle-text">
        <span class="toggle-title">Browser tools</span>
        <span class="hint">Give the agent a real browser via MCP (navigate, click, read pages).</span>
      </span>
    </label>
  {/if}

  {#if chosen.some((p) => p !== 'shell') && auth.can('mcp', 'view')}<McpProfilePicker value={mcpProfileIds} onchange={(ids) => (mcpProfileIds = ids)} />{/if}

  {#if supportsContext && ws.currentId && !scratchMode}
    <div class="field">
      <button
        type="button"
        class="preview-toggle"
        onclick={() => (showPreview = !showPreview)}
        aria-expanded={showPreview}
      >
        <span class="chevron" class:open={showPreview}><Icon name="chevronRight" noflip size={12} /></span>
        Preview context
        <span class="hint">— exactly what Otto would inject before spawning</span>
      </button>
      {#if showPreview}
        <div class="preview-box" bind:this={previewBoxEl}>
          <ContextPreview
            wsId={ws.currentId}
            {provider}
            overrides={{ cwd: cwd.trim() === '' ? undefined : cwd.trim() }}
          />
        </div>
      {/if}
    </div>
  {/if}
  {/if}

  {/if}
  <div role="status"><!-- always mounted: VoiceOver only speaks a live region that exists before its text -->
    {#if batchFailures.length}
      <div class="batch-fail-card">
        <p class="batch-fail-head"><Icon name="warning" size={13} /> {batchSuccesses.length} started; {pendingSpawns.length} failed. Retry uses the submitted settings.</p>
        {#each batchFailures as failure, i (i)}
          <p class="batch-fail-row">{failure}{#if pendingSpawns[i]?.cwd}<br /><span class="hint">{pendingSpawns[i]?.cwd}</span>{/if}</p>
        {/each}
        <div class="batch-fail-actions">
          <button type="button" class="btn small ghost" disabled={busy} onclick={editFailedLaunches}>Edit failed launches</button>
        </div>
      </div>
    {:else if preserveBatchSuccesses && batchSuccesses.length > 0}
      <div class="batch-ok-note">
        <Icon name="check" size={13} /> {plural(batchSuccesses.length, 'session')} already started — editing only the failed entries below.
      </div>
    {/if}
  </div>

  {#snippet footer()}
    <button class="btn" disabled={busy} onclick={requestClose}>Cancel</button>
    <button class="btn primary" disabled={busy || checkingCwd || (kind === 'chat' ? !provider : pendingSpawns.length === 0 && total === 0)} onclick={create}>
      {checkingCwd ? 'Checking folder…' : busy ? (batchProgress ? `${batchProgress.done} of ${batchProgress.total} started…` : 'Starting…') : kind === 'chat' ? 'Start chat' : pendingSpawns.length ? `Retry ${pendingSpawns.length} failed` : total > 1 ? `Start ${total} sessions` : 'Start session'}
    </button>
  {/snippet}
</Modal>

{#if browsing}
  <FolderPicker
    title={browsing === 'cwd' ? 'Choose working folder' : 'Choose an additional folder'}
    start={(browsing === 'cwd' ? cwd : dirDraft) ||
      (scratchMode ? scratchHome : ws.current?.root_path) ||
      '~'}
    onpick={(path: string) => {
      if (browsing === 'cwd') cwd = path;
      else dirDraft = path;
      browsing = null;
    }}
    onclose={() => (browsing = null)}
  />
{/if}

<style>
  .more-prov { align-self: flex-start; margin-block-start: var(--sp-2); }
  .kind-seg { margin-block-end: var(--sp-5); }
  .opts-row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); margin-block: var(--sp-2) var(--sp-4); }
  .opt-chip { padding: 1px var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-s); max-inline-size: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .prompt-input { resize: vertical; min-height: 64px; font: inherit; font-size: var(--fs-s); line-height: 1.4; }
  .provider-label { font-size: var(--fs-xs); font-weight: 500; color: var(--text-dim); margin-bottom: 4px; }
  .seg { display: flex; gap: 4px; padding: 2px; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .seg-btn { flex: 1; min-width: 0; padding: 6px 10px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-s); font-weight: 600; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .seg-btn.active { background: var(--surface); color: var(--text); box-shadow: var(--glass-shadow); }
  .seg + .hint { display: block; margin-top: 6px; }
  .home-notice { display: block; margin-top: 4px; color: var(--text-dim); }
  .provider-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(120px, 1fr)); gap: 8px; }
  .provider-grid:focus { outline: none; }
  .provider-card { display: flex; flex-direction: column; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); transition: border-color var(--dur-fast) ease-out, background var(--dur-fast) ease-out; }
  .card-main { flex: 1; display: flex; flex-direction: column; align-items: flex-start; gap: 2px; padding: 10px 12px 6px; background: none; border: none; border-radius: var(--radius-m) var(--radius-m) 0 0; color: inherit; font: inherit; cursor: pointer; text-align: start; }
  .card-main:hover { background: color-mix(in srgb, var(--surface-2) 70%, var(--surface)); }
  .provider-card.selected { border-color: var(--accent); background: var(--accent-soft); }
  .provider-card.primary { box-shadow: 0 0 0 1px var(--accent) inset; }
  .count-ctl { display: flex; align-items: center; justify-content: flex-end; gap: 2px; padding: 0 8px 6px; }
  .cbtn { width: 20px; height: 20px; display: flex; align-items: center; justify-content: center; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); color: var(--text-dim); font: inherit; font-size: var(--fs-m); line-height: 1; cursor: pointer; }
  .cbtn:hover:not(:disabled) { color: var(--text); border-color: var(--accent); }
  .cbtn:disabled { opacity: var(--disabled-opacity); cursor: default; }
  @media (pointer: coarse), (max-width: 640px) {
    .cbtn { width: 44px; height: 44px; font-size: var(--fs-l); }
    .kind-seg .seg-btn { min-block-size: 44px; }
  }
  .count { min-width: 18px; text-align: center; font-size: var(--fs-s); font-weight: 600; font-variant-numeric: tabular-nums; }
  .count.zero { color: var(--text-dim); font-weight: 400; }
  .hint.batch { display: block; margin-top: 6px; }
  .provider-name { font-size: var(--fs-m); font-weight: 600; display: flex; align-items: center; gap: 6px; }
  .default-badge { font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: .06em; padding: 1px 6px; border-radius: 999px; background: var(--accent-soft); color: var(--accent-text); }
  .provider-desc { font-size: var(--fs-xs); color: var(--text-dim); }
  .toggle-row { display: flex; align-items: flex-start; gap: 8px; padding: 4px 0; cursor: pointer; }
  .toggle-row input { margin-top: 2px; }
  .toggle-text { display: flex; flex-direction: column; gap: 1px; }
  .toggle-title { font-size: var(--fs-m); font-weight: 600; }
  .dir-add { display: flex; gap: 6px; }
  .dir-add .input { flex: 1; min-width: 0; }
  .preview-toggle { display: flex; align-items: center; gap: 6px; background: none; border: none; padding: 2px 0; cursor: pointer; font: inherit; font-size: var(--fs-m); font-weight: 600; color: var(--text); text-align: start; }
  .preview-toggle .hint { font-weight: 400; }
  .preview-toggle .chevron { display: inline-flex; color: var(--text-dim); transition: transform var(--dur-fast) ease-out; }
  .preview-toggle .chevron.open { transform: rotate(90deg); }
  .preview-box { margin-top: 8px; padding: 12px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); max-height: 360px; overflow: auto; }
  .batch-fail-card { margin-top: 8px; padding: 8px 10px; border: 1px solid color-mix(in srgb, var(--danger) 40%, var(--border)); border-radius: var(--radius-m); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-s); display: flex; flex-direction: column; gap: 4px; }
  .batch-fail-head { margin: 0; font-weight: 600; display: flex; align-items: center; gap: 6px; }
  .batch-fail-row { margin: 0; font-size: var(--fs-xs); color: var(--text); }
  .batch-fail-actions { display: flex; justify-content: flex-end; margin-top: 2px; }
  .batch-ok-note { margin-top: 8px; padding: 6px 10px; border: 1px solid color-mix(in srgb, var(--success) 35%, var(--border)); border-radius: var(--radius-m); background: var(--success-soft); color: var(--success); font-size: var(--fs-s); display: flex; align-items: center; gap: 6px; }
  .cwd-err { color: var(--danger); }
  .cwd-err:empty { display: none; }
</style>
