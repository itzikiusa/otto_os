// OT-38.17: Filter release notes by enabled modules + deep-link each change.
// Re-exported from `updatePolicy.ts`.

export interface ReleaseNoteItem {
  module: string;
  title: string;
  summary: string;
  deep_link_route: string;
  command_id?: string | null;
  setting_key?: string | null;
}

/** Read the user's actual enabled modules from device preferences (`otto.builtin.<id>`)
 *  for OT-38.17 release-note filtering (never hardcoding `['git', 'ide', 'threads']`). */
export function resolveEnabledSidebarModules(
  storage?: Pick<Storage, 'getItem'> | null,
): string[] {
  const st = storage !== undefined ? storage : (typeof localStorage !== 'undefined' ? localStorage : null);
  // Core always-on modules + optional modules read from `otto.builtin.<id>` (same key as builtinPlugins.svelte.ts).
  const core = ['threads', 'agents', 'git', 'ide', 'vault', 'workflows', 'scheduled-tasks', 'plugins', 'settings'];
  const optionalDefaults: Record<string, boolean> = {
    database: true,
    kubernetes: false,
    aws: false,
    jenkins: false,
    brokers: false,
    browser: true,
    canvas: true,
    'design-hall': false,
    containers: false,
    product: false,
    usage: true,
    insights: true,
  };
  const enabled = new Set<string>(core);
  for (const [id, def] of Object.entries(optionalDefaults)) {
    try {
      const raw = st?.getItem(`otto.builtin.${id}`);
      const isOn = raw === '1' ? true : raw === '0' ? false : def;
      if (isOn) enabled.add(id);
      else enabled.delete(id);
    } catch {
      if (def) enabled.add(id);
    }
  }
  return [...enabled];
}

const MODULE_ALIASES: Record<string, string> = {
  git: 'git',
  prs: 'git',
  reviews: 'git',
  ide: 'ide',
  editor: 'ide',
  debugger: 'ide',
  database: 'database',
  db: 'database',
  sql: 'database',
  kubernetes: 'kubernetes',
  k8s: 'kubernetes',
  aws: 'aws',
  jenkins: 'jenkins',
  ci: 'jenkins',
  workflows: 'workflows',
  automation: 'workflows',
  threads: 'threads',
  agents: 'threads',
  sessions: 'threads',
  vault: 'vault',
  notes: 'vault',
  updates: 'updates',
  updater: 'updates',
  telemetry: 'telemetry',
  diagnostics: 'telemetry',
  shortcuts: 'shortcuts',
  keyboard: 'shortcuts',
  desktop: 'desktop',
  window: 'desktop',
  windows: 'desktop',
  storage: 'storage',
  disk: 'storage',
  plugins: 'plugins',
};

function canonicalModule(raw: string): string {
  const key = raw.trim().toLowerCase();
  return MODULE_ALIASES[key] ?? key;
}

function inferModule(text: string): string {
  const lower = text.toLowerCase();
  const hints: Array<[string, string]> = [
    ['kubernetes', 'kubernetes'],
    ['k8s', 'kubernetes'],
    ['jenkins', 'jenkins'],
    ['database', 'database'],
    ['sqlite', 'storage'],
    ['storage', 'storage'],
    ['disk', 'storage'],
    ['workflow', 'workflows'],
    ['shortcut', 'shortcuts'],
    ['telemetry', 'telemetry'],
    ['diagnostic', 'telemetry'],
    ['plugin', 'plugins'],
    ['update', 'updates'],
    ['thread', 'threads'],
    ['session', 'threads'],
    ['vault', 'vault'],
    ['git', 'git'],
    ['ide', 'ide'],
    ['aws', 'aws'],
    ['window', 'desktop'],
    ['daemon', 'desktop'],
  ];
  for (const [needle, mod] of hints) {
    if (lower.includes(needle)) return mod;
  }
  return 'core';
}

function deepLinkForModule(
  module: string,
  text: string,
): { route: string; command_id: string | null; setting_key: string | null } {
  const lower = text.toLowerCase();
  switch (module) {
    case 'updates':
      return {
        route: 'settings/updates',
        command_id: 'check-updates',
        setting_key: 'updates.auto_install',
      };
    case 'storage':
      return {
        route: 'settings/storage',
        command_id: 'open-storage-settings',
        setting_key: 'storage.headroom',
      };
    case 'telemetry':
      return {
        route: 'settings/telemetry',
        command_id: 'open-telemetry-diagnostics',
        setting_key: 'telemetry.enabled',
      };
    case 'shortcuts':
      return {
        route: 'settings/shortcuts',
        command_id: 'open-shortcuts',
        setting_key: 'shortcuts.global',
      };
    case 'plugins':
      return {
        route: 'plugins',
        command_id: 'open-plugins',
        setting_key: 'plugins.compatibility',
      };
    case 'git':
      return { route: 'git', command_id: 'go-git', setting_key: null };
    case 'ide':
      return { route: 'ide', command_id: 'go-ide', setting_key: null };
    case 'database':
      return { route: 'database', command_id: 'go-database', setting_key: null };
    case 'kubernetes':
      return { route: 'kubernetes', command_id: 'go-kubernetes', setting_key: null };
    case 'aws':
      return { route: 'aws', command_id: 'go-aws', setting_key: null };
    case 'jenkins':
      return { route: 'jenkins', command_id: 'go-jenkins', setting_key: null };
    case 'workflows':
      return { route: 'workflows', command_id: 'go-workflows', setting_key: null };
    case 'threads':
      return { route: 'threads', command_id: 'new-session', setting_key: null };
    case 'vault':
      return { route: 'vault', command_id: 'go-vault', setting_key: null };
    case 'desktop':
      if (lower.includes('window')) {
        return {
          route: 'settings/appearance',
          command_id: 'recover-windows',
          setting_key: 'desktop.windows',
        };
      }
      return {
        route: 'settings/updates',
        command_id: 'settings',
        setting_key: 'desktop.reliability',
      };
    default:
      return {
        route: 'settings/updates',
        command_id: 'settings',
        setting_key: 'desktop.reliability',
      };
  }
}

/** Filter markdown release notes by enabled modules (always retaining core,
 *  desktop, and updates changes) and deep-link each item to its relevant
 *  command or setting (OT-38.17). */
export function filterReleaseNotesByModules(
  notesMarkdown: string,
  enabledModules: string[],
): ReleaseNoteItem[] {
  const enabledSet = new Set(enabledModules.map(canonicalModule));
  const out: ReleaseNoteItem[] = [];
  let section = 'core';

  for (const rawLine of notesMarkdown.split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;
    if (line.startsWith('##')) {
      section = inferModule(line.replace(/^#+\s*/, ''));
      continue;
    }
    if (!line.startsWith('- ') && !line.startsWith('* ')) continue;
    const body = line.slice(2).trim();
    if (!body) continue;

    let explicitMod: string | null = null;
    let rest = body;
    const tagMatch = /^\[([^\]]{1,32})\]\s*[:—-]?\s*(.*)$/.exec(body);
    if (tagMatch) {
      explicitMod = canonicalModule(tagMatch[1]);
      rest = tagMatch[2].trim();
    }

    const module =
      explicitMod ??
      (() => {
        const inferred = inferModule(rest);
        return inferred === 'core' ? section : inferred;
      })();

    const alwaysVisible = module === 'core' || module === 'desktop' || module === 'updates';
    if (!alwaysVisible && !enabledSet.has(module)) continue;

    const sep = rest.includes(' — ') ? ' — ' : rest.includes(': ') ? ': ' : rest.includes(' - ') ? ' - ' : null;
    const [title, summary] = sep
      ? [rest.slice(0, rest.indexOf(sep)).trim(), rest.slice(rest.indexOf(sep) + sep.length).trim()]
      : [rest, rest];
    const link = deepLinkForModule(module, rest);
    out.push({
      module,
      title,
      summary,
      deep_link_route: link.route,
      command_id: link.command_id,
      setting_key: link.setting_key,
    });
  }

  return out;
}

/** Resolve the live destination route for a release note, preserving any
 *  setting-specific query target (`?setting=<key>`) (OT-38.17). */
export function resolveNoteDestination(note: ReleaseNoteItem): string {
  const base = note.deep_link_route.replace(/^\/+/, '');
  if (!note.setting_key) return base;
  const sep = base.includes('?') ? '&' : '?';
  return `${base}${sep}setting=${encodeURIComponent(note.setting_key)}`;
}
