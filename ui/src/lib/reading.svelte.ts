// Shared across windows. Presenting is deliberately temporary.
import { lsGet, lsSet } from './storage';

const prefix = 'otto.reading.';
type Preference = 'reduced' | 'pause';

export const reading = $state({
  reduced: lsGet(prefix + 'reduced') === '1',
  pause: lsGet(prefix + 'pause') === '1',
  code: codeZoom(lsGet(prefix + 'code')),
  presenting: false,
});

function codeZoom(raw: string | null): number {
  const zoom = Number(raw);
  return [100, 110, 125, 150, 175, 200].includes(zoom) ? zoom : 100;
}

export function setReading(key: Preference, value: boolean): void {
  reading[key] = value;
  lsSet(prefix + key, value ? '1' : '0');
}

export function setCodeZoom(value: string): void {
  reading.code = codeZoom(value);
  lsSet(prefix + 'code', String(reading.code));
}

export function syncReading(event: StorageEvent): void {
  const key = event.key?.slice(prefix.length);
  if (!key || !event.key?.startsWith(prefix)) return;
  if (key === 'code') reading.code = codeZoom(event.newValue);
  if (key === 'reduced' || key === 'pause') reading[key] = event.newValue === '1';
}
