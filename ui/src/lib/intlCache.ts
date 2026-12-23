// Shared bounded cache of Intl formatters and collators.
//
// Constructing `new Intl.DateTimeFormat(...)` / `new Intl.NumberFormat(...)` /
// `new Intl.RelativeTimeFormat(...)` / `new Intl.Collator(...)` or calling
// `Date#toLocale*String` / `Number#toLocaleString` in render loops allocates
// and resolves locale data on every invocation (~15x–50x slower than reusing a
// cached instance). Keep every cache bounded so arbitrary option combinations
// never grow unboundedly.

const MAX_CACHE_ENTRIES = 64;

const dtCache = new Map<string, Intl.DateTimeFormat>();
const numCache = new Map<string, Intl.NumberFormat>();
const relCache = new Map<string, Intl.RelativeTimeFormat>();
const colCache = new Map<string, Intl.Collator>();

let defaultDtFmt: Intl.DateTimeFormat | null = null;
let defaultDateTimeFmt: Intl.DateTimeFormat | null = null;
let defaultDateOnlyFmt: Intl.DateTimeFormat | null = null;
let defaultTimeOnlyFmt: Intl.DateTimeFormat | null = null;
let defaultNumFmt: Intl.NumberFormat | null = null;
let defaultRelFmt: Intl.RelativeTimeFormat | null = null;
let defaultCol: Intl.Collator | null = null;

function serializeLocale(locale: Intl.LocalesArgument | undefined): string {
  if (locale === undefined) return '';
  if (typeof locale === 'string') return locale;
  if (Array.isArray(locale)) return locale.map((l) => String(l)).join(',');
  return String(locale);
}

function cacheKey(locale: Intl.LocalesArgument | undefined, options: object | undefined): string {
  const loc = serializeLocale(locale);
  if (!options) return loc;
  const entries = Object.entries(options)
    .filter(([, v]) => v !== undefined)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  if (entries.length === 0) return loc;
  let out = `${loc}|`;
  for (let i = 0; i < entries.length; i++) {
    if (i > 0) out += ',';
    out += `${entries[i][0]}=${String(entries[i][1])}`;
  }
  return out;
}

function getOrCreate<T>(cache: Map<string, T>, key: string, create: () => T): T {
  const hit = cache.get(key);
  if (hit !== undefined) return hit;
  if (cache.size >= MAX_CACHE_ENTRIES) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
  const created = create();
  cache.set(key, created);
  return created;
}

export function getDateTimeFormat(
  locale?: Intl.LocalesArgument,
  options?: Intl.DateTimeFormatOptions,
): Intl.DateTimeFormat {
  if (locale === undefined && options === undefined) {
    return (defaultDtFmt ??= new Intl.DateTimeFormat());
  }
  const key = cacheKey(locale, options);
  return getOrCreate(dtCache, key, () => new Intl.DateTimeFormat(locale, options));
}

export function getNumberFormat(
  locale?: Intl.LocalesArgument,
  options?: Intl.NumberFormatOptions,
): Intl.NumberFormat {
  if (locale === undefined && options === undefined) {
    return (defaultNumFmt ??= new Intl.NumberFormat());
  }
  const key = cacheKey(locale, options);
  return getOrCreate(numCache, key, () => new Intl.NumberFormat(locale, options));
}

export function getRelativeTimeFormat(
  locale?: Intl.LocalesArgument,
  options?: Intl.RelativeTimeFormatOptions,
): Intl.RelativeTimeFormat {
  if (locale === undefined && options === undefined) {
    return (defaultRelFmt ??= new Intl.RelativeTimeFormat());
  }
  const key = cacheKey(locale, options);
  return getOrCreate(relCache, key, () => new Intl.RelativeTimeFormat(locale, options));
}

export function getCollator(
  locale?: Intl.LocalesArgument,
  options?: Intl.CollatorOptions,
): Intl.Collator {
  if (locale === undefined && options === undefined) {
    return (defaultCol ??= new Intl.Collator());
  }
  const key = cacheKey(locale, options);
  return getOrCreate(colCache, key, () => new Intl.Collator(locale, options));
}

const DEFAULT_DATE_TIME_OPTIONS: Intl.DateTimeFormatOptions = {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
};

const DEFAULT_DATE_OPTIONS: Intl.DateTimeFormatOptions = {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
};

const DEFAULT_TIME_OPTIONS: Intl.DateTimeFormatOptions = {
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
};

/** Format a Date / epoch ms / ISO string with a cached `Intl.DateTimeFormat`.
 *  Defaults to locale date+time (matching `Date#toLocaleString()`). */
export function formatDateTime(
  value: Date | number | string,
  options?: Intl.DateTimeFormatOptions,
  locale?: Intl.LocalesArgument,
): string {
  const dt = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(dt.getTime())) return String(value);
  if (options === undefined && locale === undefined) {
    return (defaultDateTimeFmt ??= new Intl.DateTimeFormat(undefined, DEFAULT_DATE_TIME_OPTIONS)).format(dt);
  }
  return getDateTimeFormat(locale, withDateTimeFields(options)).format(dt);
}

const DATE_TIME_FIELDS = ['weekday', 'era', 'year', 'month', 'day', 'dayPeriod', 'hour', 'minute', 'second', 'fractionalSecondDigits', 'dateStyle', 'timeStyle'] as const;
/** Options that name no field (`{ timeZone }` alone) keep the date AND the
 *  time, as `Date#toLocaleString` does; `Intl.DateTimeFormat` drops the time. */
function withDateTimeFields(options?: Intl.DateTimeFormatOptions): Intl.DateTimeFormatOptions {
  if (!options) return DEFAULT_DATE_TIME_OPTIONS;
  return DATE_TIME_FIELDS.some((f) => options[f] !== undefined) ? options : { ...DEFAULT_DATE_TIME_OPTIONS, ...options };
}

/** Format a Date-only string (matching `Date#toLocaleDateString()`) via cached `Intl.DateTimeFormat`. */
export function formatDate(
  value: Date | number | string,
  options?: Intl.DateTimeFormatOptions,
  locale?: Intl.LocalesArgument,
): string {
  const dt = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(dt.getTime())) return String(value);
  if (options === undefined && locale === undefined) {
    return (defaultDateOnlyFmt ??= new Intl.DateTimeFormat(undefined, DEFAULT_DATE_OPTIONS)).format(dt);
  }
  return getDateTimeFormat(locale, options ?? DEFAULT_DATE_OPTIONS).format(dt);
}

/** Format a Time-only string (matching `Date#toLocaleTimeString()`) via cached `Intl.DateTimeFormat`. */
export function formatTime(
  value: Date | number | string,
  options?: Intl.DateTimeFormatOptions,
  locale?: Intl.LocalesArgument,
): string {
  const dt = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(dt.getTime())) return String(value);
  if (options === undefined && locale === undefined) {
    return (defaultTimeOnlyFmt ??= new Intl.DateTimeFormat(undefined, DEFAULT_TIME_OPTIONS)).format(dt);
  }
  return getDateTimeFormat(locale, options ?? DEFAULT_TIME_OPTIONS).format(dt);
}

/** Format a number with a cached `Intl.NumberFormat`. */
export function formatNumber(
  value: number,
  options?: Intl.NumberFormatOptions,
  locale?: Intl.LocalesArgument,
): string {
  return getNumberFormat(locale, options).format(value);
}

/** Format a relative time offset with a cached `Intl.RelativeTimeFormat`. */
export function formatRelativeTime(
  value: number,
  unit: Intl.RelativeTimeFormatUnit,
  options?: Intl.RelativeTimeFormatOptions,
  locale?: Intl.LocalesArgument,
): string {
  if (!Number.isFinite(value)) return String(value);
  return getRelativeTimeFormat(locale, options).format(value, unit);
}

/** Compare two strings using a cached `Intl.Collator`. */
export function compareStrings(
  a: string,
  b: string,
  options?: Intl.CollatorOptions,
  locale?: Intl.LocalesArgument,
): number {
  return getCollator(locale, options).compare(a, b);
}

/** Clear all cached Intl instances (primarily for tests). */
export function clearIntlCache(): void {
  dtCache.clear();
  numCache.clear();
  relCache.clear();
  colCache.clear();
  defaultDtFmt = null;
  defaultDateTimeFmt = null;
  defaultDateOnlyFmt = null;
  defaultTimeOnlyFmt = null;
  defaultNumFmt = null;
  defaultRelFmt = null;
  defaultCol = null;
}

/** Inspect cache sizes (primarily for tests / diagnostics). */
export function intlCacheStats(): {
  dateTime: number;
  number: number;
  relativeTime: number;
  collator: number;
} {
  const defaultDtCount =
    (defaultDtFmt ? 1 : 0) +
    (defaultDateTimeFmt ? 1 : 0) +
    (defaultDateOnlyFmt ? 1 : 0) +
    (defaultTimeOnlyFmt ? 1 : 0);
  return {
    dateTime: dtCache.size + defaultDtCount,
    number: numCache.size + (defaultNumFmt ? 1 : 0),
    relativeTime: relCache.size + (defaultRelFmt ? 1 : 0),
    collator: colCache.size + (defaultCol ? 1 : 0),
  };
}
