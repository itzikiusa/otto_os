import { daemonOrigin } from '../../../lib/api/client';
import { phoneApi } from '../../../lib/api/phone';
import { copyText } from '../../../lib/clipboard';
import { toasts } from '../../../lib/toast.svelte';
import { reviewRoute, type ReviewAddress } from './openMockup';

const loopback = (url: URL) => ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);

/** A link is navigation for the same signed-in account, never a pairing code.
 * Reuse remote access only if the owner has already turned it on. */
export async function copyReviewLink(address: ReviewAddress): Promise<string> {
  let base = new URL(/^https?:$/.test(location.protocol) ? location.origin + location.pathname : daemonOrigin());
  if (loopback(base)) {
    try {
      const status = await phoneApi.status();
      if (status.serving?.url) {
        const remote = new URL(status.serving.url);
        if (/^https?:$/.test(remote.protocol)) base = new URL(remote.origin);
      }
    } catch { /* A restricted account may not read phone settings. */ }
  }
  base.hash = '/' + reviewRoute(address.path, address.entry, address.fragment);
  if (await copyText(base.href)) {
    if (loopback(base)) toasts.info('Local link copied', 'On another computer open this Otto host, then IDE → Scratches → Mockups.');
    else toasts.success('Page link copied', 'Opens with your account on the same Otto host.');
    return '';
  }
  return base.href;
}
