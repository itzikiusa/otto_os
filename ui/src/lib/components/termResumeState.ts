import type { SessionStatus } from '../api/types';

export type ResumePhase = 'idle' | 'resuming' | 'failed';

export interface ResumeStateSnapshot {
  phase: ResumePhase;
  /** Number of characters held locally while waiting for the resumed PTY to become ready (not yet sent). */
  unsentKeystrokes: number;
  /** Number of buffered input chunks waiting to be delivered once ready. */
  unsentChunks: number;
  /** Number of characters already sent/accepted during this resume attempt (never re-sent on retry). */
  acceptedKeystrokes: number;
  /** Number of characters rejected because the local hold queue reached its chunk or char limit. */
  rejectedKeystrokes: number;
  /** Human-readable reason when input was rejected due to hold-queue limits. */
  rejectedReason: string | null;
  /** True once a live ready status or first output frame arrived after resume started. */
  firstFrameReceived: boolean;
  /** Human-readable reason if the resume or reconnect failed. */
  error: string | null;
}

export interface RecordInputResult {
  action: 'send' | 'hold' | 'reject';
  heldChars: number;
  rejectedChars: number;
  reason?: 'chunk_limit' | 'char_limit';
}

export interface ResumeFlushResult {
  sent: string[];
  remaining: number;
  completed: boolean;
}

export interface ResumeOverlayModel {
  visible: boolean;
  phase: ResumePhase;
  tone: '' | 'warning' | 'danger';
  headline: string;
  detail: string;
  canRetry: boolean;
  canDiscardUnsent: boolean;
}

export const MAX_HELD_CHUNKS = 64;
export const MAX_HELD_CHARS = 8192;

export function initialResumeSnapshot(): ResumeStateSnapshot {
  return {
    phase: 'idle',
    unsentKeystrokes: 0,
    unsentChunks: 0,
    acceptedKeystrokes: 0,
    rejectedKeystrokes: 0,
    rejectedReason: null,
    firstFrameReceived: false,
    error: null,
  };
}

function countWord(n: number, singular: string, pluralWord = `${singular}s`): string {
  return `${n} ${n === 1 ? singular : pluralWord}`;
}

/**
 * Tracks a suspended terminal’s transition back to live execution (OT-05.32):
 *   - Shows a calm resuming state while waiting for `status` ready / first live frame
 *   - Separates accepted (already transmitted) input from unsent (held/queued) input
 *   - Credits ONLY successfully transmitted chunks; keeps unsent remainders on failed
 *     or skipped sends and exposes retry
 *   - Reports queue-limit rejections accurately and visibly instead of dropping input silently
 */
export class TermResumeController {
  private phase: ResumePhase = 'idle';
  private unsentQueue: string[] = [];
  private unsentChars = 0;
  private acceptedChars = 0;
  private rejectedChars = 0;
  private rejectedMsg: string | null = null;
  private firstFrame = false;
  private errorMsg: string | null = null;
  private readonly onChange?: (snap: ResumeStateSnapshot) => void;

  constructor(onChange?: (snap: ResumeStateSnapshot) => void) {
    this.onChange = onChange;
  }

  snapshot(): ResumeStateSnapshot {
    return {
      phase: this.phase,
      unsentKeystrokes: this.unsentChars,
      unsentChunks: this.unsentQueue.length,
      acceptedKeystrokes: this.acceptedChars,
      rejectedKeystrokes: this.rejectedChars,
      rejectedReason: this.rejectedMsg,
      firstFrameReceived: this.firstFrame,
      error: this.errorMsg,
    };
  }

  private emit(): void {
    this.onChange?.(this.snapshot());
  }

  get active(): boolean {
    return this.phase !== 'idle';
  }

  get currentPhase(): ResumePhase {
    return this.phase;
  }

  /** Begin resuming from a suspended / dormant state (or `status === 'starting'`).
   *  Preserves any held unsent chunks across retries and never resets already-accepted
   *  counts during a retry cycle. */
  beginResume(preserveCounts = false): void {
    if (!preserveCounts && this.phase === 'idle') {
      this.unsentQueue = [];
      this.unsentChars = 0;
      this.acceptedChars = 0;
      this.rejectedChars = 0;
      this.rejectedMsg = null;
    }
    this.phase = 'resuming';
    this.firstFrame = false;
    this.errorMsg = null;
    this.emit();
  }

  /** Record user input arriving while idle, resuming, or failed.
   *  Returns `'send'` when it may be written to an open live socket right away,
   *  `'hold'` when buffered locally until the resumed PTY is ready, or
   *  `'reject'` when the hold queue reached its chunk or character limit. */
  recordInput(data: string, canSendLive: boolean): RecordInputResult {
    if (!data) return { action: 'send', heldChars: 0, rejectedChars: 0 };
    if (this.phase === 'idle') return { action: 'send', heldChars: 0, rejectedChars: 0 };
    if (canSendLive && this.phase === 'resuming' && this.unsentQueue.length === 0) {
      // Sent directly on an open waking socket: track as accepted so retries never duplicate it.
      this.acceptedChars += data.length;
      this.emit();
      return { action: 'send', heldChars: 0, rejectedChars: 0 };
    }
    if (this.unsentQueue.length >= MAX_HELD_CHUNKS) {
      this.rejectedChars += data.length;
      this.rejectedMsg = `Hold buffer full (${MAX_HELD_CHUNKS} queued entries) — wait for resume or retry before typing more.`;
      this.emit();
      return { action: 'reject', heldChars: 0, rejectedChars: data.length, reason: 'chunk_limit' };
    }
    if (this.unsentChars + data.length > MAX_HELD_CHARS) {
      this.rejectedChars += data.length;
      this.rejectedMsg = `Hold buffer limit (${MAX_HELD_CHARS} characters) exceeded — wait for resume before pasting more.`;
      this.emit();
      return { action: 'reject', heldChars: 0, rejectedChars: data.length, reason: 'char_limit' };
    }
    this.unsentQueue.push(data);
    this.unsentChars += data.length;
    this.emit();
    return { action: 'hold', heldChars: data.length, rejectedChars: 0 };
  }

  /** Server reported a session status frame. Flushes held unsent chunks ONCE via
   *  `sendChunk` (defaulting to immediate acceptance only when no transport callback
   *  is supplied). When `sendChunk` returns false or throws, unsent chunks stay held
   *  and phase transitions to `'failed'` so the user can retry. */
  onServerStatus(status: SessionStatus | 'starting', sendChunk?: (chunk: string) => boolean): string[] {
    if (status === 'starting') {
      if (this.phase !== 'resuming') this.beginResume(this.phase === 'failed');
      return [];
    }
    if (status === 'running' || status === 'working' || status === 'idle') {
      if (this.phase === 'idle') return [];
      return this.flushPending(sendChunk ?? (() => true)).sent;
    }
    if ((status === 'exited' || status === 'reconnectable') && this.phase === 'resuming') {
      this.onConnectionFailed('Session remained suspended before becoming ready.');
    }
    return [];
  }

  /** First live PTY output frame arrived while resuming: flush held input once
   *  via `sendChunk` and return to normal live mode when all chunks transmit. */
  onFirstLiveOutput(sendChunk?: (chunk: string) => boolean): string[] {
    if (this.phase !== 'resuming') return [];
    return this.flushPending(sendChunk ?? (() => true)).sent;
  }

  /** Transmit held chunks one by one via `sendChunk`. Credits ONLY chunks whose
   *  send actually succeeded; keeps the failing chunk and all later chunks queued
   *  and enters `'failed'` with retry enabled on any failed or skipped send. */
  flushPending(sendChunk: (chunk: string) => boolean): ResumeFlushResult {
    if (this.phase !== 'resuming') {
      return { sent: [], remaining: this.unsentQueue.length, completed: false };
    }
    const sent: string[] = [];
    while (this.unsentQueue.length > 0) {
      const next = this.unsentQueue[0];
      let ok = false;
      try {
        ok = sendChunk(next) === true;
      } catch {
        ok = false;
      }
      if (!ok) {
        this.phase = 'failed';
        this.errorMsg = sent.length > 0
          ? 'Connection interrupted while flushing held input — remaining keystrokes are still held for retry.'
          : 'Connection closed before held input could be sent.';
        this.emit();
        return { sent, remaining: this.unsentQueue.length, completed: false };
      }
      this.unsentQueue.shift();
      this.unsentChars -= next.length;
      this.acceptedChars += next.length;
      sent.push(next);
    }
    this.firstFrame = true;
    this.phase = 'idle';
    this.errorMsg = null;
    this.rejectedChars = 0;
    this.rejectedMsg = null;
    this.emit();
    return { sent, remaining: 0, completed: true };
  }

  /** Socket dropped or reconnect failed while resuming. Keeps unsent input held
   *  and preserves accepted input count so retry never repeats sent keystrokes. */
  onConnectionFailed(reason?: string): void {
    if (this.phase !== 'resuming') return;
    this.phase = 'failed';
    this.errorMsg = reason?.trim() || 'Connection was interrupted while resuming.';
    this.emit();
  }

  /** Retry resuming after a failure without duplicating already-accepted input. */
  retry(): void {
    this.beginResume(true);
  }

  /** Explicitly discard held unsent keystrokes (e.g. before retrying fresh). */
  discardUnsent(): void {
    if (this.unsentQueue.length === 0 && this.unsentChars === 0 && this.rejectedChars === 0) return;
    this.unsentQueue = [];
    this.unsentChars = 0;
    this.rejectedChars = 0;
    this.rejectedMsg = null;
    this.emit();
  }

  /** Full reset on session change or engine disposal. */
  reset(): void {
    if (
      this.phase === 'idle' &&
      this.unsentChars === 0 &&
      this.acceptedChars === 0 &&
      this.rejectedChars === 0 &&
      !this.errorMsg
    ) {
      return;
    }
    this.phase = 'idle';
    this.unsentQueue = [];
    this.unsentChars = 0;
    this.acceptedChars = 0;
    this.rejectedChars = 0;
    this.rejectedMsg = null;
    this.firstFrame = false;
    this.errorMsg = null;
    this.emit();
  }
}

/** Calm inline overlay presentation for a resuming or failed-resume terminal. */
export function resumeOverlayModel(snap: ResumeStateSnapshot): ResumeOverlayModel {
  if (snap.phase === 'idle') {
    return {
      visible: false,
      phase: 'idle',
      tone: '',
      headline: '',
      detail: '',
      canRetry: false,
      canDiscardUnsent: false,
    };
  }
  const hasUnsent = snap.unsentKeystrokes > 0;
  const hasAccepted = snap.acceptedKeystrokes > 0;
  const hasRejected = snap.rejectedKeystrokes > 0;
  const rejectedNote = hasRejected
    ? `${countWord(snap.rejectedKeystrokes, 'character')} not buffered (hold limit reached — re-enter after resume)`
    : '';
  if (snap.phase === 'resuming') {
    let detail: string;
    if (hasAccepted && hasUnsent) {
      detail = `${countWord(snap.acceptedKeystrokes, 'keystroke')} accepted · ${countWord(snap.unsentKeystrokes, 'buffered keystroke')} held until ready`;
    } else if (hasUnsent) {
      detail = `${countWord(snap.unsentKeystrokes, 'buffered keystroke')} queued — will send once ready`;
    } else if (hasAccepted) {
      detail = `${countWord(snap.acceptedKeystrokes, 'keystroke')} accepted — waiting for first frame`;
    } else {
      detail = 'Input held until ready';
    }
    if (rejectedNote) detail = `${detail} · ${rejectedNote}`;
    return {
      visible: true,
      phase: 'resuming',
      tone: hasRejected ? 'warning' : '',
      headline: 'Resuming session…',
      detail,
      canRetry: false,
      canDiscardUnsent: hasUnsent,
    };
  }
  let detail: string;
  if (hasAccepted && hasUnsent) {
    detail = `${countWord(snap.acceptedKeystrokes, 'keystroke')} already sent (won’t repeat on retry) · ${countWord(snap.unsentKeystrokes, 'unsent keystroke')} held`;
  } else if (hasUnsent) {
    detail = `${countWord(snap.unsentKeystrokes, 'unsent keystroke')} held — retry to resume and deliver, or discard`;
  } else if (hasAccepted) {
    detail = `${countWord(snap.acceptedKeystrokes, 'keystroke')} already sent (won’t repeat on retry) — retry to reconnect`;
  } else {
    detail = snap.error ?? 'Connection lost before the session finished resuming.';
  }
  if (rejectedNote) detail = `${detail} · ${rejectedNote}`;
  return {
    visible: true,
    phase: 'failed',
    tone: 'warning',
    headline: 'Resume interrupted',
    detail,
    canRetry: true,
    canDiscardUnsent: hasUnsent,
  };
}
