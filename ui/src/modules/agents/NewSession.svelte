<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError } from '../../lib/toastError'; import { loadErrorText } from '../../lib/loadError';
  import { formatEffortShort, formatModelLabel, type EffortLevel } from '../../lib/providerModels';
  import { runtimeBaselineCaps } from '../../lib/providerRegistry';
  import { providerAccounts } from '../../lib/stores/providerAccounts.svelte';
  import ModelPicker from '../../lib/components/ModelPicker.svelte';
  import AccountPicker from '../../lib/components/AccountPicker.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import FolderPicker from '../../lib/components/LazyFolderPicker.svelte';

  const ThreadPicker = lazyComponent(() => import('../../lib/components/ModelPickerPopover.svelte'));
  const NetworkProfilePickerLazy = lazyComponent(() => import('../connections/NetworkProfilePicker.svelte'));
  import Icon from '../../lib/components/Icon.svelte';
  import SessionPresets from './SessionPresets.svelte';
  import { loadPrefs, savePrefs, type LaunchPreset } from './sessionPresets';
  import SessionProviderGrid from './SessionProviderGrid.svelte';
  import ContextPreview from './ContextPreview.svelte';
  import SessionLaunchTarget from './SessionLaunchTarget.svelte';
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
  import { isTouchFirst } from '../../lib/enterSends';
  import { allProviders, inferProviderFamily, isRuntimeProvider, providerReadiness } from '../../lib/providers';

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

  // No workspace uses the daemon’s hidden scratch workspace. The initial
  // choice can be changed only when a regular workspace exists.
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
  let counts = $state.raw<Record<string, number>>({});
  // Model pinned for THIS session only ('' = provider default). Reset on
  // provider switch — model ids are provider-specific.
  let model = $state('');
  let effort = $state<EffortLevel | null>(null);
  let modelAnchor = $state<HTMLButtonElement>();
  let pickingModel = $state(false);
  let savedChat: { provider: string; model: string; effort: EffortLevel | null; accounts: Record<string, string> } | null = null;
  let savedTerminalAccounts: Record<string, string> = {};
  const chatEfforts = $derived(kind === 'chat' ? runtimeBaselineCaps(provider, auth.meta)?.efforts ?? [] : []);
  const chatModelLabel = $derived.by(() => {
    const name = model ? formatModelLabel(provider, model, auth.meta) : 'Model';
    return chatEfforts.length ? `${name} · ${effort ? formatEffortShort(effort) : 'Default effort'}` : name;
  });
  const unavailableChat = $derived(kind === 'chat' && !!provider && (!allP.includes(provider) || !providerReadiness(provider).available));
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
  let browser = $state(false), supervised = $state(false);
  let mcpProfileIds = $state.raw<string[]>([]); // [] = the default MCP profile
  let busy = $state(false);
  interface PendingSpawn {
    provider: string;
    title: string;
    workspace: string;
    cwd: string;
    run: () => Promise<{id: string}>;
  }
  // Only failures survive an attempt; callbacks capture the submitted request.
  let pendingSpawns = $state.raw<PendingSpawn[]>([]);
  const retryTarget = $derived(kind === 'terminal' ? pendingSpawns[0] : undefined);
  const launchWorkspace = $derived(retryTarget?.workspace ?? (scratchMode ? 'No workspace' : ws.current!.name));
  const activeFolder = $derived.by(() => {
    const active = ws.activeSession;
    const root = ws.current?.root_path.replace(/\/+$/, '');
    return !scratchMode && active && active.workspace_id === ws.current?.id && active.cwd?.startsWith(root + '/')
      ? active.cwd : null;
  });
  const destination = $derived.by(() => {
    if (retryTarget) return retryTarget.provider;
    if (total > 1) return batchSummary;
    const account = accountIds[provider];
    const login = account ? providerAccounts().find((a) => a.id === account)?.label ?? 'Named account'
      : provider === 'codex' || provider === 'claude' ? 'Default login' : '';
    return [provider, login].filter(Boolean).join(' · ');
  });
  const launchFolder = $derived((retryTarget?.cwd ?? cwd.trim()) || (scratchMode ? scratchHome : ws.current!.root_path));
  let batchFailures = $state.raw<string[]>([]);
  let batchSuccesses = $state.raw<string[]>([]);
  let preserveBatchSuccesses = $state(false);
  let batchProgress = $state.raw<{ done: number; total: number } | null>(null);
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
      savedTerminalAccounts = { ...accountIds };
      const chatCandidates: string[] = allProviders().filter((p) => p !== 'shell' && isRuntimeProvider(p, auth.meta));
      const valid = provider && chatCandidates.includes(provider) && providerReadiness(provider).available ? provider : pickDefaultFrom(chatCandidates);
      // A draft addressed to an unavailable provider needs a new explicit
      // choice. Never hand the message to the workspace default on return.
      selectPrimary(savedChat?.provider ?? valid);
      if (savedChat) {
        model = savedChat.model;
        effort = savedChat.effort;
        accountIds = savedChat.accounts;
      }
      counts = provider ? { [provider]: 1 } : {};
    } else {
      savedChat = { provider, model, effort, accounts: { ...accountIds } };
      accountIds = savedTerminalAccounts;
      effort = null;
      pickingModel = false;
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
    if (p !== provider) { model = ''; effort = null; }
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

  // Move focus from the terminal into the first available card on open.
  let didAutofocus = false;
  $effect(() => {
    if (didAutofocus || provider === '') return;
    didAutofocus = true;
    queueMicrotask(() => gridEl?.querySelector<HTMLButtonElement>('[role="radio"][tabindex="0"]')?.focus());
  });

  // Sheet-level keys: ⌘/Ctrl+Enter starts the session from anywhere in the
  // modal (unless a nested surface like FolderPicker or ContextPreview owns focus).
  let previewBoxEl = $state<HTMLDivElement | null>(null);
  function onGlobalKeydown(e: KeyboardEvent): void {
    if (e.defaultPrevented || e.isComposing || e.keyCode === 229 || confirmer.open || browsing !== null || pickingModel) return;
    const t = e.target as HTMLElement | null;
    if (optionsOpen && showPreview && previewBoxEl && t && previewBoxEl.contains(t)) return;
    if (t?.contains(gridEl) && (e.key === 'ArrowLeft' || e.key === 'ArrowRight') && !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey) return providerKeys(e, provider);
    // ⌘↩ anywhere; ↩ on a provider tile (not its − / +: that steps the count), in the first message (⇧↩ = new line) or the title.
    const plainEnter = e.key === 'Enter' && !e.shiftKey && !!t && (((t.id === 'ns-prompt' || t.id === 'ns-title') && !isTouchFirst()) || (!!gridEl?.contains(t) && t.getAttribute('role') === 'radio'));
    if (((e.metaKey || e.ctrlKey) && e.key === 'Enter') || plainEnter) {
      e.preventDefault();
      if (!busy && !checkingCwd && (total > 0 || kind === 'chat')) void create();
    }
  }

  /** Clicking a provider selects one session. Only the ± stepper creates a batch. */
  function selectProvider(p: string, focus = false): void {
    selectPrimary(p);
    counts = { [p]: 1 };
    if (focus) {
      const idx = providers.indexOf(p);
      queueMicrotask(() => cardEls[idx]?.focus());
    }
  }

  // Steppers also bubble here. Only a focused radio should change the selection.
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
        if (kind === 'terminal') bump(providers[idx], 1);
        return;
      case '-':
      case '_':
        e.preventDefault();
        if (kind === 'terminal') bump(providers[idx], -1);
        return;
      default:
        return; // let other keys (Tab, Enter, Space) behave normally
    }
    e.preventDefault();
    if (kind === 'terminal' && total > 1) {
      // Preserve a configured multi-session batch while moving keyboard focus across providers.
      if (countOf(nextProvider) > 0) selectPrimary(nextProvider);
      const nextIdx = providers.indexOf(nextProvider);
      queueMicrotask(() => cardEls[nextIdx]?.focus());
    } else {
      selectProvider(nextProvider, true);
    }
  }

  // Only these provider families load the otto-browser MCP server.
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

  let optionsOpen = $state(false);
  /** Always shown (disabled for a plain shell): switching tiles never resizes the sheet. */
  const noPrompt = $derived(kind === 'terminal' && !chosen.some((p) => p !== 'shell'));
  const optionChips = $derived(
    [
      kind === 'terminal' && model ? `Model: ${model}` : null,
      kind === 'terminal' && Object.values(accountIds).some(Boolean) ? 'Account chosen' : null,
      kind === 'terminal' && networkProfileId ? 'Network profile' : null,
      title.trim() ? `Title: ${title.trim()}` : null,
      kind === 'terminal' && extraDirs.length ? `+${plural(extraDirs.length, 'folder')}` : null,
      kind === 'chat' && supervised ? 'Supervised' : null,
      kind === 'terminal' && browser ? 'Browser tools' : null,
      kind === 'terminal' && mcpProfileIds.length ? 'MCP profile' : null,
    ].filter((c): c is string => c !== null),
  );
  /** Chat: a structured thread, opened as a chat pane here beside the terminals (chatPane.ts). */
  async function startChat(snap?: { workspaceId: string; provider: string; cwd: string; home?: string; title: string; model: string; prompt: string; effort?: string; accountId?: string; supervised?: boolean }): Promise<void> {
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
      // Prefer the configured agent, then the last used, then Claude if available.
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
      if (!provider || unavailableChat || (typeof isRuntimeProvider === 'function' && !isRuntimeProvider(provider, auth.meta))) {
        toasts.error('Choose a thread provider', 'Pick an available agent that supports Threads.');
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
        effort: effort ?? undefined, supervised,
        accountId: accountIds[provider] || undefined,
        home: chatHome,
        title: title.trim(),
        model,
        prompt: prompt.trim(),
      };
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
      if (unavailableChat || provider !== chatSnap.provider || kind !== 'chat') {
        toasts.error('Choose a thread provider', 'Check the destination before starting.');
        return;
      }
      return void startChat(chatSnap);
    }
    if (pendingSpawns.length) { await retryFailed(); return; }
    if (!total) return;
    const chosenSet = new Set(chosen); if (Object.keys(counts).some((p) => !chosenSet.has(p))) {
      toasts.error('A selected provider is no longer available', 'Select the providers again before starting.'); return;
    }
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
    const snapWorkspace = snapScratch ? 'No workspace' : (ws.current?.name ?? '');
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
      return { provider: p, title: sessionTitle ?? p, workspace: snapWorkspace, cwd: dir, run: async () => {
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
    if (typeof checkingCwd !== 'undefined' && checkingCwd) submitSeq++; // cancel even while discard confirmation is open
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
  <div inert={checkingCwd || busy}>
  <div class="seg kind-seg" role="radiogroup" aria-label="Session kind" data-testid="ns-kind">
    {#each [['terminal', 'Terminal'], ['chat', 'Thread']] as [k, label] (k)}
      <button type="button" class="seg-btn" class:active={kind === k} role="radio" aria-checked={kind === k} tabindex={kind === k ? 0 : -1} onkeydown={radioKey} onclick={() => switchKind(k as 'terminal' | 'chat')}>{label}</button>
    {/each}
  </div>
  <div class="field">
    <div id="ns-provider-label" class="provider-label">
      Provider <span class="dim">· {kind === 'terminal' ? 'use − / + to start several sessions' : 'opens a new thread in Agents'}</span>
    </div>
    <SessionProviderGrid {providers} {provider} {defaultProvider} {kind} maxCount={MAX_PER_PROVIDER}
      {countOf} {bump} {selectProvider} {onProviderKeydown} bind:gridEl bind:cardEls />
    <span role="status">{#if unavailableChat}{provider} is unavailable. Choose a different provider to start this thread.{/if}</span>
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
        {total > 1 ? 'Sent to every agent in this batch. ' : ''}{viewport.isPhone || isTouchFirst() ? '' : '⏎ starts · ⇧⏎ new line · ⌘↩ from anywhere.'}
      </span>
    </div>

  <div class="opts-row">
    <button type="button" class="btn small ghost" aria-expanded={optionsOpen} data-testid="ns-options" onclick={() => { optionsOpen = !optionsOpen; if (!optionsOpen) showPreview = false; }}>
      <Icon name={optionsOpen ? 'chevronDown' : 'chevronRight'} size={12} /> Options
    </button>
    {#if kind === 'chat' && provider}
      <button type="button" class="btn small ghost ns-model" data-testid="ns-model" bind:this={modelAnchor}
        aria-haspopup="dialog" aria-expanded={pickingModel} title={chatEfforts.length ? 'Model and effort' : 'Model'}
        disabled={busy || checkingCwd || unavailableChat}
        onpointerenter={() => ThreadPicker.prefetch()}
        onclick={() => { if (ThreadPicker.error) ThreadPicker.retry(); pickingModel = true; }}>
        <span class="ellipsis">{chatModelLabel}</span>
        <Icon name="chevronDown" size={12} />
      </button>
    {/if}
    {#if activeFolder && !retryTarget && launchFolder !== activeFolder}
      <button type="button" class="btn small ghost ns-folder" disabled={busy || checkingCwd}
        data-testid="ns-active-folder" title={activeFolder} onclick={() => { cwd = activeFolder!; cwdError = ''; }}>
        <Icon name="folder" size={12} /><span class="ellipsis">Use {activeFolder.split('/').at(-1)}</span>
      </button>
    {/if}
    {#if !optionsOpen}
      {#each optionChips as chip (chip)}<span class="opt-chip">{chip}</span>{/each}
    {/if}
  </div>
  {#if optionsOpen}
    {#if auth.me && total === 1 && !retryTarget}
      {#key [auth.me.id, networkWorkspace, kind].join('/')}
        <SessionPresets {accountIds} user={auth.me.id} workspace={networkWorkspace} {kind} {provider} {model} {effort}
          providers={allP} disabled={busy || checkingCwd} bind:supervised bind:browser browserProviders={BROWSER_PROVIDERS}
          apply={(p: LaunchPreset) => { selectProvider(p.provider); model = p.model; effort = p.effort; }} />
      {/key}
    {/if}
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

    {#each chosen.filter((p) => p === 'claude' || p === 'codex') as accountProvider (accountProvider)}
      <AccountPicker provider={accountProvider} value={accountIds[accountProvider] || ''}
        workspaceId={scratchMode ? SCRATCH_WORKSPACE_ID : ws.current!.id}
        onchange={(id) => { accountIds[accountProvider] = id; if (kind === 'chat') { model = ''; effort = null; } }} />
    {/each}
  {#if kind === 'terminal' && supportsModel}
    <ModelPicker {provider} value={model} onchange={(m) => (model = m)} />
  {/if}

  {#if kind === 'terminal' && auth.can('connections', 'view')}
    <LazyMount lazy={NetworkProfilePickerLazy} what="network profile picker" quiet props={{ workspaceId: networkWorkspace, value: networkProfileId, onchange: (id: string) => (networkProfileId = id), editable: auth.can('connections', 'edit') && (scratchMode || ws.myRole !== 'viewer'), disabled: busy }} />
  {/if}

  <div class="field">
    <label for="ns-title">Title <span class="dim">(optional)</span></label>
    <input dir="auto" id="ns-title" class="input" bind:value={title} placeholder="Automatic title"
      title={kind === 'terminal' ? 'Change the naming theme in Settings → Session names' : undefined} />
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
        class="input mono grow"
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
    <span class="hint"><code>--add-dir</code> gives the agent access to these folders.</span>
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

  </div>
  {#snippet footer()}
    <SessionLaunchTarget workspace={launchWorkspace} {destination} folder={launchFolder} disabled={!!retryTarget || busy || checkingCwd}
      onclick={() => { optionsOpen = true; void tick().then(() => cwdInputEl?.focus()); }} />
    <div class="launch-actions">
      <button class="btn" disabled={busy} onclick={requestClose}>Cancel</button>
      <button class="btn primary" disabled={busy || checkingCwd || (kind === 'chat' ? !provider || unavailableChat : pendingSpawns.length === 0 && total === 0)} onclick={create}>
        {checkingCwd ? 'Checking folder…' : busy ? (batchProgress ? `${batchProgress.done} of ${batchProgress.total} started…` : 'Starting…') : kind === 'chat' ? 'Start thread' : pendingSpawns.length ? `Retry ${pendingSpawns.length} failed` : total > 1 ? `Start ${total} sessions` : 'Start session'}
      </button>
    </div>
  {/snippet}
</Modal>

{#if pickingModel && modelAnchor && ThreadPicker.component}
  <ThreadPicker.component anchor={modelAnchor} providers={[provider]} {provider} model={model || null} {effort}
    accountId={accountIds[provider] || undefined} effortLevels={chatEfforts}
    mode="full" onmodel={(m) => (model = m ?? '')} oneffort={(e) => (effort = e)} onclose={() => (pickingModel = false)} />
{/if}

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
  .ns-model, .ns-folder { min-inline-size: 0; max-inline-size: 100%; }
  .launch-actions { display: flex; align-items: center; gap: 8px; }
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
  @media (pointer: coarse), (max-width: 640px) {
    .seg-btn { min-block-size: 44px; }
  }
  .hint.batch { display: block; margin-top: 6px; }
  .toggle-row { display: flex; align-items: flex-start; gap: 8px; padding: 4px 0; cursor: pointer; }
  .toggle-row input { margin-top: 2px; }
  .toggle-text { display: flex; flex-direction: column; gap: 1px; }
  .toggle-title { font-size: var(--fs-m); font-weight: 600; }
  .dir-add { display: flex; gap: 6px; }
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
