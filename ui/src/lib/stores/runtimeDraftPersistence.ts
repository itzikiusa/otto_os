import type { RuntimeDraftContent, RuntimeDraftRecord } from '../api/types';
import { safeJsonClone, safeJsonParseResult } from '../safeJson.ts';

interface ComposerContent {
  text: string;
  images: RuntimeDraftContent['images'];
  context: RuntimeDraftContent['context'];
  model: RuntimeDraftContent['model'];
  effort: RuntimeDraftContent['effort'];
  pickedMode: RuntimeDraftContent['access_mode'];
  plan?: boolean;
  freshContext: boolean;
  provider?: string | null;
  accountId?: string | null;
}

/** Accessors retain Svelte tracking while exposing the wire format to the writer. */
export function composerContent(d: ComposerContent): RuntimeDraftContent {
  return {
    get text() { return d.text; }, set text(v) { d.text = v; },
    get images() { return d.images; }, set images(v) { d.images = v; },
    get model() { return d.model; }, set model(v) { d.model = v; },
    get model_default() { return d.model === null; },
    set model_default(v) {
      if (v === true) d.model = null;
      else if (v === false && d.model === null) d.model = undefined;
    },
    get effort() { return d.effort; }, set effort(v) { d.effort = v; },
    get access_mode() { return d.pickedMode; }, set access_mode(v) { d.pickedMode = v; },
    get plan() { return !!d.plan; }, set plan(v) { d.plan = !!v; },
    get fresh_context() { return d.freshContext; }, set fresh_context(v) { d.freshContext = v; },
    get provider() { return d.provider ?? null; }, set provider(v) { d.provider = v ?? null; },
    get account_id() { return d.accountId ?? null; }, set account_id(v) { d.accountId = v ?? null; },
    get context() { return d.context; }, set context(v) { d.context = v; },
  };
}
export function snapshotDraft(d: ComposerContent): RuntimeDraftContent {
  // The two arrays contain only flat records. Share immutable strings rather
  // than serializing and parsing a whole upload on the input event.
  return {
    ...composerContent(d),
    images: d.images.map(image => ({ ...image })),
    context: d.context.map(item => ({ ...item })),
  };
}

/** A retry replays the original request, including its access mode and the
 *  bytes of every attachment. Once the restored draft changes, the primary
 *  Send button is the only action that reflects what is now visible. */
export function canRetryDraft(d: ComposerContent, failed: {
  source: string;
  restored: string;
  sent: RuntimeDraftContent;
}): boolean {
  const { sent } = failed;
  if (d.model !== sent.model || d.pickedMode !== sent.access_mode || d.effort !== sent.effort ||
    d.freshContext !== sent.fresh_context || (d.provider ?? null) !== (sent.provider ?? null) ||
    (d.accountId ?? null) !== (sent.account_id ?? null)) return false;
  if (!!d.plan !== !!sent.plan && !(failed.source === 'history' && sent.plan)) return false;
  if (failed.source !== 'composer') return true;
  return d.text === failed.restored && d.images.length === sent.images.length && d.context.length === sent.context.length &&
    d.images.every((f, i) => {
      const prior = sent.images[i];
      return f.name === prior.name && f.mime === prior.mime && f.data_base64 === prior.data_base64;
    }) &&
    d.context.every((item, i) => {
      const prior = sent.context[i];
      return item.id === prior.id && item.kind === prior.kind && item.label === prior.label && item.text === prior.text;
    });
}

const acknowledged = new WeakSet<RuntimeDraftContent>();
/** Clear what `sent` carried from the composer, once per snapshot: a send
 *  acknowledges at submit and again when the daemon answers, and the second
 *  pass must not strip an identical image pasted while the request ran. */
export function acknowledgeComposer(d: ComposerContent, sent: RuntimeDraftContent): void {
  if (acknowledged.has(sent)) return;
  acknowledged.add(sent);
  acknowledgeDraft(composerContent(d), sent);
}

export function emptyDraft(): RuntimeDraftContent {
  return {
    text: '',
    images: [],
    model: undefined,
    model_default: false,
    effort: null,
    access_mode: null,
    plan: false,
    fresh_context: false,
    provider: null,
    account_id: null,
    context: [],
  };
}
function normalizeRemoteDraftModel(draft: RuntimeDraftContent): string | null | undefined {
  if (typeof draft.model === 'string' && draft.model !== '') return draft.model;
  if (draft.model_default === true) return null;
  return undefined;
}
function isEmptyDraftContent(d: RuntimeDraftContent | null | undefined): boolean {
  return (
    !d ||
    (!d.text &&
      d.images.length === 0 &&
      d.context.length === 0 &&
      !d.plan &&
      !d.fresh_context &&
      !d.provider &&
      d.account_id == null &&
      !d.model &&
      !d.model_default &&
      d.effort == null &&
      !d.access_mode)
  );
}
const DRAFT_KEYS: readonly (keyof RuntimeDraftContent)[] = [
  'text',
  'images',
  'model',
  'effort',
  'access_mode',
  'plan',
  'fresh_context',
  'provider',
  'account_id',
  'context',
];
const copy = <T>(v: T): T => {
  if (v === undefined) return undefined as T;
  const cloned = safeJsonClone(v);
  if (v && typeof v === 'object' && 'model' in (v as Record<string, unknown>) && (v as Record<string, unknown>).model === undefined) {
    (cloned as Record<string, unknown>).model = undefined;
  }
  return cloned;
};
const equal = (a: unknown, b: unknown): boolean =>
  a === b || (a !== undefined && b !== undefined && JSON.stringify(a) === JSON.stringify(b));

/** Only acknowledged content is removed; edits made during the request survive. */
export function acknowledgeDraft(current: RuntimeDraftContent, sent: RuntimeDraftContent): void {
  if (current.text === sent.text) current.text = '';
  if (sent.images.length > 0 && current.images.length > 0) {
    const imgKey = (s: { name: string; mime: string; data_base64: string }) =>
      `${s.name.length}:${s.name}|${s.mime.length}:${s.mime}|${s.data_base64}`;
    const counts = new Map<string, number>();
    for (const s of sent.images) {
      const k = imgKey(s);
      counts.set(k, (counts.get(k) ?? 0) + 1);
    }
    current.images = current.images.filter(image => {
      const k = imgKey(image);
      const n = counts.get(k) ?? 0;
      if (n <= 0) return true;
      counts.set(k, n - 1);
      return false;
    });
  }
  if (sent.context.length > 0 && current.context.length > 0) {
    const sentContextKeys = new Set(sent.context.map(s => JSON.stringify(s)));
    current.context = current.context.filter(x => !sentContextKeys.has(JSON.stringify(x)));
  }
  if (current.fresh_context === sent.fresh_context) current.fresh_context = false;
  if (sent.provider && current.provider === sent.provider) current.provider = null;
  if (sent.account_id != null && current.account_id === sent.account_id) current.account_id = null;
}
/** The daemon refuses a stored draft over 24 MiB of JSON (otto-state
 *  agent_runtime/drafts.rs) and its route body over 24 MiB (otto-agent-protocol
 *  http.rs): a bigger one is never sent. */
export const MAX_DRAFT_JSON_BYTES = 24 * 1024 * 1024;
const TOO_LARGE = 'Draft too large to save (24 MB limit). Remove an attachment.';

let utf8Encoder: TextEncoder | null = null;

/** The transport wraps the draft in { revision, draft } and sends UTF-8.
 *  Base64 is ASCII, so avoid allocating a second upload-sized buffer. */
function requestBytes(json: string, revision: number): number {
  const envelope = JSON.stringify({ revision, draft: null }).length - 'null'.length;
  if (!/[^\x00-\x7f]/.test(json)) return envelope + json.length;
  return envelope + (utf8Encoder ??= new TextEncoder()).encode(json).byteLength;
}

/** A save the daemon refused for its content (413 size, 400 invalid): the
 *  person-facing reason, or null for a failure worth retrying. */
export function refusedSaveText(e: unknown): string | null {
  const status = (e as { status?: number } | null)?.status;
  if (status !== 413 && status !== 400) return null;
  const msg = e instanceof Error ? e.message.trim() : '';
  // axum's own body-limit rejection has no useful words for a person.
  if (status === 413 && (!msg || /length limit|body/i.test(msg))) return TOO_LARGE;
  return msg || 'The daemon refused this draft.';
}

export interface DraftTransport {
  load(): Promise<RuntimeDraftRecord>;
  save(draft: RuntimeDraftContent, revision: number): Promise<RuntimeDraftRecord>;
}
export type DraftSaveStatus = 'loading' | 'saving' | 'saved' | 'error';

/** One serialized writer per draft. The ownership predicate fences account changes. */
export class DraftPersistence {
  private revision = 0;
  private loaded = false;
  private loading: Promise<void> | null = null;
  private retrying: Promise<void> | null = null;
  private syncing: Promise<void> | null = null;
  private writing: Promise<void> | null = null;
  private inSaveCall = false;
  private saved = '';
  /** Older daemons echo the draft without Plan. Keep local mode until
   *  explicitly cleared, while still saving subsequent text edits. */
  private planNotSaved = false;
  private conflicted = false;
  /** Length of a draft the daemon refused (or that is over the limit): no
   *  automatic save again until the draft changes (400) or shrinks (413). */
  private refused: { json: number; shrinkOnly: boolean; at: string; msg: string } | null = null;
  private baseline: RuntimeDraftContent;
  private current: RuntimeDraftContent;
  private transport: DraftTransport;
  private owns: () => boolean;
  private status: (status: DraftSaveStatus, message?: string) => void;
  constructor(current: RuntimeDraftContent, transport: DraftTransport, owns: () => boolean,
    status: (status: DraftSaveStatus, message?: string) => void = () => {}) {
    this.baseline = copy(current);
    this.current = current; this.transport = transport; this.owns = owns; this.status = status;
  }
  load(): Promise<void> {
    if (this.loading) return this.loading;
    const before = this.baseline;
    this.status('loading');
    this.loading = this.transport.load().then(record => {
      if (!this.owns()) return;
      this.revision = record.revision;
      // A save started during recovery waits for this GET. Marking the merged
      // draft clean would skip its PUT and let the next sync erase local edits.
      const edited = DRAFT_KEYS.some(key => !equal(this.current[key], before[key])) ||
        this.current.model_default !== before.model_default;
      if (record.draft) {
        const addedContext = this.current.context;
        const addedImages = this.current.images;
        const remoteModel = normalizeRemoteDraftModel(record.draft);
        for (const key of DRAFT_KEYS) {
          if (!equal(this.current[key], before[key])) continue;
          if (key === 'model') {
            if (!equal(this.current.model_default ?? (this.current.model === null), before.model_default ?? (before.model === null))) {
              continue;
            }
            this.current.model = remoteModel;
            this.current.model_default = remoteModel === null;
            continue;
          }
          Object.assign(this.current, { [key]: record.draft[key] });
        }
        if (!equal(addedContext, before.context)) {
          const addedCtxIds = new Set(addedContext.map(c => c.id));
          this.current.context = [...record.draft.context.filter(x => !addedCtxIds.has(x.id)), ...addedContext];
        }
        if (!equal(addedImages, before.images)) {
          const addedImgKeys = new Set(addedImages.map(c => JSON.stringify(c)));
          this.current.images = [...record.draft.images.filter(x => !addedImgKeys.has(JSON.stringify(x))), ...addedImages];
        }
      }
      this.loaded = true;
      this.saved = edited ? '' : JSON.stringify(this.current);
      this.status(edited ? 'saving' : 'saved');
    }).catch(e => { if (this.owns()) this.status('error', String(e)); }).finally(() => { this.loading = null; });
    return this.loading;
  }
  /** Refresh `revision` on an idle, clean composer so another surface sending/clearing
   *  the draft never causes a spurious `409` on the next keystroke or image paste. */
  syncIfClean(): Promise<void> {
    if (
      !this.owns() ||
      this.planNotSaved ||
      !this.loaded ||
      this.loading ||
      this.inSaveCall ||
      this.conflicted ||
      JSON.stringify(this.current) !== this.saved
    ) {
      return Promise.resolve();
    }
    if (this.syncing) return this.syncing;
    this.syncing = this.transport
      .load()
      .then(record => {
        if (!this.owns() || this.inSaveCall || this.conflicted || record.revision < this.revision) return;
        const remoteDraft = record.draft ?? emptyDraft();
        const remoteJson = JSON.stringify(remoteDraft);
        if (JSON.stringify(this.current) === this.saved) {
          this.revision = record.revision;
          const remoteModel = normalizeRemoteDraftModel(remoteDraft);
          for (const key of DRAFT_KEYS) {
            if (key === 'model') {
              this.current.model = remoteModel;
              this.current.model_default = remoteModel === null;
              continue;
            }
            Object.assign(this.current, { [key]: copy(remoteDraft[key]) });
          }
          this.saved = JSON.stringify(this.current);
          this.status('saved');
        } else if (isEmptyDraftContent(record.draft)) {
          this.revision = record.revision;
          this.saved = remoteJson;
        }
      })
      .catch(() => {
        /* background sync: keep the clean composer undisturbed */
      })
      .finally(() => {
        this.syncing = null;
      });
    return this.syncing;
  }
  save(): Promise<void> {
    if (!this.owns() || this.conflicted) return Promise.resolve();
    if (this.writing) return this.writing;
    this.writing = this.drain().finally(() => { this.writing = null; });
    return this.writing;
  }
  get needsConflictRetry(): boolean { return this.conflicted; }
  get pendingPlan(): boolean { return this.planNotSaved && !!this.current.plan; }
  /** Recheck the wire content too. A synchronous edit can precede its
   *  save-status effect, or revert to the old value during a PUT. */
  canEvict(): boolean {
    return this.loaded && !this.inSaveCall && !this.conflicted && !this.planNotSaved && JSON.stringify(this.current) === this.saved;
  }
  private async drain(): Promise<void> {
    if (this.syncing) await this.syncing;
    if (!this.loaded) await this.load();
    if (!this.loaded || !this.owns()) return;
    while (this.owns()) {
      const currentJson = JSON.stringify(this.current);
      if (currentJson === this.saved) break;
      const r = this.refused;
      const bytes = requestBytes(currentJson, this.revision);
      if (r && (r.shrinkOnly ? bytes >= r.json : currentJson === r.at)) {
        this.status('error', r.msg);
        return;
      }
      this.refused = null;
      if (bytes > MAX_DRAFT_JSON_BYTES) {
        this.refused = { json: bytes, shrinkOnly: true, at: '', msg: TOO_LARGE };
        this.status('error', TOO_LARGE);
        return;
      }
      const parsedSnapshot = safeJsonParseResult<RuntimeDraftContent>(currentJson);
      if (!parsedSnapshot.ok) {
        this.status('error', 'Couldn’t serialize draft cleanly. Retry to keep your changes.');
        return;
      }
      const snapshot = parsedSnapshot.value;
      const requestedPlan = !!snapshot.plan;
      if (!this.pendingPlan) this.status('saving');
      this.inSaveCall = true;
      try {
        const record = await this.transport.save(snapshot, this.revision);
        if (!this.owns()) return;
        // A stale acknowledgement cannot mark the local text clean. Doing
        // so would let an empty background GET replace an unsaved prompt.
        if (!Number.isSafeInteger(record.revision) || record.revision <= this.revision) {
          this.status('error', 'Draft save was not confirmed. Retry to keep your changes.');
          return;
        }
        this.revision = record.revision;
        this.planNotSaved = requestedPlan && !record.draft?.plan;
        this.saved = currentJson;
      } catch (e) {
        if (!this.owns()) return;
        const refusal = refusedSaveText(e);
        if (refusal) {
          const tooLarge = (e as { status?: number }).status === 413;
          this.refused = { json: bytes, shrinkOnly: tooLarge, at: tooLarge ? '' : currentJson, msg: refusal };
          this.status('error', refusal);
          return;
        }
        this.conflicted = (e as { status?: number }).status === 409;
        this.status('error', this.conflicted ? 'This draft changed in another window. Retry to save this version.' : 'Retry when connected.');
        return;
      } finally {
        this.inSaveCall = false;
      }
    }
    if (!this.owns()) return;
    if (this.planNotSaved) this.status('error', 'This server did not save Plan mode. Update Otto before reloading this thread.');
    else this.status('saved');
  }
  /** Explicit Retry keeps local work, refreshing only the revision after a conflict. */
  retry(): Promise<void> {
    // Two views may both retry while the conflict GET is pending. Only one
    // refresh can own the revision used by the next PUT.
    return this.retrying ??= this.retryOnce().finally(() => { this.retrying = null; });
  }
  private async retryOnce(): Promise<void> {
    if (!this.owns()) return;
    this.refused = null;
    if (this.planNotSaved) {
      this.saved = '';
      this.planNotSaved = false;
    }
    if (this.conflicted) {
      this.status('saving');
      try {
        const record = await this.transport.load();
        if (!this.owns()) return;
        this.revision = record.revision; this.conflicted = false;
        this.saved = JSON.stringify(record.draft ?? emptyDraft());
      } catch { if (this.owns()) this.status('error', 'Retry when connected.'); return; }
    }
    await this.save();
  }
}
