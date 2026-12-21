// Mid-paste / unacknowledged terminal input recovery (OT-05.01).
//
// Tracks outbound terminal input chunks with monotonic sequence numbers and
// UTF-8 byte offsets, maintains a confirmed byte watermark from PTY echo or
// explicit server acks, and when a socket drops mid-paste deterministically
// separates:
//   1. confirmed bytes  (already received by the PTY — NEVER replayed),
//   2. uncertain bytes  (written to the socket without confirmation — may have
//                        partially or fully executed, especially with \r/\n),
//   3. unsent bytes     (still buffered locally — never written to the socket).
//
// On reconnect the controller NEVER auto-replays uncertain (or unsent) bytes;
// the user must explicitly choose: send only unsent remainder, resend
// uncertain + unsent, or discard all pending input.
//
// Kept free of xterm/DOM imports so every recovery path is unit-testable.

export type InputChunkState = 'confirmed' | 'uncertain' | 'unsent';

export type InputRecoveryAction =
  | 'send_unsent_only'
  | 'resend_uncertain_and_unsent'
  | 'discard_all';

export interface TrackedInputChunk {
  seq: number;
  byteOffset: number;
  byteLength: number;
  text: string;
  containsNewlineOrExec: boolean;
  state: InputChunkState;
  sentAtMs: number | null;
  /** Number of leading UTF-8 bytes of this chunk confirmed by the PTY. */
  confirmedBytes: number;
  /** Set when the daemon reported a PTY write failure for this sequence id. */
  failed?: boolean;
}

export interface InputRecoverySegments {
  confirmedBytes: number;
  confirmedText: string;
  uncertainBytes: number;
  uncertainText: string;
  uncertainHasNewlineOrExec: boolean;
  unsentBytes: number;
  unsentText: string;
  unsentHasNewlineOrExec: boolean;
  needsDecision: boolean;
  connected: boolean;
  chunkCount: number;
  watermarkByteOffset: number;
}

/** Default outbound chunk size when splitting large pastes so mid-paste drops
 *  preserve clean boundaries between confirmed, uncertain, and unsent slices. */
export const INPUT_RECOVERY_CHUNK_BYTES = 1024;
/** Maximum total bytes retained across pending/recent chunks per terminal. */
export const INPUT_RECOVERY_MAX_BYTES = 256 * 1024;

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** True if `text` contains Enter/newline or execution/signal control bytes
 *  (\r, \n, ^C, ^D, ^Z) that could trigger or interrupt a command if replayed. */
export function containsNewlineOrExec(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code === 0x0d || code === 0x0a || code === 0x03 || code === 0x04 || code === 0x1a) {
      return true;
    }
  }
  return false;
}

/** UTF-8 byte length of `text`. */
export function utf8ByteLength(text: string): number {
  return encoder.encode(text).byteLength;
}

/** Split `text` into UTF-8 character-safe chunks of at most `maxBytes` bytes. */
export function splitUtf8Chunks(text: string, maxBytes = INPUT_RECOVERY_CHUNK_BYTES): string[] {
  if (!text) return [];
  const cap = Math.max(4, Math.floor(maxBytes));
  if (utf8ByteLength(text) <= cap) return [text];

  const out: string[] = [];
  let cur = '';
  let curBytes = 0;
  for (const ch of text) {
    const chBytes = encoder.encode(ch).byteLength;
    if (curBytes > 0 && curBytes + chBytes > cap) {
      out.push(cur);
      cur = ch;
      curBytes = chBytes;
    } else {
      cur += ch;
      curBytes += chBytes;
    }
  }
  if (cur) out.push(cur);
  return out;
}

/** Split `text` at a UTF-8 byte count without breaking a multibyte code point.
 *  Returns the largest whole-character prefix whose UTF-8 length <= `byteCount`. */
export function sliceTextByUtf8Bytes(text: string, byteCount: number): { head: string; tail: string; headBytes: number } {
  if (byteCount <= 0 || !text) return { head: '', tail: text, headBytes: 0 };
  const total = utf8ByteLength(text);
  if (byteCount >= total) return { head: text, tail: '', headBytes: total };

  let head = '';
  let headBytes = 0;
  let codeUnitOffset = 0;
  for (const ch of text) {
    const b = encoder.encode(ch).byteLength;
    if (headBytes + b > byteCount) break;
    head += ch;
    headBytes += b;
    codeUnitOffset += ch.length;
  }
  return { head, tail: text.slice(codeUnitOffset), headBytes };
}

/** Strip ANSI CSI / OSC escape sequences from echoed PTY output before
 *  comparing against unconfirmed input bytes. */
function stripAnsiEscapes(text: string): string {
  return text
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '')
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '')
    .replace(/\x1b[@-Z\\-_]/g, '');
}

/** Render a compact, human-readable preview of a terminal input segment with
 *  visible Enter (↵) and control markers. */
export function formatSegmentPreview(text: string, maxChars = 120): string {
  if (!text) return '';
  let rendered = '';
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code === 0x0d) {
      if (text.charCodeAt(i + 1) === 0x0a) i++;
      rendered += '↵ ';
    } else if (code === 0x0a) {
      rendered += '↵ ';
    } else if (code === 0x09) {
      rendered += '→';
    } else if (code === 0x1b) {
      rendered += '⟨ESC⟩';
    } else if (code < 0x20 || code === 0x7f) {
      rendered += code === 0x7f ? '⟨DEL⟩' : `⟨^${String.fromCharCode(code + 64)}⟩`;
    } else {
      rendered += text[i];
    }
    if (rendered.length >= maxChars) {
      return `${rendered.slice(0, maxChars - 1)}…`;
    }
  }
  return rendered.trimEnd();
}

/**
 * Tracks outbound terminal input chunks and enforces explicit user recovery
 * when a socket drops with unacknowledged or unsent input.
 */
export class TermInputRecoveryController {
  private nextSeq = 1;
  private totalByteOffset = 0;
  private ackByteWatermark = 0;
  private chunks: TrackedInputChunk[] = [];
  private needsDecision = false;
  private connected = true;
  private readonly onChange?: (snap: InputRecoverySegments) => void;
  private readonly now: () => number;

  constructor(
    onChange?: (snap: InputRecoverySegments) => void,
    now: () => number = () => Date.now(),
  ) {
    this.onChange = onChange;
    this.now = now;
  }

  get awaitingDecision(): boolean {
    return this.needsDecision;
  }

  get watermark(): number {
    return this.ackByteWatermark;
  }

  /** Read-only copy of currently tracked chunks (useful for diagnostics/tests). */
  trackedChunks(): readonly TrackedInputChunk[] {
    return this.chunks.map((c) => ({ ...c }));
  }

  /** Enqueue outbound terminal text as monotonic sequence-numbered chunks. */
  enqueuePayload(
    text: string,
    opts?: { chunkSize?: number; nowMs?: number },
  ): TrackedInputChunk[] {
    if (!text) return [];
    // If the user starts a fresh payload while live and no decision is pending,
    // prune already-confirmed chunks from prior completed batches once we start
    // a new multi-chunk paste so confirmed previews reflect the active batch.
    if (!this.needsDecision && this.chunks.every((c) => c.state === 'confirmed')) {
      this.chunks = [];
    }

    const parts = splitUtf8Chunks(text, opts?.chunkSize ?? INPUT_RECOVERY_CHUNK_BYTES);
    const created: TrackedInputChunk[] = [];
    let retainedBytes = this.chunks.reduce((sum, c) => sum + c.byteLength, 0);

    for (const part of parts) {
      const byteLength = utf8ByteLength(part);
      if (retainedBytes + byteLength > INPUT_RECOVERY_MAX_BYTES) {
        // Drop oldest fully-confirmed chunks first to stay bounded.
        while (
          this.chunks.length > 0 &&
          this.chunks[0].state === 'confirmed' &&
          retainedBytes + byteLength > INPUT_RECOVERY_MAX_BYTES
        ) {
          retainedBytes -= this.chunks.shift()!.byteLength;
        }
      }
      const chunk: TrackedInputChunk = {
        seq: this.nextSeq++,
        byteOffset: this.totalByteOffset,
        byteLength,
        text: part,
        containsNewlineOrExec: containsNewlineOrExec(part),
        state: 'unsent',
        sentAtMs: null,
        confirmedBytes: 0,
      };
      this.totalByteOffset += byteLength;
      retainedBytes += byteLength;
      this.chunks.push(chunk);
      created.push(chunk);
    }

    if (!this.connected && created.length > 0) {
      // User bytes became unsent while offline: require an explicit decision
      // on reconnect so a subsequent keystroke can never silently flush held
      // offline commands (OT-05.01).
      this.needsDecision = true;
    }

    this.emit();
    return created;
  }

  /**
   * Attempt to transmit `'unsent'` chunks in strict sequence order.
   * Stops immediately on the first failed write (socket drop mid-paste),
   * leaving the failed chunk and all subsequent chunks `'unsent'` and
   * requiring an explicit user decision before any further transmit.
   *
   * Safety invariant: NEVER transmits anything while `needsDecision` is true.
   */
  transmitPending(
    sendChunk: (chunk: TrackedInputChunk) => boolean,
    nowMs = this.now(),
  ): { sent: number; held: number } {
    if (this.needsDecision) {
      const held = this.chunks.filter((c) => c.state === 'unsent').length;
      return { sent: 0, held };
    }
    let sent = 0;
    let held = 0;
    let blocked = false;
    let failedWrite = false;

    for (const chunk of this.chunks) {
      if (chunk.state !== 'unsent') continue;
      if (blocked) {
        held++;
        continue;
      }
      const ok = sendChunk(chunk);
      if (ok) {
        chunk.state = 'uncertain';
        chunk.sentAtMs = nowMs;
        sent++;
      } else {
        blocked = true;
        failedWrite = true;
        held++;
      }
    }

    if (failedWrite && held > 0) {
      this.needsDecision = true;
    }
    if (sent > 0 || failedWrite) this.emit();
    return { sent, held };
  }

  /**
   * Mark sequence IDs reported by a daemon `input_failed` error as explicitly
   * failed so later `input_ack` frames for subsequent sequences can NEVER
   * falsely confirm them and they remain recoverable on drop/reconnect (OT-05.01).
   */
  markSeqsFailed(seqs: readonly number[]): void {
    if (!seqs.length) return;
    const failedSet = new Set(seqs.filter((n) => Number.isFinite(n) && n > 0));
    if (failedSet.size === 0) return;
    let changed = false;
    for (const chunk of this.chunks) {
      if (chunk.state === 'unsent') continue;
      if (failedSet.has(chunk.seq)) {
        if (chunk.state !== 'uncertain' || chunk.confirmedBytes !== 0 || !chunk.failed) {
          chunk.state = 'uncertain';
          chunk.confirmedBytes = 0;
          chunk.failed = true;
          changed = true;
        }
      }
    }
    if (changed) {
      this.recomputeContiguousWatermark();
      this.emit();
    }
  }

  /**
   * Confirm ONLY exact delivered sequences (or byte-bounded contiguous trailing
   * chunks when `seqs` is absent) tied directly to a server `input_ack`
   * (OT-05.01). Failed or skipped earlier writes remain `'uncertain'` and
   * recoverable; unrelated terminal output can never confirm unacknowledged bytes.
   */
  acknowledgeSeq(ackSeq: number, confirmedBytes?: number, seqs?: readonly number[]): void {
    if (!Number.isFinite(ackSeq) || ackSeq <= 0) return;
    let changed = false;

    if (Array.isArray(seqs) && seqs.length > 0) {
      const ackSet = new Set(seqs.filter((n) => Number.isFinite(n) && n > 0));
      for (const chunk of this.chunks) {
        if (chunk.state === 'unsent' || chunk.failed) continue;
        if (ackSet.has(chunk.seq)) {
          if (chunk.state !== 'confirmed' || chunk.confirmedBytes !== chunk.byteLength) {
            chunk.state = 'confirmed';
            chunk.confirmedBytes = chunk.byteLength;
            changed = true;
          }
        }
      }
    } else if (
      typeof confirmedBytes === 'number' &&
      Number.isFinite(confirmedBytes) &&
      confirmedBytes > 0
    ) {
      // Legacy `{ seq, bytes }` frame without `seqs`: walk backward from `ackSeq`
      // confirming only contiguous non-failed chunks that fit within `confirmedBytes`,
      // so a single-chunk ack for seq 2 never swallows a failed/skipped seq 1.
      let endIdx = -1;
      for (let i = this.chunks.length - 1; i >= 0; i--) {
        const c = this.chunks[i];
        if (c.state !== 'unsent' && c.seq <= ackSeq) {
          endIdx = i;
          break;
        }
      }
      let remaining = confirmedBytes;
      for (let i = endIdx; i >= 0 && remaining > 0; i--) {
        const c = this.chunks[i];
        if (c.state === 'unsent' || c.failed) break;
        if (c.state === 'confirmed') break;
        if (c.byteLength <= remaining) {
          c.state = 'confirmed';
          c.confirmedBytes = c.byteLength;
          remaining -= c.byteLength;
          changed = true;
        } else {
          break;
        }
      }
    } else {
      // No `seqs` and no byte count: confirm ONLY the exact matching seq.
      for (const chunk of this.chunks) {
        if (chunk.state === 'unsent' || chunk.failed) continue;
        if (chunk.seq === ackSeq) {
          if (chunk.state !== 'confirmed' || chunk.confirmedBytes !== chunk.byteLength) {
            chunk.state = 'confirmed';
            chunk.confirmedBytes = chunk.byteLength;
            changed = true;
          }
          break;
        }
      }
    }

    if (changed) {
      this.recomputeContiguousWatermark();
      this.emit();
    }
  }

  private recomputeContiguousWatermark(): void {
    let watermark = 0;
    for (const chunk of this.chunks) {
      if (chunk.state === 'confirmed' && !chunk.failed) {
        watermark = Math.max(watermark, chunk.byteOffset + chunk.byteLength);
      } else {
        if (chunk.state === 'uncertain' && !chunk.failed && chunk.confirmedBytes > 0) {
          watermark = Math.max(watermark, chunk.byteOffset + chunk.confirmedBytes);
        }
        break;
      }
    }
    this.ackByteWatermark = Math.max(this.ackByteWatermark, watermark);
  }

  /**
   * Advance the confirmed byte watermark (e.g. from server byte-ack frame or
   * verified echo offset). Confirmed bytes are permanently marked and will
   * NEVER be replayed.
   */
  acknowledgeBytes(watermarkByteOffset: number): void {
    if (!Number.isFinite(watermarkByteOffset) || watermarkByteOffset <= this.ackByteWatermark) {
      return;
    }
    // Never confirm past what was actually sent onto the socket.
    let maxSentOffset = this.ackByteWatermark;
    for (const chunk of this.chunks) {
      if (chunk.state === 'confirmed' || chunk.state === 'uncertain') {
        maxSentOffset = Math.max(maxSentOffset, chunk.byteOffset + chunk.byteLength);
      }
    }
    const clamped = Math.min(watermarkByteOffset, maxSentOffset);
    if (clamped <= this.ackByteWatermark) return;
    this.ackByteWatermark = clamped;

    let changed = false;
    for (const chunk of this.chunks) {
      if (chunk.state === 'unsent' || chunk.failed) continue;
      const chunkEnd = chunk.byteOffset + chunk.byteLength;
      if (chunkEnd <= this.ackByteWatermark) {
        if (chunk.state !== 'confirmed' || chunk.confirmedBytes !== chunk.byteLength) {
          chunk.state = 'confirmed';
          chunk.confirmedBytes = chunk.byteLength;
          changed = true;
        }
      } else if (chunk.byteOffset < this.ackByteWatermark) {
        const partial = this.ackByteWatermark - chunk.byteOffset;
        if (partial > chunk.confirmedBytes) {
          chunk.confirmedBytes = partial;
          changed = true;
        }
      }
    }

    if (changed) this.emit();
  }

  /**
   * Confirm leading unacknowledged sent bytes by matching echoed PTY output.
   * Returns the number of newly confirmed UTF-8 bytes.
   */
  acknowledgeEcho(outputBytes: Uint8Array): number {
    if (outputBytes.byteLength === 0) return 0;
    const raw = stripAnsiEscapes(decoder.decode(outputBytes, { stream: false }));
    if (!raw) return 0;

    // Gather remaining unconfirmed sent text in order.
    let pendingText = '';
    for (const chunk of this.chunks) {
      if (chunk.state !== 'uncertain') continue;
      const { tail } = sliceTextByUtf8Bytes(chunk.text, chunk.confirmedBytes);
      pendingText += tail;
    }
    if (!pendingText) return 0;

    // Match the longest prefix of `pendingText` appearing consecutively in `raw`
    // (handling PTY CRLF expansion where \r echoes as \r\n).
    let pIdx = 0;
    let rIdx = 0;
    let matchedText = '';

    // Find start of pendingText[0] inside raw (PTY prompts/prefix may precede echo).
    const firstChar = pendingText[0];
    const startAt = raw.indexOf(firstChar);
    if (startAt < 0) return 0;
    rIdx = startAt;

    while (pIdx < pendingText.length && rIdx < raw.length) {
      const pc = pendingText[pIdx];
      const rc = raw[rIdx];
      if (pc === rc) {
        matchedText += pc;
        pIdx++;
        rIdx++;
      } else if (pc === '\r' && rc === '\n') {
        matchedText += pc;
        pIdx++;
        rIdx++;
      } else if (pc === '\n' && rc === '\r' && raw[rIdx + 1] === '\n') {
        matchedText += pc;
        pIdx++;
        rIdx += 2;
      } else if (rc === '\r' && raw[rIdx + 1] === '\n' && pc === '\n') {
        matchedText += pc;
        pIdx++;
        rIdx += 2;
      } else if (rc === '\n' && pIdx > 0 && pendingText[pIdx - 1] === '\r') {
        // Consume the trailing \n from PTY's \r -> \r\n expansion.
        rIdx++;
      } else {
        break;
      }
    }

    const newlyConfirmed = utf8ByteLength(matchedText);
    if (newlyConfirmed > 0) {
      this.acknowledgeBytes(this.ackByteWatermark + newlyConfirmed);
    }
    return newlyConfirmed;
  }

  /**
   * Handle an unexpected socket drop. Separates confirmed bytes from uncertain
   * and unsent bytes and enters explicit user-decision mode whenever any
   * uncertain or unsent bytes remain.
   */
  onSocketDrop(): InputRecoverySegments {
    this.connected = false;
    const snap = this.computeSnapshot();
    if (snap.uncertainBytes > 0 || snap.unsentBytes > 0) {
      this.needsDecision = true;
    }
    const out = this.computeSnapshot();
    this.emit(out);
    return out;
  }

  /**
   * Handle socket reconnection. Updates connectivity status so the decision
   * buttons enable, while NEVER automatically replaying uncertain or unsent
   * bytes while a decision is pending.
   */
  onSocketReconnect(): InputRecoverySegments {
    this.connected = true;
    if (!this.needsDecision) {
      // No recovery pending: prune old confirmed chunks on fresh connection.
      const hasPending = this.chunks.some((c) => c.state !== 'confirmed');
      if (!hasPending) this.chunks = [];
    }
    const out = this.computeSnapshot();
    this.emit(out);
    return out;
  }

  /**
   * Apply the user's explicit recovery choice. Returns the exact text that
   * should now be transmitted fresh (NEVER includes confirmed bytes!).
   */
  resolveDecision(action: InputRecoveryAction): string {
    const snap = this.computeSnapshot();
    let payloadToSend = '';
    if (action === 'send_unsent_only') {
      payloadToSend = snap.unsentText;
    } else if (action === 'resend_uncertain_and_unsent') {
      payloadToSend = snap.uncertainText + snap.unsentText;
    } else {
      payloadToSend = '';
    }

    // Clear resolved pending state; any payload returned will be re-enqueued
    // cleanly by the caller when sent on the live socket.
    this.chunks = [];
    this.needsDecision = false;
    this.ackByteWatermark = this.totalByteOffset;
    this.emit();
    return payloadToSend;
  }

  snapshot(): InputRecoverySegments {
    return this.computeSnapshot();
  }

  reset(): void {
    const hadState = this.chunks.length > 0 || this.needsDecision;
    this.chunks = [];
    this.needsDecision = false;
    this.connected = true;
    this.ackByteWatermark = this.totalByteOffset;
    if (hadState) this.emit();
  }

  private computeSnapshot(): InputRecoverySegments {
    let confirmedBytes = 0;
    let confirmedText = '';
    let uncertainBytes = 0;
    let uncertainText = '';
    let unsentBytes = 0;
    let unsentText = '';

    for (const chunk of this.chunks) {
      if (chunk.state === 'confirmed') {
        confirmedBytes += chunk.byteLength;
        confirmedText += chunk.text;
      } else if (chunk.state === 'uncertain') {
        if (chunk.confirmedBytes > 0) {
          const { head, tail, headBytes } = sliceTextByUtf8Bytes(chunk.text, chunk.confirmedBytes);
          confirmedBytes += headBytes;
          confirmedText += head;
          const remBytes = chunk.byteLength - headBytes;
          uncertainBytes += remBytes;
          uncertainText += tail;
        } else {
          uncertainBytes += chunk.byteLength;
          uncertainText += chunk.text;
        }
      } else {
        unsentBytes += chunk.byteLength;
        unsentText += chunk.text;
      }
    }

    return {
      confirmedBytes,
      confirmedText,
      uncertainBytes,
      uncertainText,
      uncertainHasNewlineOrExec: containsNewlineOrExec(uncertainText),
      unsentBytes,
      unsentText,
      unsentHasNewlineOrExec: containsNewlineOrExec(unsentText),
      needsDecision: this.needsDecision,
      connected: this.connected,
      chunkCount: this.chunks.length,
      watermarkByteOffset: this.ackByteWatermark,
    };
  }

  private emit(snap?: InputRecoverySegments): void {
    this.onChange?.(snap ?? this.computeSnapshot());
  }
}
