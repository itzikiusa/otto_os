// Inbox spacing is device-local and independent of workspace looks. List views
// with their own density control keep managing their own row measurements.
import { lsGet, lsRemove, lsSet } from '../storage';

const key = 'otto.density.inbox';
export type InboxDensity = 'default' | 'compact' | 'comfortable';

function parse(value: string | null): InboxDensity {
  return value === 'compact' || value === 'comfortable' ? value : 'default';
}
let density = $state<InboxDensity>(parse(lsGet(key)));

// Only a document with mounted rows needs to load the scroll helper.
// The most recent choice wins even if the first import is still pending.
let request = 0;
async function apply(value: InboxDensity): Promise<void> {
  const id = ++request;
  if (value === density) return;
  if (typeof document !== 'undefined' && document.querySelector('[data-inbox-density]')) {
    const helper = await import('./inboxDensityScroll').catch(() => null);
    if (id !== request) return;
    if (helper) return helper.withInboxAnchors(() => { density = value; }, () => id === request);
  }
  density = value;
}

if (typeof window !== 'undefined') {
  window.addEventListener('storage', event => {
    if (event.key === key || event.key === null) void apply(parse(lsGet(key)));
  });
}

export const inboxDensity = {
  get value() { return density; },
  set(value: InboxDensity) {
    if (value === 'default') lsRemove(key);
    else lsSet(key, value);
    void apply(value);
  },
};
