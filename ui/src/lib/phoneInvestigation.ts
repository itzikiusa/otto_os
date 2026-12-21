// A phone can request navigation to a read-only location, never a URL,
// invitation, settings action or shell command. Both ends revalidate it.
const MODULES = new Set([
  'ide', 'kubernetes', 'aws', 'jenkins', 'containers', 'browser', 'canvas',
  'design-hall', 'vault', 'database', 'brokers', 'threads', 'workflows',
  'connections', 'git', 'api', 'usage',
]);
const SEGMENT = /^[a-zA-Z0-9_@.-]+$/;

export interface InvestigationLocation {
  route: string;
  file_path?: string | null;
  line?: number | null;
  anchor?: string | null;
}

function segment(value: string): boolean {
  return value !== '.' && value !== '..' && SEGMENT.test(value);
}

export function safeInvestigation(value: InvestigationLocation): boolean {
  if (!value || typeof value.route !== 'string' || value.route.length > 256 || value.route.includes('..')) return false;
  const parts = value.route.split('/');
  if (!MODULES.has(parts[0]) || !parts.every(segment)) return false;
  const { file_path: file, line, anchor } = value;
  if (file != null) {
    if (parts[0] !== 'ide' || typeof file !== 'string' || file.length > 4096 || file.trim() !== file) return false;
    if (/[\x00-\x1f\x7f\\:?#%]/.test(file) || file.split('/').some(s => !s || s === '.' || s === '..')) return false;
  }
  if (line != null && (!file || !Number.isSafeInteger(line) || line < 1 || line > 2_147_483_647)) return false;
  return anchor == null || (typeof anchor === 'string' && anchor.length <= 256 && segment(anchor));
}

export function investigationFromRoute(raw: string): InvestigationLocation | null {
  const [route, ...rest] = raw.split('?');
  const query = new URLSearchParams(rest.join('?'));
  const keys = [...query.keys()];
  if (new Set(keys).size !== keys.length || keys.some(k => !['file', 'line', 'anchor', 'ws'].includes(k))) return null;
  const line = query.get('line');
  if (line !== null && !/^[1-9]\d*$/.test(line)) return null;
  const target = { route, file_path: query.get('file'), line: line ? Number(line) : null, anchor: query.get('anchor') };
  return safeInvestigation(target) ? target : null;
}
