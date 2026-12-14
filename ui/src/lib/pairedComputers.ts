import { daemonOrigin } from './api/client';
import { lsGet } from './storage';
import { remoteComputerKey, remoteLabels, savedComputers, type SavedComputer } from './remoteComputer';

// Browser-only bookmarks remain available through Settings. Embedding
// requires a complete pairing for the current daemon and local account.
export function computers(owner: string) {
  const current = daemonOrigin();
  const key = remoteComputerKey(current, owner);
  const entries = savedComputers(lsGet(key), current).filter(item => !!item.fingerprint);
  const names = remoteLabels(lsGet(key + '.labels'), entries.map(e => e.origin));
  return entries.map(e => ({ ...e, name: names[e.origin] || e.origin }));
}

// The alias can change without changing the selected computer.
export function currentPairing(owner: string, target: SavedComputer) {
  return computers(owner).find(item => item.origin === target.origin &&
    item.fingerprint === target.fingerprint && item.profile === target.profile);
}
