// A review address contains only relative names. No host paths, session tokens
// or sign-in URL parameters survive a copy or a page change.
import { reviewRoute } from '../../../lib/scratches/reviewRoute';
import { router } from '../../../lib/router.svelte';
import { onScratches, scratches } from '../shell/ideScratches.svelte';

export interface ReviewAddress {
  path: string;
  entry: string;
  fragment: string;
}

export { reviewRoute } from '../../../lib/scratches/reviewRoute';

export function mockupLocation(): ReviewAddress | null {
  // Read the original query. The router decodes its segments, including
  // encoded slashes, before handing them to the active module.
  if (router.module.split('?')[0] !== 'ide') return null;
  const query = new URLSearchParams(window.location.hash.split('?')[1] ?? '');
  if (query.get('scratches') !== 'mockups') return null;
  return { path: query.get('mockup') ?? '', entry: query.get('entry') ?? '', fragment: query.get('anchor') ?? '' };
}

export function scratchMockupPath(path?: string | null): string {
  if (!path || !onScratches() || !scratches.root || !/\.(?:html?|zip)$/i.test(path)) return '';
  const prefix = scratches.root.replace(/\/+$/, '') + '/';
  return path.startsWith(prefix) ? path.slice(prefix.length) : '';
}

export function showMockups(path = ''): void {
  router.go(reviewRoute(path));
}

export function closeMockups(): void {
  if (mockupLocation()) router.replace('ide');
}
