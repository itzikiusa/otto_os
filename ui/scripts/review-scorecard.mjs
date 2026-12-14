#!/usr/bin/env node
// Grade already-labelled report observations, never source files or live tools.
// A report export alone cannot establish a reference set or reviewer agreement.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

class Invalid extends Error {}
function requireValue(condition, reason) {
  if (!condition) throw new Invalid(reason);
}
const text = v => typeof v === 'string' && v.trim().length > 0;
const verdicts = ['confirmed', 'incorrect', 'accepted', 'duplicate', 'irrelevant', 'undecided'];
const reasons = ['scope', 'version', 'policy', 'suppression', 'grouping', 'import_loss', 'evidence', 'disagreement', 'unknown'];
export function disposition(row) {
  requireValue(Array.isArray(row.reviews) && row.reviews.length <= 2, 'invalid_reviews');
  const reviewers = new Set();
  for (const decision of [...row.reviews, ...(row.resolution ? [row.resolution] : [])]) {
    requireValue(text(decision?.reviewer) && text(decision?.evidence) && verdicts.includes(decision?.verdict), 'invalid_decision');
    const key = decision.reviewer.trim().toLowerCase();
    requireValue(!reviewers.has(key), 'repeated_reviewer');
    reviewers.add(key);
  }
  const [a, b] = row.reviews;
  const conflict = !!b && a.verdict !== b.verdict;
  if (row.resolution) requireValue(conflict, 'unexpected_resolution');
  return { conflict, verdict: conflict ? row.resolution?.verdict ?? 'undecided' : b?.verdict ?? 'undecided' };
}

// Wilson score interval for a proportion. Zero eligible observations means
// unavailable, including the common case of an unreviewed empty report.
export function fraction(n, d) {
  if (!d) return { numerator: n, denominator: d, value: null, interval95: null };
  const p = n / d;
  const z = 1.959963984540054;
  const z2 = z * z;
  const center = (p + z2 / (2 * d)) / (1 + z2 / d);
  const radius = z * Math.sqrt((p * (1 - p) + z2 / (4 * d)) / d) / (1 + z2 / d);
  return { numerator: n, denominator: d, value: p,
    interval95: [n === 0 ? 0 : Math.max(0, center - radius), n === d ? 1 : Math.min(1, center + radius)] };
}

const empty = () => Object.fromEntries(verdicts.map(key => [key, 0]));
const measurements = () => ({ counts: empty(), complete: 0, checked: 0, repeat: 0, compared: 0,
  decisions: 0, decisionMs: 0 });
const runFields = ['runtimeMs', 'cpuMs', 'peakBytes', 'modelCalls'];
const caseFields = ['evidenceComplete', 'repeated', 'decisionMs'];
function validate(value, fields) {
  requireValue(value && typeof value === 'object' && !Array.isArray(value) && text(value.source)
    && Object.keys(value).every(k => k === 'source' || fields.includes(k))
    && fields.some(k => Object.hasOwn(value, k)), 'invalid_measurement');
  for (const k of fields) {
    if (!Object.hasOwn(value, k)) continue;
    const v = value[k];
    requireValue(k === 'evidenceComplete' || k === 'repeated'
      ? typeof v === 'boolean' : Number.isSafeInteger(v) && v >= 0, 'invalid_measurement');
  }
}
function runMetrics(side) {
  if (side.metrics !== undefined) validate(side.metrics, runFields);
  return Object.fromEntries(runFields.map(key => [key, side.metrics?.[key] ?? null]));
}
function record(target, verdict, observation) {
  target.counts[verdict]++;
  if (observation === undefined) return;
  validate(observation, caseFields);
  if (observation.evidenceComplete !== undefined) {
    target.checked++;
    if (observation.evidenceComplete) target.complete++;
  }
  if (observation.repeated !== undefined) {
    target.compared++;
    if (observation.repeated) target.repeat++;
  }
  if (observation.decisionMs !== undefined) {
    requireValue(verdict !== 'undecided', 'unresolved_decision_time');
    target.decisions++;
    target.decisionMs += observation.decisionMs;
    requireValue(Number.isSafeInteger(target.decisionMs), 'invalid_measurement');
  }
}
function measures(data, positives) {
  const { counts } = data;
  const eligible = counts.confirmed + counts.incorrect;
  const reported = Object.values(counts).reduce((sum, x) => sum + x, 0);
  return {
    reported, counts,
    precision: fraction(counts.confirmed, eligible),
    incorrectShare: fraction(counts.incorrect, eligible),
    unresolvedShare: fraction(counts.undecided, reported),
    evidenceCompleteness: fraction(data.complete, data.checked),
    repeatShare: fraction(data.repeat, data.compared),
    decisionMs: { count: data.decisions, total: data.decisions ? data.decisionMs : null,
      mean: data.decisions ? data.decisionMs / data.decisions : null },
    recall: positives === null ? null : fraction(counts.confirmed, positives),
  };
}

export function scorecard(input) {
  requireValue(input?.version === 1 && ['lint', 'saved_review'].includes(input.category)
    && ['sample', 'reference'].includes(input.sampling) && text(input.samplingNote)
    && Array.isArray(input.cases) && input.cases.length > 0, 'invalid_register');
  for (const side of [input.left, input.right]) {
    requireValue(['report', 'producer', 'version', 'configuration', 'repository', 'revision', 'scope', 'policy']
      .every(field => text(side?.[field])) && side.complete === true, 'incomplete_report');
  }
  requireValue(input.left.report.trim() !== input.right.report.trim(), 'same_report');
  for (const field of ['repository', 'revision', 'scope', 'policy']) {
    requireValue(input.left[field] === input.right[field], field + '_mismatch');
  }
  const reference = input.sampling === 'reference';
  if (reference) requireValue(text(input.referenceSet) && input.independent === true, 'missing_reference_set');
  const seen = new Set();
  const strata = new Map();
  const reasonCounts = Object.fromEntries(reasons.map(key => [key, 0]));
  const paired = { both: 0, leftOnly: 0, rightOnly: 0, neither: 0 };
  let unresolved = 0, disagreements = 0;
  for (const item of input.cases) {
    requireValue(text(item?.id) && text(item.language) && text(item.family), 'invalid_case');
    requireValue(!seen.has(item.id.trim()), 'duplicate_case');
    seen.add(item.id.trim());
    const { left, right, language, family } = item;
    requireValue(typeof left === 'boolean' && typeof right === 'boolean' && (reference || left || right), 'invalid_membership');
    paired[left ? right ? 'both' : 'leftOnly' : right ? 'rightOnly' : 'neither']++;
    if (left !== right) {
      requireValue(reasons.includes(item.reason) && text(item.explanation)
        && (item.reason === 'unknown' || text(item.causeEvidence)), 'missing_difference_reason');
      reasonCounts[item.reason]++;
    }
    const key = JSON.stringify([language, family]);
    if (!strata.has(key)) strata.set(key, { language, family, left: measurements(), right: measurements(), truth: empty() });
    const group = strata.get(key);
    const { conflict, verdict } = disposition(item);
    if (conflict) disagreements++;
    if (verdict === 'undecided') unresolved++;
    group.truth[verdict]++;
    if (item.observations !== undefined) {
      const obs = item.observations;
      requireValue(obs && typeof obs === 'object' && !Array.isArray(obs)
        && Object.keys(obs).length && Object.keys(obs).every(k => (k === 'left' && left) || (k === 'right' && right)),
      'invalid_observation_side');
    }
    if (left) record(group.left, verdict, item.observations?.left);
    if (right) record(group.right, verdict, item.observations?.right);
  }
  const complete = !unresolved && !reasonCounts.unknown;
  return {
    version: 1, category: input.category, sampling: input.sampling, status: complete ? 'reviewed' : 'incomplete',
    cases: seen.size, paired, disagreements, unresolved, reasonCounts,
    runMetrics: { left: runMetrics(input.left), right: runMetrics(input.right) },
    groups: Array.from(strata.values(), group => {
      const positives = reference && !group.truth.undecided ? group.truth.confirmed : null;
      return { language: group.language, family: group.family, decisions: group.truth,
        left: measures(group.left, positives), right: measures(group.right, positives) };
    }),
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    requireValue(process.argv.length === 3, 'expected_one_register');
    const result = scorecard(JSON.parse(readFileSync(process.argv[2], 'utf8')));
    console.log(JSON.stringify(result));
    process.exitCode = result.status === 'reviewed' ? 0 : 2;
  } catch (error) {
    console.log(JSON.stringify({ status: 'invalid', reason: error instanceof Invalid ? error.message : 'invalid_register' }));
    process.exitCode = 3;
  }
}
