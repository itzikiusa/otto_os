import { getDateTimeFormat } from '../../lib/intlCache.ts';

/** A calendar day has no zone: read and written in the same one. */
const DAY = { day: 'numeric', month: 'short', timeZone: 'UTC' } as const;

/** "2026-06-16" → "16 Jun" or "Jun 16", as the reader's locale writes it (a bare
 *  "06-16" reads as either order). On its own: the first view needs it without
 *  the token buckets of ./tokenParts. */
export function shortDay(iso: string, locale?: Intl.LocalesArgument): string {
  const m = iso.match(/^(\d{4})-(\d{2})-(\d{2})/);
  return m ? getDateTimeFormat(locale, DAY).format(Date.UTC(+m[1], +m[2] - 1, +m[3])) : iso;
}
