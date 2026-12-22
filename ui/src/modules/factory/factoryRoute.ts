// Which Factory view an address names. A query string stays glued to the part
// before it (`#/factory?new=1`), so every part is cut at its `?`.
export type FactoryRoute = { view: 'work' | 'new' | 'settings' | 'flows' | 'run' | 'item'; id: string };

export function factoryRoute(parts: readonly string[]): FactoryRoute {
  const [head = '', a = '', b = ''] = parts.map((p) => p.split('?')[0]);
  const isNew = parts.some((p) => new URLSearchParams(p.split('?')[1] ?? '').get('new') === '1');
  if (head !== 'factory') return { view: 'work', id: '' };
  if (a === 'new' || (!a && isNew)) return { view: 'new', id: '' };
  if (!a) return { view: 'work', id: '' };
  if (a === 'settings') return { view: 'settings', id: '' };
  if (a === 'flows') return { view: 'flows', id: b };
  if (a === 'run') return b ? { view: 'run', id: b } : { view: 'work', id: '' };
  return { view: 'item', id: a };
}
