import { lsGet, lsRemove, lsSet } from '../storage';

// Shared by the desktop windows on this Mac. Never write a user or daemon
// setting, and never store any of the notification contents here.
const key = 'otto.hideNotificationPreviews';
const read = () => lsGet(key) === '1';
let hidden = $state(read());

// A native tray reveal can arrive without a storage or visibility event.
function refresh(): void { hidden = read(); }

if (typeof window !== 'undefined') {
  window.addEventListener('storage', event => {
    if (event.key === key || event.key === null) refresh();
  });
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) refresh();
  });
}

export const notificationPreviews = {
  get hidden() { return hidden; },
  read,
  refresh,
  set(value: boolean): boolean {
    if (value) lsSet(key, '1');
    else lsRemove(key);
    refresh();
    return hidden === value;
  },
};
