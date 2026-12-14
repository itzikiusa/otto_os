#!/usr/bin/env node
// Compare reviewer workload on one predeclared slice of saved observations.
// No product-wide score. The operator retains both originals and the plan.
import { createHash } from 'node:crypto';
import { open } from 'node:fs/promises';
import { readFileSync } from 'node:fs';
import { fraction, scorecard } from './review-scorecard.mjs';

const sha = value => createHash('sha256').update(value).digest('hex');
const text = value => typeof value === 'string' && !!value.trim();
const id = value => text(value) && /^[\w.-]{1,64}$/.test(value);
const digest = value => typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
const date = value => text(value) && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{3})?Z$/.test(value)
  && Number.isFinite(Date.parse(value))
  && new Date(value).toISOString() === (value.includes('.') ? value : value.replace('Z', '.000Z'));
const scopeFields = ['repository', 'revision', 'roots', 'scope', 'policy', 'reviewWindow'];
function requireField(condition) {
  if (!condition) throw new Error('invalid_input');
}

// The caller supplies both paths explicitly. Never open a path from a register.
// Stream the bytes so comparison memory use does not scale with export size.
async function matchesOriginal(path, expected) {
  const file = await open(path, 'r');
  try {
    const before = await file.stat({ bigint: true });
    if (!before.isFile() || !before.size) return false;
    const hash = createHash('sha256');
    for await (const chunk of file.createReadStream({ autoClose: false })) hash.update(chunk);
    const after = await file.stat({ bigint: true });
    return before.size === after.size && before.ctimeNs === after.ctimeNs && hash.digest('hex') === expected;
  } finally {
    await file.close();
  }
}

async function evaluate(plan, saved, planHash, originals) {
  const { claim, owner, language, family, minimumPairs, minimumChange, maxIntervalWidth } = plan;
  requireField(plan.version === 1 && id(claim) && id(owner) && text(language) && text(family)
    && date(plan.registeredAt) && Number.isSafeInteger(minimumPairs) && minimumPairs > 0
    && [minimumChange, maxIntervalWidth].every(n => Number.isFinite(n) && n > 0 && n <= 1));
  const base = { version: 1, claim, owner, planHash, metric: 'repeat_alert_share' };
  const unavailable = reason => ({ ...base, status: 'unsupported', reason });
  if (!saved) return unavailable('no_pair');
  // Comparing two equally changed exports would otherwise pass the mutual
  // scope check even when both came from a different project or period.
  if (!scopeFields.every(key => text(plan.population?.[key]))) return unavailable('population_not_registered');
  const record = JSON.parse(saved);
  const card = scorecard(record);
  base.registerHash = sha(saved);
  if (record.category !== 'saved_review' || record.split !== 'held_out'
    || record.independentExports !== true || record.originalExports !== true) {
    return unavailable('original_independent_exports_required');
  }
  const { left, right } = record;
  if (left.producer.trim().toLowerCase() === right.producer.trim().toLowerCase()
    || left.sha256 === right.sha256) return unavailable('same_source');
  for (const key of ['left', 'right']) {
    const side = record[key];
    if (!digest(side.sha256) || !date(side.capturedAt) || !text(side.roots) || !text(side.ruleSnapshot)
      || !text(side.reviewWindow) || !text(plan[key]) || side.producer !== plan[key]
      || Date.parse(side.capturedAt) <= Date.parse(plan.registeredAt)) return unavailable('missing_provenance');
  }
  if (record.planHash !== planHash
    || scopeFields.some(key => left[key] !== plan.population[key] || right[key] !== plan.population[key])) {
    return unavailable('plan_or_scope_changed');
  }
  if (originals.length) {
    if (!await matchesOriginal(originals[0], left.sha256)) return unavailable('left_export_mismatch');
    if (!await matchesOriginal(originals[1], right.sha256)) return unavailable('right_export_mismatch');
  }
  base.exportIntegrity = originals.length ? 'bytes_matched' : 'declared_only';
  if (card.status !== 'reviewed') return unavailable('review_incomplete');
  const group = card.groups.find(g => g.language === language && g.family === family);
  if (!group) return unavailable('slice_missing');
  const cases = record.cases.filter(c => c.language === language && c.family === family);
  const incidents = new Set();
  let leftOnly = 0, rightOnly = 0;
  const examples = {};
  for (const row of cases) {
    if (!row.left || !row.right) return unavailable('unpaired_case');
    if (!text(row.incidentFamily) || incidents.has(row.incidentFamily.trim())) {
      return unavailable('independent_incidents_required');
    }
    incidents.add(row.incidentFamily.trim());
    const a = row.observations?.left, b = row.observations?.right;
    if ([a, b].some(x => x?.repeated === undefined || x.decisionMs === undefined)) {
      return unavailable('missing_review_measurement');
    }
    if (a.repeated === b.repeated) continue;
    if (a.repeated) leftOnly++; else rightOnly++;
    // A reviewer can resolve a digest against the retained register locally.
    const side = a.repeated ? 'leftOnly' : 'rightOnly';
    examples[side] ??= sha(JSON.stringify([base.registerHash, row.id]));
  }
  const n = cases.length;
  const discordant = fraction(rightOnly, leftOnly + rightOnly);
  const change = (rightOnly - leftOnly) / n;
  const [low, high] = discordant.interval95 ?? [0, 1];
  let status = 'inconclusive';
  let reason = 'no_clear_difference';
  if (n < minimumPairs) reason = 'too_few_pairs';
  else if (!discordant.denominator) reason = 'no_discordant_pairs';
  else if (high - low > maxIntervalWidth) reason = 'uncertainty_too_wide';
  else if (Math.abs(change) < minimumChange) reason = 'below_minimum_change';
  else if (low > 0.5 || high < 0.5) {
    status = low > 0.5 ? 'fewer_left_repeats' : 'more_left_repeats';
    reason = 'paired_difference';
  }
  const cost = side => ({ repeats: side.repeatShare, decisionMs: side.decisionMs });
  return { ...base, status, reason, n, left: cost(group.left), right: cost(group.right),
    leftOnly, rightOnly, rightMinusLeft: change, discordant, examples };
}

try {
  const [plan, register, ...originals] = process.argv.slice(2);
  requireField([3, 4, 6].includes(process.argv.length));
  const raw = readFileSync(plan);
  const result = await evaluate(JSON.parse(raw), register ? readFileSync(register) : null, sha(raw), originals);
  console.log(JSON.stringify(result));
  process.exitCode = result.status === 'fewer_left_repeats' ? 0 : result.status === 'more_left_repeats' ? 1 : 2;
} catch {
  console.log(JSON.stringify({ version: 1, status: 'invalid', reason: 'check_plan_and_register' }));
  process.exitCode = 3;
}
