// Child process for remoteComputerRestart.test.ts. Its working directory is
// the disposable fixture. Only the two synthetic preference files survive.
import { readFileSync } from 'node:fs';
import * as remote from '../../src/lib/remoteComputer.ts';
import { loadSource } from '../sourceHarness.ts';

const [daemon, ...owners] = process.argv.slice(2);
const read = (file: string): Record<string, string> => JSON.parse(readFileSync(file, 'utf8'));
const prefs = read('preferences.json');
const markers = read('markers.json');
const { computers } = loadSource(new URL('../../src/lib/pairedComputers.ts', import.meta.url), {
  './api/client': { daemonOrigin: () => daemon },
  './storage': { lsGet: (key: string) => prefs[key] ?? null },
  './remoteComputer': remote,
});

const views = owners.map(owner => computers(owner).map((item: remote.SavedComputer) => ({
  ...item,
  marker: item.profile ? markers[item.profile] ?? null : null,
})));
process.stdout.write(JSON.stringify(views));
