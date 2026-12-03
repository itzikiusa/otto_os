import type { IconName } from '../components/Icon.svelte';

/** Glyph (Icon name) for a connection engine. */
export function engineGlyph(kind: string): IconName {
  switch (kind) {
    case 'redis':
      return 'key';
    case 'mongodb':
      return 'box';
    case 'clickhouse':
      return 'grid';
    case 'postgres':
      return 'layers';
    case 'ssh':
      return 'terminal';
    case 'custom':
      return 'gear';
    case 'kafka': // broker clusters in the unified tree
      return 'split';
    default:
      return 'db';
  }
}
