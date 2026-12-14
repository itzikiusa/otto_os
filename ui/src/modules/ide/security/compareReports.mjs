// Pure saved-document comparison, shared by the local review UI and the CLI.
const record = v => v !== null && typeof v === 'object' && !Array.isArray(v);
const text = v => typeof v === 'string' && v.trim().length > 0;
const position = v => Number.isSafeInteger(v) && v > 0;
const revision = v => typeof v === 'string' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(v);
export class InputError extends Error {}

function identity(run, side, allowUnverified) {
  if (run.properties?.ottoReportedSource !== undefined) throw new InputError('provenance_digest_required');
  const { versionControlProvenance: provenance = [] } = run;
  if (!Array.isArray(provenance) || provenance.length > 1 || (provenance.length && !record(provenance[0]))) {
    throw new InputError('ambiguous_provenance');
  }
  const { repositoryUri, revisionId, mappedTo } = provenance[0] ?? {};
  const repo = repositoryUri === undefined ? side.repo : repositoryUri;
  const rev = revisionId === undefined ? side.revision : revisionId;
  // An explicit opt-in can account for absent fields. A malformed supplied
  // value (including an abbreviated revision) must still stop the comparison.
  if ((!allowUnverified || repo !== undefined) && !text(repo) ||
      (!allowUnverified || rev !== undefined) && !revision(rev)) {
    throw new InputError('repository_and_full_revision_required');
  }
  if ((side.repo !== undefined && repo !== side.repo) ||
      (side.revision !== undefined && (!revision(side.revision) || side.revision.toLowerCase() !== rev.toLowerCase()))) {
    throw new InputError('conflicting_provenance');
  }
  // A report-local absolute root cannot disambiguate different checkout layouts.
  if (mappedTo !== undefined && (!record(mappedTo) || !text(mappedTo.uri) || mappedTo.uriBaseId !== undefined)) {
    throw new InputError('ambiguous_root');
  }
  return { repo, revision: rev?.toLowerCase(), root: mappedTo?.uri };
}

function conflict(a, b) {
  return (a.repo !== undefined && b.repo !== undefined && a.repo !== b.repo)
    || (a.revision !== undefined && b.revision !== undefined && a.revision !== b.revision)
    || a.root !== b.root;
}

function relativePath(uri) {
  if (!text(uri)) return null;
  try {
    const parts = uri.replace(/^\.\//, '').split('/').map(decodeURIComponent);
    // Decode each segment once. Never join an absolute, parent, encoded
    // separator, URL, query, fragment or control character into an output path.
    if (parts.some(part => !/^[\p{L}\p{N}._@+ -]+$/u.test(part) || part === '..' || part === '.' || !part.trim())) return null;
    return parts.join('/');
  } catch {
    return null;
  }
}

function suppression(result) {
  const values = result.suppressions ?? [];
  if (!Array.isArray(values)) throw new InputError('invalid_suppressions');
  if (!values.length) return 'none';
  const statuses = values.map(s => ['accepted', 'rejected', 'underReview'].includes(s?.status) ? s.status : 'unspecified');
  return [...new Set(statuses)].sort().join('+');
}

function index(report, side, allowUnverified) {
  if (report?.version !== '2.1.0' || !Array.isArray(report.runs) || !report.runs.length) {
    throw new InputError('expected_sarif_2_1_0');
  }
  let provenance;
  const lines = new Map();
  const summary = {
    // Preserve the origin of each field, never its value. An explicit
    // fallback fills only the missing fields of individual runs.
    provenance: {
      repository: { reported: 0, supplied: 0, missing: 0 },
      revision: { reported: 0, supplied: 0, missing: 0 },
    },
    runs: report.runs.length, failedRuns: 0, partialExports: 0, unverifiedRuns: 0, missingResultSets: 0, results: 0,
    excludedKinds: 0, unsupportedRoots: 0, unplaced: 0, occurrences: 0, distinctReferences: 0,
    commonOccurrences: 0, ambiguousOccurrences: 0, onlyOccurrences: 0,
  };
  for (const run of report.runs) {
    const driver = run?.tool?.driver;
    if (!text(driver?.name)) throw new InputError('missing_driver');
    const current = identity(run, side, allowUnverified);
    if (provenance && conflict(provenance, current)) throw new InputError('inconsistent_runs');
    const raw = run.versionControlProvenance?.[0];
    const origin = (value, fallback) => value !== undefined ? 'reported' : fallback !== undefined ? 'supplied' : 'missing';
    summary.provenance.repository[origin(raw?.repositoryUri, side.repo)]++;
    summary.provenance.revision[origin(raw?.revisionId, side.revision)]++;
    if (!current.repo || !current.revision) summary.unverifiedRuns++;
    // Retain every previously known field. A later run without provenance
    // must never mask disagreement with another run or the other export.
    provenance = {
      repo: current.repo ?? provenance?.repo,
      revision: current.revision ?? provenance?.revision,
      root: current.root,
    };
    if (run.properties?.ottoIncomplete === true) summary.partialExports++;
    if (run.invocations?.some(i => i.executionSuccessful === false)) summary.failedRuns++;
    if (run.results === undefined) { summary.missingResultSets++; continue; }
    if (!Array.isArray(run.results)) throw new InputError('invalid_results');
    const rules = new Map((driver.rules ?? []).map(r => [r.id, r.defaultConfiguration?.level]));
    for (const result of run.results) {
      summary.results++;
      if (!record(result)) throw new InputError('invalid_result');
      if (result.baselineState === 'absent' || ['pass', 'notApplicable', 'informational'].includes(result.kind)) {
        summary.excludedKinds++;
        continue;
      }
      const physical = Array.isArray(result.locations) && result.locations.length === 1 ? result.locations[0]?.physicalLocation : null;
      const artifact = physical?.artifactLocation;
      const base = artifact?.uriBaseId;
      // Only the primary root has a stable interpretation in both documents.
      // Otto serializes this root as ROOT_0, and escapes even dots in its URIs.
      if (base !== undefined && (base !== 'ROOT_0' || Object.hasOwn(run.originalUriBaseIds ?? {}, base))) {
        summary.unsupportedRoots++;
        continue;
      }
      const file = relativePath(artifact?.uri);
      const { startLine: line, startColumn: column, endLine = line, endColumn } = physical?.region ?? {};
      const rule = result.ruleId ?? driver.rules?.[result.ruleIndex]?.id;
      const originalUnit = driver.name === 'Otto' ? result.properties?.ottoColumnKind : undefined;
      const unit = originalUnit ?? run.columnKind ?? 'utf16CodeUnits';
      if (!file || !position(line) || (column !== undefined && !position(column)) ||
          !position(endLine) || endLine < line || (endColumn !== undefined && !position(endColumn)) ||
          (endLine === line && endColumn < column) || !['utf16CodeUnits', 'unicodeCodePoints'].includes(unit) ||
          !text(rule) || !/^@?[\w.-]+(?:\/[\w.-]+)*$/.test(rule)) {
        summary.unplaced++;
        continue;
      }
      const props = result.properties;
      const source = driver.name === 'Otto' && text(props?.ottoSource?.name) ? props.ottoSource.name : driver.name;
      const engine = source === 'Otto' ? props?.engine ?? null : null;
      const lineKey = JSON.stringify([file, line]);
      const key = JSON.stringify([source, engine, rule, unit, column, endLine, endColumn]);
      if (!lines.has(lineKey)) lines.set(lineKey, new Map());
      const group = lines.get(lineKey);
      if (!group.has(key)) {
        summary.distinctReferences++;
        group.set(key, {
          file, line, column: column ?? null, rule, occurrences: 0, priorities: new Set(), suppressions: new Set(),
          producer: JSON.stringify([source, engine]), range: JSON.stringify([unit, column, endLine, endColumn]),
        });
      }
      const row = group.get(key);
      const level = result.level ?? rules.get(rule);
      row.priorities.add(['none', 'note', 'warning', 'error'].includes(level) ? level : 'unspecified');
      row.suppressions.add(suppression(result));
      row.occurrences++;
      summary.occurrences++;
    }
  }
  return { provenance, summary, lines };
}

const sorted = values => [...values].sort();
const differs = (a, b) => a.size !== b.size || [...a].some(value => !b.has(value));
const describe = row => ({
  file: row.file, rule: row.rule, line: row.line, column: row.column, occurrences: row.occurrences,
  priorities: sorted(row.priorities), suppressions: sorted(row.suppressions),
});

// Compare the remaining sets, without inventing one-to-one pairs between
// unrelated results on a crowded line or exposing producer metadata.
function ambiguousGroup(lhs, rhs) {
  const a = [...lhs.values()];
  const b = [...rhs.values()];
  const changed = field => differs(new Set(a.map(row => row[field])), new Set(b.map(row => row[field])));
  const reasons = [];
  if (changed('producer')) reasons.push('producer');
  if (changed('rule')) reasons.push('rule');
  if (a.some(row => !row.column) || b.some(row => !row.column)) reasons.push('missing_column');
  else if (changed('range') || !reasons.length) reasons.push('location');
  return { reasons, left: a.map(describe), right: b.map(describe) };
}

export function compareReports(a, b, { left = {}, right = {}, details = false, allowUnverified = false } = {}) {
  const l = index(a, left, allowUnverified === true);
  const r = index(b, right, allowUnverified === true);
  if (conflict(l.provenance, r.provenance)) throw new InputError('different_repository_revision_or_root');
  const counts = {
    preciseCommon: 0, ambiguousLines: 0, leftOnly: 0, rightOnly: 0,
    priorityDifferences: 0, suppressionDifferences: 0, multiplicityDifferences: 0,
  };
  const refs = details ? { common: [], ambiguous: [], leftOnly: [], rightOnly: [] } : null;
  for (const line of new Set([...l.lines.keys(), ...r.lines.keys()])) {
    const lhs = l.lines.get(line) ?? new Map();
    const rhs = r.lines.get(line) ?? new Map();
    for (const [key, x] of lhs) {
      const y = rhs.get(key);
      if (!x.column || !y) continue;
      counts.preciseCommon++;
      l.summary.commonOccurrences += x.occurrences;
      r.summary.commonOccurrences += y.occurrences;
      if (x.occurrences !== y.occurrences) counts.multiplicityDifferences++;
      if (differs(x.priorities, y.priorities)) counts.priorityDifferences++;
      if (differs(x.suppressions, y.suppressions)) counts.suppressionDifferences++;
      refs?.common.push({ left: describe(x), right: describe(y) });
      lhs.delete(key);
      rhs.delete(key);
    }
    // Never zip unmatched rows by order or turn a line-only overlap into
    // an exact match. Keep each side's multiplicity visible.
    if (lhs.size && rhs.size) {
      counts.ambiguousLines++;
      for (const row of lhs.values()) l.summary.ambiguousOccurrences += row.occurrences;
      for (const row of rhs.values()) r.summary.ambiguousOccurrences += row.occurrences;
      refs?.ambiguous.push(ambiguousGroup(lhs, rhs));
    } else {
      for (const row of lhs.values()) {
        counts.leftOnly++;
        l.summary.onlyOccurrences += row.occurrences;
        refs?.leftOnly.push(describe(row));
      }
      for (const row of rhs.values()) {
        counts.rightOnly++;
        r.summary.onlyOccurrences += row.occurrences;
        refs?.rightOnly.push(describe(row));
      }
    }
  }
  const unverified = l.summary.unverifiedRuns + r.summary.unverifiedRuns > 0;
  const incomplete = unverified || [l.summary, r.summary].some(s => s.failedRuns || s.partialExports || s.missingResultSets || s.unsupportedRoots || s.unplaced);
  return {
    status: incomplete ? 'incomplete' : 'ok', left: l.summary, right: r.summary, counts,
    ...(unverified ? { reason: 'missing_provenance' } : {}),
    coverage: 'Exported references only. Input coverage is unverified. Differences do not establish misses.',
    ...(refs ? { details: refs } : {}),
  };
}

// Otto exports only digests of the consistently reported source fields.
// Compare on those same bytes in the worker or CLI. Original files and
// comparison notes retain their existing identities. Never display a digest
// as a Git revision or use it to infer a missing field.
export async function compareSavedReports(a, b, options = {}) {
  const tagged = report => Array.isArray(report?.runs) &&
    report.runs.some(run => run?.properties?.ottoReportedSource !== undefined);
  if (!tagged(a) && !tagged(b)) return compareReports(a, b, options);
  const cache = new Map();
  async function digest(value) {
    if (value === undefined) return undefined;
    if (!globalThis.crypto?.subtle) throw new InputError('provenance_digest_unavailable');
    if (!cache.has(value)) {
      const bytes = await globalThis.crypto.subtle.digest('SHA-256', new TextEncoder().encode(value));
      cache.set(value, Array.from(new Uint8Array(bytes), x => x.toString(16).padStart(2, '0')).join(''));
    }
    return cache.get(value);
  }
  async function sideFields(side = {}) {
    // Validate before hashing so that an abbreviated revision can't be
    // transformed into something resembling a full one.
    const source = identity({}, side, true);
    return { repo: await digest(source.repo), revision: await digest(source.revision) };
  }
  async function prepared(report) {
    if (!Array.isArray(report?.runs)) throw new InputError('expected_sarif_2_1_0');
    const runs = [];
    for (const run of report.runs) {
      if (!record(run)) throw new InputError('missing_driver');
      const saved = run.properties?.ottoReportedSource;
      let provenance;
      if (saved !== undefined) {
        if (run.versionControlProvenance !== undefined || !record(saved) ||
            !Object.keys(saved).length || Object.entries(saved).some(([key, value]) =>
              !['repositorySha256', 'revisionSha256'].includes(key) ||
              typeof value !== 'string' || !/^[a-f0-9]{64}$/.test(value))) {
          throw new InputError('ambiguous_provenance');
        }
        provenance = { repositoryUri: saved.repositorySha256, revisionId: saved.revisionSha256 };
      } else {
        const raw = identity(run, {}, true);
        provenance = {
          repositoryUri: await digest(raw.repo), revisionId: await digest(raw.revision),
          mappedTo: run.versionControlProvenance?.[0]?.mappedTo,
        };
      }
      // Copy only the envelope. Results can be large.
      runs.push({ ...run, properties: { ...run.properties, ottoReportedSource: undefined },
        versionControlProvenance: [provenance] });
    }
    return { ...report, runs };
  }
  return compareReports(await prepared(a), await prepared(b), {
    ...options, left: await sideFields(options.left), right: await sideFields(options.right),
  });
}
