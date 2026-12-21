// Pure blinded paired A/B scoring math and promote-gate categorization
// (zero browser/DOM dependencies so both Svelte components and Node unit tests
// import the exact same implementation). Mirrors `crates/otto-server/src/eval_score.rs`.

export interface BlindedJudgmentInput {
  score_x: number;
  score_y: number;
  winner: 'x' | 'y' | 'tie' | string;
  rationale?: string;
}

export interface PairedExampleInput {
  example_id: string;
  task?: string;
  forward_x_is_a: boolean;
  forward: BlindedJudgmentInput;
  reversed?: BlindedJudgmentInput | null;
}

export interface PairedExampleReport {
  example_id: string;
  task: string;
  forward_winner: 'a' | 'b' | 'tie';
  reversed_winner?: 'a' | 'b' | 'tie';
  order_unstable: boolean;
  position_bias_detected: boolean;
  score_a_mean: number;
  score_b_mean: number;
  paired_delta: number;
  order_flip_gap: number;
  forward_rationale?: string;
  reversed_rationale?: string;
}

export interface BlindedPairReport {
  candidate_a: string;
  candidate_b: string;
  seed: number;
  verdict: 'winner_a' | 'winner_b' | 'unstable' | 'conflicting' | 'tie';
  winner?: string | null;
  winner_withheld: boolean;
  mean_delta: number;
  variance: number;
  std_dev: number;
  std_error: number;
  a_wins: number;
  b_wins: number;
  ties: number;
  unstable_count: number;
  stability_rate: number;
  reasons: string[];
  examples: PairedExampleReport[];
}

function clampScore(n: number): number {
  if (!Number.isFinite(n)) return 0;
  return Math.max(0, Math.min(100, n));
}

function deblindJudgment(
  j: BlindedJudgmentInput,
  xIsA: boolean,
): { scoreA: number; scoreB: number; winner: 'a' | 'b' | 'tie'; rawSlot: 'x' | 'y' | 'tie' } {
  const sx = clampScore(j.score_x);
  const sy = clampScore(j.score_y);
  const scoreA = xIsA ? sx : sy;
  const scoreB = xIsA ? sy : sx;
  const normalized = (j.winner ?? '').trim().toLowerCase();
  let rawSlot: 'x' | 'y' | 'tie';
  if (normalized === 'x' || normalized === 'candidate_x' || normalized === 'candidate x' || normalized === 'first') {
    rawSlot = 'x';
  } else if (normalized === 'y' || normalized === 'candidate_y' || normalized === 'candidate y' || normalized === 'second') {
    rawSlot = 'y';
  } else if (normalized === 'tie' || normalized === 'draw' || normalized === 'equal') {
    rawSlot = 'tie';
  } else if (Math.abs(sx - sy) < 1e-6) {
    rawSlot = 'tie';
  } else {
    rawSlot = sx > sy ? 'x' : 'y';
  }
  const winner: 'a' | 'b' | 'tie' =
    rawSlot === 'x' ? (xIsA ? 'a' : 'b') : rawSlot === 'y' ? (xIsA ? 'b' : 'a') : 'tie';
  return { scoreA, scoreB, winner, rawSlot };
}

/**
 * Pure de-blinding scorer mirroring `eval_score::score_blinded_pairs`.
 * Reversed-order verdict flips or conflicting matched examples withhold a winner.
 */
export function scoreBlindedPairs(
  candidateA: string,
  candidateB: string,
  seed: number,
  pairs: PairedExampleInput[],
): BlindedPairReport {
  if (pairs.length === 0) {
    return {
      candidate_a: candidateA,
      candidate_b: candidateB,
      seed,
      verdict: 'tie',
      winner: null,
      winner_withheld: true,
      mean_delta: 0,
      variance: 0,
      std_dev: 0,
      std_error: 0,
      a_wins: 0,
      b_wins: 0,
      ties: 0,
      unstable_count: 0,
      stability_rate: 1,
      reasons: ['no matched examples provided'],
      examples: [],
    };
  }

  const examples: PairedExampleReport[] = [];
  const deltas: number[] = [];
  let aWins = 0;
  let bWins = 0;
  let ties = 0;
  let unstableCount = 0;
  let missingReversedCount = 0;
  const unstableIds: string[] = [];
  const missingReversedIds: string[] = [];
  const biasIds: string[] = [];

  for (const p of pairs) {
    const fwd = deblindJudgment(p.forward, p.forward_x_is_a);
    const fwdDelta = fwd.scoreB - fwd.scoreA;

    let revWinner: 'a' | 'b' | 'tie' | undefined;
    let orderUnstable = false;
    let missingRev = false;
    let positionBias = false;
    let scoreAMean = fwd.scoreA;
    let scoreBMean = fwd.scoreB;
    let orderFlipGap = 0;
    let revRationale: string | undefined;

    if (p.reversed) {
      const rev = deblindJudgment(p.reversed, !p.forward_x_is_a);
      const revDelta = rev.scoreB - rev.scoreA;
      revWinner = rev.winner;
      orderUnstable = fwd.winner !== rev.winner;
      positionBias = fwd.rawSlot !== 'tie' && fwd.rawSlot === rev.rawSlot;
      scoreAMean = (fwd.scoreA + rev.scoreA) / 2;
      scoreBMean = (fwd.scoreB + rev.scoreB) / 2;
      orderFlipGap = Math.abs(fwdDelta - revDelta);
      if (p.reversed.rationale?.trim()) revRationale = p.reversed.rationale.trim();
    } else {
      // Forward-only result (score-only or failed reversed judge call) has NOT
      // verified order stability and must never crown a blinded winner.
      orderUnstable = true;
      missingRev = true;
    }

    const pairedDelta = scoreBMean - scoreAMean;
    deltas.push(pairedDelta);

    if (missingRev) {
      missingReversedCount++;
      missingReversedIds.push(p.example_id);
      unstableCount++;
    } else if (orderUnstable) {
      unstableCount++;
      unstableIds.push(p.example_id);
      if (positionBias) biasIds.push(p.example_id);
    } else if (fwd.winner === 'a') {
      aWins++;
    } else if (fwd.winner === 'b') {
      bWins++;
    } else {
      ties++;
    }

    examples.push({
      example_id: p.example_id,
      task: p.task ?? '',
      forward_winner: fwd.winner,
      reversed_winner: revWinner,
      order_unstable: orderUnstable,
      position_bias_detected: positionBias,
      score_a_mean: scoreAMean,
      score_b_mean: scoreBMean,
      paired_delta: pairedDelta,
      order_flip_gap: orderFlipGap,
      forward_rationale: p.forward.rationale ?? '',
      reversed_rationale: revRationale,
    });
  }

  const n = deltas.length;
  const meanDelta = deltas.reduce((s, d) => s + d, 0) / n;
  const variance =
    n >= 2 ? deltas.reduce((s, d) => s + (d - meanDelta) ** 2, 0) / (n - 1) : 0;
  const stdDev = Math.sqrt(variance);
  const stdError = n >= 2 ? stdDev / Math.sqrt(n) : 0;
  const stabilityRate = 1 - unstableCount / n;

  const MIN_DECISIVE_DELTA = 2.0;
  const reasons: string[] = [];
  let verdict: BlindedPairReport['verdict'];
  let winner: string | null = null;

  if (missingReversedCount > 0) {
    reasons.push(
      `reversed-order blinded judgment missing on ${missingReversedCount} of ${n} example(s): ${missingReversedIds.join(', ')} — winner withheld until both orderings produce independent judgments`,
    );
    if (unstableIds.length > 0) {
      reasons.push(
        `unstable verdict on ${unstableIds.length} example(s) after reversing candidate order: ${unstableIds.join(', ')}`,
      );
    }
    verdict = 'unstable';
  } else if (unstableCount > 0) {
    reasons.push(
      `unstable verdict on ${unstableCount} of ${n} matched example(s) after reversing candidate order: ${unstableIds.join(', ')}`,
    );
    if (biasIds.length > 0) {
      reasons.push(
        `position bias detected (evaluator favored the same presentation slot when swapped): ${biasIds.join(', ')}`,
      );
    }
    verdict = 'unstable';
  } else if (aWins > 0 && bWins > 0) {
    reasons.push(
      `conflicting evidence across matched examples (${candidateA} won ${aWins}, ${candidateB} won ${bWins}; mean delta ${meanDelta >= 0 ? '+' : ''}${meanDelta.toFixed(2)}, SE ${stdError.toFixed(2)})`,
    );
    verdict = 'conflicting';
  } else if (
    Math.abs(meanDelta) < MIN_DECISIVE_DELTA ||
    (n >= 2 && Math.abs(meanDelta) <= stdError)
  ) {
    reasons.push(
      `paired delta (${meanDelta >= 0 ? '+' : ''}${meanDelta.toFixed(2)}, SE ${stdError.toFixed(2)}) does not exceed noise threshold (${MIN_DECISIVE_DELTA.toFixed(1)})`,
    );
    verdict = 'tie';
  } else if (meanDelta > 0 && bWins >= aWins) {
    verdict = 'winner_b';
    winner = candidateB;
  } else if (meanDelta < 0 && aWins >= bWins) {
    verdict = 'winner_a';
    winner = candidateA;
  } else {
    reasons.push(
      `win counts (${candidateA}=${aWins}, ${candidateB}=${bWins}) conflict with mean paired delta (${meanDelta >= 0 ? '+' : ''}${meanDelta.toFixed(2)})`,
    );
    verdict = 'conflicting';
  }

  return {
    candidate_a: candidateA,
    candidate_b: candidateB,
    seed,
    verdict,
    winner,
    winner_withheld: winner == null,
    mean_delta: meanDelta,
    variance,
    std_dev: stdDev,
    std_error: stdError,
    a_wins: aWins,
    b_wins: bWins,
    ties,
    unstable_count: unstableCount,
    stability_rate: stabilityRate,
    reasons,
    examples,
  };
}

export interface CategorizedGateReasons {
  deterministic: string[];
  heldOut: string[];
  other: string[];
}

/** Group promote-gate block reasons so failing deterministic fixtures and
 *  missing/failing held-out tasks stand out immediately in the Promote modal. */
export function classifyGateReasons(reasons: string[]): CategorizedGateReasons {
  const deterministic: string[] = [];
  const heldOut: string[] = [];
  const other: string[] = [];
  for (const r of reasons) {
    const lower = r.toLowerCase();
    if (lower.includes('held-out') || lower.includes('held out') || lower.includes('holdout')) {
      heldOut.push(r);
    } else if (lower.includes('deterministic') || lower.includes('fixture') || lower.includes('lint check')) {
      deterministic.push(r);
    } else {
      other.push(r);
    }
  }
  return { deterministic, heldOut, other };
}
