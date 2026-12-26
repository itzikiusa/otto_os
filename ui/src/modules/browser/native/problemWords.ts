// What Otto says in place of a page that did not load. Plain data, so the
// words are tested without a view. Loads with the first native page.
import type { IconName } from '../../../lib/components/Icon.svelte';
import type { PageProblem } from './pageWords';

export interface ProblemWords {
  icon: IconName;
  title: string;
  body: string;
  retry: string;
}

export function problemWords(p: PageProblem): ProblemWords {
  const site = p.host || 'This site';
  const at = (icon: IconName, title: string, body: string, retry = 'Try again'): ProblemWords => ({ icon, title, body, retry });
  switch (p.reason) {
    case 'certificate':
      return at('shieldOff', 'This connection is not private',
        `${site} did not prove who it is. Someone could be reading or changing what you send. This is normal only for a test site or a device you know.`);
    case 'client-certificate':
      return at('shieldOff', 'This site needs a certificate from you',
        `${site} accepts only visitors with a personal certificate. Otto’s browser cannot send one. Open the page in your default browser.`);
    case 'tls':
      return at('shieldOff', 'No secure connection', `${site} and this Mac could not agree on an encrypted connection.`);
    case 'insecure':
      return at('unlock', 'Blocked: not encrypted', `macOS does not allow this unencrypted connection to ${site}.`);
    case 'dns':
      return at('globe', 'Site not found', `There is no site at ${site}. Check the address, or your VPN if it is an internal site.`);
    case 'refused':
      return at('globe', 'Nothing answers here', `${site} refused the connection. If it is a local server, check that it runs.`);
    case 'offline':
      return at('globe', 'You are offline', 'This Mac has no network connection.');
    case 'lost':
      return at('globe', 'The connection was lost', `${site} closed the connection before the page arrived.`);
    case 'timeout':
      return at('clock', 'The site did not answer', `${site} took too long to answer.`);
    case 'redirects':
      return at('refresh', 'This page keeps redirecting', `${site} sends the browser in a circle. Clearing the site’s cookies often helps.`);
    case 'file':
      return at('file', 'This file did not open', 'The file could not be read. Check that it still exists and that Otto may open its folder.');
    case 'stopped':
      return at('stop', 'Loading was stopped', `Nothing arrived from ${site} yet.`);
    case 'crashed':
      return at('warning', 'This page stopped', 'The page used too much memory or failed twice in a row. Other tabs are not affected.', 'Reload page');
    default:
      return at('warning', 'This page did not load', `${site} could not be opened.`);
  }
}
