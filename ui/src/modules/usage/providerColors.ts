// One colour per provider, shared by the daily chart, its tooltip and the
// "Where it went" table: a bar and its row must never disagree. The known
// providers keep their colour whatever else was used in the window; any other
// provider takes a colour nobody on screen has, then a neutral one.
const KNOWN: Record<string, string> = {
  claude: 'var(--cat-1)',
  codex: 'var(--cat-2)',
  agy: 'var(--cat-4)',
  grok: 'var(--cat-5)',
  muse: 'var(--cat-6)',
  opencode: 'var(--cat-3)',
};
const ALL = ['var(--cat-1)', 'var(--cat-2)', 'var(--cat-3)', 'var(--cat-4)', 'var(--cat-5)', 'var(--cat-6)'];
export const NEUTRAL = 'var(--text-dim)';

/** Colours for every provider used in the window (never for a single day: a
 *  provider keeps its colour when the table narrows to that day). */
export function providerColors(providers: Iterable<string>): Map<string, string> {
  const ids = [...new Set(providers)].sort();
  const out = new Map<string, string>();
  for (const id of ids) if (KNOWN[id]) out.set(id, KNOWN[id]);
  const free = ALL.filter((c) => ![...out.values()].includes(c));
  for (const id of ids) if (!out.has(id)) out.set(id, free.shift() ?? NEUTRAL);
  return out;
}

/** Bottom of the stack first: the known order, then the others by name. */
export function stackOrder(providers: Iterable<string>): string[] {
  const known = Object.keys(KNOWN);
  const rank = (id: string) => (known.includes(id) ? known.indexOf(id) : known.length);
  return [...new Set(providers)].sort((a, b) => rank(a) - rank(b) || (a < b ? -1 : a > b ? 1 : 0));
}
