// Offline CI check for the saved review-status response. Keep stdout to a
// single JSON object, including on errors. Never echo paths or input text.
import { closeSync, openSync, readSync, readdirSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { basename, join } from 'node:path';

const counts = ['total', 'open', 'in_progress', 'not_relevant', 'false_positives'];
const allowed = new Set([...counts, 'skipped_engines', 'truncated', 'scope_changed']);
const rules = ['max_open', 'max_in_progress', 'max_unreviewed_growth'];
const integer = value => Number.isSafeInteger(value) && value >= 0;
const decimal = /^(0|[1-9][0-9]*)$/;

function options(args) {
  const config = { maxOpen: null };
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '--max-open' && config.maxOpen === null) {
      const value = args[++i];
      if (!decimal.test(value) || !integer(Number(value))) return null;
      config.maxOpen = Number(value);
    } else if (['--previous', '--policy', '--compare-policy', '--projects', '--expect', '--manifest', '--previous-manifest'].includes(arg)) {
      const field = arg === '--previous-manifest' ? 'previousManifest' : arg.slice(2);
      const file = args[++i];
      if (config[field] || !file || file.startsWith('-')) return null;
      config[field] = file;
    } else if (!config.current && arg && (arg === '-' || !arg.startsWith('-'))) {
      config.current = arg;
    } else return null;
  }
  if ((config.policy && config.maxOpen !== null) || (config.projects && config.current)) return null;
  if (!!config.expect !== !!config.manifest || !!config.previousManifest !== !!(config.expect && config.previous)) return null;
  config.current = config.projects ?? config.current ?? '-';
  return config;
}

// An aggregate fits in a few hundred bytes. Bound the read even
// when someone accidentally supplies a full, multi-gigabyte report via stdin.
const bytes = Buffer.alloc(64 * 1024 + 1);
function readBytes(path, buffer) {
  const fd = path === '-' ? 0 : openSync(path, 'r');
  let used = 0;
  try {
    while (used < buffer.length) {
      const n = readSync(fd, buffer, used, buffer.length - used);
      if (!n) break;
      used += n;
    }
  } finally {
    if (path !== '-') closeSync(fd);
  }
  return used === buffer.length ? null : buffer.subarray(0, used);
}

function readFlatObject(path, fields, sha256) {
  const raw = readBytes(path, bytes);
  if (!raw) return null;
  if (sha256 && digest(raw) !== sha256) return 'artifact_mismatch';
  const text = raw.toString('utf8');
  const value = JSON.parse(text, (_key, item, context) => {
    // Reject fractional and exponential tokens before floating-point rounding
    // can turn a malformed count into an apparently valid integer.
    if (typeof item === 'number' && !decimal.test(context.source)) return null;
    return item;
  });
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const keys = Object.keys(value);
  if (keys.some(key => !fields.has(key))) return null;
  // Only flat, numeric/boolean values and fixed field names are allowed.
  // Each colon must therefore correspond to one distinct key.
  if (text.split(':').length !== keys.length + 1) return null;
  return value;
}

function readAggregate(path, sha256) {
  const value = readFlatObject(path, allowed, sha256);
  if (value === 'artifact_mismatch') return value;
  if (!value) return null;
  if (typeof value.truncated !== 'boolean' || !integer(value.skipped_engines)) return null;
  if (Object.hasOwn(value, 'scope_changed') && typeof value.scope_changed !== 'boolean') return null;
  for (const key of counts) {
    if (key === 'false_positives' && !Object.hasOwn(value, key)) continue;
    if (!integer(value[key])) return null;
  }
  if (value.open + value.in_progress + value.not_relevant !== value.total
    || value.false_positives > value.not_relevant) return null;
  return value;
}

function policyFor(config) {
  if (!config.policy) return config.maxOpen === null ? {} : { max_open: config.maxOpen };
  const policy = readFlatObject(config.policy, new Set(['version', ...rules]));
  if (!policy || policy.version !== 1) return null;
  const selected = rules.filter(rule => Object.hasOwn(policy, rule));
  if (!selected.length || selected.some(rule => !integer(policy[rule]))) return null;
  if (selected.includes('max_unreviewed_growth') && !config.previous) return null;
  return policy;
}

// With --expect the build supplies a separate description of the intended
// inputs. Never derive it from the manifest that accompanies the reports.
const digest = data => createHash('sha256').update(data).digest('hex');
const hex = value => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const id = value => typeof value === 'string' && !!value.trim() && !/[\u0000-\u001f]/.test(value);
const shape = (value, keys) => value !== null && typeof value === 'object' && !Array.isArray(value)
  && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
const invalid = reason => [3, { status: 'invalid_input', reason }];

function metadata(path) {
  // A multi-project manifest can exceed the aggregate's 64 KiB limit.
  const raw = readBytes(path, Buffer.alloc(4 * 1024 * 1024 + 1));
  if (!raw) return null;
  const text = new TextDecoder('utf-8', { fatal: true }).decode(raw);
  // Count JSON members outside of quoted strings, then count surviving
  // members. This also catches duplicate keys with differing escape spellings.
  let quoted = false, members = 0;
  for (let i = 0; i < text.length; i++) {
    if (quoted && text[i] === '\\') i++;
    else if (text[i] === '"') quoted = !quoted;
    else if (!quoted && text[i] === ':') members++;
  }
  const doc = JSON.parse(text, (_key, value, context) => {
    if (value && typeof value === 'object' && !Array.isArray(value)) members -= Object.keys(value).length;
    if (typeof value === 'number' && !decimal.test(context.source)) return null;
    return value;
  });
  return members === 0 ? doc : null;
}

function indexProjects(rows, kind) {
  if (!Array.isArray(rows) || !rows.length) return null;
  const index = new Map(), roots = new Set();
  for (const row of rows) {
    const fields = ['file', 'repository', 'roots', 'revision'];
    if (kind === 'paired') fields.push('previous_revision');
    if (kind === 'manifest') fields.push('sha256');
    if (!shape(row, fields) || !id(row.file) || !row.file.endsWith('.json') || /[\\/]/.test(row.file)
      || index.has(row.file) || !id(row.repository) || !id(row.revision)
      || (kind === 'paired' && !id(row.previous_revision))
      || (kind === 'manifest' && !hex(row.sha256))
      || !Array.isArray(row.roots) || !row.roots.length || !row.roots.every(id)) return null;
    for (const root of row.roots) {
      const key = JSON.stringify([row.repository, root]);
      if (roots.has(key)) return null;
      roots.add(key);
    }
    index.set(row.file, { ...row, roots: JSON.stringify(row.roots.toSorted()) });
  }
  return index;
}

function verifyJob(config, policy) {
  const expected = metadata(config.expect);
  const sides = config.previous ? ['current', 'previous'] : ['current'];
  const fields = ['version', 'configuration_sha256', 'max_age_seconds', 'policy', 'projects', ...sides];
  if (!shape(expected, fields) || expected.version !== 1 || !hex(expected.configuration_sha256)
    || !integer(expected.max_age_seconds) || expected.max_age_seconds < 1
    || sides.some(side => !shape(expected[side], ['run_id', 'build_id'])
      || !id(expected[side].run_id) || !id(expected[side].build_id))) return invalid('invalid_expectation');
  if (config.previous && expected.current.run_id === expected.previous.run_id) return invalid('reused_run');
  if (!shape(expected.policy, Object.keys(policy))
    || Object.keys(policy).some(key => expected.policy[key] !== policy[key])) return invalid('policy_mismatch');
  const scope = indexProjects(expected.projects, config.previous ? 'paired' : 'single');
  if (!scope || (!config.projects && scope.size !== 1)) return invalid('invalid_scope');

  const artifacts = {}, proof = { version: 1, mode: 'saved_counts', projects: scope.size };
  const now = Date.now();
  for (const side of sides) {
    const fail = (reason, code = 3) => [code, { status: code === 2 ? 'incomplete' : 'invalid_input', source: side, reason }];
    const manifest = metadata(side === 'current' ? config.manifest : config.previousManifest);
    if (!shape(manifest, ['version', 'configuration_sha256', 'run_id', 'build_id', 'started_ms',
      'finished_ms', 'complete', 'projects']) || manifest.version !== 1
      || typeof manifest.complete !== 'boolean') return fail('invalid_manifest');
    for (const key of ['build_id', 'run_id']) {
      if (expected[side][key] !== manifest[key]) return fail(key + '_mismatch');
    }
    if (manifest.configuration_sha256 !== expected.configuration_sha256) return fail('configuration_mismatch');
    if (!manifest.complete) return fail('unfinished_run', 2);
    const { started_ms: start, finished_ms: end } = manifest;
    if (!integer(start) || !integer(end) || start > end || end > now) return fail('invalid_time');
    if ((now - end) / 1000 > expected.max_age_seconds) return fail('expired_run', 2);
    if (side === 'previous' && end > proof.current.finished_ms) return fail('baseline_newer_than_current');
    const projects = indexProjects(manifest.projects, 'manifest');
    if (!projects || projects.size !== scope.size) return fail('project_set_mismatch');
    for (const [file, wanted] of scope) {
      const actual = projects.get(file);
      if (!actual) return fail('project_set_mismatch');
      if (actual.repository !== wanted.repository || actual.roots !== wanted.roots) return fail('scope_mismatch');
      if (actual.revision !== (side === 'current' ? wanted.revision : wanted.previous_revision)) return fail('revision_mismatch');
    }
    if (!config.projects && config[side] !== '-' && !projects.has(basename(config[side]))) return fail('file_mismatch');
    artifacts[side] = projects;
    // Only expose a stable run reference. Build and repository names stay private.
    proof[side] = { run_sha256: digest(manifest.run_id), finished_ms: end };
  }
  return [0, { artifacts, proof }];
}

function difference({ current, previous }) {
  return previous ? Object.fromEntries(counts.map(key => [
    key, current[key] === null || previous[key] === null ? null : current[key] - previous[key],
  ])) : null;
}

function evaluatePair(config, policy, artifacts, totals) {
  const reports = {};
  for (const source of ['current', 'previous']) {
    if (!config[source]) continue;
    let data;
    const project = config.file ?? artifacts?.[source].keys().next().value;
    try { data = readAggregate(config[source], artifacts?.[source].get(project).sha256); } catch { /* Never emit parser or OS error messages. */ }
    if (data === 'artifact_mismatch') return [3, { status: 'invalid_input', source, reason: data }];
    if (!data) return [3, { status: 'invalid_input', source }];
    const { truncated, skipped_engines, scope_changed } = data;
    const values = Object.fromEntries(counts.map(key => [key, data[key] ?? null]));
    if (truncated || skipped_engines > 0 || scope_changed) {
      return [2, { status: 'incomplete', source, counts: values, truncated, skipped_engines,
        ...(scope_changed ? { scope_changed } : {}) }];
    }
    reports[source] = values;
  }
  if (totals) {
    for (const source of Object.keys(reports)) {
      const sum = totals[source], values = reports[source];
      // All other counts are subsets of total, so this bounds each addition.
      if (!integer(sum.total + values.total)) return [3, { status: 'invalid_input', source, reason: 'overflow' }];
      for (const key of counts) sum[key] = sum[key] === null || values[key] === null ? null : sum[key] + values[key];
    }
  }
  const { current } = reports;
  const delta = difference(reports);
  const active = decide(policy, current, delta);
  if (active === null) return [3, { status: 'invalid_policy' }];
  const result = { status: active.status, counts: current, checks: active.checks, delta };
  if (config.preview) {
    const proposed = decide(config.preview, current, delta);
    if (!proposed) return [3, { status: 'invalid_policy' }];
    result.preview = { version: 1, ...proposed, changed: active.status !== proposed.status };
  }
  return [active.status === 'policy_failed' ? 1 : 0, result];
}

// Compare thresholds against a single read, even when the input is stdin.
// The selected policy alone determines the exit code.
function decide(policy, current, delta) {
  const measured = { max_open: current.open, max_in_progress: current.in_progress, max_unreviewed_growth: delta?.open };
  const checks = [];
  for (const rule of rules) {
    if (!Object.hasOwn(policy, rule)) continue;
    const actual = measured[rule], limit = policy[rule];
    if (!Number.isSafeInteger(actual)) return null;
    checks.push({ rule, actual, limit, passed: actual <= limit });
  }
  const failed = checks.some(check => !check.passed);
  const status = !checks.length ? 'reported' : failed ? 'policy_failed' : 'passed';
  return { status, checks };
}

function evaluateProjects(config, policy, artifacts) {
  const files = {}, totals = {};
  for (const source of ['current', 'previous']) {
    if (!config[source]) continue;
    const entries = new Map();
    try {
      for (const item of readdirSync(config[source], { withFileTypes: true })) {
        if (item.name.endsWith('.json')) entries.set(item.name, item.isFile() ? join(config[source], item.name) : null);
      }
    } catch {
      return [3, { status: 'invalid_input', source, reason: 'invalid_directory' }];
    }
    if (!entries.size) return [3, { status: 'invalid_input', source, reason: 'empty_directory' }];
    const expected = artifacts?.[source];
    if (expected && (entries.size !== expected.size || [...expected.keys()].some(name => !entries.has(name)))) {
      return [3, { status: 'invalid_input', source, reason: 'project_set_mismatch' }];
    }
    files[source] = entries;
    totals[source] = Object.fromEntries(counts.map(key => [key, 0]));
  }

  // The sorted union gives each project a stable ordinal even when one side
  // is missing. Never expose project names or paths in the Jenkins result.
  const names = [...new Set([...files.current.keys(), ...(files.previous?.keys() ?? [])])].sort();
  let code = 0;
  const failures = [], comparisons = [];
  for (const [index, name] of names.entries()) {
    const ordinal = index + 1;
    const source = Object.keys(files).find(side => !files[side].get(name));
    if (source) {
      const reason = files[source].has(name) ? 'invalid_file' : 'missing_project';
      failures.push({ ordinal, status: 'invalid_input', source, reason });
      code = 3;
      continue;
    }
    const [exit, result] = evaluatePair({ file: name, preview: config.preview, current: files.current.get(name), previous: files.previous?.get(name) }, policy, artifacts, totals);
    const { preview, ...active } = result;
    if (exit) failures.push({ ordinal, ...active });
    if (preview) comparisons.push({ ordinal, active: { status: active.status, checks: active.checks }, proposed: preview });
    code = Math.max(code, exit);
  }
  const status = [Object.keys(policy).length ? 'passed' : 'reported', 'policy_failed', 'incomplete', 'invalid_input'][code];
  const complete = code < 2;
  return [code, {
    status, projects: names.length, counts: complete ? totals.current : null,
    delta: complete ? difference(totals) : null, failures,
    ...(config.preview && complete ? { preview: {
      version: 1, changed: comparisons.filter(row => row.proposed.changed).length,
      status: comparisons.some(row => row.proposed.status === 'policy_failed') ? 'policy_failed' : 'passed',
      comparisons,
    } } : {}),
  }];
}

function evaluate(args) {
  const config = options(args);
  if (!config) return [3, { status: 'invalid_arguments' }];
  let policy;
  try { policy = policyFor(config); } catch { /* Paths and input are private. */ }
  if (!policy) return [3, { status: 'invalid_policy' }];
  if (config['compare-policy']) {
    try { config.preview = policyFor({ policy: config['compare-policy'], previous: config.previous }); } catch { /* No path in errors. */ }
    if (!config.preview) return [3, { status: 'invalid_policy', source: 'proposed' }];
  }
  const check = config.projects ? evaluateProjects : evaluatePair;
  if (!config.expect) return check(config, policy);
  try {
    const [exit, verified] = verifyJob(config, policy);
    if (exit) return [exit, verified];
    const [code, result] = check(config, policy, verified.artifacts);
    if (code < 2) result.provenance = verified.proof;
    return [code, result];
  } catch {
    return invalid('invalid_metadata');
  }
}

const [code, result] = evaluate(process.argv.slice(2));
process.exitCode = code;
process.stdout.write(JSON.stringify(result) + '\n');
