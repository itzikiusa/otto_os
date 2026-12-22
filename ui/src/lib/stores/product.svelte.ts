// Product Story Analysis store — workspace-scoped stories, analyses,
// questions, notes, events, test-cases, and learnings.
// Reads `ws.currentId` only (never mutates it), following the same
// singleton-class + Svelte-5-runes pattern as database.svelte.ts.

import { untrack } from 'svelte';
import { api, authedBlobUrl, authedText, ApiError } from '../api/client';
import { NO_WORKSPACE } from '../labels';
import { loadErrorText } from '../loadError';
import { keepSame } from '../heldRow';
import { ws } from './workspace.svelte';
import type { Session, ProductLens, ProductStopTurnReq, ProductStopTurnResp } from '../api/types';
import type {
  ProductStory,
  ProductStoryVersion,
  ProductAnalysis,
  ProductAnalysisDetail,
  ProductQuestion,
  ProductNote,
  ProductEvent,
  ProductTestcaseRunDetail,
  ProductLearning,
  ProductStoryDetail,
  InjectBundle,
  ImportStoryReq,
  UpdateStoryReq,
  NewQuestionReq,
  UpdateQuestionReq,
  PostQuestionsReq,
  NewNoteReq,
  UpdateNoteReq,
  NewLearningReq,
  UpdateLearningReq,
  UpdateTestcaseReq,
  PublishTestsReq,
  AnalyzeReq,
  RewriteReq,
  GenerateTestsReq,
  GeneratePlanReq,
  InjectSessionReq,
  ProductTranscript,
  ProductTranscriptSummary,
  ProductTranscriptPage,
  ProductTranscriptSearchPage,
  NewDraftReq,
  UpdateDraftReq,
  NewTranscriptReq,
  PublishAsRfcReq,
  PublishAsStoryReq,
  ProductAttachment,
  UploadAttachmentReq,
  TreeKind,
  CreateChildReq,
} from '../api/types/product';
import type {
  MockupAnnotation,
  RefinementThread,
  RefinementThreadDetail,
  CreateThreadReq,
  RefineTurnResp,
  DiscoveryChat,
  DiscoveryChatDetail,
  SaveAttachmentContentReq,
  BlenderStatus,
  BlenderJob,
} from '../api/types/product-studio';
import { announceModule } from '../lazyModule';
import { buildTree, mergeRead, storyWorkspaceId, toBase64Async, type TreeNode } from './productHelpers';

export { buildTree, storyWorkspaceId, toBase64, toBase64Async, type TreeNode } from './productHelpers';

/** Autosave state of one design artifact (design §4.1 status line). */
export type SaveState = 'saved' | 'dirty' | 'saving' | 'error' | 'conflict';

/** Autosave debounce for `PUT /product/attachments/{aid}/content` (§4.1). */
export const CONTENT_SAVE_DEBOUNCE_MS = 600;

class ProductStore {
  // ── Story list ─────────────────────────────────────────────────────────────
  stories: ProductStory[] = $state.raw([]);
  selectedId: string | null = $state(null);

  /** The epic tree (design §3.2): `stories` stays FLAT; this groups children by
   *  `parent_id` → `folder`. Top-level rows keep list order; a child whose parent
   *  is missing from the list (filtered out / not loaded) is shown at top level
   *  rather than vanishing. */
  tree: TreeNode[] = $derived.by(() => buildTree(this.stories));
  storyById: Map<string, ProductStory> = $derived(new Map(this.stories.map((s) => [s.id, s])));
  private readonly childrenByParent: Map<string, ProductStory[]> = $derived.by(() => {
    const m = new Map<string, ProductStory[]>();
    for (const s of this.stories) if (s.parent_id) { const l = m.get(s.parent_id); if (l) l.push(s); else m.set(s.parent_id, [s]); }
    return m;
  });
  childrenOf(id: string): ProductStory[] { return this.childrenByParent.get(id) ?? []; }
  parentOf(s: ProductStory | null | undefined): ProductStory | null { return s?.parent_id ? (this.storyById.get(s.parent_id) ?? null) : null; }

  // ── Story detail + sub-collections ────────────────────────────────────────
  detail: ProductStoryDetail | null = $state.raw(null);
  versions: ProductStoryVersion[] = $state.raw([]);
  analyses: ProductAnalysis[] = $state.raw([]);
  analysisById: Map<string, ProductAnalysis> = $derived(new Map(this.analyses.map((a) => [a.id, a])));
  questions: ProductQuestion[] = $state.raw([]);
  notes: ProductNote[] = $state.raw([]);
  events: ProductEvent[] = $state.raw([]);
  testcaseRuns: ProductTestcaseRunDetail[] = $state.raw([]);
  learnings: ProductLearning[] = $state.raw([]);
  transcripts: ProductTranscriptSummary[] = $state.raw([]);
  transcriptNextCursor: string | null = $state(null);
  transcriptPreviousCursors: (string | null)[] = $state.raw([]);
  transcriptsError = $state('');
  transcriptBodies: Record<string, string> = $state.raw({});
  transcriptBodyErrors: Record<string, string> = $state.raw({});
  transcriptBodyLoading: Record<string, boolean> = $state.raw({});
  transcriptSearchRows: ProductTranscriptSummary[] = $state.raw([]);
  private transcriptCursor: string | null = null;
  /** Search may temporarily pin an off-page hit; ordinary paging keeps its
   * complete boundary row and matching cursor until search is released. */
  private transcriptPageBeforeSearch: ProductTranscriptSummary[] | null = null;
  private transcriptBodyOrder: string[] = [];
  private transcriptBodyRequests = new Map<string, Promise<void>>();

  view: 'stories' | 'learnings' = $state('stories');
  tab: string = $state('overview');

  // ── Loading flags ──────────────────────────────────────────────────────────
  loadingStories = $state(false);
  loadingDetail = $state(false);
  loadingQuestions = $state(false);
  loadingNotes = $state(false);
  loadingEvents = $state(false);
  loadingTestcases = $state(false);
  loadingLearnings = $state(false);
  loadingTranscripts = $state(false);

  // ── Load errors (human text; see `loadErrorText`) ─────────────────────────
  /** Last failed story-list load — inline with Retry, never "no stories yet".
   *  `loadStories` still rethrows so existing callers keep their handling. */
  error: string | null = $state(null);
  /** Last failed story-detail load (same contract; `loadDetail` rethrows). */
  detailError: string | null = $state(null);

  /** Return the current workspace id, or throw if none is active. */
  private wsId(): string {
    const id = ws.currentId;
    if (!id) throw new Error(NO_WORKSPACE);
    return id;
  }

  /** The selected story's id and the workspace its agent routes live under
   *  (`storyWorkspaceId`). Throws when no story is selected. */
  private storyScope(): { wsId: string; id: string } {
    const id = this.storyId();
    return { id: encodeURIComponent(id), wsId: encodeURIComponent(storyWorkspaceId(id, this.stories, this.detail?.story, this.wsId())) };
  }

  /** Return the currently selected story id, or throw if none is selected. */
  private storyId(): string {
    const id = this.selectedId;
    if (!id) throw new Error('No story selected');
    return id;
  }

  private selectionGeneration = 0;
  private requests = new Map<string, number>();
  private draftLeave: (() => Promise<boolean>) | null = null;
  private draftDirty: (() => boolean) | null = null;
  private transition = 0;

  registerDraftLeave(check: () => Promise<boolean>, dirty?: () => boolean): () => void {
    this.draftLeave = check;
    this.draftDirty = dirty ?? null;
    return () => { if (this.draftLeave === check) { this.draftLeave = null; this.draftDirty = null; } };
  }

  /** The open tab holds text nobody saved yet. */
  hasUnsavedDraft(): boolean {
    return (this.draftDirty?.() ?? false) || [...this.typed].some((dirty) => dirty());
  }
  private typed = new Set<() => boolean>();
  /** One more form on the open story: `dirty` while it holds typed text. */
  keepText(dirty: () => boolean): () => void {
    this.typed.add(dirty);
    return () => { this.typed.delete(dirty); };
  }

  async mayLeaveDraft(): Promise<boolean> {
    const seq = ++this.transition;
    const allowed = await (this.draftLeave?.() ?? true);
    return allowed && seq === this.transition;
  }

  async changeTab(tab: string): Promise<void> {
    if (tab === this.tab || !(await this.mayLeaveDraft())) return;
    this.tab = tab;
  }

  async changeView(view: 'stories' | 'learnings'): Promise<void> {
    if (view === this.view || !(await this.mayLeaveDraft())) return;
    this.view = view;
  }

  /** Capture both identity and lifetime; A → B → A is a new view of A. */
  private owner(key?: string, workspaceOnly = false): () => boolean {
    const workspace = ws.currentId;
    // Workspace effects call list loaders synchronously before their first
    // await. Never subscribe those effects to a story they do not own.
    const story = workspaceOnly ? null : this.selectedId;
    const generation = workspaceOnly ? 0 : this.selectionGeneration;
    const request = key ? (this.requests.get(key) ?? 0) + 1 : 0;
    if (key) this.requests.set(key, request);
    return () => ws.currentId === workspace &&
      (workspaceOnly || (this.selectedId === story && this.selectionGeneration === generation)) &&
      (!key || this.requests.get(key) === request);
  }

  /** Let a caller's follow-up action obey the same ownership as store writes. */
  captureSelection(): () => boolean {
    return this.owner();
  }

  private clearSelectionData(): void {
    ++this.selectionGeneration;
    this.detail = null; this.detailError = null;
    this.versions = []; this.analyses = []; this.questions = []; this.notes = [];
    this.events = []; this.testcaseRuns = []; this.transcripts = [];
    this.transcriptNextCursor = null; this.transcriptPreviousCursors = []; this.transcriptCursor = null;
    this.transcriptPageBeforeSearch = null;
    this.transcriptsError = ''; this.transcriptBodies = {}; this.transcriptBodyErrors = {}; this.transcriptBodyLoading = {};
    this.transcriptBodyOrder = []; this.transcriptBodyRequests.clear(); this.transcriptSearchRows = [];
    this.loadingDetail = false;
    this.loadingQuestions = false; this.loadingNotes = false; this.loadingEvents = false;
    this.loadingTestcases = false; this.loadingTranscripts = false;
  }

  // ── Changes made elsewhere ─────────────────────────────────────────────────
  // Another window, a phone or an agent changed a story (`product_changed`,
  // `resource_changed` kind `product_story`). ProductPage calls `syncOpen()`
  // once per burst; each open tab adds its own reads with `onSync`. All of them
  // are quiet: no loading flag, and a failed read keeps what is on screen.

  /** Loads a person is waiting for; a quiet read of the same data goes after. */
  private busy = new Map<string, Promise<void>>();
  private hold(key: string): () => void {
    let done!: () => void;
    const wait = new Promise<void>((resolve) => { done = resolve; });
    this.busy.set(key, wait);
    return () => { if (this.busy.get(key) === wait) this.busy.delete(key); done(); };
  }
  private async turn(key: string, workspaceOnly = false): Promise<boolean> {
    const owns = this.owner(undefined, workspaceOnly);
    while (this.busy.has(key)) await this.busy.get(key);
    return owns();
  }

  private syncers = new Set<() => unknown>();
  /** An open tab's quiet re-read, run after the story itself was re-read. */
  onSync(read: () => unknown): () => void {
    this.syncers.add(read);
    return () => { this.syncers.delete(read); };
  }

  /** Catch the page up. `deleted`: the open story is gone (the page decides
   *  what to show instead). */
  async syncOpen(): Promise<{ deleted: boolean }> {
    const owns = this.owner();
    let deleted = false;
    const quietly = async (read: () => unknown): Promise<void> => {
      try { await read(); } catch { /* what is shown stays */ }
    };
    await Promise.all([
      quietly(() => this.loadStories(true)),
      this.selectedId && quietly(async () => {
        try { await this.loadDetail(true); }
        catch (e) { deleted = owns() && (e as { status?: unknown } | null)?.status === 404; }
      }),
    ]);
    if (owns() && !deleted) await Promise.all([...this.syncers].map(quietly));
    return { deleted };
  }

  // ── Stories ────────────────────────────────────────────────────────────────

  async loadStories(quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadStories', true))) return;
    const wsId = this.wsId();
    const current = this.owner('loadStories', true);
    const before = untrack(() => this.stories);
    const done = quiet ? null : this.hold('loadStories');
    if (!quiet) this.loadingStories = true;
    try {
      const rows = await api.get<ProductStory[]>(`/workspaces/${wsId}/product/stories`);
      if (current()) this.stories = keepSame(this.stories, mergeRead(before, this.stories, rows, true));
      if (current()) this.error = null;
    } catch (e) {
      if (current() && !quiet) this.error = loadErrorText(e);
      throw e;
    } finally {
      if (current()) this.loadingStories = false;
      done?.();
    }
  }

  async importStory(req: ImportStoryReq): Promise<ProductStory> {
    const sameWorkspace = this.owner(undefined, true);
    const wsId = this.wsId();
    const detail = await api.post<ProductStoryDetail>(`/workspaces/${wsId}/product/stories`, req);
    if (sameWorkspace()) this.stories = [detail.story, ...this.stories.filter((s) => s.id !== detail.story.id)];
    return detail.story;
  }

  async select(id: string, created?: ProductStoryDetail): Promise<void> {
    if (this.selectedId !== id) {
      if (!(await this.mayLeaveDraft())) return;
      this.revokeBlobCache();
      this.clearSelectionData();
    }
    this.selectedId = id;
    if (created?.story.id === id) this.detail = created;
    else await this.loadDetail();
  }

  async loadDetail(quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadDetail'))) return;
    const id = this.storyId();
    const current = this.owner('loadDetail', false);
    let before = untrack(() => this.detail);
    const done = quiet ? null : this.hold('loadDetail');
    if (!quiet) this.loadingDetail = true;
    try {
      let detail = await api.get<ProductStoryDetail>(`/product/stories/${id}`);
      if (quiet && current() && this.detail !== before) {
        // This window saved meanwhile: its answer may be the newer one, so ask again.
        before = this.detail;
        detail = await api.get<ProductStoryDetail>(`/product/stories/${id}`);
      }
      if (current() && this.detail === before) {
        this.detail = keepSame(before, detail); this.detailError = null;
        // A Vault handoff can open a story created after the kept list loaded.
        if (detail.story.workspace_id === ws.currentId && !this.stories.some(s => s.id === id)) this.stories = [detail.story, ...this.stories];
      }
    } catch (e) {
      if (current() && !quiet && this.detail === before) this.detailError = loadErrorText(e);
      throw e;
    } finally {
      if (current()) this.loadingDetail = false;
      done?.();
    }
  }

  async updateStory(patch: UpdateStoryReq): Promise<ProductStory> {
    return this.patchStory(this.storyId(), patch);
  }

  /** PATCH any story by id (not only the selected one) and sync local state. */
  async patchStory(id: string, patch: UpdateStoryReq): Promise<ProductStory> {
    const current = this.owner();
    const sameWorkspace = this.owner(undefined, true);
    const updated = await api.patch<ProductStory>(`/product/stories/${id}`, patch);
    if (sameWorkspace()) this.stories = this.stories.map((s) => (s.id === id ? updated : s));
    if (current() && this.detail && this.detail.story.id === id) this.detail = { ...this.detail, story: updated };
    return updated;
  }

  // ── Epic tree (design §3.2) ────────────────────────────────────────────────

  /** Move a story under an epic (`parentId`) into `folder`; `parentId === null`
   *  detaches it to top level. One level only — the server rejects a parent
   *  that itself has a parent. */
  async moveStory(id: string, parentId: string | null, folder = ''): Promise<ProductStory> {
    return this.patchStory(id, { parent_id: parentId, folder });
  }

  /** Mark a row as an epic / story / doc (its tree role, not its Jira type). */
  async setTreeKind(id: string, kind: TreeKind): Promise<ProductStory> {
    return this.patchStory(id, { tree_kind: kind });
  }

  /** Create a child draft under an epic and select it. */
  async createChild(parentId: string, req: CreateChildReq): Promise<ProductStory> {
    const current = this.owner();
    const sameWorkspace = this.owner(undefined, true);
    const detail = await api.post<ProductStoryDetail>(
      `/product/stories/${parentId}/children`,
      req,
    );
    if (sameWorkspace()) this.stories = [detail.story, ...this.stories.filter((s) => s.id !== detail.story.id)];
    if (current()) await this.select(detail.story.id, detail);
    return detail.story;
  }

  /** Create a top-level epic draft (a draft with `tree_kind:'epic'`). */
  async createEpic(title?: string | null): Promise<ProductStory> {
    const story = await this.createDraft(title);
    return this.setTreeKind(story.id, 'epic');
  }

  /** Patch a successful Jira edit by story id, even after a selection change. */
  patchLocalTitle(id: string, title: string): void {
    if (this.detail && this.detail.story.id === id) {
      this.detail = { ...this.detail, story: { ...this.detail.story, title } };
    }
    this.stories = this.stories.map((s) => (s.id === id ? { ...s, title } : s));
  }

  /** Patch the open detail's cached source body — a no-op once another story
   *  is open, so A's description never lands in B's body column. */
  patchLocalBody(id: string, bodyMd: string): void {
    if (this.detail?.source && this.detail.story.id === id) {
      this.detail = {
        ...this.detail,
        source: { ...this.detail.source, body_md: bodyMd },
      };
    }
  }

  async deleteStory(id: string): Promise<void> {
    await api.del(`/product/stories/${id}`);
    const detach = (s: ProductStory) => s.parent_id === id ? { ...s, parent_id: null } : s;
    this.stories = this.stories.filter((s) => s.id !== id).map(detach);
    if (this.selectedId === id) {
      this.selectedId = null;
      this.clearSelectionData();
    } else if (this.detail?.story.parent_id === id) this.detail = { ...this.detail, story: detach(this.detail.story) };
  }

  async refresh(): Promise<void> {
    const current = this.owner();
    const id = this.storyId();
    await api.post(`/product/stories/${id}/refresh`);
    if (current()) await this.loadDetail();
  }

  /** Leave a story that was deleted elsewhere. */
  closeDeleted(id: string): void {
    if (this.selectedId !== id) return;
    this.selectedId = null;
    this.clearSelectionData();
  }

  // ── Drafts ─────────────────────────────────────────────────────────────────

  async createDraft(title?: string | null): Promise<ProductStory> {
    const current = this.owner();
    const sameWorkspace = this.owner(undefined, true);
    const wsId = this.wsId();
    const req: NewDraftReq = title ? { title } : {};
    const detail = await api.post<ProductStoryDetail>(
      `/workspaces/${wsId}/product/drafts`,
      req,
    );
    if (sameWorkspace()) this.stories = [detail.story, ...this.stories.filter((s) => s.id !== detail.story.id)];
    if (current()) await this.select(detail.story.id, detail);
    return detail.story;
  }

  async updateDraft(req: UpdateDraftReq): Promise<void> {
    const current = this.owner();
    const sameWorkspace = this.owner(undefined, true);
    const id = this.storyId();
    const detail = await api.patch<ProductStoryDetail>(
      `/product/stories/${id}/draft`,
      req,
    );
    if (current()) this.detail = detail;
    if (sameWorkspace()) this.stories = this.stories.map((s) => s.id === detail.story.id ? detail.story : s);
  }

  // ── Transcripts ────────────────────────────────────────────────────────────

  async loadTranscripts(cursor: string | null = null, back = false): Promise<void> {
    const id = this.storyId();
    const current = this.owner('loadTranscripts', false);
    this.loadingTranscripts = true;
    this.transcriptsError = '';
    try {
      const page = await api.get<ProductTranscriptPage>(
        `/product/stories/${id}/transcripts?summary=true&limit=50${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`,
      );
      if (current()) {
        if (!cursor) this.transcriptPreviousCursors = [];
        else if (!back) this.transcriptPreviousCursors = [...this.transcriptPreviousCursors, this.transcriptCursor];
        this.transcriptCursor = cursor;
        this.transcriptPageBeforeSearch = null;
        this.transcripts = page.items;
        this.transcriptNextCursor = page.next_cursor;
      }
    } catch (e) {
      if (current()) this.transcriptsError = loadErrorText(e);
    } finally {
      if (current()) this.loadingTranscripts = false;
    }
  }

  /** Re-read the page on screen in place. A search has pinned its own rows
   *  over that page: they stay until it is released. */
  async syncTranscripts(): Promise<void> {
    if (this.loadingTranscripts || !this.selectedId) return;
    const id = this.storyId(), cursor = this.transcriptCursor;
    const current = this.owner('loadTranscripts', false);
    const page = await api.get<ProductTranscriptPage>(
      `/product/stories/${id}/transcripts?summary=true&limit=50${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`,
    );
    if (!current() || this.transcriptCursor !== cursor) return;
    if (this.transcriptPageBeforeSearch) this.transcriptPageBeforeSearch = page.items;
    else this.transcripts = keepSame(this.transcripts, page.items);
    this.transcriptNextCursor = page.next_cursor;
    this.transcriptsError = '';
  }

  async previousTranscriptPage(): Promise<void> {
    if (!this.transcriptPreviousCursors.length) return;
    const current = this.owner();
    const previous = this.transcriptPreviousCursors.at(-1) ?? null;
    const history = this.transcriptPreviousCursors.slice(0, -1);
    await this.loadTranscripts(previous, true);
    if (current() && !this.transcriptsError) this.transcriptPreviousCursors = history;
  }

  getTranscript(id: string): Promise<ProductTranscript> {
    return api.get<ProductTranscript>(`/product/transcripts/${id}`);
  }

  /** At most four bodies and 4 MiB of UTF-16 string storage. Oversized legacy
   * imports remain available through Download without retaining their body. */
  private cacheTranscriptBody(id: string, body: string): void {
    const bytes = body.length * 2;
    if (bytes > 4 * 1024 * 1024) throw new Error('This transcript is too large to display. Download it to read the full text.');
    const bodies = { ...this.transcriptBodies, [id]: body };
    const order = [...this.transcriptBodyOrder.filter(key => key !== id), id];
    let total = Object.values(bodies).reduce((sum, value) => sum + value.length * 2, 0);
    while (order.length > 4 || total > 4 * 1024 * 1024) {
      const oldest = order.shift()!;
      total -= bodies[oldest].length * 2; delete bodies[oldest];
    }
    this.transcriptBodyOrder = order;
    this.transcriptBodies = bodies;
  }

  async loadTranscriptBody(id: string): Promise<void> {
    if (this.transcriptBodies[id] !== undefined) {
      this.transcriptBodyOrder = [...this.transcriptBodyOrder.filter(key => key !== id), id];
      return;
    }
    const pending = this.transcriptBodyRequests.get(id);
    if (pending) return pending;
    const current = this.owner();
    this.transcriptBodyLoading = { ...this.transcriptBodyLoading, [id]: true };
    this.transcriptBodyErrors = { ...this.transcriptBodyErrors, [id]: '' };
    const request = (async () => {
      try {
        const transcript = await this.getTranscript(id);
        if (current()) this.cacheTranscriptBody(id, transcript.body);
      } catch (e) {
        if (current()) this.transcriptBodyErrors = { ...this.transcriptBodyErrors, [id]: loadErrorText(e) };
      } finally {
        if (current()) this.transcriptBodyLoading = { ...this.transcriptBodyLoading, [id]: false };
      }
    })();
    this.transcriptBodyRequests.set(id, request);
    await request;
    if (this.transcriptBodyRequests.get(id) === request) this.transcriptBodyRequests.delete(id);
  }

  async searchTranscripts(query: string, limit: number, signal: AbortSignal): Promise<{ row: number; count: number }[]> {
    this.releaseTranscriptSearch();
    const story = this.storyId(), current = this.owner('searchTranscripts');
    const summaries: ProductTranscriptSummary[] = [], matches: { row: number; count: number }[] = [];
    let cursor: string | null = null, count = 0;
    do {
      if (signal.aborted || !current()) return [];
      const page: ProductTranscriptSearchPage = await api.get(
        `/product/stories/${story}/transcripts/search?q=${encodeURIComponent(query)}&limit=100&max_matches=${limit - count}${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`, signal);
      if (signal.aborted || !current()) return [];
      for (const { match_count, ...summary } of page.items) {
        const hits = Math.min(match_count, limit - count);
        if (hits <= 0) continue;
        matches.push({ row: summaries.length, count: hits }); summaries.push(summary); count += hits;
      }
      cursor = page.next_cursor;
    } while (cursor && count < limit);
    if (!signal.aborted && current()) this.transcriptSearchRows = summaries;
    return matches;
  }

  async revealTranscript(summary: ProductTranscriptSummary): Promise<void> {
    if (!this.transcripts.some(row => row.id === summary.id)) {
      this.transcriptPageBeforeSearch ??= this.transcripts;
      this.transcripts = [summary, ...this.transcripts.slice(0, 49)];
    }
    await this.loadTranscriptBody(summary.id);
  }

  releaseTranscriptSearch(): void {
    this.requests.set('searchTranscripts', (this.requests.get('searchTranscripts') ?? 0) + 1);
    this.transcriptSearchRows = [];
    if (this.transcriptPageBeforeSearch) {
      this.transcripts = this.transcriptPageBeforeSearch;
      this.transcriptPageBeforeSearch = null;
    }
  }

  async addTranscript(req: NewTranscriptReq): Promise<ProductTranscript> {
    const current = this.owner();
    const id = this.storyId();
    const t = await api.post<ProductTranscript>(
      `/product/stories/${id}/transcripts`,
      req,
    );
    // A local prepend/slice would drop the old boundary item while retaining
    // a cursor after it. Reload a coherent first page and invalidate any
    // in-flight pre-import page through loadTranscripts' request sequence.
    if (current()) await this.loadTranscripts();
    return t;
  }

  async deleteTranscript(trid: string): Promise<void> {
    const current = this.owner();
    await api.del(`/product/transcripts/${trid}`);
    if (current()) {
      this.transcripts = this.transcripts.filter((t) => t.id !== trid);
      if (this.transcriptPageBeforeSearch) this.transcriptPageBeforeSearch = this.transcriptPageBeforeSearch.filter(t => t.id !== trid);
      const bodies = { ...this.transcriptBodies }; delete bodies[trid]; this.transcriptBodies = bodies;
      this.transcriptBodyOrder = this.transcriptBodyOrder.filter(id => id !== trid);
    }
  }

  // ── Publish ────────────────────────────────────────────────────────────────

  async publishAsRfc(req: PublishAsRfcReq): Promise<ProductStoryDetail> {
    const current = this.owner(), sameWorkspace = this.owner(undefined, true), id = this.storyId();
    const detail = await api.post<ProductStoryDetail>(`/product/stories/${id}/publish-as-rfc`, req);
    if (current()) this.detail = detail;
    if (sameWorkspace()) { try { await this.loadStories(); } catch { /* publish succeeded externally */ } }
    return detail;
  }

  async publishAsStory(req: PublishAsStoryReq): Promise<ProductStoryDetail> {
    const current = this.owner(), sameWorkspace = this.owner(undefined, true), id = this.storyId();
    const detail = await api.post<ProductStoryDetail>(`/product/stories/${id}/publish-as-story`, req);
    if (current()) this.detail = detail;
    if (sameWorkspace()) { try { await this.loadStories(); } catch { /* publish succeeded externally */ } }
    return detail;
  }

  // ── Versions ───────────────────────────────────────────────────────────────

  async loadVersions(): Promise<void> {
    const id = this.storyId();
    const current = this.owner('loadVersions', false);
    const rows = await api.get<ProductStoryVersion[]>(`/product/stories/${id}/versions`);
    if (current()) this.versions = keepSame(this.versions, rows);
  }

  async getVersion(vid: string): Promise<ProductStoryVersion> {
    return api.get<ProductStoryVersion>(`/product/versions/${vid}`);
  }

  async publishVersion(vid: string): Promise<void> {
    await api.post(`/product/versions/${vid}/publish`);
  }

  // ── Analyses ───────────────────────────────────────────────────────────────

  async analyze(req: AnalyzeReq): Promise<ProductAnalysis> {
    const current = this.owner();
    const { wsId, id } = this.storyScope();
    const analysis = await api.post<ProductAnalysis>(
      `/workspaces/${wsId}/product/stories/${id}/analyze`,
      req,
    );
    if (current()) this.analyses = [analysis, ...this.analyses.filter((row) => row.id !== analysis.id)];
    return analysis;
  }

  async loadAnalyses(): Promise<void> {
    const id = this.storyId();
    const current = this.owner('loadAnalyses', false);
    const before = untrack(() => this.analyses);
    const rows = await api.get<ProductAnalysis[]>(`/product/stories/${id}/analyses`);
    if (current()) this.analyses = keepSame(this.analyses, mergeRead(before, this.analyses, rows, true));
  }

  async getAnalysis(aid: string): Promise<ProductAnalysisDetail> {
    return api.get<ProductAnalysisDetail>(`/product/analyses/${encodeURIComponent(aid)}`);
  }

  /** Curated analysis-lens catalog for the Configure panel. Workspace-scoped. */
  async loadLenses(): Promise<ProductLens[]> {
    const wsId = this.wsId();
    return api.get<ProductLens[]>(`/workspaces/${encodeURIComponent(wsId)}/product/lenses`);
  }

  async retryAgent(analysisId: string, agentId: string): Promise<void> {
    await api.post(`/product/analyses/${encodeURIComponent(analysisId)}/agents/${encodeURIComponent(agentId)}/retry`);
  }

  async stopAgent(analysisId: string, agentId: string): Promise<void> {
    await api.post(`/product/analyses/${encodeURIComponent(analysisId)}/agents/${encodeURIComponent(agentId)}/stop`);
  }

  // ── Questions ──────────────────────────────────────────────────────────────
  async loadQuestions(quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadQuestions'))) return;
    const id = this.storyId();
    const current = this.owner('loadQuestions', false);
    const before = untrack(() => this.questions);
    const done = quiet ? null : this.hold('loadQuestions');
    if (!quiet) this.loadingQuestions = true;
    try {
      const rows = await api.get<ProductQuestion[]>(`/product/stories/${encodeURIComponent(id)}/questions`);
      if (current()) this.questions = keepSame(this.questions, mergeRead(before, this.questions, rows));
    } finally {
      if (current()) this.loadingQuestions = false;
      done?.();
    }
  }

  async addQuestion(req: NewQuestionReq): Promise<ProductQuestion> {
    const current = this.owner();
    const id = this.storyId();
    const q = await api.post<ProductQuestion>(`/product/stories/${encodeURIComponent(id)}/questions`, req);
    if (current() && !this.questions.some((x) => x.id === q.id)) this.questions = [...this.questions, q];
    return q;
  }

  async updateQuestion(qid: string, req: UpdateQuestionReq): Promise<ProductQuestion> {
    const current = this.owner();
    const q = await api.patch<ProductQuestion>(`/product/questions/${encodeURIComponent(qid)}`, req);
    if (current()) this.questions = this.questions.map((x) => (x.id === qid ? q : x));
    return q;
  }

  async deleteQuestion(qid: string): Promise<void> {
    const current = this.owner();
    await api.del(`/product/questions/${qid}`);
    if (current()) this.questions = this.questions.filter((q) => q.id !== qid);
  }

  async postQuestions(req: PostQuestionsReq): Promise<number> {
    const { posted } = await api.post<{ posted: { id: string }[] }>(`/product/stories/${this.storyId()}/questions/post`, req);
    return posted.length;
  }

  // ── Notes ──────────────────────────────────────────────────────────────────

  async loadNotes(quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadNotes'))) return;
    const id = this.storyId();
    const current = this.owner('loadNotes', false);
    const before = untrack(() => this.notes);
    const done = quiet ? null : this.hold('loadNotes');
    if (!quiet) this.loadingNotes = true;
    try {
      const rows = await api.get<ProductNote[]>(`/product/stories/${id}/notes`);
      if (current()) this.notes = keepSame(this.notes, mergeRead(before, this.notes, rows));
    } finally {
      if (current()) this.loadingNotes = false;
      done?.();
    }
  }

  async addNote(req: NewNoteReq): Promise<ProductNote> {
    const current = this.owner();
    const id = this.storyId();
    const note = await api.post<ProductNote>(`/product/stories/${id}/notes`, req);
    if (current() && !this.notes.some((x) => x.id === note.id)) this.notes = [...this.notes, note];
    return note;
  }

  async updateNote(nid: string, body: UpdateNoteReq): Promise<ProductNote> {
    const current = this.owner();
    const note = await api.patch<ProductNote>(`/product/notes/${nid}`, body);
    if (current()) this.notes = this.notes.map((n) => (n.id === nid ? note : n));
    return note;
  }

  async deleteNote(nid: string): Promise<void> {
    const current = this.owner();
    await api.del(`/product/notes/${nid}`);
    if (current()) this.notes = this.notes.filter((n) => n.id !== nid);
  }

  // ── Events ─────────────────────────────────────────────────────────────────

  async loadEvents(section?: string, quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadEvents'))) return;
    const id = this.storyId();
    const current = this.owner('loadEvents', false);
    const done = quiet ? null : this.hold('loadEvents');
    if (!quiet) this.loadingEvents = true;
    try {
      const qs = section ? `?section=${encodeURIComponent(section)}` : '';
      const rows = await api.get<ProductEvent[]>(`/product/stories/${encodeURIComponent(id)}/events${qs}`);
      if (current()) this.events = keepSame(this.events, rows);
    } finally {
      if (current()) this.loadingEvents = false;
      done?.();
    }
  }

  // ── Rewrite ────────────────────────────────────────────────────────────────

  /** Start a rewrite. The route answers 202 with no body (the new version
   *  appears in the detail once the run finishes), so this resolves `void`. */
  async rewrite(req: RewriteReq): Promise<void> {
    const current = this.owner();
    const { wsId, id } = this.storyScope();
    await api.post(`/workspaces/${wsId}/product/stories/${id}/rewrite`, req);
    if (current()) await this.loadDetail();
  }

  // ── Plan / Tasks ─────────────────────────────────────────────────────────────

  /** Trigger plan generation (202; PlanTab polls loadVersions for the new plan). */
  async generatePlan(req: GeneratePlanReq): Promise<void> {
    const { wsId, id } = this.storyScope();
    await api.post(`/workspaces/${wsId}/product/stories/${id}/plan/generate`, req);
  }

  /** Persist PO checkbox toggles in place (no new version). */
  async savePlan(body_md: string): Promise<void> {
    const { wsId, id } = this.storyScope();
    await api.post(`/workspaces/${wsId}/product/stories/${id}/plan`, { body_md });
  }

  // ── Attachments ────────────────────────────────────────────────────────────

  async listAttachments(): Promise<ProductAttachment[]> {
    const id = this.storyId();
    return api.get<ProductAttachment[]>(`/product/stories/${encodeURIComponent(id)}/attachments`);
  }

  /** Attachments of ANY story (the epic's Design tab lists every child's). */
  async listAttachmentsOf(sid: string): Promise<ProductAttachment[]> {
    return api.get<ProductAttachment[]>(`/product/stories/${encodeURIComponent(sid)}/attachments`);
  }

  async uploadAttachment(req: UploadAttachmentReq, storyId?: string): Promise<ProductAttachment> {
    const id = storyId ?? this.storyId();
    return api.post<ProductAttachment>(`/product/stories/${encodeURIComponent(id)}/attachments`, req);
  }

  // ── Design artifacts — content autosave (design §2.2 / §4.1) ───────────────
  // The store OWNS the 600 ms debounce + per-artifact save state; editors
  // (board, inspector, code view) call `saveAttachmentContent` on every change,
  // undebounced. `flushAttachmentContent` forces a pending write (blur, switch,
  // unmount). `conflict` is set by the arena when a live update arrived over
  // unsaved edits and the user chose to keep theirs — the next save clears it.
  saveState: Record<string, SaveState> = $state.raw({});
  /** Last successful save time per attachment (drives "saved 2s ago"). */
  savedAt: Record<string, number> = $state.raw({});
  private pendingContent = new Map<string, {
    data: string | Uint8Array; timer: ReturnType<typeof setTimeout>; context: number;
    resolve?: (value: ProductAttachment | null) => void; reject?: (reason: unknown) => void;
  }>();
  private contentDrafts = new Map<string, { data: string | Uint8Array; context: number }>();
  contentContext = 0;

  resetContentContext(): void {
    this.contentContext++;
    for (const pending of this.pendingContent.values()) {
      clearTimeout(pending.timer); pending.resolve?.(null);
    }
    this.pendingContent.clear(); this.contentDrafts.clear(); this.contentBase.clear();
    this.saveState = {}; this.savedAt = {};
    this.selectedId = null; this.detail = null;
    this.revokeBlobCache();
  }
  private inflight = new Map<string, Promise<ProductAttachment | null>>();
  /** Optimistic-concurrency base per artifact: the `updated_at` we last loaded or
   *  saved, sent as `base_updated_at` so a stale editor gets a 409, not a clobber. */
  private contentBase = new Map<string, string>();

  /** Record the server row an editor is working from (on load / accepted live update). */
  setContentBase(aid: string, updatedAt: string | null | undefined): void {
    if (updatedAt) this.contentBase.set(aid, updatedAt);
    else this.contentBase.delete(aid);
  }

  /** Schedule a debounced `PUT …/content`. Resolves with the row once THIS
   *  payload (or a later one that superseded it) is persisted; `null` when a
   *  later edit superseded it before it was sent. */
  saveAttachmentContent(aid: string, data: string | Uint8Array, context = this.contentContext): Promise<ProductAttachment | null> {
    if (context !== this.contentContext) return Promise.resolve(null);
    const prev = this.pendingContent.get(aid);
    if (prev) { clearTimeout(prev.timer); prev.resolve?.(null); }
    this.saveState = { ...this.saveState, [aid]: 'dirty' };
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        // flush settles the submitted caller even when invoked by navigation.
        void this.flushAttachmentContent(aid).catch(() => {});
      }, CONTENT_SAVE_DEBOUNCE_MS);
      const pending = { data, timer, context, resolve, reject };
      this.pendingContent.set(aid, pending);
      this.contentDrafts.set(aid, pending);
    });
  }

  /** Send the pending payload for `aid` now (no-op when nothing is pending). */
  async flushAttachmentContent(aid: string): Promise<ProductAttachment | null> {
    const pending = this.pendingContent.get(aid);
    if (!pending) return this.inflight.get(aid) ?? null;
    clearTimeout(pending.timer);
    this.pendingContent.delete(aid);
    const prior = this.inflight.get(aid) ?? Promise.resolve(null);
    const run = prior.then(async () => {
      if (pending.context !== this.contentContext) return null;
      this.saveState = { ...this.saveState, [aid]: 'saving' };
      try {
        const body: SaveAttachmentContentReq = {
          data_b64: await toBase64Async(pending.data),
          base_updated_at: this.contentBase.get(aid) ?? null,
        };
        const att = await api.put<ProductAttachment>(
          `/product/attachments/${encodeURIComponent(aid)}/content`, body,
        );
        if (pending.context !== this.contentContext) return null;
        this.contentBase.set(aid, att.updated_at);
        const stillDirty = this.contentDrafts.get(aid) !== pending;
        if (!stillDirty) this.contentDrafts.delete(aid);
        this.saveState = { ...this.saveState, [aid]: stillDirty ? 'dirty' : 'saved' };
        this.savedAt = { ...this.savedAt, [aid]: Date.now() };
        return att;
      } catch (e) {
        if (pending.context !== this.contentContext) return null;
        // An older failure must never replace a newer queued draft. Retain
        // each latest snapshot across switches; Retry explicitly resubmits it.
        if (this.contentDrafts.get(aid) === pending) {
          const conflict = e instanceof ApiError && e.status === 409;
          this.saveState = { ...this.saveState, [aid]: conflict ? 'conflict' : 'error' };
        }
        throw e;
      }
    });
    const settled = run.catch(() => null);
    this.inflight.set(aid, settled);
    try {
      const result = await run;
      pending.resolve?.(result);
      return result;
    } catch (e) {
      pending.reject?.(e);
      throw e;
    } finally {
      if (this.inflight.get(aid) === settled) this.inflight.delete(aid);
    }
  }

  /** True while an artifact has unsent, in-flight, FAILED or CONFLICTED edits —
   *  a save that didn't land is still the user's work and must never be
   *  clobbered silently by the next live update. */
  hasUnsavedContent(aid: string): boolean {
    const st = this.saveState[aid];
    return this.pendingContent.has(aid) || st === 'dirty' || st === 'saving' || st === 'error' || st === 'conflict';
  }

  /** "Keep mine" after a 409: adopt the server's current `updated_at` as the base
   *  and re-send the local payload (the user explicitly chose to overwrite). */
  async overwriteAttachmentContent(aid: string, data: string | Uint8Array, serverUpdatedAt: string): Promise<ProductAttachment | null> {
    this.contentBase.set(aid, serverUpdatedAt);
    const prev = this.pendingContent.get(aid);
    if (prev) { clearTimeout(prev.timer); prev.resolve?.(null); }
    const pending = { data, timer: setTimeout(() => {}, 0), context: this.contentContext };
    this.pendingContent.set(aid, pending);
    this.contentDrafts.set(aid, pending);
    return this.flushAttachmentContent(aid);
  }

  /** Drop a pending (unsent) edit — used when the user accepts a live replace. */
  discardPendingContent(aid: string): void {
    const pending = this.pendingContent.get(aid);
    if (pending) { clearTimeout(pending.timer); pending.resolve?.(null); }
    this.pendingContent.delete(aid);
    this.contentDrafts.delete(aid);
    this.saveState = { ...this.saveState, [aid]: 'saved' };
  }

  markConflict(aid: string): void {
    this.saveState = { ...this.saveState, [aid]: 'conflict' };
  }

  /** Fetch an attachment's bytes as text (the arena's initial load). */
  async attachmentText(aid: string, restoreDraft = false): Promise<string> {
    const draft = this.contentDrafts.get(aid);
    if (restoreDraft && draft?.context === this.contentContext) return typeof draft.data === 'string' ? draft.data : new TextDecoder().decode(draft.data);
    return authedText(`/product/attachments/${encodeURIComponent(aid)}`);
  }

  // ── Design artifacts — authed blob URLs (B → C hand-off: `resolveAttachment`) ─
  // A `gltf` scene object references an `attachment_id`, never a URL; the 3D
  // viewport resolves it through here. Cached per attachment so a scene with N
  // references to one model fetches it once; revoked on story change.
  private blobCache = new Map<string, Promise<string>>();

  attachmentBlobUrl(aid: string): Promise<string> {
    let p = this.blobCache.get(aid);
    if (!p) {
      p = authedBlobUrl(`/product/attachments/${encodeURIComponent(aid)}`).catch((e) => {
        this.blobCache.delete(aid);
        throw e;
      });
      this.blobCache.set(aid, p);
    }
    return p;
  }

  /** Forget one cached URL (after a content PUT / live update replaced the bytes). */
  invalidateBlobUrl(aid: string): void {
    const p = this.blobCache.get(aid);
    this.blobCache.delete(aid);
    void p?.then((u) => URL.revokeObjectURL(u)).catch(() => {});
  }

  private revokeBlobCache(): void {
    for (const p of this.blobCache.values()) void p.then((u) => URL.revokeObjectURL(u)).catch(() => {});
    this.blobCache.clear();
  }

  /** Leaving the Design module / switching workspace: revoke every cached blob
   *  URL and drop editor bases (pending timers are flushed by the arena first). */
  teardown(): void {
    this.clearSelectionData();
    this.selectedId = null;
    this.revokeBlobCache();
    for (const aid of this.contentBase.keys()) {
      if (!this.hasUnsavedContent(aid)) this.contentBase.delete(aid);
    }
  }

  // ── Blender bridge (design §4.4; optional, detected) ───────────────────────

  async blenderStatus(): Promise<BlenderStatus> {
    return api.get<BlenderStatus>(`/product/design/blender`);
  }

  /** Start a headless render/export of a scene3d attachment → job id (202).
   *  `sid` is the attachment's OWN story (an epic's arena edits children's rows). */
  async blenderRender(sid: string, aid: string): Promise<{ id: string }> {
    return api.post<{ id: string }>(
      `/product/stories/${encodeURIComponent(sid)}/design/${encodeURIComponent(aid)}/blender-render`,
    );
  }

  async blenderJob(jobId: string): Promise<BlenderJob> {
    return api.get<BlenderJob>(`/product/design/jobs/${encodeURIComponent(jobId)}`);
  }

  /** The server-generated Blender script for a scene3d attachment (a download). */
  async blenderScript(sid: string, aid: string): Promise<string> {
    return authedText(
      `/product/stories/${encodeURIComponent(sid)}/design/${encodeURIComponent(aid)}/blender-script`,
    );
  }

  async deleteAttachment(aid: string): Promise<void> {
    await api.del(`/product/attachments/${aid}`);
  }

  async patchAttachment(
    aid: string,
    patch: { kind?: string; filename?: string },
  ): Promise<ProductAttachment> {
    return api.patch<ProductAttachment>(`/product/attachments/${aid}`, patch);
  }

  // ── Refinement threads ─────────────────────────────────────────────────────

  async listRefinementThreads(): Promise<RefinementThread[]> {
    const id = this.storyId();
    return api.get<RefinementThread[]>(`/product/stories/${id}/refinement-threads`);
  }

  async createRefinementThread(req: CreateThreadReq = {}): Promise<RefinementThread> {
    const id = this.storyId();
    return api.post<RefinementThread>(`/product/stories/${id}/refinement-threads`, req);
  }

  async getRefinementThread(tid: string): Promise<RefinementThreadDetail> {
    return api.get<RefinementThreadDetail>(`/product/refinement-threads/${tid}`);
  }

  async sendRefinementMessage(
    tid: string,
    body: string,
    provider?: string,
    model?: string,
    turnId?: string,
  ): Promise<RefineTurnResp> {
    return api.post<RefineTurnResp>(`/product/refinement-threads/${tid}/messages`, {
      body,
      provider: provider || undefined,
      model: model || undefined,
      turn_id: turnId || undefined,
    });
  }

  async stopRefinementTurn(tid: string, turnId: string): Promise<ProductStopTurnResp> {
    const req: ProductStopTurnReq = { turn_id: turnId };
    return api.post<ProductStopTurnResp>(`/product/refinement-threads/${tid}/stop`, req);
  }

  async archiveRefinementThread(tid: string): Promise<RefinementThread> {
    return api.post<RefinementThread>(`/product/refinement-threads/${tid}/archive`, {});
  }

  // ── Discovery chats (read-only history) ───────────────────────────────────
  // The live conversation is the story's Chat (refinement threads above);
  // older discovery chats are listed and read there, never written to.

  async listDiscoveryChats(): Promise<DiscoveryChat[]> {
    const id = this.storyId();
    return api.get<DiscoveryChat[]>(`/product/stories/${id}/discovery-chats`);
  }

  async getDiscoveryChat(cid: string): Promise<DiscoveryChatDetail> {
    return api.get<DiscoveryChatDetail>(`/product/discovery-chats/${cid}`);
  }

  // ── Mockup Annotations ─────────────────────────────────────────────────────

  async listAnnotations(aid: string): Promise<MockupAnnotation[]> {
    return api.get<MockupAnnotation[]>(`/product/attachments/${aid}/annotations`);
  }

  async addAnnotation(
    aid: string,
    a: { x_pct: number; y_pct: number; body: string },
  ): Promise<MockupAnnotation> {
    return api.post<MockupAnnotation>(`/product/attachments/${aid}/annotations`, a);
  }

  async patchAnnotation(
    id: string,
    patch: { body?: string; resolved?: boolean },
  ): Promise<MockupAnnotation> {
    return api.patch<MockupAnnotation>(`/product/annotations/${id}`, patch);
  }

  async deleteAnnotation(id: string): Promise<void> {
    await api.del(`/product/annotations/${id}`);
  }

  // ── Test cases ─────────────────────────────────────────────────────────────

  async generateTests(req: GenerateTestsReq): Promise<void> {
    const current = this.owner();
    const { wsId, id } = this.storyScope();
    await api.post(`/workspaces/${wsId}/product/stories/${id}/testcases/generate`, req);
    if (current()) await this.loadTestcases();
  }

  async loadTestcases(quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadTestcases'))) return;
    const id = this.storyId();
    const current = this.owner('loadTestcases', false);
    const done = quiet ? null : this.hold('loadTestcases');
    if (!quiet) this.loadingTestcases = true;
    try {
      const rows = await api.get<ProductTestcaseRunDetail[]>(
        `/product/stories/${id}/testcases`,
      );
      if (current()) this.testcaseRuns = keepSame(this.testcaseRuns, rows);
    } finally {
      if (current()) this.loadingTestcases = false;
      done?.();
    }
  }

  async updateTestcase(tid: string, req: UpdateTestcaseReq): Promise<void> {
    const current = this.owner();
    await api.patch(`/product/testcases/${tid}`, req);
    if (current()) await this.loadTestcases();
  }

  async bulkApproveTestcases(rid: string, ids: string[]): Promise<{ approved: number }> {
    const current = this.owner();
    const result = await api.post<{ approved: number }>(
      `/product/testcase-runs/${rid}/testcases/bulk-approve`,
      { ids },
    );
    if (current()) await this.loadTestcases();
    return result;
  }

  async reorderTestcases(rid: string, orderedIds: string[]): Promise<void> {
    const current = this.owner();
    await api.post(`/product/testcase-runs/${rid}/testcases/reorder`, {
      ordered_ids: orderedIds,
    });
    if (current()) await this.loadTestcases();
  }

  async approveRun(rid: string): Promise<void> {
    const current = this.owner();
    await api.post(`/product/testcase-runs/${rid}/approve`);
    if (current()) await this.loadTestcases();
  }

  async publishTests(rid: string, req: PublishTestsReq): Promise<void> {
    const current = this.owner();
    await api.post(`/product/testcase-runs/${rid}/publish`, req);
    if (current()) await this.loadTestcases();
  }

  // ── Inject ─────────────────────────────────────────────────────────────────

  async loadInject(): Promise<InjectBundle> {
    const id = this.storyId();
    return api.get<InjectBundle>(`/product/stories/${id}/inject`);
  }

  async injectSession(req: InjectSessionReq): Promise<Session> {
    const { wsId, id } = this.storyScope();
    return api.post<Session>(`/workspaces/${wsId}/product/stories/${id}/inject-session`, req);
  }

  // ── Learnings ──────────────────────────────────────────────────────────────

  async loadLearnings(activeOnly?: boolean, quiet = false): Promise<void> {
    if (quiet && !(await this.turn('loadLearnings', true))) return;
    const wsId = this.wsId();
    const current = this.owner('loadLearnings', true);
    const before = untrack(() => this.learnings);
    const done = quiet ? null : this.hold('loadLearnings');
    if (!quiet) this.loadingLearnings = true;
    try {
      const qs = activeOnly ? '?active=true' : '';
      const rows = await api.get<ProductLearning[]>(
        `/workspaces/${wsId}/product/learnings${qs}`,
      );
      if (current()) this.learnings = keepSame(this.learnings, mergeRead(before, this.learnings, rows, true));
    } finally {
      if (current()) this.loadingLearnings = false;
      done?.();
    }
  }

  async addLearning(req: NewLearningReq): Promise<ProductLearning> {
    const sameWorkspace = this.owner(undefined, true);
    const wsId = this.wsId();
    const l = await api.post<ProductLearning>(`/workspaces/${wsId}/product/learnings`, req);
    if (sameWorkspace()) this.learnings = [l, ...this.learnings.filter((row) => row.id !== l.id)];
    return l;
  }

  async updateLearning(lid: string, req: UpdateLearningReq): Promise<ProductLearning> {
    const sameWorkspace = this.owner(undefined, true);
    const l = await api.patch<ProductLearning>(`/product/learnings/${lid}`, req);
    if (sameWorkspace()) this.learnings = this.learnings.map((x) => (x.id === lid ? l : x));
    return l;
  }

  async deleteLearning(lid: string): Promise<void> {
    const sameWorkspace = this.owner(undefined, true);
    await api.del(`/product/learnings/${lid}`);
    if (sameWorkspace()) this.learnings = this.learnings.filter((l) => l.id !== lid);
  }

  async acceptLearning(lid: string): Promise<ProductLearning> {
    const sameWorkspace = this.owner(undefined, true);
    const l = await api.post<ProductLearning>(`/product/learnings/${lid}/accept`);
    if (sameWorkspace()) this.learnings = this.learnings.map((x) => (x.id === lid ? l : x));
    return l;
  }

  // ── WS event integration ───────────────────────────────────────────────────
  // Registered callbacks that the AnalysisTab/RewriteTab/PlanTab/TestCasesTab
  // subscribe to so they can refresh on `product_changed` without waiting for
  // the next 3-second poll tick.
  private sectionListeners: Map<string, Set<(status: string) => void>> = new Map();

  onSectionChange(section: string, cb: (status: string) => void): () => void {
    if (!this.sectionListeners.has(section)) {
      this.sectionListeners.set(section, new Set());
    }
    this.sectionListeners.get(section)!.add(cb);
    return () => {
      this.sectionListeners.get(section)?.delete(cb);
    };
  }

  // `plan_run` subscribers (the Plan tab tiles the live planning sessions).
  private planRunListeners: Set<(sessionIds: string[], interactive: boolean) => void> =
    new Set();

  onPlanRun(cb: (sessionIds: string[], interactive: boolean) => void): () => void {
    this.planRunListeners.add(cb);
    return () => {
      this.planRunListeners.delete(cb);
    };
  }

  /** Dispatch a `plan_run` WS event (only for the selected story). Returns true
   *  when handled (always — the event is product-owned), like {@link applyEvent}. */
  applyPlanRun(ev: import('../api/types').OttoEvent): boolean {
    if (ev.type !== 'plan_run') return false;
    if (ev.story_id !== this.selectedId) return true;
    for (const cb of this.planRunListeners) cb(ev.session_ids, ev.interactive);
    return true;
  }

  applyEvent(ev: import('../api/types').OttoEvent): boolean {
    if (ev.type !== 'product_changed') return false;
    // Only fire if the event is for the currently-selected story.
    if (ev.story_id !== this.selectedId) return true;
    const listeners = this.sectionListeners.get(ev.section);
    if (listeners) {
      for (const cb of listeners) cb(ev.status);
    }
    return true;
  }

  // ── Error helper (convenience for callers) ─────────────────────────────────
  /** The human cause for a failed product call (the shared `loadErrorText`:
   *  never a raw "Load failed"; a Problem's own message is kept). */
  errMsg = loadErrorText;
}

export const product = new ProductStore();
// Routed by `peek()` in lib/events.svelte.ts (perf H1): let it see this store
// however it was first imported.
announceModule('product', product);

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => product.resetContentContext());
}
