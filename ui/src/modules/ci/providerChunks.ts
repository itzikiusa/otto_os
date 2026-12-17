// What the CI page loads only when it needs it (bundle budget page:ci): every
// provider's connection list, connections dialog and console, and the Add
// connection kind chooser — behind ONE dynamic import of providers.ts, so the
// page chunk carries one preload entry instead of one per provider part.
import { connectionLabels } from '../../lib/connectionLabels';
import { loadErrorText } from '../../lib/loadError';
import { auth } from '../../lib/stores/auth.svelte';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { CiDialog, CiEntry, CiProvider } from './providers';
import { confirmer } from '../../lib/confirm.svelte';

export const chunks = {
  jenkins: {
    list: () => import('../../lib/api/jenkins').then((m) => m.jenkinsApi.listControllers()),
    dialog: () => import('./jenkins/ControllersModal.svelte'),
    console: () => import('./jenkins/JenkinsConsole.svelte'),
  },
  argocd: {
    list: () => import('../../lib/api/argocd').then((m) => m.argocdApi.listConnections()),
    dialog: () => import('./argocd/ArgoConnectionsModal.svelte'),
    console: () => import('./argocd/ArgoConsole.svelte'),
  },
  github: {
    // GhaConnection has no environment tag: the shell reads none (its production is per environment, prod_pattern).
    list: () => import('../../lib/api/gha').then((m) => m.ghaApi.listConnections()).then((l) => l.map((c) => ({ ...c, environment: null }))),
    dialog: () => import('./github/GhaConnectionsModal.svelte'),
    console: () => import('./github/GhaConsole.svelte'),
  },
};

/** Add connection: which kind (then that provider's form opens). */
export async function chooseKind<T extends { id: string; label: string }>(providers: readonly T[]): Promise<T | undefined> {
  const { value } = await confirmer.choose('Which kind of connection?', {
    title: 'Add connection',
    options: providers.map((p) => ({ label: p.label, value: p.id, kind: 'normal' as const })),
  });
  return providers.find((p) => p.id === value);
}

/** Preserve provider order while isolating failures. A shared outage needs
 *  one explanation, with the names of every affected provider. */
export async function listConnections(providers: readonly CiProvider[]) {
  const lists = await Promise.allSettled(providers.map((provider) => provider.list()));
  const errors = new Map<string, string[]>();
  const entries: CiEntry[] = [];
  lists.forEach((result, index) => {
    const provider = providers[index];
    if (result.status === 'fulfilled') {
      for (const connection of result.value) entries.push({ provider, connection });
    } else {
      const reason = loadErrorText(result.reason);
      const bucket = errors.get(reason);
      if (bucket) bucket.push(provider.label); else errors.set(reason, [provider.label]);
    }
  });
  const error = Array.from(errors, ([reason, names]) => names.join(', ') + ' — ' + reason).join(' · ');
  const labels = connectionLabels(entries.map(({ connection: c, provider }) => ({
    id: c.id, name: c.name, scope: c.environment || provider.label,
  })), row => row.scope);
  for (const entry of entries) entry.label = labels.get(entry.connection.id);
  return { entries, error, menu: connectionMenu };
}

/** All surfaces use the same provider gates as the individual forms. */
function connectionMenu(entries: CiEntry[], selected: CiEntry | null, select: (id: string) => void,
  open: (request: CiDialog) => void, add: () => void) {
  const admin = auth.can('ci', 'admin');
  const editable = entries.filter(e => e.provider.id === 'github' ? auth.can('ci', 'edit') : admin);
  const edit = { label: 'Edit connection…', icon: 'edit' as const, action: () => open({}) };
  const editCurrent = selected && editable.includes(selected)
    ? () => open({ provider: selected.provider, editId: selected.connection.id }) : undefined;
  function items(includeEdit = true): MenuItem[] {
    const rows: MenuItem[] = entries.map(({ provider, connection: c, label }) => ({
      label: c.environment === 'prod' && label === c.name ? c.name + ' · prod' : label,
      checked: c.id === selected?.connection.id,
      hint: provider.label,
      action: () => select(c.id),
    }));
    if ((includeEdit && editable.length) || admin) rows.push({ separator: true });
    if (includeEdit && editable.length) rows.push(edit);
    if (admin) rows.push({ label: 'Add connection…', icon: 'plus', action: add });
    return rows;
  }
  // A long switcher can cover its own trigger on a phone. Keep the filterable
  // edit chooser one tap away without entering the cascading connection list.
  function phoneItems(): MenuItem[] {
    const rows: MenuItem[] = editable.length ? [edit] : [];
    const children = items(false);
    if (selected && children.length > 1) rows.push({
      label: 'Connection', icon: selected.provider.icon, hint: selected.connection.name, children,
    });
    return rows;
  }
  return { editable, edit, editCurrent, items, phoneItems };
}
