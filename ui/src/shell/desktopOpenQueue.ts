import type { PhoneDesktopOpenReceipt as Receipt } from '../lib/api/types/phone-operations.ts';
import { safeInvestigation } from '../lib/phoneInvestigation.ts';

export interface OpenHost {
  active(): boolean;
  machine(): Promise<string>;
  pending(): Promise<Receipt[]>;
  opened(id: string): boolean;
  remember(id: string): void;
  open(item: Receipt): Promise<boolean>;
  acknowledge(id: string): Promise<void>;
}

/** Process a single request in arrival order under the workspace window lock.
 * Remember successful navigation before acknowledging it. A lost HTTP response
 * may repeat the receipt, but must never move the user's focus a second time. */
export function desktopOpenQueue(host: OpenHost) {
  let busy = false;
  const deferred = new Set<string>();
  return async function drain() {
    if (busy || !host.active()) return;
    busy = true;
    try {
      const items = await host.pending();
      if (!host.active() || !items.length) return;
      const machine = await host.machine();
      if (!machine || !host.active()) return;
      for (const item of items.slice().reverse()) {
        const id = item?.request_id;
        if (item?.consumed || item?.machine_id !== machine || typeof id !== 'string' ||
            !/^[a-zA-Z0-9_-]{1,128}$/.test(id) || !item.workspace_id || deferred.has(id) ||
            !safeInvestigation(item)) continue;
        if (!host.opened(id)) {
          if (!await host.open(item)) {
            // Respect a declined leave prompt. A new phone action gets a new ID.
            deferred.add(id);
            return;
          }
          host.remember(id);
        }
        if (host.active()) await host.acknowledge(id);
        return;
      }
    } finally {
      busy = false;
    }
  };
}
