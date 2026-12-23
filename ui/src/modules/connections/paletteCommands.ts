// ⌘K "Connect to <name>" commands for a workspace's saved connections. The
// connections module owns them (architecture-2-05); the shell's palette
// sources (shell/paletteSources.svelte.ts) only decide WHEN to load them.

import { api } from '../../lib/api/client';
import type { Command } from '../../lib/commands.svelte';
import type { Connection, Id } from '../../lib/api/types';
import { router } from '../../lib/router.svelte';

/** One command per connection: go to it. The workbench opens the database or
 *  the terminal, or the tab that already shows it. */
export function connectionCommands(conns: Connection[]): Command[] {
  return conns.map((c) => ({
    id: `connect.${c.id}`,
    title: `Connect to ${c.name}`,
    group: 'Connections',
    keywords: `${c.kind} open`,
    run: () => router.go(`database/${encodeURIComponent(c.id)}`),
  }));
}

/** Fetch `wsId`'s connections and build their commands. */
export async function loadConnectionCommands(wsId: Id): Promise<Command[]> {
  return connectionCommands(await api.get<Connection[]>(`/workspaces/${encodeURIComponent(wsId)}/connections`));
}
