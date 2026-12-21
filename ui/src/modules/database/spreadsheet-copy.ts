import { confirmer } from '../../lib/confirm.svelte';
import { precisionRisk } from './grid-inspection';
import { copyWithToast } from './results-format';
import { forgetCopy, rememberCopy } from './grid-paste';

export function confirmPrecision() {
  return confirmer.ask('Spreadsheets may round values with more than 15 significant digits. Set the destination columns to Text before pasting to preserve every digit.', {
      title: 'Decimal precision may change', confirmLabel: 'Copy exact text', danger: false,
  });
}

export async function copyNumericText(text: string, label: string, range: boolean) {
  if (text.split(/[\t\r\n]/).some(precisionRisk) && !await confirmPrecision()) return;
  if (range) forgetCopy();
  else rememberCopy(text, text);
  await copyWithToast(text, ['Copied', label]);
}
