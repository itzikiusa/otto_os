// ---------------------------------------------------------------------------
// OT-33.14: Verify referenced scripts exist after importing an archive
// ---------------------------------------------------------------------------

export interface ReferencedScriptStatus {
  path: string;
  exists: boolean;
  confined: boolean;
  issue: string | null;
}

export interface ScriptVerificationReport {
  skill_name: string;
  revision_id: string;
  archive_source: string;
  ok: boolean;
  verified_scripts: ReferencedScriptStatus[];
  missing_scripts: string[];
  escaping_scripts: string[];
}

export function extractReferencedScripts(body: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const extRe = /\.(?:sh|py|js|mjs|ts|rb|pl)$/i;
  for (const raw of body.split(/[\s`"'()[\],;]+/)) {
    const clean = raw.replace(/^\.\//, '').replace(/[.:!?]+$/, '');
    if (!clean || clean.includes('://') || /[<>{}*$%]/.test(clean)) continue;
    const isScript = clean.startsWith('scripts/') || clean.startsWith('../scripts/') || extRe.test(clean);
    if (!isScript) continue;
    if (!raw.includes('./') && !clean.includes('/')) continue;
    if (!seen.has(clean)) {
      seen.add(clean);
      out.push(clean);
    }
  }
  return out;
}

export function verifyArchiveScripts(
  skillName: string,
  revisionId: string,
  archiveSource: string,
  skillBody: string,
  presentFiles: string[],
): ScriptVerificationReport {
  const fileSet = new Set(presentFiles.map((f) => f.replace(/^\.\//, '')));
  const refs = extractReferencedScripts(skillBody);
  const verified: ReferencedScriptStatus[] = [];
  const missing: string[] = [];
  const escaping: string[] = [];

  for (const rel of refs) {
    if (rel.startsWith('/') || rel.split('/').includes('..')) {
      escaping.push(rel);
      verified.push({ path: rel, exists: false, confined: false, issue: 'Script path escapes imported skill root.' });
      continue;
    }
    if (fileSet.has(rel)) {
      verified.push({ path: rel, exists: true, confined: true, issue: null });
    } else {
      missing.push(rel);
      verified.push({ path: rel, exists: false, confined: true, issue: 'Referenced script is missing after archive import.' });
    }
  }
  return {
    skill_name: skillName,
    revision_id: revisionId,
    archive_source: archiveSource,
    ok: missing.length === 0 && escaping.length === 0,
    verified_scripts: verified,
    missing_scripts: missing,
    escaping_scripts: escaping,
  };
}

// ---------------------------------------------------------------------------
// OT-33.17: Flag obsolete examples in an installed skill
// ---------------------------------------------------------------------------

export interface ObsoleteExampleFinding {
  example_location: string;
  reason: 'missing_script' | 'missing_reference' | 'deprecated_pattern';
  stale_reference: string;
  suggested_replacement: string;
}

export interface ObsoleteExamplesReport {
  skill_name: string;
  revision_id: string;
  obsolete_count: number;
  findings: ObsoleteExampleFinding[];
}

export interface DeprecatedPattern {
  stale: string;
  replacement: string;
  reason: string;
}

export const DEFAULT_DEPRECATED_PATTERNS: DeprecatedPattern[] = [
  { stale: 'window.conf' + 'irm(', replacement: 'confirmer.ask(...)', reason: 'Native dialogs are no-ops in Otto’s desktop webview.' },
  { stale: 'crypto.' + 'randomUUID(', replacement: 'newId() from lib/id.ts', reason: 'Random UUID browser API is unavailable over plain HTTP / tailnet.' },
  { stale: '/api/v0/', replacement: '/api/v1/', reason: 'Legacy v0 API prefix was retired.' },
  { stale: 'otto-cli --legacy', replacement: 'ottoctl', reason: 'Legacy CLI flag was removed.' },
];

export function detectObsoleteExamples(
  skillName: string,
  revisionId: string,
  skillBody: string,
  presentFiles: string[],
  deprecatedPatterns: DeprecatedPattern[] = DEFAULT_DEPRECATED_PATTERNS,
): ObsoleteExamplesReport {
  const fileSet = new Set(presentFiles.map((f) => f.replace(/^\.\//, '')));
  const blocks: { loc: string; text: string }[] = [];
  const lines = skillBody.split('\n');
  let inFence = false;
  let fenceStart = 0;
  let cur: string[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].trimStart().startsWith('```')) {
      if (inFence) {
        blocks.push({ loc: `SKILL.md:${fenceStart}-${i + 1}`, text: cur.join('\n') });
        cur = [];
        inFence = false;
      } else {
        inFence = true;
        fenceStart = i + 1;
      }
    } else if (inFence) {
      cur.push(lines[i]);
    }
  }

  const findings: ObsoleteExampleFinding[] = [];
  const seen = new Set<string>();
  for (const b of blocks) {
    for (const sc of extractReferencedScripts(b.text)) {
      if (!sc.startsWith('/') && !sc.split('/').includes('..') && !fileSet.has(sc)) {
        const key = `${b.loc}:sc:${sc}`;
        if (!seen.has(key)) {
          seen.add(key);
          findings.push({
            example_location: b.loc,
            reason: 'missing_script',
            stale_reference: sc,
            suggested_replacement: `Restore ${sc} or update the example to invoke an existing script.`,
          });
        }
      }
    }
    for (const tok of b.text.split(/[\s`"'()[\],]+/)) {
      const clean = tok.trim().replace(/[.:;]+$/, '');
      if (clean.startsWith('references/') && clean.length > 11 && !/[<>*$]/.test(clean) && !fileSet.has(clean)) {
        const key = `${b.loc}:ref:${clean}`;
        if (!seen.has(key)) {
          seen.add(key);
          findings.push({
            example_location: b.loc,
            reason: 'missing_reference',
            stale_reference: clean,
            suggested_replacement: `Point example to an existing file under references/ instead of ${clean}.`,
          });
        }
      }
    }
    for (const pat of deprecatedPatterns) {
      if (pat.stale && b.text.includes(pat.stale)) {
        const key = `${b.loc}:pat:${pat.stale}`;
        if (!seen.has(key)) {
          seen.add(key);
          findings.push({
            example_location: b.loc,
            reason: 'deprecated_pattern',
            stale_reference: pat.stale,
            suggested_replacement: `Replace ${pat.stale} with ${pat.replacement} (${pat.reason})`,
          });
        }
      }
    }
  }

  return {
    skill_name: skillName,
    revision_id: revisionId,
    obsolete_count: findings.length,
    findings,
  };
}
