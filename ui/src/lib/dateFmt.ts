// Shared hoisted Intl formatters so list/table rows avoid allocating new
// Intl objects via per-row `.toLocaleString()` calls.

export const INT_FMT = new Intl.NumberFormat();

const LOCAL_DT_FMT = new Intl.DateTimeFormat(undefined, {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
});

export function fmtLocalDateTime(value: string | number | Date): string {
  const dt = value instanceof Date ? value : new Date(value);
  return Number.isNaN(dt.getTime()) ? String(value) : LOCAL_DT_FMT.format(dt);
}
