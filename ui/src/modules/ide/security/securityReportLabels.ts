// Shared labels for scan schedules, finding evidence and report quality.
import type { SecurityFinding } from '../../../lib/api/types';
import { formatDate, formatDateTime } from '../../../lib/intlCache';

export const day = (date: string) => formatDate(date, { day: 'numeric', month: 'short', year: 'numeric' });

export const when = (date: string, timeZone?: string) => Number.isFinite(Date.parse(date)) ? formatDateTime(date, { timeZone }) : 'Date unavailable';

export function producer(source: SecurityFinding['sarif_source']): string {
  if (!source?.name && !source?.version) return '';
  return [source.name || 'SARIF', source.version].filter(Boolean).join(' ');
}

export function shortUrlLabel(url: string): string {
  try {
    const parsed = new URL(url);
    const path = parsed.pathname.length > 36 ? `${parsed.pathname.slice(0, 36)}…` : parsed.pathname;
    return `${parsed.hostname}${path === '/' ? '' : path}`;
  } catch {
    return url;
  }
}

export function formatStamp(value: string | null): string {
  if (!value) return 'Unavailable';
  const ms = Date.parse(value);
  return Number.isFinite(ms) ? formatDateTime(ms) : value;
}

export function formatDuration(secs: number | null): string {
  if (secs === null) return '—';
  const days = Math.floor(secs / 86_400);
  const hours = Math.floor((secs % 86_400) / 3_600);
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h`;
  return `${Math.max(1, Math.floor(secs / 60))}m`;
}
