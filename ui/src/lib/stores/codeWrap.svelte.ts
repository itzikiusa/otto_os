import { lsGet, lsSet } from '../storage';

// Preserve the existing diff setting and apply changes to open code readers
// immediately, including in another pane of the same window.
const KEY = 'otto_diff_wrap';

const saved = lsGet(KEY);
class CodeWrap {
  preference = $state<boolean | null>(saved === null ? null : saved === '1');

  get enabled(): boolean {
    return this.preference ?? true;
  }

  toggle(current = this.enabled): void {
    this.preference = !current;
    lsSet(KEY, this.enabled ? '1' : '0');
  }
}

export const codeWrap = new CodeWrap();
