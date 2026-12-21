// Provenance-aware SARIF 2.1.0 release comparison helper for IDE Security views.
// Distinguishes code changes from scanner binary upgrades, rule-pack changes,
// dropped rules (lost coverage), and advisory database updates.

export type DeltaAttribution =
  | 'code_change'
  | 'scanner_or_rule_change'
  | 'db_update'
  | 'mixed_code_and_tool_change';

export type ReleaseFindingDisposition =
  | 'persisted'
  | 'fixed'
  | 'lost_coverage'
  | 'disappeared_on_tool_or_db_change'
  | 'introduced'
  | 'introduced_by_tool_or_db_change';

export interface SarifExtensionProvenance {
  name: string;
  version: string;
  rulePackRevision: string | null;
  dbUpdatedAt: string | null;
  dbDigest: string | null;
  /**
   * Explicit active rule set when recorded by the scanner (including `[]` for
   * zero active rules), or `null` when rule coverage was not reported.
   */
  activeRules: string[] | null;
}

export interface SarifReleaseDelta {
  fingerprint: string;
  rule: string;
  engine: string;
  check: string;
  path: string;
  line: number | null;
  disposition: ReleaseFindingDisposition;
  attribution: DeltaAttribution;
  reason: string;
}

export interface SarifCoverageChange {
  engine: string;
  droppedRules: string[];
  addedRules: string[];
  engineMissingOrFailed: boolean;
  versionChanged: [string, string] | null;
  rulePackChanged: [string | null, string | null] | null;
  dbChanged: [string | null, string | null] | null;
}

export interface SarifReleaseComparison {
  identicalCode: boolean | null;
  coverageChanges: SarifCoverageChange[];
  summary: {
    persisted: number;
    fixed: number;
    lostCoverage: number;
    disappearedOnToolOrDbChange: number;
    introducedCodeChange: number;
    introducedScannerOrRuleChange: number;
    introducedDbUpdate: number;
    introducedMixed: number;
  };
  lostCoverageFindings: SarifReleaseDelta[];
  deltas: SarifReleaseDelta[];
}

interface ParsedFinding {
  key: string;
  fingerprint: string;
  rule: string;
  engine: string;
  check: string;
  path: string;
  line: number | null;
}

interface ParsedRun {
  incomplete: boolean;
  revisions: Array<{ rev: string; dirty: boolean; status: 'clean' | 'dirty' | 'unavailable' }>;
  engines: Map<string, SarifExtensionProvenance>;
  failedEngines: Set<string>;
  findings: Map<string, ParsedFinding>;
}

function asRecord(v: unknown): Record<string, unknown> | null {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : null;
}

function asString(v: unknown): string | null {
  return typeof v === 'string' && v.trim().length > 0 ? v.trim() : null;
}

function asOptionalStringArray(v: unknown): string[] | null {
  if (!Array.isArray(v)) return null;
  return v.filter((x): x is string => typeof x === 'string' && x.length > 0);
}

function parseSarifForRelease(doc: unknown): ParsedRun {
  const root = asRecord(doc);
  if (!root || root.version !== '2.1.0' || !Array.isArray(root.runs) || root.runs.length === 0) {
    throw new Error('Expected a SARIF 2.1.0 document with at least one run.');
  }

  let incomplete = false;
  const revisions: Array<{ rev: string; dirty: boolean; status: 'clean' | 'dirty' | 'unavailable' }> = [];
  const engines = new Map<string, SarifExtensionProvenance>();
  const failedEngines = new Set<string>();
  const findings = new Map<string, ParsedFinding>();

  for (const rawRun of root.runs) {
    const run = asRecord(rawRun);
    if (!run) continue;
    const runProps = asRecord(run.properties);
    if (runProps?.ottoIncomplete === true) incomplete = true;
    const scanStatus = asString(runProps?.ottoScanStatus);
    if (scanStatus && scanStatus !== 'completed') incomplete = true;

    if (Array.isArray(run.invocations)) {
      for (const rawInv of run.invocations) {
        const inv = asRecord(rawInv);
        if (!inv) continue;
        if (inv.executionSuccessful === false) incomplete = true;
        if (Array.isArray(inv.toolExecutionNotifications)) {
          for (const rawNote of inv.toolExecutionNotifications) {
            const note = asRecord(rawNote);
            const noteProps = asRecord(note?.properties);
            const eng = asString(noteProps?.ottoEngine);
            if (eng) failedEngines.add(eng);
          }
        }
      }
    }

    if (Array.isArray(run.versionControlProvenance)) {
      for (const rawVcs of run.versionControlProvenance) {
        const vcs = asRecord(rawVcs);
        const rev = asString(vcs?.revisionId);
        if (rev) {
          const vcsProps = asRecord(vcs?.properties);
          const rawStatus = asString(vcsProps?.ottoWorkingTreeStatus);
          const dirty = vcsProps?.ottoWorkingTreeDirty === true || rawStatus === 'dirty';
          const status: 'clean' | 'dirty' | 'unavailable' =
            rawStatus === 'unavailable'
              ? 'unavailable'
              : dirty
                ? 'dirty'
                : 'clean';
          revisions.push({
            rev: rev.toLowerCase(),
            dirty,
            status,
          });
        }
      }
    }

    const tool = asRecord(run.tool);
    const driver = asRecord(tool?.driver);
    const driverName = asString(driver?.name) ?? 'sarif';
    const driverVersion = asString(driver?.semanticVersion) ?? asString(driver?.version) ?? 'unknown';
    const driverRuleIds = Array.isArray(driver?.rules)
      ? driver.rules
          .map(r => asString(asRecord(r)?.id))
          .filter((id): id is string => id !== null)
      : [];

    if (Array.isArray(tool?.extensions) && tool.extensions.length > 0) {
      for (const rawExt of tool.extensions) {
        const ext = asRecord(rawExt);
        const name = asString(ext?.name);
        if (!name) continue;
        const props = asRecord(ext?.properties);
        engines.set(name, {
          name,
          version: asString(ext?.version) ?? asString(ext?.semanticVersion) ?? 'unknown',
          rulePackRevision: asString(props?.ottoRulePackRevision),
          dbUpdatedAt: asString(props?.ottoDbUpdatedAt),
          dbDigest: asString(props?.ottoDbDigest),
          activeRules: asOptionalStringArray(props?.ottoActiveRules),
        });
      }
    } else {
      const props = asRecord(driver?.properties);
      const explicitActive = asOptionalStringArray(props?.ottoActiveRules);
      engines.set(driverName, {
        name: driverName,
        version: driverVersion,
        rulePackRevision: asString(props?.ottoRulePackRevision),
        dbUpdatedAt: asString(props?.ottoDbUpdatedAt),
        dbDigest: asString(props?.ottoDbDigest),
        activeRules:
          explicitActive !== null
            ? explicitActive
            : driverRuleIds.length > 0
              ? driverRuleIds
              : null,
      });
    }

    if (Array.isArray(run.results)) {
      for (const rawRes of run.results) {
        const res = asRecord(rawRes);
        if (!res) continue;
        const kind = asString(res.kind);
        if (kind === 'pass' || kind === 'notApplicable' || kind === 'informational') continue;
        if (res.baselineState === 'absent') continue;

        const props = asRecord(res.properties);
        const ruleIndex = typeof res.ruleIndex === 'number' ? res.ruleIndex : -1;
        const rule = asString(res.ruleId) ?? (ruleIndex >= 0 ? driverRuleIds[ruleIndex] : null) ?? 'sarif';
        const engine = asString(props?.engine) ?? driverName;
        const check = asString(props?.check) ?? 'sast';
        const locations = Array.isArray(res.locations) ? res.locations : [];
        const phys = asRecord(asRecord(locations[0])?.physicalLocation);
        const path = asString(asRecord(phys?.artifactLocation)?.uri) ?? '';
        const region = asRecord(phys?.region);
        const line = typeof region?.startLine === 'number' ? region.startLine : null;
        const partial = asRecord(res.partialFingerprints);
        const fingerprint =
          asString(partial?.['otto/v1']) ??
          asString(partial?.primaryLocationLineHash) ??
          `${engine}\0${check}\0${path}\0${line ?? ''}\0${rule}`;
        findings.set(fingerprint, {
          key: fingerprint,
          fingerprint,
          rule,
          engine,
          check,
          path,
          line,
        });
      }
    }
  }

  return { incomplete, revisions, engines, failedEngines, findings };
}

function dbMarker(ext?: SarifExtensionProvenance): string | null {
  if (!ext) return null;
  if (ext.dbDigest && ext.dbUpdatedAt) return `${ext.dbDigest}@${ext.dbUpdatedAt}`;
  return ext.dbDigest ?? ext.dbUpdatedAt;
}

function determineIdenticalCode(
  left: Array<{ rev: string; dirty: boolean; status: 'clean' | 'dirty' | 'unavailable' }>,
  right: Array<{ rev: string; dirty: boolean; status: 'clean' | 'dirty' | 'unavailable' }>,
): boolean | null {
  if (left.length === 0 || right.length === 0) return null;
  if (left.length !== right.length) return false;
  if (left.some(r => r.dirty || r.status === 'dirty') || right.some(r => r.dirty || r.status === 'dirty')) {
    return false;
  }
  if (left.some(r => r.status === 'unavailable') || right.some(r => r.status === 'unavailable')) {
    return null;
  }
  return left.every((item, idx) => item.rev === right[idx].rev);
}

/**
 * Compare two SARIF 2.1.0 release exports, attributing deltas to `code_change`,
 * `scanner_or_rule_change`, `db_update`, or `mixed_code_and_tool_change`, and
 * reporting lost coverage separately from verified fixes.
 */
export function compareSarifReleaseProvenance(
  baselineSarif: unknown,
  targetSarif: unknown,
): SarifReleaseComparison {
  const base = parseSarifForRelease(baselineSarif);
  const tgt = parseSarifForRelease(targetSarif);
  const identicalCode = determineIdenticalCode(base.revisions, tgt.revisions);

  const engineNames = new Set<string>([
    ...base.engines.keys(),
    ...tgt.engines.keys(),
    ...[...base.findings.values()].map(f => f.engine),
    ...[...tgt.findings.values()].map(f => f.engine),
  ]);

  const covByEngine = new Map<string, SarifCoverageChange>();
  for (const engine of [...engineNames].sort()) {
    const bExt = base.engines.get(engine);
    const tExt = tgt.engines.get(engine);
    // Preserve explicit empty active-rule coverage (`[]`) separately from
    // unknown/unrecorded coverage (`null`) so dropping the last rule is
    // recorded as lost coverage and never counted as fixed (OT-18.01).
    const bRules = bExt && bExt.activeRules !== null ? new Set(bExt.activeRules) : null;
    const tRules = tExt && tExt.activeRules !== null ? new Set(tExt.activeRules) : null;

    const droppedRules: string[] = [];
    const addedRules: string[] = [];
    if (tRules) {
      if (bRules) {
        for (const r of bRules) {
          if (!tRules.has(r)) droppedRules.push(r);
        }
        for (const r of tRules) {
          if (!bRules.has(r)) addedRules.push(r);
        }
      } else {
        const bFoundRules = new Set(
          [...base.findings.values()].filter(f => f.engine === engine).map(f => f.rule),
        );
        for (const r of bFoundRules) {
          if (!tRules.has(r)) droppedRules.push(r);
        }
      }
    }
    droppedRules.sort();
    addedRules.sort();

    const hadEngine = bExt !== undefined || [...base.findings.values()].some(f => f.engine === engine);
    const engineMissingOrFailed = hadEngine && (!tExt || tgt.failedEngines.has(engine));
    const versionChanged: [string, string] | null =
      bExt && tExt && bExt.version !== tExt.version ? [bExt.version, tExt.version] : null;
    const bPack = bExt?.rulePackRevision ?? null;
    const tPack = tExt?.rulePackRevision ?? null;
    const rulePackChanged: [string | null, string | null] | null = bPack !== tPack ? [bPack, tPack] : null;
    const bDb = dbMarker(bExt);
    const tDb = dbMarker(tExt);
    const dbChanged: [string | null, string | null] | null = bDb !== tDb ? [bDb, tDb] : null;

    covByEngine.set(engine, {
      engine,
      droppedRules,
      addedRules,
      engineMissingOrFailed,
      versionChanged,
      rulePackChanged,
      dbChanged,
    });
  }

  const summary = {
    persisted: 0,
    fixed: 0,
    lostCoverage: 0,
    disappearedOnToolOrDbChange: 0,
    introducedCodeChange: 0,
    introducedScannerOrRuleChange: 0,
    introducedDbUpdate: 0,
    introducedMixed: 0,
  };
  const lostCoverageFindings: SarifReleaseDelta[] = [];
  const deltas: SarifReleaseDelta[] = [];

  for (const [key, bf] of base.findings) {
    if (tgt.findings.has(key)) {
      summary.persisted++;
      continue;
    }
    const cov = covByEngine.get(bf.engine);
    const ruleDropped = cov?.droppedRules.includes(bf.rule) ?? false;
    const engineLost = cov?.engineMissingOrFailed ?? false;
    if (ruleDropped || engineLost || tgt.incomplete) {
      const reason = ruleDropped
        ? `Rule '${bf.rule}' was dropped from '${bf.engine}'; reported as lost coverage and not counted as fixed.`
        : engineLost
          ? `Engine '${bf.engine}' did not complete in target scan; reported as lost coverage and not counted as fixed.`
          : 'Target scan was incomplete; reported as lost coverage and not counted as fixed.';
      const delta: SarifReleaseDelta = {
        fingerprint: bf.fingerprint,
        rule: bf.rule,
        engine: bf.engine,
        check: bf.check,
        path: bf.path,
        line: bf.line,
        disposition: 'lost_coverage',
        attribution: 'scanner_or_rule_change',
        reason,
      };
      summary.lostCoverage++;
      lostCoverageFindings.push(delta);
      deltas.push(delta);
      continue;
    }

    const versionOrPackChanged = !!(cov?.versionChanged || cov?.rulePackChanged);
    const dbChanged = bf.check === 'vulnerability' && !!cov?.dbChanged;
    if (identicalCode === true && (versionOrPackChanged || dbChanged)) {
      const attribution: DeltaAttribution =
        dbChanged && !versionOrPackChanged ? 'db_update' : 'scanner_or_rule_change';
      summary.disappearedOnToolOrDbChange++;
      deltas.push({
        fingerprint: bf.fingerprint,
        rule: bf.rule,
        engine: bf.engine,
        check: bf.check,
        path: bf.path,
        line: bf.line,
        disposition: 'disappeared_on_tool_or_db_change',
        attribution,
        reason: `Identical code revision; disappearance coincides with ${attribution} in '${bf.engine}', so it is not counted as fixed.`,
      });
      continue;
    }

    const attribution: DeltaAttribution =
      versionOrPackChanged || dbChanged ? 'mixed_code_and_tool_change' : 'code_change';
    summary.fixed++;
    deltas.push({
      fingerprint: bf.fingerprint,
      rule: bf.rule,
      engine: bf.engine,
      check: bf.check,
      path: bf.path,
      line: bf.line,
      disposition: 'fixed',
      attribution,
      reason: `Finding resolved under active '${bf.engine}' coverage.`,
    });
  }

  for (const [key, tf] of tgt.findings) {
    if (base.findings.has(key)) continue;
    const cov = covByEngine.get(tf.engine);
    const ruleAdded = cov?.addedRules.includes(tf.rule) ?? false;
    const versionOrPackChanged = !!(cov?.versionChanged || cov?.rulePackChanged);
    const dbChanged = tf.check === 'vulnerability' && !!cov?.dbChanged;
    const engineAdded = base.engines.size > 0 && !base.engines.has(tf.engine);

    let disposition: ReleaseFindingDisposition;
    let attribution: DeltaAttribution;
    let reason: string;

    if (ruleAdded || engineAdded) {
      disposition = 'introduced_by_tool_or_db_change';
      attribution = 'scanner_or_rule_change';
      reason = ruleAdded
        ? `Rule '${tf.rule}' was newly added to '${tf.engine}'; not a code regression.`
        : `Engine '${tf.engine}' was newly added; not a code regression.`;
    } else if (identicalCode === true) {
      if (dbChanged && !versionOrPackChanged) {
        disposition = 'introduced_by_tool_or_db_change';
        attribution = 'db_update';
        reason = `Identical code revision; newly reported after advisory DB update in '${tf.engine}'.`;
      } else if (versionOrPackChanged || dbChanged) {
        disposition = 'introduced_by_tool_or_db_change';
        attribution = 'scanner_or_rule_change';
        reason = `Identical code revision; newly reported after scanner or rule-pack update in '${tf.engine}'.`;
      } else {
        disposition = 'introduced';
        attribution = 'code_change';
        reason = `Newly reported under identical scanner and rule pack in '${tf.engine}'.`;
      }
    } else if (versionOrPackChanged || dbChanged) {
      disposition = 'introduced_by_tool_or_db_change';
      attribution = 'mixed_code_and_tool_change';
      reason = `Both code and scanner/rule/DB changed for '${tf.engine}'.`;
    } else {
      disposition = 'introduced';
      attribution = 'code_change';
      reason = `Introduced by code change under identical scanner, rule pack, and DB in '${tf.engine}'.`;
    }

    if (attribution === 'code_change') summary.introducedCodeChange++;
    else if (attribution === 'scanner_or_rule_change') summary.introducedScannerOrRuleChange++;
    else if (attribution === 'db_update') summary.introducedDbUpdate++;
    else summary.introducedMixed++;

    deltas.push({
      fingerprint: tf.fingerprint,
      rule: tf.rule,
      engine: tf.engine,
      check: tf.check,
      path: tf.path,
      line: tf.line,
      disposition,
      attribution,
      reason,
    });
  }

  const coverageChanges = [...covByEngine.values()].filter(
    c =>
      c.droppedRules.length > 0 ||
      c.addedRules.length > 0 ||
      c.engineMissingOrFailed ||
      c.versionChanged !== null ||
      c.rulePackChanged !== null ||
      c.dbChanged !== null,
  );

  return {
    identicalCode,
    coverageChanges,
    summary,
    lostCoverageFindings,
    deltas,
  };
}
