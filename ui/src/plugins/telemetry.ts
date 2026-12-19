import { BUILTIN_PAGES } from './builtins.ts';

// Only bundled, public page ids. Runtime plugin slugs, document names and
// arbitrary route segments must never become measurements. Keep the old
// component names for clients sending telemetry to a newer daemon.
export const TELEMETRY_COMPONENTS: readonly string[] = [
  ...[...BUILTIN_PAGES].flatMap(([id, page]) => page.telemetry ? [id] : []),
  'history', 'assistant', 'mission-control', 'swarm', 'run-with-otto', 'proof',
  'shell', 'other',
];
