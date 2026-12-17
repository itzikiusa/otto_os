// Conversation-view state (docs/design/conversation-view.md §3/§5.2): one
// `Conversation` per session id, holding the folded transcript, paging ("Load
// earlier" via the opaque `before` cursor) and the live tail fed by
// `transcript_appended` deltas. Subagent bodies are fetched lazily (`?sub=`)
// and cached per parent. Also owns the persisted global "Show system" toggle.
// (The per-session Terminal · Chat view it used to persist was removed in
// favour of Threads — `sweepRetiredViewKeys` drops the stale choices.)
import { api } from '../api/client';
import { loadErrorText } from '../loadError';
import { winKey } from '../win';
import { TranscriptLifecycle } from './transcriptLifecycle';
import { TURN_CAP, TURN_KEEP, estimateTurnBytes, trimTurnHead } from './transcriptTrim';

export { TURN_CAP, TURN_KEEP, trimTurnHead };
import type { Transcript, TranscriptTouchQuery, Turn, Artifact, OttoEvent } from '../api/types';

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/** Where a conversation is read from: a live or archived Otto session. */
export type TranscriptSource = { sessionId: string };

export interface TranscriptPage {
  /** Opaque cursor (exclusive) — page earlier than this turn. */
  before?: string;
  /** Turn count per page. */
  limit?: number;
  /** Subagent id → reads `subagents/agent-<id>.jsonl` instead of the parent. */
  sub?: string;
}

/** Stable identity of a source — the store keys its per-conversation state by it. */
export function sourceKey(src: TranscriptSource): string {
  return `s:${src.sessionId}`;
}

function qs(page: TranscriptPage): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries({ before: page.before, sub: page.sub })) {
    if (v !== undefined && v !== '') p.set(k, v);
  }
  if (page.limit !== undefined) p.set('limit', String(page.limit));
  const s = p.toString();
  return s ? `?${s}` : '';
}

export function fetchTranscript(src: TranscriptSource, page: TranscriptPage = {}, signal?: AbortSignal): Promise<Transcript> {
  return api.get<Transcript>(`/sessions/${encodeURIComponent(src.sessionId)}/transcript${qs(page)}`, signal);
}

/** How long a released conversation stays current without a re-read. The
 *  view touches the server tail every 60 s and the tail stops 2 min after the
 *  last touch, so deltas are guaranteed for at least 60 s after a release. */
export const WARM_MS = 45_000;
/** First page size — the app-style "last N turns, then Load earlier". */
export const PAGE_TURNS = 60;
/** A WS delta above this is not trusted to be complete — re-fetch the tail
 *  (the daemon's `DELTA_MAX`: a turn over 64 KB even trimmed still ships). */
const DELTA_CAP_BYTES = 512 * 1024;
/** One lazily fetched subagent body (`?sub=<agent_id>`). */
export interface SubagentBody {
  turns: Turn[];
  loading: boolean;
  error: string | null;
  has_earlier: boolean;
  has_later: boolean;
  cursor: string;
  retryable: boolean;
}

// ---------------------------------------------------------------------------
// Per-source conversation
// ---------------------------------------------------------------------------

// Shared by every mounted parent in this window, not just one conversation.
const CHILD_BODY_COUNT = 8;
const CHILD_BODY_BYTES = 32 * 1024 * 1024;
const CHILD_PAGE_BYTES = 8 * 1024 * 1024;
const childBodyCharges = new Map<symbol, number>();
interface ChildReader {
  refs: number;
  key: symbol;
  controller: AbortController | null;
  pages: (string | undefined)[];
  index: number;
  retry: {before: string | undefined; index: number} | null;
}

export class Conversation {
  readonly src: TranscriptSource;
  /** Raw like `turns`: always replaced whole, never mutated. A deep proxy
   *  wrapped the page's turns and every `subagents` entry on first read (a
   *  big session's tree is 280+ entries, searched by each SubagentCard). */
  transcript: Transcript | null = $state.raw(null);
  /** Raw: turns are replaced (never mutated), and identity is what lets the
   *  view reuse render items and the search cache for unchanged turns. */
  turns: Turn[] = $state.raw([]);
  /** Turns dropped off the head by the TURN_CAP trim so far (the view shifts
   *  a pinned window by the difference). */
  headDropped = $state(0);
  loading = $state(false);
  loadingEarlier = $state(false);
  error: string | null = $state(null);
  /** Bumped when turns are appended by the live tail (auto-follow / "↓ new"). */
  tailTick = $state(0);
  /** Artifacts pushed by `artifact_added` since the load (chips at the tail). */
  liveArtifacts: Artifact[] = $state.raw([]);
  /** The in-progress response read off the terminal screen (`transcript_live`);
   *  "" when nothing is streaming. Rendered as a draft under the last turn. */
  liveDraft = $state('');
  /** Unsent text in the terminal's input box (`transcript_live.input`). */
  liveInput = $state('');
  /** The CLI's status rows under the input box (`transcript_live.status`). */
  liveStatus = $state('');
  /** Git branch of the session cwd (`transcript_live.branch`). */
  liveBranch: string | null = $state(null);
  /** Lazy subagent bodies keyed by agent id (`?sub=`). Raw and replaced
   *  whole on every change (`setSub`), so a body's turns are never proxied. */
  subagents: Record<string, SubagentBody> = $state.raw({});
  private setSub(agentId: string, body: SubagentBody): void {
    this.subagents = { ...this.subagents, [agentId]: body };
  }
  private childReaders = new Map<string, ChildReader>();
  private inflight: AbortController | null = null;
  /** Index of the last record the client has folded (from the WS delta). */
  private tailCursor: string | null = null;
  /** Turn id → a `before` cursor that pages everything ahead of it (see
   *  `trimTurnHead`). Only ids still in `turns` are kept. */
  private headBounds = new Map<string, string>();
  /** Turn id → index in `turns` for O(1) lookups during delta merges. */
  private turnIndexById = new Map<string, number>();
  /** The reader paged history in on purpose — don't trim it back out. */
  private holdCap = false;

  private setTurns(next: Turn[]): void {
    this.turns = next;
    this.turnIndexById.clear();
    this.turnChargesById.clear();
    let total = 0;
    for (let i = 0; i < next.length; i++) {
      const t = next[i], c = estimateTurnBytes(t);
      this.turnIndexById.set(t.id, i);
      this.turnChargesById.set(t.id, c);
      total += c;
    }
    this.turnsBytes = total;
    this.parentBytes = Math.min(32 * 1024 * 1024 + 1, this.metaBytes + this.turnsBytes + this.artifactsBytes);
  }
  private turnChargesById = new Map<string, number>();
  private turnsBytes = 0;
  private metaBytes = 4096;
  private artifactsBytes = 0;
  private parentBytes = 4096;
  private syncParentBytes(): void { this.parentBytes = Math.min(32 * 1024 * 1024 + 1, this.metaBytes + this.turnsBytes + this.artifactsBytes); }
  get retainedBytes(): number {
    let total = this.parentBytes;
    for (const reader of this.childReaders.values()) total += childBodyCharges.get(reader.key) ?? 0;
    return total;
  }
  private setTranscriptMetaBytes(t: Transcript): void {
    this.metaBytes = 4096 + (Array.isArray(t.subagents) ? t.subagents.length * 256 : 0);
    this.syncParentBytes();
  }
  private chargeArtifact(a: Artifact): void {
    this.artifactsBytes += 128 + (a.label?.length ?? 0) * 2 + (a.path?.length ?? 0) * 2 + (a.url?.length ?? 0) * 2;
    this.syncParentBytes();
  }
  /** Released views stay current for a short while: `transcript_appended`
   *  frames are session-scoped (not view-scoped) and keep arriving while the
   *  server tail is armed, so a switch back within the window needs no tail
   *  re-read (see `TranscriptStore.acquireView`). */
  warmUntil = 0;
  /** Something this conversation could not apply happened while it was not
   *  on screen (an oversized/rewound delta, a socket gap, a hidden window). */
  missed = true;
  private invalidation = 0;
  markMissed(): void { this.missed = true; this.invalidation++; }
  /** Current without a re-read: loaded, error-free, nothing missed, and
   *  released less than {@link WARM_MS} ago. */
  warm(now = Date.now()): boolean {
    return !this.missed && now < this.warmUntil && this.transcript != null && !this.transcript.unavailable_reason && !this.error;
  }

  private readEpoch = 0;
  private reads = new AbortController();
  private isActive: () => boolean;
  private requestRead: () => void;

  constructor(src: TranscriptSource, isActive: () => boolean, requestRead: () => void) {
    this.src = src;
    this.isActive = isActive;
    this.requestRead = requestRead;
  }

  activate(): void {
    if (this.reads.signal.aborted) this.reads = new AbortController();
    // Visibility admission is restored after activate; defer until that same
    // synchronous store update completes, then refetch still-expanded cards.
    void Promise.resolve().then(() => {
      for (const [id, reader] of this.childReaders) if (reader.refs > 0) void this.loadSubagent(id);
    });
  }

  get key(): string { return sourceKey(this.src); }
  get sessionId(): string { return this.src.sessionId; }
  /** True when the server resolved no transcript (chat shows the empty state). */
  get unavailable(): string | null { return this.transcript?.unavailable_reason ?? null; }
  requestRefresh(): void { this.requestRead(); }
  /** Explicit retry; ordinary mounted/reconnect reads use the lease scheduler. */
  async load(): Promise<void> { await this.readTail(undefined, true); }

  private async readTail(signal?: AbortSignal, replace = false): Promise<boolean> {
    if (!this.isActive() || signal?.aborted) return false;
    this.inflight?.abort();
    const ac = new AbortController();
    const abort = () => ac.abort();
    signal?.addEventListener('abort', abort, {once: true});
    this.inflight = ac;
    const tick = this.tailTick, generation = this.invalidation;
    this.loading = this.transcript == null;
    this.error = null;
    try {
      const t = await fetchTranscript(this.src, {limit: PAGE_TURNS}, ac.signal);
      if (ac.signal.aborted || !this.isActive() || (this.transcript && generation !== this.invalidation)) return false;
      // A delta beat this page back. Keep its ordering and growing turn, then
      // read again through the scheduler to cover any gap before the delta.
      if (tick !== this.tailTick) { this.needRead(); return false; }
      this.setTranscriptMetaBytes(t);
      // Keep only history strictly before the page. A replaced file can
      // share turn ids while dropping the old tail entirely.
      const start = t.has_earlier && t.turns.length ? this.turnIndexById.get(t.turns[0].id) : undefined;
      if (replace || !this.transcript || this.transcript.unavailable_reason || !start) {
        this.setTurns(t.turns);
        this.transcript = {...t, turns: []};
        this.headBounds.clear();
        this.holdCap = false;
      } else {
        const ids = new Set(t.turns.map((turn) => turn.id));
        this.setTurns([...this.turns.slice(0, start).filter((turn) => !ids.has(turn.id)), ...t.turns]);
        for (const id of this.headBounds.keys()) if (!this.turnIndexById.has(id)) this.headBounds.delete(id);
        this.transcript = {...t, turns: [], cursor: this.transcript.cursor, has_earlier: this.transcript.has_earlier};
      }
      // A page's cursor is the exact first record of its oldest turn.
      if (t.turns.length) this.headBounds.set(t.turns[0].id, t.cursor);
      if (!this.holdCap) this.followLive();
      this.tailCursor = null;
      this.tailTick++;
      // Publish even a slow first page, but never mark a queued refresh clean.
      this.missed = generation !== this.invalidation;
      return true;
    } catch (e) {
      if (!ac.signal.aborted && this.isActive() && generation === this.invalidation) this.error = loadErrorText(e);
      return false;
    } finally {
      signal?.removeEventListener('abort', abort);
      if (this.inflight === ac) {this.inflight = null; this.loading = false;}
    }
  }

  /** Page one batch of earlier turns in front of the current list. */
  async loadEarlier(): Promise<void> {
    const t = this.transcript;
    if (!t || !t.has_earlier || this.loadingEarlier) return;
    if (!this.isActive()) return;
    const epoch = this.readEpoch;
    this.loadingEarlier = true;
    try {
      const page = await fetchTranscript(this.src, { before: t.cursor, limit: PAGE_TURNS }, this.reads.signal);
      if (epoch !== this.readEpoch || !this.isActive() || this.transcript?.cursor !== t.cursor) return;
      this.setTurns([...page.turns.filter((x) => !this.turnIndexById.has(x.id)), ...this.turns]);
      this.transcript = { ...this.transcript!, cursor: page.cursor, has_earlier: page.has_earlier };
      if (page.turns.length) this.headBounds.set(page.turns[0].id, page.cursor);
      this.holdCap = true;
    } catch (e) {
      if (epoch === this.readEpoch && this.isActive() && this.transcript?.cursor === t.cursor) this.error = loadErrorText(e);
    } finally {
      if (epoch === this.readEpoch) this.loadingEarlier = false;
    }
  }

  private applyTrimmedHead(prev: Turn[], trimmed: { turns: Turn[]; cursor: string; dropped: number }): void {
    for (let i = 0; i < trimmed.dropped; i++) {
      const id = prev[i].id;
      this.turnsBytes -= this.turnChargesById.get(id) ?? 0;
      this.turnChargesById.delete(id);
    }
    this.turnsBytes = Math.max(0, this.turnsBytes);
    this.turns = trimmed.turns;
    this.turnIndexById.clear();
    for (let i = 0; i < trimmed.turns.length; i++) this.turnIndexById.set(trimmed.turns[i].id, i);
    this.syncParentBytes();
  }
  followLive(): void {
    this.holdCap = false;
    if (this.turns.length <= TURN_CAP && this.turnsBytes <= 8 * 1024 * 1024) return;
    const trimmed = trimTurnHead(this.turns, this.headBounds);
    if (trimmed && this.transcript) {
      this.applyTrimmedHead(this.turns, trimmed);
      this.transcript = {...this.transcript, turns: [], cursor: trimmed.cursor, has_earlier: true};
      this.headDropped += trimmed.dropped;
    }
  }
  private needRead(): void { this.markMissed(); if (this.isActive()) this.requestRead(); }

  /** Apply a `transcript_appended` delta. A turn whose id we already hold is
   *  REPLACED (the agent's response grew); new ids are appended. Frames the
   *  server could not fit in 512 KB (empty `turns` with a moved cursor), or a
   *  cursor that went backwards (file replaced), trigger a tail re-fetch. */
  applyDelta(cursor: string, turns: Turn[], rawBytes?: number): void {
    if (this.transcript == null || this.transcript.unavailable_reason) {
      // First signs of life for a session that had no transcript yet.
      this.needRead();
      return;
    }
    const moved = this.tailCursor == null || Number(cursor) > Number(this.tailCursor);
    const backwards = this.tailCursor != null && Number(cursor) < Number(this.tailCursor);
    if (backwards || (turns.length === 0 && moved) || (rawBytes !== undefined && rawBytes > DELTA_CAP_BYTES)) {
      this.needRead();
      return;
    }
    if (!moved && turns.length === 0) return;
    const prevCursor = this.tailCursor;
    this.tailCursor = cursor;
    let next = [...this.turns];
    let firstNew = true;
    for (const t of turns) {
      const i = this.turnIndexById.get(t.id), prev = this.turnChargesById.get(t.id) ?? 0, cur = estimateTurnBytes(t);
      this.turnChargesById.set(t.id, cur);
      this.turnsBytes += cur - prev;
      if (i !== undefined) next[i] = t;
      else {
        if (firstNew && prevCursor != null) this.headBounds.set(t.id, String(Number(prevCursor) + 1));
        firstNew = false;
        this.turnIndexById.set(t.id, next.length);
        next.push(t);
      }
    }
    const added = next.length - this.turns.length;
    this.syncParentBytes();
    let transcript = this.transcript;
    const cap = this.holdCap ? TURN_CAP * 3 : TURN_CAP, keep = this.holdCap ? TURN_CAP * 2 : TURN_KEEP;
    const byteCap = this.holdCap ? 16 * 1024 * 1024 : 8 * 1024 * 1024;
    const trimmed = next.length > cap || this.turnsBytes > byteCap ? trimTurnHead(next, this.headBounds, cap, keep) : null;
    if (trimmed) {
      transcript = { ...transcript, cursor: trimmed.cursor, has_earlier: true };
      this.headDropped += trimmed.dropped;
      this.applyTrimmedHead(next, trimmed);
    } else {
      this.turns = next;
    }
    if (added > 0) {
      transcript = { ...transcript, stats: { ...transcript.stats, turns: transcript.stats.turns + added } };
    }
    if (transcript !== this.transcript) this.transcript = transcript;
    this.tailTick += 1;
  }

  /** Apply a `transcript_live` frame (the screen draft + input + status). */
  applyLive(text: string, input = '', status = '', branch: string | null = null): void {
    // A hidden tab never paints; skip the churn (frames are state, not history).
    if (typeof document !== 'undefined' && document.hidden) return;
    if (text !== this.liveDraft) this.liveDraft = text;
    if (input !== this.liveInput) this.liveInput = input;
    if (status !== this.liveStatus) this.liveStatus = status;
    if (branch !== this.liveBranch) this.liveBranch = branch;
  }

  /** Keep the server-side tail armed while this conversation is on screen
   *  (it stops on its own a few minutes after the last touch). Passive by default;
   *  only an active-view mount opts into resume. Cheap: no fold. */
  async touch({view = true}: TranscriptTouchQuery = {}): Promise<void> {
    const sid = this.sessionId;
    if (!sid || !this.isActive()) return;
    try {
      await api.bg.post<void>(`/sessions/${encodeURIComponent(sid)}/transcript/touch?view=${view}`, {});
    } catch {
      /* 409 = no transcript yet (the view is retrying the GET); anything else is transient */
    }
  }

  /** Catch up after a gap (tab was hidden, socket reconnected): re-arm the
   *  tail and re-read the newest page so anything missed lands now. */
  async resync(signal?: AbortSignal): Promise<void> {
    if (await this.readTail(signal)) {
      if (!signal?.aborted && this.isActive()) await this.touch();
    }
  }

  addArtifact(a: Artifact): void {
    if (this.liveArtifacts.some((x) => x.id === a.id)) return;
    this.chargeArtifact(a);
    this.liveArtifacts = [...this.liveArtifacts, a];
  }

  /** Cards own bodies explicitly. The final collapse drops payload immediately;
   * only small page cursors survive, so reopening preserves the reading page. */
  acquireSubagent(agentId: string): () => void {
    let reader = this.childReaders.get(agentId);
    if (!reader) {
      reader = {refs: 0, key: Symbol(agentId), controller: null, pages: [undefined], index: 0, retry: null};
      this.childReaders.set(agentId, reader);
    }
    reader.refs++;
    let released = false;
    const owned = reader;
    return () => {
      if (released) return;
      released = true;
      if (--owned.refs === 0) this.releaseSubagentBody(agentId, owned);
    };
  }

  private releaseSubagentBody(agentId: string, reader: ChildReader): void {
    reader.controller?.abort();
    reader.controller = null;
    childBodyCharges.delete(reader.key);
    const {[agentId]: _released, ...remaining} = this.subagents;
    this.subagents = remaining;
  }

  async loadSubagent(agentId: string): Promise<void> {
    const reader = this.childReaders.get(agentId);
    if (!reader?.refs || !this.isActive() || this.subagents[agentId]?.loading) return;
    const body = this.subagents[agentId];
    if (body?.turns.length && !body.error) return;
    if (body?.error && !body.retryable) return;
    const target = reader.retry ?? {before: reader.pages[reader.index], index: reader.index};
    await this.readSubagentPage(agentId, reader, target.before, target.index);
  }

  async loadSubagentEarlier(agentId: string): Promise<void> {
    const reader = this.childReaders.get(agentId), body = this.subagents[agentId];
    if (!reader?.refs || !body?.has_earlier || body.loading || !this.isActive()) return;
    await this.readSubagentPage(agentId, reader, body.cursor, reader.index + 1);
  }

  async loadSubagentLater(agentId: string): Promise<void> {
    const reader = this.childReaders.get(agentId), body = this.subagents[agentId];
    if (!reader?.refs || !body?.has_later || body.loading || !this.isActive()) return;
    const index = reader.index - 1;
    await this.readSubagentPage(agentId, reader, reader.pages[index], index);
  }

  private async readSubagentPage(agentId: string, reader: ChildReader, before: string | undefined, index: number): Promise<void> {
    const previous = this.subagents[agentId];
    const ac = new AbortController(), epoch = this.readEpoch;
    reader.controller?.abort();
    reader.controller = ac;
    const current = () => !ac.signal.aborted && reader.controller === ac && reader.refs > 0 && epoch === this.readEpoch && this.isActive();
    const empty: SubagentBody = {turns: [], loading: false, error: null, has_earlier: false, has_later: index > 0, cursor: '', retryable: true};
    this.setSub(agentId, {...(previous ?? empty), loading: true, error: null});
    let retryable = true;
    const hadBody = childBodyCharges.has(reader.key);
    let committed = false;
    try {
      // Reserve before fetching: expanding many cards must not start an
      // unbounded set of response downloads/JSON parses before admission.
      if (!hadBody) {
        if (childBodyCharges.size >= CHILD_BODY_COUNT) {
          throw new Error('Close another expanded subagent, then retry to display this transcript.');
        }
        childBodyCharges.set(reader.key, 0);
      }
      let limit = PAGE_TURNS;
      let t: Transcript;
      let charge: number;
      // A page with several large turns can be reduced without losing history:
      // the server's earlier cursor still reaches the omitted prefix.
      while (true) {
        t = await fetchTranscript(this.src, {sub: agentId, before, limit}, ac.signal);
        if (!current()) return;
        charge = TranscriptLifecycle.payloadCharge(t.turns);
        if (charge <= CHILD_PAGE_BYTES) break;
        if (t.turns.length <= 1 || limit === 1) {
          retryable = false;
          throw new Error('This recorded turn exceeds the subagent display limit. Read it in the provider transcript.');
        }
        limit = Math.max(1, Math.min(t.turns.length - 1, Math.floor(limit / 2)));
      }
      const oldCharge = childBodyCharges.get(reader.key) ?? 0;
      let total = 0;
      for (const bytes of childBodyCharges.values()) total += bytes;
      if (total - oldCharge + charge > CHILD_BODY_BYTES) {
        throw new Error('Close another expanded subagent, then retry to display this transcript.');
      }
      childBodyCharges.set(reader.key, charge);
      committed = true;
      reader.pages[index] = before;
      reader.index = index;
      reader.retry = null;
      this.setSub(agentId, {turns: t.turns, loading: false, error: null,
        has_earlier: t.has_earlier, has_later: index > 0, cursor: t.cursor, retryable: true});
    } catch (error) {
      if (!current()) return;
      reader.retry = {before, index};
      this.setSub(agentId, {...(previous ?? empty), loading: false, retryable,
        error: loadErrorText(error)});
    } finally {
      if (reader.controller === ac) {
        // A collapsed/reopened reader may already own a new reservation.
        if (!hadBody && !committed) childBodyCharges.delete(reader.key);
        reader.controller = null;
      }
    }
  }

  dispose(): void {
    this.readEpoch++;
    this.reads.abort();
    this.inflight?.abort();
    this.loadingEarlier = false;
    for (const [agentId, reader] of this.childReaders) this.releaseSubagentBody(agentId, reader);
  }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

const LS_SHOW_SYSTEM = 'otto_conv_show_system';
/** Retired per-session pane choices (Terminal · Chat, then Split's chat
 *  fraction) — nothing reads them any more; only ever deleted now. */
const LS_RETIRED_VIEW_KEY = /(^|::)otto_session_(view|split_frac):/;
const LS_DRAFT_PREFIX = 'otto_chat_draft:';

function lsGet(k: string): string | null { try { return localStorage.getItem(k); } catch { return null; } }
function lsSet(k: string, v: string): void { try { localStorage.setItem(k, v); } catch { /* quota */ } }
function lsDel(k: string): void { try { localStorage.removeItem(k); } catch { /* unavailable */ } }

class TranscriptStore {
  // Plain Map on purpose: `conversation()` is called from `$derived`s (which
  // may not write $state), and each Conversation carries its own $state fields
  // so reactivity lives on the instance, not on the registry.
  private convs = new Map<string, Conversation>();
  private lifecycle = new TranscriptLifecycle();
  private identity = '';
  private identityEpoch = $state(0);
  private inactive = new Map<string, number>();
  private retries = new Map<string, ReturnType<typeof setTimeout>>();
  private retryAttempts = new Map<string, number>();
  /** Global "Show system" — reveals reminders / hooks / injected queue items. */
  showSystem = $state(lsGet(LS_SHOW_SYSTEM) === '1');

  /** Get-or-create the conversation for a source (never fetches by itself). */
  conversation(src: TranscriptSource): Conversation {
    void this.identityEpoch;
    const k = sourceKey(src);
    let c = this.convs.get(k);
    if (!c) {
      c = new Conversation(src, () => this.lifecycle.active(k) && (typeof document === 'undefined' || !document.hidden), () => this.lifecycle.request(k));
      this.convs.set(k, c);
    }
    return c;
  }

  acquireView(src: TranscriptSource): () => void {
    const c = this.conversation(src);
    c.activate();
    this.inactive.delete(c.key);
    this.lifecycle.setVisible(typeof document === 'undefined' || !document.hidden);
    let warm = c.warm();
    c.warmUntil = 0;
    const release = this.lifecycle.acquire(c.key, async signal => {
      // Switching back to a thread released moments ago: its turns are
      // current (deltas kept applying), so only re-arm the tail. A re-read of
      // the newest page replaced every turn object and re-rendered them.
      if (warm && !c.missed) {
        warm = false;
        await c.touch();
        return;
      }
      await c.resync(signal);
      const previous = this.retries.get(c.key);
      if (previous) clearTimeout(previous);
      this.retries.delete(c.key);
      if (!signal.aborted && this.lifecycle.active(c.key) && c.error?.includes('transcript busy')) {
        const attempt = this.retryAttempts.get(c.key) ?? 0;
        if (attempt < 3) {
          this.retryAttempts.set(c.key,attempt+1);
          this.retries.set(c.key,setTimeout(() => {
            this.retries.delete(c.key);
            if (this.lifecycle.active(c.key)) this.lifecycle.request(c.key);
          }, 1000 * (attempt+1)));
        }
      } else this.retryAttempts.delete(c.key);
    });
    return () => {
      release();
      if (!this.lifecycle.held(c.key)) {
        c.dispose();
        const retry = this.retries.get(c.key);
        if (retry) clearTimeout(retry);
        this.retries.delete(c.key); this.retryAttempts.delete(c.key);
        // Incoming bounded pages/deltas carry the charge; navigation scans no body.
        this.inactive.set(c.key, c.retainedBytes);
        c.warmUntil = Date.now() + WARM_MS;
        this.evictInactive();
      }
    };
  }

  private evictInactive(): void {
    let bytes = [...this.inactive.values()].reduce((a, b) => a + b, 0);
    for (const [key, charge] of this.inactive) {
      if (this.inactive.size <= 10 && bytes <= 16 * 1024 * 1024) break;
      const c = this.convs.get(key);
      if (c?.sessionId && this.sending(c.sessionId)) continue;
      c?.dispose();
      this.convs.delete(key);
      this.inactive.delete(key);
      bytes -= charge;
    }
  }

  setVisible(visible: boolean): void {
    if (visible) for (const c of this.convs.values()) c.activate();
    else {
      this.flushDrafts();
      for (const c of this.convs.values()) { c.dispose(); c.markMissed(); }
      for (const retry of this.retries.values()) clearTimeout(retry);
      this.retries.clear(); this.retryAttempts.clear();
    }
    this.lifecycle.setVisible(visible);
  }
  setIdentity(identity: string): void {
    if (this.identity === identity) return;
    this.flushDrafts();
    const previous = this.identity;
    this.identity = identity;
    if (previous) this.reset();
  }

  private revokeUrls(images: readonly { url: string }[] | undefined, keep?: ReadonlySet<string>): void {
    if (!images || images.length === 0 || typeof URL === 'undefined' || typeof URL.revokeObjectURL !== 'function') return;
    for (const img of images) {
      if (img.url && img.url.startsWith('blob:') && !keep?.has(img.url)) {
        try { URL.revokeObjectURL(img.url); } catch { /* already revoked */ }
      }
    }
  }

  reset(): void {
    this.flushDrafts();
    this.identityEpoch++;
    for (const retry of this.retries.values()) clearTimeout(retry);
    this.retries.clear(); this.retryAttempts.clear();
    this.lifecycle.clear();
    for (const c of this.convs.values()) c.dispose();
    this.convs.clear(); this.inactive.clear();
    for (const imgs of Object.values(this.draftImages)) this.revokeUrls(imgs);
    this.draftImages = {};
  }
  peek(sessionId: string): Conversation | null { return this.convs.get(`s:${sessionId}`) ?? null; }
  forget(src: TranscriptSource): void {
    const k = sourceKey(src);
    this.convs.get(k)?.dispose(); this.convs.delete(k); this.inactive.delete(k);
    if (src.sessionId in this.draftImages) { this.revokeUrls(this.draftImages[src.sessionId]); delete this.draftImages[src.sessionId]; }
  }
  setShowSystem(on: boolean): void { this.showSystem = on; lsSet(LS_SHOW_SYSTEM, on ? '1' : '0'); }

  /** Drop the retired per-session Terminal · Chat / Split choices (every
   *  window's namespace). A session pane is always its terminal now, so a
   *  stale 'chat' is already harmless — this only stops the keys lingering. */
  sweepRetiredViewKeys(): void {
    try {
      const stale: string[] = [];
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i);
        if (k && LS_RETIRED_VIEW_KEY.test(k)) stale.push(k);
      }
      for (const k of stale) lsDel(k);
    } catch {
      /* storage unavailable — nothing to clean up */
    }
  }

  /** Recover only mounted, document-visible conversations. */
  resyncVisible(): void {
    // A socket gap: deltas may have been lost for every released view too.
    for (const c of this.convs.values()) c.markMissed();
    this.setVisible(typeof document === 'undefined' || !document.hidden);
    this.lifecycle.request();
  }

  /** Route the three transcript WS events (called from events.svelte.ts). */
  applyEvent(ev: OttoEvent, rawBytes?: number): boolean {
    switch (ev.type) {
      case 'transcript_appended': {
        const key = `s:${ev.session_id}`;
        const c = this.convs.get(key);
        if (c && (this.lifecycle.active(key) || c.warm())) c.applyDelta(ev.cursor, ev.turns, rawBytes);
        return true;
      }
      case 'transcript_live': {
        (this.lifecycle.active(`s:${ev.session_id}`) ? this.convs.get(`s:${ev.session_id}`) : undefined)?.applyLive(ev.text, ev.input, ev.status, ev.branch);
        return true;
      }
      case 'artifact_added': {
        (this.lifecycle.active(`s:${ev.session_id}`) ? this.convs.get(`s:${ev.session_id}`) : undefined)?.addArtifact(ev.artifact);
        return true;
      }
      default:
        return false;
    }
  }

  /** Unsent composer text per session — survives leaving the page and coming
   *  back (in-memory, mirrored to sessionStorage so a reload keeps it too). */
  private drafts: Record<string, string> = $state({});
  private pendingSends: Record<string, boolean> = $state({});
  /** Optimistic user prompt submitted via chat/NewThreadStage before the CLI's
   *  on-disk JSONL records it — avoids flashing "No transcript yet". */
  private optimisticPrompts: Record<string, { text: string; ts: string }> = $state({});
  sending(sessionId: string): boolean { return this.pendingSends[sessionId] === true; }
  tryBeginSend(sessionId: string): boolean {
    if (this.sending(sessionId)) return false;
    this.pendingSends[sessionId] = true;
    return true;
  }
  finishSend(sessionId: string): void { delete this.pendingSends[sessionId]; }
  recordOptimisticPrompt(sessionId: string, text: string): void { const t = text.trim(); if (t) this.optimisticPrompts[sessionId] = { text: t, ts: new Date().toISOString() }; }
  optimisticPrompt(sessionId: string): { text: string; ts: string } | null { return this.optimisticPrompts[sessionId] ?? null; }
  clearOptimisticPrompt(sessionId: string): void { if (sessionId in this.optimisticPrompts) delete this.optimisticPrompts[sessionId]; }
  /** Uploaded inbox files stay with their session across composer remounts.
   *  Object URLs are browser-local and are released on explicit remove/send. */
  private draftImages: Record<string, { path: string; name: string; url: string }[]> = $state({});
  attachments(sessionId: string): { path: string; name: string; url: string }[] {
    return this.draftImages[sessionId] ?? [];
  }
  setAttachments(sessionId: string, images: { path: string; name: string; url: string }[]): void {
    const prev = this.draftImages[sessionId];
    if (prev && prev.length > 0) {
      const keep = new Set(images.map((i) => i.url));
      this.revokeUrls(prev, keep);
    }
    if (images.length === 0) delete this.draftImages[sessionId];
    else this.draftImages[sessionId] = images;
  }
  clearDraft(sessionId: string): void {
    this.setDraft(sessionId, '');
    if (sessionId in this.draftImages) {
      this.revokeUrls(this.draftImages[sessionId]);
      delete this.draftImages[sessionId];
    }
  }
  private draftKey(sessionId: string): string {
    return winKey(LS_DRAFT_PREFIX + JSON.stringify([this.identity, sessionId]));
  }
  draft(sessionId: string): string {
    const key = this.draftKey(sessionId);
    const mem = this.drafts[key];
    if (mem !== undefined) return mem;
    try {
      const saved = sessionStorage.getItem(key);
      if (saved !== null) return saved;
      // Adopt a pre-namespace draft once; do not erase a user's unsent text
      // during the upgrade, or expose it to later identity switches.
      const legacy = sessionStorage.getItem(LS_DRAFT_PREFIX + sessionId);
      if (legacy !== null) {
        sessionStorage.setItem(key,legacy);
        sessionStorage.removeItem(LS_DRAFT_PREFIX + sessionId);
        return legacy;
      }
      return '';
    } catch {return '';}

  }
  private pendingDrafts = new Map<string, string>();
  private draftTimer: ReturnType<typeof setTimeout> | null = null;
  private draftFlushBound = false;
  flushDrafts(): void {
    if (this.draftTimer !== null) { clearTimeout(this.draftTimer); this.draftTimer = null; }
    if (this.pendingDrafts.size === 0) return;
    for (const [k, v] of this.pendingDrafts) {
      try { if (v) sessionStorage.setItem(k, v); else sessionStorage.removeItem(k); } catch { /* in-memory stays */ }
    }
    this.pendingDrafts.clear();
  }
  setDraft(sessionId: string, text: string): void {
    const key = this.draftKey(sessionId);
    this.drafts[key] = text;
    this.pendingDrafts.set(key, text);
    if (!this.draftFlushBound && typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      this.draftFlushBound = true;
      window.addEventListener('pagehide', () => this.flushDrafts());
      if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
        document.addEventListener('visibilitychange', () => { if (document.hidden) this.flushDrafts(); });
      }
    }
    if (!text) { this.flushDrafts(); return; }
    if (this.draftTimer !== null) clearTimeout(this.draftTimer);
    this.draftTimer = setTimeout(() => this.flushDrafts(), 250);
  }
}

export const transcript = new TranscriptStore();
