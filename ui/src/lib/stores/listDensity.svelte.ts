import { lsGet, lsSet } from '../storage';

// Each page remembers its own density on this device.
export function createListDensity(page: string) {
  const key = 'otto.density.' + page;
  let compact = $state(lsGet(key) !== 'comfortable');
  return {
    get compact() { return compact; },
    toggle() {
      compact = !compact;
      lsSet(key, compact ? 'compact' : 'comfortable');
    },
  };
}
