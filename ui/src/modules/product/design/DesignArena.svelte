<script lang="ts">
  const ARENA_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtArenaTime = (v: string | number): string => { const d = new Date(v); return Number.isNaN(d.getTime()) ? String(v) : ARENA_TIME_FMT.format(d); };
  import { formatBytes } from '../../../lib/metric-format'; import { getDateTimeFormat } from '../../../lib/intlCache';
  import { rowMenu as rowMenuKeys } from '../../../lib/rowMenu';
  import { plural } from '../../../lib/plural';
  // DesignArena — the Product → **Design** tab (design/product-design-arena.md §4).
  // ONE arena for every design artifact of a story: a Figma/Canva-style 2D side
  // (HTML screens in device frames, Excalidraw boards, Mermaid diagrams) and a
  // game-studio-style 3D side (three.js viewport + hierarchy + inspector, Track C's
  // `scene3d/` components), all file-backed `product_attachments` rows.
  //
  //   ┌ ASSETS ──────┬ toolbar: New ▾ · Import · Create with AI · … · Export ▾ ─┬ INSPECTOR ┐
  //   │ groups/rows  │                 VIEWPORT / BOARD                      │ per format │
  //   │ (Hierarchy   │   html: sandboxed iframe in a device frame              │────────────│
  //   │  when a 3D   │   excalidraw: DesignBoard island · mermaid: viewer       │ ASSISTANT  │
  //   │  scene is    │   scene3d: Scene3DViewport · image: <img>                │ (docked    │
  //   │  open)       │   status: N objects · saved 2s ago                       │  shell)    │
  //   └──────────────┴──────────────────────────────────────────────────────────┴────────────┘
  //
  // This component OWNS the in-memory `source` of the open artifact, the 600 ms
  // autosave debounce (through the product store), the dirty/conflict state, and
  // live-update handling: a `mockup_updated` for the open artifact replaces the
  // source — unless local edits are unsaved, in which case it ASKS first (§4.1,
  // "no silent clobber"). Editors (board / inspector / code view) emit every
  // change undebounced. Untrusted content stays isolated: HTML and Mermaid render
  // only inside sandboxed iframes (MockupViewer), scene3d JSON is parsed +
  // shape-checked before it reaches the viewport, and GLBs load only by
  // attachment id through the authed blob helper.
  //
  // ≤ 640 px the three columns collapse to a segmented single pane (Assets ·
  // Canvas · Inspector), like the Database Explorer's phone layout.
  import Tabs, { type TabItem } from '../../../lib/components/Tabs.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';
  import { DetailOpen } from '../../../lib/components/side/detailOpen.svelte';
  import { toastError } from '../../../lib/toastError';
  import { onDestroy, untrack } from 'svelte';
  import { product, toBase64 } from '../../../lib/stores/product.svelte';
  import { mockupAssist, type LiveUpdate } from '../../../lib/stores/mockup-assist.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import MockupViewer from '../MockupViewer.svelte';
  import MockupAnnotations from '../MockupAnnotations.svelte';
  import MockupAssistPanel from '../MockupAssistPanel.svelte';
  import DesignBoard from '../../../lib/design/DesignBoard.svelte';
  import DeviceFrame, { DEVICES, type DeviceKind } from '../../../lib/design/DeviceFrame.svelte';
  import {
    Hierarchy,
    Inspector,
    emptyScene,
    parseScene,
    serializeScene,
    validate,
    type Scene3dDoc,
    type Scene3dObject,
    type ValidationIssue,
  } from '../../../lib/design/scene3d';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  const Scene3DViewportLazy = lazyComponent(() => import('../../../lib/design/scene3d/Scene3DViewport.svelte'));
  import {
    FORMATS,
    GLB_MIME,
    GLTF_MIME,
    IMPORT_ACCEPT,
    fileToB64,
    groupOf,
    isDesignAttachment,
    isTextKind,
    kindForUpload,
    kindOf,
    mimeForFile,
    nextFilename,
    typeLabel,
    type ArtifactKind,
  } from '../../../lib/design/format';
  import { blankSource, type DesignTemplate } from '../../../lib/design/templates';
  import { withExt } from './exporters'; import { pollBlenderJob } from './blenderPoll';
  import {
    buildArenaAiMenuItems,
    buildArenaExportMenuItems,
    buildArenaMoreMenuItems,
    buildArenaNewMenuItems,
    buildArenaRowMenuItems,
    buildModelSceneDoc,
    formatArenaCountLabel,
    formatArenaSaveLabel,
    groupArenaRows,
    loadArenaPref as loadPref,
    saveArenaPref as savePref,
    type ArenaRow,
  } from './arenaHelpers';
  import { downloadText } from '../../../lib/components/exporters';
  import { ApiError } from '../../../lib/api/client';
  import { type BlenderJob, type BlenderStatus, type DesignFormat, type ProductAttachment, type ProductStory } from '../types';

  // ── Story context ──────────────────────────────────────────────────────────
  const story = $derived(product.detail?.story ?? null);
  const storyId = $derived(product.selectedId);
  const contentContext = product.contentContext;
  /** An epic's arena shows every child's artifacts too (design §3.2). */
  const children = $derived<ProductStory[]>(storyId ? product.childrenOf(storyId) : []);
  const isEpic = $derived(!!story && (story.tree_kind === 'epic' || children.length > 0));

  // ── Attachments ────────────────────────────────────────────────────────────
  let ownAtts = $state.raw<ProductAttachment[]>([]);
  /** child story id → its attachments (epic mode only). */
  let childAtts = $state<Record<string, ProductAttachment[]>>({});
  /** child story id → load error message (Codex UX #89: partial failure never hides loaded files). */
  let childErrors = $state<Record<string, string>>({});
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  /** Epic mode: `''` = everything, a story id = only that story's artifacts. */
  let childFilter = $state('');
  let collapsedGroups = $state<Record<string, boolean>>({});

  /** Every listed artifact with its owning story (the epic itself or a child). */
  const rows = $derived.by(() => {
    const out: { att: ProductAttachment; owner: ProductStory | null }[] = [];
    for (const a of ownAtts) if (isDesignAttachment(a)) out.push({ att: a, owner: story });
    if (isEpic) {
      for (const c of children) {
        for (const a of childAtts[c.id] ?? []) if (isDesignAttachment(a)) out.push({ att: a, owner: c });
      }
    }
    return out;
  });
  const visibleRows = $derived(
    childFilter ? rows.filter((r) => (r.owner?.id ?? storyId) === childFilter) : rows,
  );
  /** Grouped for the asset list: known groups in GROUP_ORDER, unknown after. */
  const groups = $derived(groupArenaRows(visibleRows));

  let selectedId = $state<string | null>(null);
  const selected = $derived(rows.find((r) => r.att.id === selectedId) ?? null);
  const att = $derived(selected?.att ?? null);
  const kind = $derived<ArtifactKind>(att ? kindOf(att) : 'other');
  const isText = $derived(isTextKind(kind));

  // ── The open artifact's source (text formats) ──────────────────────────────
  let source = $state('');
  let sourceLoading = $state(false);
  let sourceError = $state<string | null>(null);
  /** Bumped when a binary artifact's bytes changed (remounts the <img>/model). */
  let binaryTick = $state(0);
  let loadToken = 0;
  /** scene3d code-view edits that fail the client validator are shown but NOT
   *  sent (the issues list in the stage explains why). */
  let localInvalid = $state<ValidationIssue[] | null>(null);

  /** scene3d: the VALIDATED doc (Track C's validator mirrors the Rust one —
   *  known types, finite numbers, bounded arrays, safe ids) or the issues. */
  const sceneParse = $derived.by<{ doc: Scene3dDoc | null; issues: ValidationIssue[] }>(() => {
    if (kind !== 'scene3d' || !source.trim()) return { doc: null, issues: [] };
    const r = parseScene(source);
    return { doc: r.doc, issues: r.issues };
  });
  const sceneDoc = $derived(sceneParse.doc);
  /** A standalone glb/gltf shows through a one-object scene (design §2.2). */
  const modelDoc = $derived<Scene3dDoc | null>(kind === 'model' && att ? buildModelSceneDoc(att) : null);

  // ── View options ───────────────────────────────────────────────────────────
  let device = $state<DeviceKind>(loadPref('product.design.device', 'none') as DeviceKind);
  let scheme = $state<'light' | 'dark'>(loadPref('product.design.scheme', 'light') as 'light' | 'dark');
  let allowScripts = $state(false);
  /** Board: Annotate mode makes the board read-only and mounts the pin overlay. */
  let annotate = $state(false);
  let codeView = $state(false);
  /** Left pane while a scene is open: asset list or the scene Hierarchy. */
  type LeftPane = 'assets' | 'hierarchy';
  const LEFT_TABS: readonly TabItem<LeftPane>[] = [
    { id: 'assets', label: 'Assets' },
    { id: 'hierarchy', label: 'Hierarchy' },
  ];
  let leftPane = $state<LeftPane>('assets');
  let scene3dSel = $state<string | null>(null);
  let play = $state(false);
  // Panes (design.md): the assets list is a nested ListDetail's list pane (a
  // phone pushes the stage, "‹ Assets"); the inspector is its Detail pane —
  // beside the stage while it keeps 480 px (starts open), else a sheet that
  // opens on request (Refine opens it).
  let phoneOpen = $state(false);
  const insp = new DetailOpen();
  const inspOpen = $derived(insp.open);
  const setInsp = (open: boolean): void => insp.set(open);
  let importInput = $state<HTMLInputElement | null>(null);
  let importing = $state(false);
  /** How the Assistant is shown: creating (full stage, own live preview) or
   *  refining the open artifact (docked in the inspector column). */
  let assistMode = $state<'create' | 'refine' | null>(null);
  let boardBox = $state<HTMLDivElement | null>(null);
  let viewportEl = $state<HTMLDivElement | null>(null);
  /** The mounted 3D viewport instance (exposes `snapshotPng()`). */
  let sceneView = $state<unknown>(null);
  let glbInput = $state<HTMLInputElement | null>(null);

  $effect(() => savePref('product.design.device', device));
  $effect(() => savePref('product.design.scheme', scheme));

  // ── Blender bridge (§4.4) ──────────────────────────────────────────────────
  let blender = $state<BlenderStatus | null>(null);
  let blenderProbeError = $state<string | null>(null); // a failed probe ≠ "not installed"
  let blenderChecked = $state(false);
  let renderJob = $state<BlenderJob | null>(null);
  let rendering = $state(false), renderAc: AbortController | null = null;

  // ── Save status line ───────────────────────────────────────────────────────
  const saveState = $derived(att ? product.saveState[att.id] ?? 'saved' : 'saved');
  const savedAt = $derived(att ? product.savedAt[att.id] : undefined); // absolute on hover
  const saveLabel = $derived(formatArenaSaveLabel(att, localInvalid, saveState, savedAt));
  const countLabel = $derived(formatArenaCountLabel(att, kind, isText, source, sceneDoc));

  // ── Loading ────────────────────────────────────────────────────────────────
  // Re-run whenever the selected story changes. The Assistant is a global
  // singleton — if it's still open for a DIFFERENT story, close it so a turn
  // can't target the wrong story.
  let lastChildIds = '';
  // Tracks ONLY the selected story: reading `mockupAssist.active` / `storyId`
  // here made every Assistant open/close reload the whole list (1 + N GETs)
  // and wipe the child filter — and closed a just-opened "Refine" on a child
  // story's artifact (its storyId differs from the epic's).
  $effect(() => {
    const sid = product.selectedId;
    untrack(() => {
      if (mockupAssist.active && mockupAssist.storyId !== sid) {
        mockupAssist.close();
        assistMode = null;
      }
      childFilter = ''; renderAc?.abort(); renderAc = null; renderJob = null; rendering = false;
      // Drop the previous story's artifacts NOW: until this story's list
      // lands they would show (and autosave / delete) under the new story.
      // Clearing the selection flushes its pending edit (the selection effect).
      ownAtts = [];
      childAtts = {};
      childErrors = {};
      selectedId = null;
      // loadAll() loads this story's children: effect (b) needn't again.
      lastChildIds = children.map((c) => c.id).join(',');
      void loadAll();
    });
  });
  // Children may arrive after the story (list reload) — refetch their
  // artifacts, but only when the child SET changed: `childrenOf` is a fresh
  // array on every stories write. Effect (a) records the set it loaded, so
  // the first run and a story switch skip — `loadAll()` already loads them.
  $effect(() => {
    const ids = children.map((c) => c.id).join(',');
    if (ids === lastChildIds) return;
    lastChildIds = ids;
    void untrack(() => loadChildren(ids ? children : []));
  });
  // `keepStory`: the classic arena closed ON the story's Design tab — flush only, the story stays selected.
  let { keepStory = false }: { keepStory?: boolean } = $props();
  onDestroy(() => {
    if (listReloadTimer) { clearTimeout(listReloadTimer); listReloadTimer = null; }
    loadSeq++; childSeq++; renderAc?.abort(); mockupAssist.close();
    const id = selectedId;
    // Flush the pending edit first, THEN release every cached blob URL + base (leaving the story).
    void (id ? product.flushAttachmentContent(id).catch(() => null) : Promise.resolve()).finally(() => keepStory || product.teardown());
  });

  let listReloadTimer: ReturnType<typeof setTimeout> | null = null;
  function scheduleListReload(): void { if (listReloadTimer) clearTimeout(listReloadTimer); listReloadTimer = setTimeout(() => { listReloadTimer = null; void loadAll(true); }, 300); }

  /** Overlapping list loads (story switch, list reload) race: only the newest
   *  one, for the story still selected, commits — a slow answer for story A
   *  must not land as story B's artifacts.
   *  Codex UX #89: own & child attachment loads run in parallel; partial
   *  failures retain already-loaded files and expose per-child Retry. */
  let loadSeq = 0;
  async function loadAll(quiet = false): Promise<void> {
    if (!product.selectedId) return;
    const my = ++loadSeq;
    const owned = product.captureSelection();
    const current = () => my === loadSeq && owned();
    if (!quiet) loading = true;
    loadError = null;
    const kidsP = loadChildren(children);
    try {
      const own = await product.listAttachments();
      if (!current()) return;
      ownAtts = own;
      await kidsP;
      if (!current()) return;
      // Keep a valid selection: default to the first artifact if none chosen or
      // the previously-selected one is gone.
      if (!selectedId || !rows.some((r) => r.att.id === selectedId)) {
        selectedId = rows[0]?.att.id ?? null;
      }
    } catch (e) {
      // A load failure is shown inline in the assets pane (with Retry), not toasted.
      if (current()) loadError = loadErrorText(e);
      await kidsP;
    } finally {
      if (my === loadSeq) loading = false;
    }
  }
  /** Overlapping child loads (story switch, list reload) race: only the
   *  newest one commits. Failed children retain their previously loaded rows
   *  and record an inline error with per-child Retry. */
  const CHILD_LOAD_CONCURRENCY = 4;
  let childSeq = 0;
  async function loadChildren(list: ProductStory[]): Promise<void> {
    const my = ++childSeq;
    const owned = product.captureSelection();
    if (!list.length) {
      childAtts = {};
      childErrors = {};
      return;
    }
    const validIds = new Set(list.map((c) => c.id));
    // Drop entries for children no longer in the epic, keep existing ones until each settles.
    const prunedAtts: Record<string, ProductAttachment[]> = {};
    for (const [id, atts] of Object.entries(childAtts)) {
      if (validIds.has(id)) prunedAtts[id] = atts;
    }
    childAtts = prunedAtts;
    childErrors = {};

    let idx = 0;
    const worker = async (): Promise<void> => {
      while (idx < list.length) {
        const c = list[idx++];
        if (my !== childSeq || !owned()) return;
        try {
          const atts = await product.listAttachmentsOf(c.id);
          if (my !== childSeq || !owned()) return;
          childAtts = { ...childAtts, [c.id]: atts };
        } catch (e) {
          if (my !== childSeq || !owned()) return;
          childErrors = { ...childErrors, [c.id]: loadErrorText(e) };
        }
      }
    };
    const count = Math.min(CHILD_LOAD_CONCURRENCY, list.length);
    await Promise.all(Array.from({ length: count }, () => worker()));
  }

  async function retryChild(child: ProductStory): Promise<void> {
    const owned = product.captureSelection();
    const { [child.id]: _drop, ...rest } = childErrors;
    childErrors = rest;
    try {
      const list = await product.listAttachmentsOf(child.id);
      if (!owned()) return;
      childAtts = { ...childAtts, [child.id]: list };
      if (!selectedId && list.length > 0) {
        const firstDesign = list.find(isDesignAttachment);
        if (firstDesign) selectedId = firstDesign.id;
      }
    } catch (e) {
      if (owned()) childErrors = { ...childErrors, [child.id]: loadErrorText(e) };
    }
  }

  // Load the open artifact's bytes whenever the selection changes; flush the
  // previous artifact's pending edit first so switching never loses work.
  let prevSelected: string | null = null;
  $effect(() => {
    const a = att;
    const id = a?.id ?? null;
    if (id === prevSelected) return;
    const prev = prevSelected;
    prevSelected = id;
    untrack(() => {
      if (prev) void product.flushAttachmentContent(prev).catch(() => {});
      scene3dSel = null;
      play = false;
      annotate = false;
      codeView = false;
      allowScripts = false;
      leftPane = a && kindOf(a) === 'scene3d' ? 'hierarchy' : 'assets';
      void loadSource(a);
    });
  });

  async function loadSource(a: ProductAttachment | null): Promise<void> {
    const token = ++loadToken;
    source = '';
    sourceError = null;
    if (!a || !isTextKind(kindOf(a))) return;
    sourceLoading = true;
    localInvalid = null;
    try {
      const text = await product.attachmentText(a.id, true);
      if (token === loadToken) {
        source = text;
        // Optimistic-concurrency base: the row we just loaded.
        if (!product.hasUnsavedContent(a.id)) product.setContentBase(a.id, a.updated_at);
      }
    } catch (e) {
      if (token === loadToken) sourceError = loadErrorText(e);
    } finally {
      if (token === loadToken) sourceLoading = false;
    }
  }

  // ── Live updates (mockup_updated) ─────────────────────────────────────────
  $effect(() => {
    const u = mockupAssist.lastUpdate;
    if (!u) return;
    untrack(() => void handleLive(u));
  });
  async function handleLive(u: LiveUpdate): Promise<void> {
    const related = u.storyId === storyId || children.some((c) => c.id === u.storyId);
    if (!related) return;
    const known = rows.some((r) => r.att.id === u.attachmentId);
    if (!known) {
      // A brand-new artifact (assistant create, Blender output, a swarm agent's
      // otto-mockup) — refresh the list so it appears.
      scheduleListReload();
      return;
    }
    if (u.attachmentId !== att?.id) {
      scheduleListReload();
      return;
    }
    const aid = u.attachmentId;
    if (!isText) {
      // Binary bytes changed (a re-rendered PNG, a replaced GLB): drop the cached
      // blob URL and remount the viewer.
      product.invalidateBlobUrl(aid);
      binaryTick++;
      scheduleListReload();
      return;
    }
    let incoming = u.content;
    if (incoming === null) {
      try {
        incoming = await product.attachmentText(aid);
      } catch {
        return;
      }
    }
    if (contentContext !== product.contentContext || aid !== att?.id) return;
    if (incoming === source) return; // the echo of our own save
    if (product.hasUnsavedContent(aid)) {
      const ok = await confirmer.ask(
        'This artifact was just changed on the server (by the agent or another editor) while you have unsaved edits here. Replace your edits with the new version?',
        { title: 'Newer version available', confirmLabel: 'Replace mine', danger: false },
      );
      if (contentContext !== product.contentContext || aid !== att?.id) return;
      if (!ok) {
        product.markConflict(aid);
        return;
      }
      product.discardPendingContent(aid);
    }
    source = incoming;
    localInvalid = null;
    // The row's new `updated_at` becomes our base once the list refresh lands
    // (see the `$effect` on att.updated_at below).
    scheduleListReload();
  }
  // Whenever the open row's `updated_at` changes on the server AND we hold no
  // unsaved edits, that row is our new base (a save of ours also sets it).
  $effect(() => {
    const a = att;
    if (!a) return;
    const ts = a.updated_at;
    untrack(() => {
      if (!product.hasUnsavedContent(a.id)) product.setContentBase(a.id, ts);
    });
  });

  /** A save came back 409: the row moved on. Take theirs (re-fetch) or keep
   *  mine (overwrite against the fresh base) — never a silent clobber. Two
   *  explicit buttons: a yes/no here once mapped Cancel/Esc to "overwrite
   *  theirs", so dismissing the dialog destroyed the other version. Dismiss
   *  now does nothing — the edits stay pending and the next save asks again. */
  async function resolveConflict(a: ProductAttachment, mine: string): Promise<void> {
    const { value } = await confirmer.choose(
      'Saving failed: this artifact was changed on the server since you loaded it (another editor or the agent). Your edits aren’t saved yet.',
      {
        title: 'Save conflict',
        options: [
          { label: 'Keep mine (overwrite theirs)', value: 'mine', kind: 'primary' },
          { label: 'Take theirs (discard my edits)', value: 'theirs', kind: 'danger' },
        ],
      },
    );
    if (contentContext !== product.contentContext || (value !== 'mine' && value !== 'theirs')) return;
    const takeTheirs = value === 'theirs';
    try {
      const fresh = (await product.listAttachmentsOf(a.story_id)).find((x) => x.id === a.id);
      if (!fresh || contentContext !== product.contentContext) return;
      if (takeTheirs) {
        product.discardPendingContent(a.id);
        product.setContentBase(a.id, fresh.updated_at);
        await loadSource(fresh);
      } else {
        await product.overwriteAttachmentContent(a.id, mine, fresh.updated_at);
      }
      scheduleListReload();
    } catch (e) {
      toastError('Couldn’t resolve the conflict', e);
    }
  }

  // ── Local edits → autosave ─────────────────────────────────────────────────
  function applyLocalEdit(next: string): void {
    if (!att) return;
    const a = att;
    source = next;
    // scene3d: run the client validator BEFORE the wire — an invalid document
    // stays local (issues shown in the stage) instead of being PUT for a 400.
    if (kind === 'scene3d') {
      const r = parseScene(next);
      if (!r.ok) {
        localInvalid = r.issues;
        return;
      }
    }
    localInvalid = null;
    void product.saveAttachmentContent(a.id, next, contentContext).catch((e) => {
      if (e instanceof ApiError && e.status === 409) {
        if (product.saveState[a.id] === 'conflict') void resolveConflict(a, next);
        return;
      }
      toastError('Couldn’t save the design', e);
    });
  }
  function onBoardChange(src: string): void {
    applyLocalEdit(src);
  }
  function onSceneChange(doc: Scene3dDoc): void {
    const r = validate(doc);
    if (!r.ok) {
      // The viewport/hierarchy/inspector go through C's ops, so this is a
      // programming error rather than user input — surface it, don't save it.
      localInvalid = r.issues;
      toasts.error('Couldn’t apply that scene edit', r.issues[0]?.message ?? 'The edit would make the scene invalid, so it wasn’t saved.');
      return;
    }
    applyLocalEdit(serializeScene(r.doc));
  }
  function onCodeInput(e: Event): void {
    applyLocalEdit((e.currentTarget as HTMLTextAreaElement).value);
  }

  // ── Create / import ────────────────────────────────────────────────────────
  async function createArtifact(format: DesignFormat, src: string, filename?: string): Promise<void> {
    if (!storyId) return;
    try {
      const created = await product.uploadAttachment({
        filename: filename ?? nextFilename(format, rows.map((r) => r.att)),
        mime: FORMATS[format].mime,
        kind: kindForUpload(FORMATS[format].mime),
        data_b64: toBase64(src),
      });
      await loadAll(true);
      selectedId = created.id;
      phoneOpen = true;
    } catch (e) {
      toastError('Couldn’t create the artifact', e);
    }
  }
  function createBlank(format: DesignFormat): void {
    void createArtifact(format, blankSource(format, emptyScene));
  }
  function createFromTemplate(t: DesignTemplate): void {
    const names = new Set(rows.map((r) => (r.att.filename || '').toLowerCase()));
    const filename = names.has(t.filename.toLowerCase()) ? nextFilename(t.format, rows.map((r) => r.att)) : t.filename;
    void createArtifact(t.format, t.source, filename);
  }
  /** Create with AI: open the in-place design agent for a NEW artifact. */
  function createWithAi(format: DesignFormat): void {
    if (!storyId) return;
    mockupAssist.openNew(storyId, format);
    assistMode = 'create';
    phoneOpen = true;
  }
  /** Manual import: upload picked file(s), pinned to the story active at pick time. */
  async function importFiles(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement;
    const files = input.files ? Array.from(input.files) : [];
    input.value = '';
    const targetStoryId = storyId;
    if (!files.length || !targetStoryId) return;
    importing = true;
    let firstId: string | null = null;
    try {
      for (const f of files) {
        try {
          const mime = mimeForFile(f);
          const a = await product.uploadAttachment(
            {
              filename: f.name,
              mime,
              kind: kindForUpload(mime, f.name),
              data_b64: await fileToB64(f),
            },
            targetStoryId,
          );
          firstId ??= a.id;
        } catch (err) {
          toastError(`Couldn’t import ${f.name}`, err);
        }
      }
      if (product.selectedId === targetStoryId) {
        await loadAll(true);
        if (firstId) selectedId = firstId;
      }
    } finally {
      importing = false;
    }
  }
  /** Hierarchy → "import GLB": upload the model and add a `gltf` object to the doc. */
  async function importGlb(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement;
    const f = input.files?.[0];
    input.value = '';
    if (!f || !sceneDoc) return;
    try {
      const a = await product.uploadAttachment({
        filename: f.name,
        mime: f.name.toLowerCase().endsWith('.gltf') ? GLTF_MIME : GLB_MIME,
        kind: 'design',
        data_b64: await fileToB64(f),
      });
      const id = `gltf-${a.id.slice(0, 8)}`;
      const obj: Scene3dObject = {
        id, name: f.name.replace(/\.(glb|gltf)$/i, ''), type: 'gltf', attachment_id: a.id,
        position: [0, 0, 0], rotation: [0, 0, 0], scale: [1, 1, 1],
      };
      onSceneChange({ ...sceneDoc, objects: [...sceneDoc.objects, obj] });
      scene3dSel = id;
      await loadAll(true);
    } catch (err) {
      toastError('Couldn’t import the GLB', err);
    }
  }

  // ── Menus (the global ctxMenu store — already viewport-clamped) ────────────
  function newMenu(e: MouseEvent | Element | null): void {
    const items = buildArenaNewMenuItems(createBlank, createFromTemplate);
    const opts = { filter: true, filterPlaceholder: 'New…', maxVisible: 14 };
    if (e instanceof MouseEvent) ctxMenu.show(e, items, opts);
    else ctxMenu.showAt(e, items, opts);
  }
  function aiMenu(anchor: Element | null): void {
    ctxMenu.showAt(anchor, buildArenaAiMenuItems(createWithAi));
  }
  function exportMenu(e: MouseEvent): void {
    if (!att) return;
    ctxMenu.show(e, buildArenaExportMenuItems({
      att, kind, isText, source, scheme, sceneDoc, sceneView, viewportEl,
      resolveAttachment, downloadBlenderScript, fail,
    }));
  }
  function fail(e: unknown): void {
    toastError('Couldn’t export the design', e);
  }
  function rowMenu(e: MouseEvent | KeyboardEvent, r: ArenaRow): void {
    ctxMenu.show(e, buildArenaRowMenuItems(r, {
      onOpen: () => selectArtifact(r.att.id),
      onRename: () => void rename(r.att),
      onRefine: () => void refine(r.att),
      onRemove: () => void remove(r.att),
    }));
  }
  function moreMenu(e: MouseEvent): void {
    if (!att) return;
    ctxMenu.show(e, buildArenaMoreMenuItems({
      codeView, isText,
      onToggleCode: () => (codeView = !codeView),
      onRename: () => void rename(att!),
      onRefresh: () => void loadAll(),
      onRemove: () => void remove(att!),
    }));
  }

  // ── Row actions ────────────────────────────────────────────────────────────
  function selectArtifact(id: string): void {
    selectedId = id;
    phoneOpen = true;
    // Leaving the full-stage create panel: keep the agent docked when the picked
    // row IS the artifact it's working on, otherwise close it.
    if (assistMode === 'create') {
      if (mockupAssist.attachmentId === id) assistMode = 'refine';
      else closeAssist();
    }
  }
  async function rename(a: ProductAttachment): Promise<void> {
    const name = await confirmer.promptText('New file name (the extension must stay the same):', {
      title: 'Rename artifact', confirmLabel: 'Rename', initial: a.filename,
    });
    if (!name || name === a.filename) return;
    try {
      await product.patchAttachment(a.id, { filename: name });
      await loadAll(true);
    } catch (e) {
      toastError('Couldn’t rename the design', e);
    }
  }
  async function remove(a: ProductAttachment): Promise<void> {
    const ok = await confirmer.ask(`Delete “${a.filename}”? Its pinned annotations go with it.`, {
      title: 'Delete artifact', confirmLabel: 'Delete', danger: true,
    });
    if (!ok) return;
    try {
      product.discardPendingContent(a.id);
      await product.deleteAttachment(a.id);
      if (selectedId === a.id) selectedId = null;
      await loadAll(true);
    } catch (e) {
      toastError('Couldn’t delete the design', e);
    }
  }
  /** Refine an existing artifact with the in-place agent (docked panel). */
  function refine(a: ProductAttachment): void {
    selectedId = a.id;
    void mockupAssist.openRefine(a);
    assistMode = 'refine';
    phoneOpen = true;
    setInsp(true);
  }
  /** A turn committed — reload the list and select the committed artifact. */
  async function onAssistCommit(a: ProductAttachment): Promise<void> {
    await loadAll(true);
    selectedId = a.id;
    if (assistMode === 'refine') void loadSource(a);
  }
  function closeAssist(): void {
    mockupAssist.close();
    assistMode = null;
    void loadAll(true);
  }
  /** Creating a NEW artifact = the full-stage panel (its own live preview) until
   *  the user opens a row or closes it; a refine is docked beside the viewport. */
  const assistCreating = $derived(mockupAssist.active && assistMode === 'create');
  const assistDocked = $derived(mockupAssist.active && assistMode === 'refine');

  // ── Blender ────────────────────────────────────────────────────────────────
  $effect(() => {
    if (kind === 'scene3d' && !blenderChecked) {
      blenderChecked = true;
      blenderProbeError = null;
      void product.blenderStatus().then((s) => (blender = s)).catch((e: unknown) => (blenderProbeError = loadErrorText(e)));
    }
  });
  const recheckBlender = (): void => { blender = null; blenderChecked = false; }; // the effect re-probes
  async function downloadBlenderScript(): Promise<void> {
    if (!att) return;
    try {
      const py = await product.blenderScript(att.story_id, att.id);
      downloadText(py, withExt(att, 'py'), 'text/x-python');
    } catch (e) {
      fail(e);
    }
  }
  async function renderInBlender(): Promise<void> {
    if (!att || rendering) return;
    const ac = new AbortController(), ownerStory = product.selectedId, attId = att.id, attStory = att.story_id;
    renderAc = ac; rendering = true;
    try {
      await product.flushAttachmentContent(attId);
      if (ac.signal.aborted) return;
      const { id } = await product.blenderRender(attStory, attId);
      const job = await pollBlenderJob(id, (jid) => product.blenderJob(jid), (j) => { renderJob = j; }, ac.signal);
      if (!job || ac.signal.aborted || product.selectedId !== ownerStory) return;
      if (job.status === 'done') {
        toasts.success('Blender render finished', `${plural(job.outputs.length, 'file')} attached`);
        await loadAll(true);
      } else {
        const timedOut = job.status === 'queued' || job.status === 'running';
        toasts.error(timedOut ? 'Blender render timed out' : 'Couldn’t render with Blender', timedOut ? 'The job is still running in the background.' : (job.error ?? 'The job ended without a reason. Check the Blender log.'));
      }
    } catch (e) {
      if (!ac.signal.aborted && product.selectedId === ownerStory) toastError('Couldn’t render with Blender', e);
    } finally {
      if (renderAc === ac) { renderAc = null; rendering = false; }
    }
  }

  const resolveAttachment = (aid: string) => product.attachmentBlobUrl(aid);
</script>

<div class="arena-container">
<!-- `.mockups-tab` is kept as an alias class: the product-mockups E2E + deep links target it. -->
<div class="design-arena mockups-tab">
  <ListDetail
    module="product"
    pane="arena"
    name={leftPane === 'hierarchy' && sceneDoc ? 'Hierarchy' : 'Assets'}
    open={phoneOpen}
    onback={() => (phoneOpen = false)}
    testid="arena"
  >
  {#snippet list()}
  <!-- ── ASSETS / HIERARCHY (the arena's list pane) ──────────────────────── -->
  <ListPane
    views={kind === 'scene3d' && sceneDoc ? leftViews : undefined}
    count={kind === 'scene3d' && sceneDoc ? null : rows.length}
    primary={{ icon: 'zap', label: 'Create with AI', onclick: () => aiMenu(document.querySelector('[data-testid="arena-create-ai"]')), testid: 'arena-create-ai' }}
    menu={() => [
      { label: 'New artifact…', icon: 'plus', action: () => newMenu(document.querySelector('[data-testid="arena-assets-more"]')) },
      { label: importing ? 'Importing…' : 'Import files…', icon: 'arrowUp', disabled: importing, action: () => importInput?.click() },
      { label: 'Refresh', icon: 'refresh', action: () => void loadAll(true) },
    ]}
    testid="arena-assets"
  >
    {#snippet filterRow()}
      {#if isEpic && children.length > 0 && leftPane === 'assets'}
        <!-- The epic is the single place to review the whole feature: filter by child. -->
        <label class="child-filter">
          <span>Show</span>
          <select bind:value={childFilter} aria-label="Filter artifacts by child story">
            <option value="">Epic + all children</option>
            <option value={storyId}>Epic only</option>
            {#each children as c (c.id)}
              <option value={c.id}>{c.folder ? `${c.folder} / ` : ''}{c.title}</option>
            {/each}
          </select>
        </label>
      {/if}
    {/snippet}
    <input bind:this={importInput} type="file" multiple accept={IMPORT_ACCEPT} hidden onchange={importFiles} disabled={importing} aria-label="Import files" data-testid="arena-import-input" />
    <div class="arena-assets">
    <div class="pane-body">
      {#if leftPane === 'hierarchy' && sceneDoc}
        <Hierarchy
          doc={sceneDoc}
          bind:selectedId={scene3dSel}
          onchange={onSceneChange}
          onimportGlb={() => glbInput?.click()}
        />
        <input bind:this={glbInput} type="file" accept=".glb,.gltf,{GLB_MIME},{GLTF_MIME}" style="display:none" onchange={importGlb} />
      {:else if (loading || loadError) && rows.length === 0 && Object.keys(childErrors).length === 0}
        <LoadState what="design artifacts" variant="compact" loading={loading} error={loadError} empty onretry={() => void loadAll()} />
      {:else}
        {#if loadError}
          <LoadState what="this story’s artifacts" variant="compact" error={loadError} onretry={() => void loadAll()} />
        {/if}
        {#if isEpic}
          {#each children.filter((c) => childErrors[c.id]) as failedChild (failedChild.id)}
            <LoadState what={failedChild.title} variant="compact" error={childErrors[failedChild.id]} empty onretry={() => void retryChild(failedChild)} />
          {/each}
        {/if}
        {#if rows.length === 0 && !loadError}
          <EmptyState
            icon="layers"
            title="No design artifacts yet"
            body="⋯ › New artifact for a blank screen, board, diagram or 3D scene (or a template); ⋯ › Import files; or ＋ Create with AI to have a specialized agent build one right here."
          />
        {:else}
        {#each groups as g (g.name)}
          <button class="group-head" onclick={() => (collapsedGroups = { ...collapsedGroups, [g.name]: !collapsedGroups[g.name] })} aria-expanded={!collapsedGroups[g.name]}>
            <Icon name={collapsedGroups[g.name] ? 'chevronRight' : 'chevronDown'} size={12} />
            <span>{g.name}</span>
            <span class="group-count">{g.rows.length}</span>
          </button>
          {#if !collapsedGroups[g.name]}
            {#each g.rows as r (r.att.id)}
              <div use:rowMenuKeys
                class="mockup-row side-row has-acts"
                class:selected={selectedId === r.att.id}
                class:active={selectedId === r.att.id}
                role="presentation"
                oncontextmenu={(e) => rowMenu(e, r)}
              >
                <button class="mockup-open side-row-main" data-side-row aria-current={selectedId === r.att.id ? 'true' : undefined} onclick={() => selectArtifact(r.att.id)} title={r.att.filename}>
                  <span class="mockup-type">{typeLabel(r.att)}</span>
                  <span class="mockup-name">{r.att.filename}</span>
                  {#if isEpic && r.owner && r.owner.id !== storyId}
                    <span class="owner-badge" title={`From child: ${r.owner.title}`}>{r.owner.folder || r.owner.title}</span>
                  {/if}
                  {#if r.att.source === 'agent'}<span class="agent-badge">agent</span>{/if}
                </button>
                {#if r.att.source === 'agent'}
                  <button class="refine-btn" onclick={() => refine(r.att)} title="Refine with Otto" aria-label="Refine with Otto">
                    <Icon name="zap" size={12} />
                  </button>
                {/if}
                <button class="icon-btn side-row-more row-more" tabindex="-1" onclick={(e) => rowMenu(e, r)} aria-label="Artifact actions" title="Artifact actions">
                  <Icon name="more" size={14} />
                </button>
              </div>
            {/each}
          {/if}
        {/each}
        {/if}
      {/if}
    </div>
    </div>
  </ListPane>
  {/snippet}

  <!-- ── VIEWPORT / BOARD (the "stage") ─────────────────────────────────── -->
  <div class="arena-stage mockup-stage">
    {#if assistCreating}
      <MockupAssistPanel oncommit={onAssistCommit} onclose={closeAssist} />
    {:else if att}
      <div class="stage-toolbar">
        <span class="st-name" title={att.filename}>{att.filename}</span>
        <span class="st-type">{typeLabel(att)}</span>
        {#if kind === 'html'}
          <div class="seg-group" role="group" aria-label="Device frame">
            {#each DEVICES as d (d.id)}
              <button class="seg" class:active={device === d.id} aria-pressed={device === d.id} onclick={() => (device = d.id)}>{d.label}</button>
            {/each}
          </div>
          <button class="btn small" onclick={() => (scheme = scheme === 'dark' ? 'light' : 'dark')} title="Toggle light / dark backdrop" aria-label="Toggle light / dark">
            <Icon name={scheme === 'dark' ? 'eye' : 'eyeOff'} size={12} /> {scheme === 'dark' ? 'Dark' : 'Light'}
          </button>
        {/if}
        {#if kind === 'excalidraw'}
          <button class="btn small da-toggle" class:on={annotate} aria-pressed={annotate} onclick={() => (annotate = !annotate)} title="Annotate: pin comments on the board (read-only while on)">
            <Icon name="pin" size={12} /> Annotate
          </button>
        {/if}
        {#if kind === 'scene3d'}
          <button class="btn small da-toggle" class:on={play} aria-pressed={play} onclick={() => (play = !play)} title="Play: presentation view (doc camera, no gizmo/grid)">
            <Icon name="play" size={12} /> Play
          </button>
        {/if}
        {#if isText}
          <button class="btn small da-toggle" class:on={codeView} aria-pressed={codeView} onclick={() => (codeView = !codeView)} title="Edit the source">
            <Icon name="file" size={12} /> Source
          </button>
        {/if}
        <span class="st-grow"></span>
        <button class="btn small" onclick={exportMenu} title="Export"><Icon name="arrowDown" size={12} /> Export <Icon name="chevronDown" size={12} /></button>
        <button class="icon-btn" class:on={inspOpen} aria-pressed={inspOpen} onclick={() => setInsp(!inspOpen)} aria-label="Inspector" title={inspOpen ? 'Hide the inspector (⌥⌘B)' : 'Show the inspector (⌥⌘B)'} data-testid="arena-inspector-toggle"><Icon name="info" size={14} /></button>
        <button class="icon-btn" onclick={moreMenu} aria-label="More actions" title="More actions"><Icon name="more" size={14} /></button>
      </div>

      <div class="stage-body" class:split={codeView && isText}>
        <div class="viewport" bind:this={viewportEl}>
          {#if sourceLoading || sourceError}
            <LoadState what={att.filename} loading={sourceLoading} error={sourceError} empty onretry={() => void loadSource(att)} />
          {:else if kind === 'html'}
            <DeviceFrame {device} {scheme}>
              <MockupViewer attachment={att} {source} hideToolbar bind:allowScripts />
            </DeviceFrame>
          {:else if kind === 'mermaid'}
            <MockupViewer attachment={att} {source} hideToolbar />
          {:else if kind === 'image'}
            {#key `${att.id}:${binaryTick}`}
              <MockupViewer attachment={att} hideToolbar />
            {/key}
          {:else if kind === 'excalidraw'}
            <div class="render-wrap">
              <div class="render-box board-box" bind:this={boardBox}>
                <DesignBoard {source} readonly={annotate} onchange={onBoardChange} />
              </div>
              {#if annotate && boardBox}
                <MockupAnnotations attachmentId={att.id} box={boardBox} />
              {/if}
            </div>
          {:else if kind === 'scene3d'}
            {#if sceneDoc}
              <LazyMount lazy={Scene3DViewportLazy} what="the 3D viewport" variant="panel">
                {#snippet children(VP)}
                  <VP
                    bind:this={sceneView}
                    doc={sceneDoc}
                    bind:selectedId={scene3dSel}
                    {play}
                    onchange={onSceneChange}
                    {resolveAttachment}
                  />
                {/snippet}
              </LazyMount>
            {:else}
              <div class="stage-msg err">
                <p>Not a valid scene3d document — fix it in the <strong>Source</strong> view.</p>
                {#if sceneParse.issues.length}
                  <ul class="issues">
                    {#each sceneParse.issues.slice(0, 12) as i (i.path + i.message)}
                      <li><span class="mono">{i.path || '(root)'}</span> — {i.message}</li>
                    {/each}
                  </ul>
                {/if}
              </div>
            {/if}
          {:else if kind === 'model' && modelDoc}
            {#key `${att.id}:${binaryTick}`}
              <LazyMount lazy={Scene3DViewportLazy} what="the 3D viewport" variant="panel">
                {#snippet children(VP)}
                  <VP doc={modelDoc} readonly {play} onchange={() => {}} {resolveAttachment} />
                {/snippet}
              </LazyMount>
            {/key}
          {:else}
            <div class="stage-msg err">Unsupported artifact type: {att.mime || 'unknown'}</div>
          {/if}
        </div>
        {#if codeView && isText}
          <!-- Code view: the raw source, autosaved like every other editor. -->
          <textarea dir="ltr" class="code-view" spellcheck="false" value={source} oninput={onCodeInput} aria-label="Artifact source"></textarea>
        {/if}
      </div>

      <div class="stage-status" data-save-state={saveState}>
        <span>{countLabel}</span>
        <span class="dot">·</span>
        <span class="save" class:warn={saveState === 'conflict' || saveState === 'error' || !!localInvalid} title={savedAt ? `Saved ${fmtArenaTime(savedAt)}` : undefined}>{saveLabel}</span>
        {#if saveState === 'conflict'}
          <button class="link" onclick={() => att && resolveConflict(att, source)}>Resolve…</button>
        {/if}
        {#if saveState === 'error'}
          <button class="link" onclick={() => att && applyLocalEdit(source)}>Retry save</button><!-- ui-guards: allow — retries a failed local edit save, not a list load -->
        {/if}
      </div>
    {:else if !loading}
      <div class="stage-empty">
        <EmptyState icon="layers" title="No artifact selected" body="Select an artifact to view and edit it, use New ▾ for a blank one or a template, or Create with AI to generate one in place." />
      </div>
    {/if}
  </div>

  <!-- ── INSPECTOR + ASSISTANT (the arena's Detail pane) ───────────────── -->
  {#snippet detail()}
  <DetailPane
    module="product"
    pane="inspector"
    title="Inspector"
    open={!assistCreating}
    control={insp}
    testid="arena-inspector-pane"
  >
  <div class="arena-inspector">
    <div class="insp-scroll">
      {#if att}
        <section class="insp-sec">
          <div class="insp-row"><span class="k">File</span><span class="v mono" title={att.filename}>{att.filename}</span></div>
          <div class="insp-row"><span class="k">Type</span><span class="v">{typeLabel(att)} <small class="mono">{att.mime}</small></span></div>
          <div class="insp-row"><span class="k">Size</span><span class="v">{formatBytes(att.size_bytes)}</span></div>
          <div class="insp-row"><span class="k">Group</span><span class="v">{groupOf(att)}</span></div>
          {#if selected?.owner && selected.owner.id !== storyId}
            <div class="insp-row"><span class="k">Story</span><span class="v">{selected.owner.title}</span></div>
          {/if}
          <div class="insp-row"><span class="k">Source</span><span class="v">{att.source}</span></div>
        </section>

        {#if kind === 'html'}
          <section class="insp-sec">
            <div class="insp-title">Screen</div>
            <label class="insp-check">
              <input type="checkbox" bind:checked={allowScripts} />
              Enable interactivity (scripts run inside the sandboxed iframe — no same-origin access)
            </label>
            <div class="insp-row"><span class="k">Frame</span>
              <select class="v" bind:value={device} aria-label="Device frame">
                {#each DEVICES as d (d.id)}<option value={d.id}>{d.label}</option>{/each}
              </select>
            </div>
          </section>
        {:else if kind === 'excalidraw'}
          <section class="insp-sec">
            <div class="insp-title">Board</div>
            <p class="insp-hint">Frames are artboards; keep an 8-pt grid. Toggle <strong>Annotate</strong> to pin comments (the board is read-only while annotating).</p>
          </section>
        {:else if kind === 'mermaid'}
          <section class="insp-sec">
            <div class="insp-title">Diagram</div>
            <p class="insp-hint">Edit the Mermaid text in the <strong>Source</strong> view; the diagram re-renders as you type and autosaves.</p>
          </section>
        {:else if kind === 'scene3d' && sceneDoc}
          <Inspector doc={sceneDoc} bind:selectedId={scene3dSel} onchange={onSceneChange} />
          <section class="insp-sec">
            <div class="insp-title">Blender</div>
            {#if blenderProbeError}
              <LoadState what="Blender status" variant="compact" error={blenderProbeError} empty onretry={recheckBlender} />
            {:else if blender === null}
              <p class="insp-hint">Checking for Blender…</p>
            {:else if blender.installed}
              <p class="insp-hint">Blender {blender.version ?? ''} <span class="mono">{blender.path}</span></p>
            {:else}
              <p class="insp-hint">Blender isn’t installed (set <span class="mono">OTTO_BLENDER</span> or install it in /Applications). You can still download the generated script and open it in Blender by hand.</p>
            {/if}
            {#if blender || blenderProbeError}
              <div class="insp-actions">
                {#if blender?.installed}
                  <button class="btn small" onclick={renderInBlender} disabled={rendering}>
                    {rendering ? `Rendering… ${renderJob?.status ?? ''}` : 'Render + export GLB'}
                  </button>
                {/if}
                <button class="btn small" onclick={downloadBlenderScript}>Download script</button>
              </div>
            {/if}
          </section>
        {/if}

        {#if !assistDocked && isText}
          <section class="insp-sec">
            <button class="btn small" onclick={() => att && refine(att)}>
              <Icon name="zap" size={12} /> Refine with Otto
            </button>
          </section>
        {/if}
      {:else}
        <p class="insp-hint pad">Nothing selected.</p>
      {/if}
    </div>

    {#if assistDocked}
      <div class="insp-assist">
        <MockupAssistPanel embedded oncommit={onAssistCommit} onclose={closeAssist} />
      </div>
    {/if}
  </div>
  </DetailPane>
  {/snippet}
  </ListDetail>
</div>
</div>

{#snippet leftViews()}
  <Tabs size="s" label="Left pane" tabs={LEFT_TABS} value={leftPane} onchange={(v) => (leftPane = v)} />
{/snippet}

<style>
  .arena-container { container-type: inline-size; display: flex; flex: 1; min-height: 0; min-width: 0; }
  .design-arena {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
    background: var(--surface);
  }
  /* ── Assets pane: the shared ListPane; rows on the shared .side-row look ── */
  .child-filter {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .child-filter select {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
  }
  .pane-body {
    display: flex;
    flex-direction: column;
  }
  .group-head {
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    padding: 6px 10px 2px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    cursor: pointer;
    text-align: start;
  }
  .group-count {
    margin-inline-start: auto;
    font-weight: 600;
    opacity: 0.8;
  }
  .mockup-open {
    gap: 6px;
  }
  .refine-btn {
    flex-shrink: 0;
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .refine-btn:hover {
    background: var(--accent-soft-strong);
    color: var(--accent-text);
  }
  .mockup-type {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 4px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text-dim) 16%, transparent);
    color: var(--text-dim);
  }
  .mockup-row.active .mockup-type {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .mockup-name {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .agent-badge,
  .owner-badge {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 4px;
    border-radius: 999px;
    max-width: 80px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .agent-badge {
    background: color-mix(in srgb, var(--status-working) 18%, transparent);
    color: var(--success);
  }
  .owner-badge {
    background: color-mix(in srgb, var(--text-dim) 16%, transparent);
    color: var(--text-dim);
    text-transform: none;
  }

  /* ── Stage ────────────────────────────────────────────────────────────── */
  .arena-stage {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .stage-toolbar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
    flex-wrap: wrap;
  }
  .st-name {
    font-size: var(--fs-s);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 40%;
  }
  .st-type {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .st-grow {
    flex: 1;
  }
  .seg-group {
    display: inline-flex;
    gap: 2px;
    padding: 2px;
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--text-dim) 8%, transparent);
  }
  .seg {
    height: 22px;
    padding: 0 8px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    cursor: pointer;
    white-space: nowrap;
  }
  .seg.active {
    background: var(--surface);
    color: var(--accent-text);
  }
  /* Pressed state of the stage toggles (Annotate / Play / Code); the buttons are the shared .btn.small. */
  .da-toggle.on {
    background: var(--accent-soft);
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .stage-body {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .viewport {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    position: relative;
    background: color-mix(in srgb, var(--text-dim) 5%, transparent);
  }
  .viewport > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .stage-body.split .viewport {
    flex: 1.4;
  }
  .code-view {
    flex: 1;
    min-width: 0;
    min-height: 0;
    resize: none;
    border: none;
    border-inline-start: 1px solid var(--border);
    background: var(--bg);
    color: var(--text);
    font: 12px/1.5 var(--font-mono);
    padding: 10px 12px;
    outline: none;
    tab-size: 2;
  }
  /* The editor fills its pane edge to edge: the ring is drawn inside. */
  .code-view:focus-visible {
    box-shadow: inset 0 0 0 2px var(--accent-text);
  }
  .render-wrap {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
  }
  .render-box {
    position: relative;
    flex: 1;
    min-height: 320px;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: #fff; /* ui-guards: allow — rendered page canvas (the artifact’s own white page) */
  }
  .render-box > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .stage-msg {
    padding: 24px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: center;
    flex: none;
  }
  .stage-msg.err {
    color: var(--danger);
  }
  .stage-msg p {
    margin: 0 0 8px;
  }
  .issues {
    margin: 0 auto;
    padding: 0;
    list-style: none;
    text-align: start;
    max-width: 560px;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .stage-status {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    border-top: 1px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .stage-status .save.warn {
    color: var(--warning);
    font-weight: 600;
  }
  .stage-status .link {
    border: none;
    background: none;
    color: var(--accent-text);
    cursor: pointer;
    font-size: var(--fs-xs);
    padding: 0;
    margin-inline-start: 6px;
  }
  .stage-empty {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
  }

  /* ── Inspector + assistant ────────────────────────────────────────────── */
  .arena-inspector {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .insp-scroll {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
  }
  .insp-sec {
    padding: 10px 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 70%, transparent);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .insp-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .insp-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .insp-row .k {
    width: 48px;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .insp-row .v {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .insp-row select.v {
    font-size: var(--fs-xs);
    padding: 2px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
  }
  .insp-row small {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .insp-check {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
    cursor: pointer;
  }
  .insp-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .insp-hint.pad {
    padding: 12px;
  }
  .insp-actions {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .insp-assist {
    flex: 1 1 55%;
    min-height: 260px;
    display: flex;
    flex-direction: column;
    border-top: 1px solid var(--border);
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* A narrow stage stacks the source under the viewport. */
  @container (max-width: 640px) {
    .st-name {
      max-width: 100%;
    }
    .code-view {
      min-height: 160px;
      border-inline-start: none;
      border-top: 1px solid var(--border);
    }
    .stage-body.split {
      flex-direction: column;
    }
  }
</style>
