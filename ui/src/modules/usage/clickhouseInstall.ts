import { usage } from '../../lib/api/usage.svelte';
import { confirmer } from '../../lib/confirm.svelte';

/** Shared by the setup card and the update action in storage settings. */
export async function requestClickHouseInstall(): Promise<string | undefined> {
  if (usage.installing) {
    usage.cancelInstallation();
    return;
  }
  const label = usage.status?.available ? 'Update ClickHouse' : 'Install ClickHouse';
  const approved = await confirmer.ask(
    'Otto will download the official ClickHouse release for this Mac from GitHub, verify its size and SHA-256, then start it locally. GitHub receives the download request. Usage data stays on this Mac.',
    { title: label + '?', confirmLabel: label, danger: false },
  );
  if (approved) return usage.install();
}
