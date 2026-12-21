type Chunk = {
  type: 'chunk';
  fileName: string;
  isEntry: boolean;
  imports: readonly string[];
  dynamicImports: readonly string[];
};

/**
 * JS dependencies that must have loaded before each importer can execute.
 * Every visit includes that chunk's own static closure. At joins, keep only
 * dependencies present on every incoming path. Revisit descendants whenever
 * the set shrinks, including when a cycle leads back to an earlier chunk.
 */
export function knownImports(bundle: Record<string, Chunk | { type: 'asset' }>) {
  const loaded = new Map<string, Set<string>>();
  const queue: string[] = []
  function visit(file: string, inherited: Set<string>) {
    const chunk = bundle[file]
    if (chunk?.type !== 'chunk') return
    const old = loaded.get(file)
    if (old && [...old].every(dep => inherited.has(dep))) return
    // Start at each entry and intersect the known loads at shared chunks.
    const next = old ? new Set([...old].filter(dep => inherited.has(dep))) : new Set(inherited)
    const stack = [file]
    const seen = new Set<string>()
    while (stack.length) {
      const dep = stack.pop()!
      if (seen.has(dep)) continue
      seen.add(dep)
      const part = bundle[dep]
      if (part?.type !== 'chunk') continue
      next.add(dep)
      stack.push(...part.imports)
    }
    if (old && next.size === old.size) return
    loaded.set(file, next)
    queue.push(file)
  }
  for (const chunk of Object.values(bundle)) {
    if (chunk.type === 'chunk' && chunk.isEntry) visit(chunk.fileName, new Set())
  }
  for (let i = 0; i < queue.length; i++) {
    const chunk = bundle[queue[i]]
    if (chunk?.type !== 'chunk') continue
    const known = loaded.get(chunk.fileName)!
    for (const dep of [...chunk.imports, ...chunk.dynamicImports]) visit(dep, known)
  }
  return loaded;
}
