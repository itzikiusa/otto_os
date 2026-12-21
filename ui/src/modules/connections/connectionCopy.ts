import type { Connection } from '../../lib/api/types';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { buildDbCliSnippet, cliLabelForKind } from '../../lib/database/cliSnippet';
import { copyWithToast } from '../../lib/clipboard';
import { connectionUriWithoutPassword } from './connectionUriFormat';

export function copyActions(c: Connection): MenuItem[] {
  const cli = buildDbCliSnippet(c);
  const name = cliLabelForKind(c.kind);
  const uri = connectionUriWithoutPassword(c);
  const actions: MenuItem[] = [];
  if (cli && name) actions.push({ label: 'Copy as ' + name, icon: 'copy', action: () => void copyWithToast(cli, name + ' command') });
  if (uri) actions.push({ label: 'Copy connection URI (no password)', icon: 'copy', action: () => void copyWithToast(uri, 'Connection URI') });
  return actions;
}
