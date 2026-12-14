import type { SecurityFinding } from '../../../lib/api/types';
import { testContext } from './reportLocation.ts';

// Only explicit conditions belong in a saved view. Neither full project paths
// nor the free text search are used to construct a portable condition.
export const pathLabels = {
  test: 'All test paths', file: 'Test file', helper: 'Test helper', fixture: 'Test fixture',
};
export const metadataLabels = {
  producer: 'Producer', repository: 'Repository name', context: 'Path context',
  packageName: 'Package', identifier: 'Exact ID',
};
export type MetadataKey = keyof typeof metadataLabels;
export const metadataKeys = Object.keys(metadataLabels) as MetadataKey[];
export type MetadataFilters = Partial<Record<MetadataKey, string>>;

export function conditionLabel(key: MetadataKey, value: string) {
  if (key === 'context') return pathLabels[value as keyof typeof pathLabels];
  return metadataLabels[key] + ' · ' + value;
}

export function metadataError(meta: MetadataFilters): string {
  if (!meta || typeof meta !== 'object' || Array.isArray(meta) || !Object.keys(meta).length ||
    Object.keys(meta).some(key => !Object.hasOwn(metadataLabels, key))) return 'Choose supported report fields.';
  for (const key of metadataKeys) {
    if (!Object.hasOwn(meta, key)) continue;
    const value = meta[key];
    if (typeof value !== 'string' || !value.trim() || value.trim() !== value ||
      value.length > 256 || /[\p{Cc}]/u.test(value)) return 'Choose a valid ' + metadataLabels[key].toLowerCase() + '.';
  }
  if (meta.context && !Object.hasOwn(pathLabels, meta.context)) return 'Choose a valid path context.';
  if (meta.repository && /[\\/]/.test(meta.repository)) return 'Use the repository name without the full path.';
  return '';
}

export function repositoryName(root: string) {
  return root.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || '';
}

export function producerName(finding: SecurityFinding) {
  return finding.sarif_source?.name?.trim() || (finding.engine === 'sarif' ? '' : finding.engine);
}

// Missing data has its own count in the preview. A known mismatch always
// takes precedence, e.g. a package from a different producer isn't missing.
export function metadataMatch(row: SecurityFinding, meta: MetadataFilters): 'match' | 'different' | 'missing' {
  let missing = false;
  if (meta.producer) {
    const name = producerName(row);
    if (!name) missing = true;
    else if (meta.producer !== name) return 'different';
  }
  if (meta.repository) {
    if (!row.root) missing = true;
    else if (meta.repository !== repositoryName(row.root)) return 'different';
  }
  if (meta.context) {
    if (!row.path) missing = true;
    else {
      const label = testContext(row.path);
      if (!label || (meta.context !== 'test' && label !== pathLabels[meta.context as keyof typeof pathLabels])) return 'different';
    }
  }
  if (meta.packageName) {
    if (!row.package_name) missing = true;
    else if (row.package_name !== meta.packageName) return 'different';
  }
  if (meta.identifier) {
    const id = meta.identifier;
    if (!row.rule && !row.cve_ids?.length && !row.cwe_ids?.length) missing = true;
    else if (row.rule !== id && !row.cve_ids?.includes(id) && !row.cwe_ids?.includes(id)) return 'different';
  }
  return missing ? 'missing' : 'match';
}
