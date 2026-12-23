// What the open tool panel's title row says after its name: a number with what it counts.

import { plural } from '../../lib/plural';

/** `count` is the tab's badge: a number, or a state word ("live", "3/4", "2 failed"). */
export function ideDockDetail(id: string, count: number | string | undefined): string {
  if (count === undefined || count === '' || count === 0) return '';
  if (typeof count === 'string') return count;
  switch (id) {
    case 'problems': return `${count} in this project`;
    case 'git': return plural(count, 'changed file');
    case 'usages': case 'find': return plural(count, 'result');
    case 'debug': return plural(count, 'breakpoint');
    case 'devices': return `${count} running`;
    case 'dbwatch': return plural(count, 'change');
    default: return String(count);
  }
}
