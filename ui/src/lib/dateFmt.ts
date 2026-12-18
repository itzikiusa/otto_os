// Shared cached Intl formatters so list/table rows avoid allocating new
// Intl objects via per-row `.toLocaleString()` calls.
import { formatDateTime, getDateTimeFormat, getNumberFormat } from './intlCache.ts';

export const INT_FMT = getNumberFormat();

export const HMS_TIME_FMT = getDateTimeFormat(undefined, {
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
});

export function fmtLocalDateTime(value: string | number | Date): string {
  return formatDateTime(value);
}
