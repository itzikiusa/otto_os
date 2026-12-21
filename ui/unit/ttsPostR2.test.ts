import test from 'node:test';
import assert from 'node:assert/strict';

import {
  applyGainToSamples,
  compareVoiceTakesMatchedLoudness,
  computeAttainableTargetLufs,
  downsampleMultichannelLoudnessPcm,
  evaluateClipVisemeQa,
  measureIntegratedLufs,
} from '../src/modules/design-hall/tts/voiceQa.ts';

function sineWave(len: number, amp: number, freq = 440, sr = 16_000): Float32Array {
  const out = new Float32Array(len);
  for (let i = 0; i < len; i++) {
    out[i] = amp * Math.sin((2 * Math.PI * freq * i) / sr);
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-34.21 — Stereo loudness measures ALL channels, not only channel 0
// ---------------------------------------------------------------------------

test('OT-34.21: unequal stereo takes with identical left channel get distinct loudness & matched gains', () => {
  const len = 4_000;
  const leftQuiet = sineWave(len, 0.05);
  const rightQuiet = sineWave(len, 0.05);
  const rightLoud = sineWave(len, 0.5);

  const takeAPcm = downsampleMultichannelLoudnessPcm([leftQuiet, rightQuiet]);
  const takeBPcm = downsampleMultichannelLoudnessPcm([leftQuiet, rightLoud]);

  // Snapshot original source PCM to verify compare/cancel never mutates source.
  const origA = Array.from(takeAPcm.slice(0, 16));
  const origB = Array.from(takeBPcm.slice(0, 16));

  const takeA = { takeId: 'take-a', label: 'Take A (quiet R)', versionSeq: 1, samples: takeAPcm };
  const takeB = { takeId: 'take-b', label: 'Take B (loud R)', versionSeq: 2, samples: takeBPcm };

  const attainable = computeAttainableTargetLufs(takeA, takeB, -16);
  const cmp = compareVoiceTakesMatchedLoudness(takeA, takeB, attainable);

  assert.ok(
    cmp.rawLoudnessDiffDb > 12,
    `expected large stereo loudness diff from unequal right channel, got ${cmp.rawLoudnessDiffDb} dB`,
  );
  assert.notEqual(
    cmp.takeA.gainAdjustmentDb,
    cmp.takeB.gainAdjustmentDb,
    'unequal stereo takes must receive distinct loudness-matching gains',
  );

  // Applying matched gains to copies produces identical loudness on both takes.
  const matchedA = measureIntegratedLufs(applyGainToSamples(Array.from(takeAPcm), cmp.takeA.gainAdjustmentDb));
  const matchedB = measureIntegratedLufs(applyGainToSamples(Array.from(takeBPcm), cmp.takeB.gainAdjustmentDb));
  assert.ok(
    Math.abs(matchedA.lufs - matchedB.lufs) < 0.2,
    `expected matched LUFS to align (${matchedA.lufs} vs ${matchedB.lufs})`,
  );

  // Source PCM buffers remain completely unmodified after compare/cancel.
  assert.deepEqual(Array.from(takeAPcm.slice(0, 16)), origA);
  assert.deepEqual(Array.from(takeBPcm.slice(0, 16)), origB);
});

// ---------------------------------------------------------------------------
// OT-34.22 — Empty completed viseme cue list marks ALL words uncovered
// ---------------------------------------------------------------------------

test('OT-34.22: distinguishes unavailable visemes from completed empty cue list and clears on fixed take', () => {
  // 1. Unavailable cue data (`visemes: null`) -> unavailable, no false marks.
  const unavailable = evaluateClipVisemeQa({
    id: 'clip-0',
    text: 'Hello brave world',
    duration_ms: 1500,
    visemes: null,
  });
  assert.equal(unavailable.status, 'unavailable');
  assert.equal(unavailable.coverage, null);

  // 2. Completed empty cue list (`visemes: { cues: [] }`) -> ALL words uncovered!
  const emptyCues = evaluateClipVisemeQa({
    id: 'clip-1',
    text: 'Hello brave world',
    duration_ms: 1500,
    visemes: { cues: [] },
  });
  assert.equal(emptyCues.status, 'analyzed');
  assert.ok(emptyCues.coverage);
  assert.equal(emptyCues.coverage.totalWords, 3);
  assert.equal(emptyCues.coverage.matchedWords, 0);
  assert.equal(emptyCues.coverage.unmatchedWords.length, 3);
  assert.equal(emptyCues.coverage.coveragePct, 0);

  // 3. Corrected take with mouth cues covering all 3 words -> 0 unmatched marks!
  const corrected = evaluateClipVisemeQa({
    id: 'clip-2',
    text: 'Hello brave world',
    duration_ms: 1500,
    visemes: {
      cues: [
        { start: 0.0, end: 0.5, value: 'A' },
        { start: 0.5, end: 1.0, value: 'B' },
        { start: 1.0, end: 1.5, value: 'C' },
      ],
    },
  });
  assert.equal(corrected.status, 'analyzed');
  assert.equal(corrected.coverage?.unmatchedWords.length, 0);
  assert.equal(corrected.coverage?.coveragePct, 100);
});
