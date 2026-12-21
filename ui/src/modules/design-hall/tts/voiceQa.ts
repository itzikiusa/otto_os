// Voice Studio QA engines:
// - OT-34.21: Compare voice takes at matched loudness
// - OT-34.22: Highlight words without matching mouth cues
// Pure TypeScript — zero DOM/WebAudio/network dependencies.

// ---------------------------------------------------------------------------
// OT-34.21 — Compare voice takes at matched loudness
// ---------------------------------------------------------------------------

export interface VoiceTakeInput {
  takeId: string;
  label: string;
  versionSeq: number;
  samples: readonly number[] | Float32Array;
}

export interface MatchedVoiceTake {
  takeId: string;
  label: string;
  versionSeq: number;
  measuredLufs: number;
  peakDbfs: number;
  gainAdjustmentDb: number;
  linearGain: number;
  matchedLufs: number;
  clippingRisk: boolean;
}

export interface VoiceLoudnessComparison {
  targetLufs: number;
  attainableTargetLufs: number;
  takeA: MatchedVoiceTake;
  takeB: MatchedVoiceTake;
  rawLoudnessDiffDb: number;
}

export function measureIntegratedLufs(samples: VoiceTakeInput['samples']): { lufs: number; peakDbfs: number } {
  if (samples.length === 0) return { lufs: -70, peakDbfs: -96 };
  let sumSq = 0;
  let peak = 0;
  for (let i = 0; i < samples.length; i++) {
    const v = samples[i];
    sumSq += v * v;
    const a = Math.abs(v);
    if (a > peak) peak = a;
  }
  const rms = Math.sqrt(sumSq / samples.length);
  const lufs = rms > 1e-9 ? round2(-0.691 + 20 * Math.log10(rms)) : -70;
  const peakDbfs = peak > 1e-9 ? round2(20 * Math.log10(peak)) : -96;
  return { lufs, peakDbfs };
}

/**
 * Downsample and interleave ALL channels of a decoded multi-channel `AudioBuffer`
 * into a compact `Float32Array` for `measureIntegratedLufs`.
 * Interleaving all channels ensures both:
 *   1. Mean-square energy averages across every channel (matching mono/dual-mono
 *      and capturing loudness differences in right/surround channels);
 *   2. Peak headroom reflects the true maximum sample across every channel.
 */
export function downsampleMultichannelLoudnessPcm(
  channels: readonly (Float32Array | readonly number[])[],
  maxFrames = 16_384,
): Float32Array {
  const numChannels = channels.length;
  if (numChannels === 0) return new Float32Array(0);
  const frameLen = channels[0]?.length ?? 0;
  if (frameLen === 0) return new Float32Array(0);
  const stride = Math.max(1, Math.floor(frameLen / Math.max(1, maxFrames)));
  const outFrames = Math.ceil(frameLen / stride);
  const out = new Float32Array(outFrames * numChannels);
  let dst = 0;
  for (let i = 0; i < frameLen && dst + numChannels <= out.length; i += stride) {
    for (let c = 0; c < numChannels; c++) {
      out[dst++] = channels[c][i] ?? 0;
    }
  }
  return out;
}

/** Apply a linear gain (from `gainDb`) to a copy of PCM samples without mutating
 *  the source buffer. Used for verifying matched output levels non-destructively. */
export function applyGainToSamples(samples: readonly number[], gainDb: number): number[] {
  const lin = Math.pow(10, Math.min(24, Math.max(-24, gainDb)) / 20);
  return samples.map((s) => Math.max(-1, Math.min(1, s * lin)));
}

/** Compute the highest shared target LUFS that BOTH takes can achieve without
 *  exceeding `headroomDbfs` (default `-0.5 dBFS`), preventing clipping while
 *  ensuring both takes play at the exact same audible loudness. */
export function computeAttainableTargetLufs(
  takeA: VoiceTakeInput,
  takeB: VoiceTakeInput,
  requestedTargetLufs = -16,
  headroomDbfs = -0.5,
): number {
  const a = measureIntegratedLufs(takeA.samples);
  const b = measureIntegratedLufs(takeB.samples);
  const maxSafeA = a.lufs + Math.min(24, headroomDbfs - a.peakDbfs);
  const maxSafeB = b.lufs + Math.min(24, headroomDbfs - b.peakDbfs);
  return round2(Math.min(requestedTargetLufs, maxSafeA, maxSafeB));
}

export function compareVoiceTakesMatchedLoudness(
  takeA: VoiceTakeInput,
  takeB: VoiceTakeInput,
  targetLufs = -16,
): VoiceLoudnessComparison {
  const attainable = computeAttainableTargetLufs(takeA, takeB, targetLufs);
  const ma = buildMatchedTake(takeA, targetLufs);
  const mb = buildMatchedTake(takeB, targetLufs);
  return {
    targetLufs: round2(targetLufs),
    attainableTargetLufs: attainable,
    takeA: ma,
    takeB: mb,
    rawLoudnessDiffDb: round2(Math.abs(ma.measuredLufs - mb.measuredLufs)),
  };
}

function buildMatchedTake(take: VoiceTakeInput, targetLufs: number): MatchedVoiceTake {
  const { lufs, peakDbfs } = measureIntegratedLufs(take.samples);
  const gainDb = round2(Math.min(24, Math.max(-24, targetLufs - lufs)));
  const linearGain = round4(Math.pow(10, gainDb / 20));
  const matchedPeak = peakDbfs + gainDb;
  return {
    takeId: take.takeId,
    label: take.label,
    versionSeq: take.versionSeq,
    measuredLufs: lufs,
    peakDbfs,
    gainAdjustmentDb: gainDb,
    linearGain,
    matchedLufs: round2(lufs + gainDb),
    clippingRisk: matchedPeak > -0.5,
  };
}

// ---------------------------------------------------------------------------
// OT-34.22 — Highlight words without matching mouth cues
// ---------------------------------------------------------------------------

export interface MouthVisemeCue {
  start: number;
  end: number;
  value: string;
}

export interface SpokenWordTiming {
  index: number;
  word: string;
  startSec: number;
  endSec: number;
}

export interface UnmatchedWordFinding {
  index: number;
  word: string;
  startSec: number;
  endSec: number;
  overlapSec: number;
  reason: string;
}

export interface MouthCueCoverageReport {
  versionSeq: number;
  totalWords: number;
  matchedWords: number;
  unmatchedWords: UnmatchedWordFinding[];
  coveragePct: number;
}

export function highlightWordsWithoutMouthCues(
  versionSeq: number,
  words: readonly SpokenWordTiming[],
  cues: readonly MouthVisemeCue[],
  minOverlapSec = 0.04,
): MouthCueCoverageReport {
  const activeCues = cues.filter((c) => {
    const v = c.value.trim().toLowerCase();
    return v.length > 0 && v !== 'x' && v !== 'sil';
  });

  const unmatchedWords: UnmatchedWordFinding[] = [];
  let matchedWords = 0;

  for (const w of words) {
    let overlap = 0;
    for (const cue of activeCues) {
      const lo = Math.max(w.startSec, cue.start);
      const hi = Math.min(w.endSec, cue.end);
      if (hi > lo) overlap += hi - lo;
    }
    if (overlap >= minOverlapSec) {
      matchedWords += 1;
    } else {
      unmatchedWords.push({
        index: w.index,
        word: w.word,
        startSec: round3(w.startSec),
        endSec: round3(w.endSec),
        overlapSec: round3(overlap),
        reason:
          overlap <= 1e-6
            ? 'No mouth cue overlaps this word'
            : `Mouth cue overlap (${overlap.toFixed(3)}s) is below minimum ${minOverlapSec.toFixed(3)}s`,
      });
    }
  }

  const totalWords = words.length;
  const coveragePct = totalWords > 0 ? round1((matchedWords / totalWords) * 100) : 100;

  return {
    versionSeq,
    totalWords,
    matchedWords,
    unmatchedWords,
    coveragePct,
  };
}

/** Derive character-weighted spoken word timings across `durationSec` when a
 *  TTS clip provides transcript text + total duration without per-word timestamps. */
export function estimateWordTimingsFromTranscript(
  text: string,
  durationSec: number,
): SpokenWordTiming[] {
  const words = text
    .trim()
    .split(/\s+/)
    .map((w) => w.replace(/^[^a-zA-Z0-9\u00C0-\u024F\u0590-\u06FF]+|[^a-zA-Z0-9\u00C0-\u024F\u0590-\u06FF']+$/g, ''))
    .filter(Boolean);
  if (words.length === 0 || durationSec <= 0) return [];
  const weights = words.map((w) => Math.max(1, w.length));
  const totalWeight = weights.reduce((a, b) => a + b, 0);
  let cursor = 0;
  return words.map((word, index) => {
    const slice = (weights[index] / totalWeight) * durationSec;
    const startSec = round3(cursor);
    cursor += slice;
    const endSec = round3(cursor);
    return { index, word, startSec, endSec };
  });
}

export interface ClipVisemeQaInput {
  id: string;
  text?: string | null;
  duration_ms?: number | null;
  visemes?: { cues?: readonly MouthVisemeCue[] | null } | null;
}

export interface ClipVisemeQaResult {
  status: 'unavailable' | 'analyzed';
  words: SpokenWordTiming[];
  coverage: MouthCueCoverageReport | null;
}

/**
 * Evaluate mouth-cue coverage for a TTS clip while distinguishing unavailable
 * cue data (`clip.visemes == null`) from a completed empty cue result
 * (`clip.visemes.cues = []`). An empty completed cue list marks every spoken
 * word uncovered rather than silently suppressing the QA report.
 */
export function evaluateClipVisemeQa(
  clip: ClipVisemeQaInput | null | undefined,
  decodedDurationSec?: number | null,
  versionSeq = 1,
): ClipVisemeQaResult {
  if (!clip || !clip.text?.trim()) {
    return { status: 'unavailable', words: [], coverage: null };
  }
  const hasCueResult = clip.visemes != null && Array.isArray(clip.visemes.cues);
  if (!hasCueResult) {
    return { status: 'unavailable', words: [], coverage: null };
  }
  const cues = clip.visemes!.cues!;
  const fallbackEnd = cues.length > 0 ? Math.max(...cues.map((c) => c.end)) : 0;
  const durSec =
    decodedDurationSec && decodedDurationSec > 0
      ? decodedDurationSec
      : clip.duration_ms && clip.duration_ms > 0
        ? clip.duration_ms / 1000
        : 0;
  const effectiveDur = durSec > 0 ? durSec : fallbackEnd;
  if (effectiveDur <= 0) {
    return { status: 'unavailable', words: [], coverage: null };
  }
  const words = estimateWordTimingsFromTranscript(clip.text, effectiveDur);
  return {
    status: 'analyzed',
    words,
    coverage: highlightWordsWithoutMouthCues(versionSeq, words, cues, 0.04),
  };
}

function round1(v: number): number {
  return Math.round(v * 10) / 10;
}
function round2(v: number): number {
  return Math.round(v * 100) / 100;
}
function round3(v: number): number {
  return Math.round(v * 1000) / 1000;
}
function round4(v: number): number {
  return Math.round(v * 10000) / 10000;
}
