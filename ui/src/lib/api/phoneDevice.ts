// The shell only checks this device. Keep pairing and remote controls out of boot.
import { api } from './client';
import type { PhoneDevice } from './types';

export function currentPhoneDevice() {
  return api.get<{ device: PhoneDevice | null }>('/phone/device/me');
}
