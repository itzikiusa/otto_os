import { safeJsonParse } from '../../../lib/safeJson.ts';
import { lsGet, lsSet } from '../../../lib/storage';
import { previewRuleImport, reviewRuleFile, type ReviewRule } from './reviewRules';

interface Version {
  number: number;
  at: string;
  file: ReturnType<typeof reviewRuleFile>;
}

interface Archive {
  next: number;
  versions: Version[];
}

const versionKey = (project: string) => 'otto.security.viewVersions.v1.' + project;

// This archive is opt-in. Ordinary edits and deletes leave no additional copies.
// Refuse malformed history instead of silently discarding a previous version.
export function readArchive(project: string): Archive | null {
  const raw = lsGet(versionKey(project));
  if (raw === null) return { next: 1, versions: [] };
  try {
    const archive = safeJsonParse<{ project?: unknown; versions?: unknown; next?: unknown } | null>(raw, null);
    if (!archive || typeof archive !== 'object' || archive.project !== project || !Array.isArray(archive.versions) ||
      typeof archive.next !== 'number' || !Number.isSafeInteger(archive.next) || archive.next < 1) return null;
    let previous = archive.next;
    const versions: Version[] = [];
    for (const entry of archive.versions) {
      const { number, at, file } = entry;
      if (!Number.isSafeInteger(number) || number < 1 || number >= previous ||
        typeof at !== 'string' || new Date(at).toISOString() !== at) return null;
      const { additions } = previewRuleImport(JSON.stringify(file), []);
      if (additions.length !== file.rules.length) return null;
      previous = number;
      versions.push({ number, at, file: reviewRuleFile(additions) });
    }
    return { next: archive.next, versions };
  } catch { return null; }
}

export function matchingVersion(archive: Archive, rules: readonly ReviewRule[]) {
  const current = JSON.stringify(reviewRuleFile(rules));
  return archive.versions.find(entry => JSON.stringify(entry.file) === current);
}

function commit(project: string, prior: Archive, next: Archive): Archive | null {
  if (JSON.stringify(readArchive(project)) !== JSON.stringify(prior)) return null;
  const key = versionKey(project);
  const raw = JSON.stringify({ project, ...next });
  lsSet(key, raw);
  return lsGet(key) === raw ? next : null;
}

export function snapshot(project: string, prior: Archive, rules: readonly ReviewRule[]) {
  if (!rules.length || !Number.isSafeInteger(prior.next + 1)) return null;
  if (matchingVersion(prior, rules)) return null;
  const file = reviewRuleFile(rules);
  try {
    if (previewRuleImport(JSON.stringify(file), []).additions.length !== rules.length) return null;
  } catch { return null; }
  const entry = { number: prior.next, at: new Date().toISOString(), file };
  return commit(project, prior, { next: prior.next + 1, versions: [entry, ...prior.versions] });
}

export function forgetVersion(project: string, prior: Archive, number: number) {
  const versions = prior.versions.filter(entry => entry.number !== number);
  if (versions.length === prior.versions.length) return null;
  return commit(project, prior, { next: prior.next, versions });
}
