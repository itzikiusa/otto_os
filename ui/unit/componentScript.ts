// Run a component's `<script>` (its props, state, deriveds and effects) under
// the real Svelte client runtime, without its markup: no DOM is needed, and
// every import is the test's. For bugs that only real reactivity shows, such as
// an effect that runs again because its parent rebuilt the props object.
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { compile } from 'svelte/compiler';
import { CLIENT, svelteClient } from './runesHarness.ts';

const STUBS = Symbol.for('otto.unit.componentStubs');
const stubs = ((globalThis as any)[STUBS] ??= new Map<string, Record<string, unknown>>()) as Map<string, Record<string, unknown>>;
let dir: string | null = null;

/** Mount the script. `setProps` hands over a NEW props object, the way
 *  `<LazyMount props={{ … }}>` does; `probe` reads the names in `expose`. */
export async function mountScript(path: URL, opts: {
  imports: Record<string, Record<string, unknown>>;
  props: Record<string, unknown>;
  expose: string[];
}): Promise<{ probe: () => any; setProps: (next: Record<string, unknown>) => void; stop: () => void }> {
  const script = /<script lang="ts">([\s\S]*?)<\/script>/.exec(readFileSync(path, 'utf8'))![1];
  const source = `<script lang="ts">${script}\n  export function unitProbe() { return { ${opts.expose.map((n) => `${n}: typeof ${n} === 'undefined' ? undefined : ${n}`).join(', ')} }; }\n</script>\n`;
  const id = Math.random().toString(36).slice(2);
  const missing: string[] = [];
  const js = compile(source, { filename: fileURLToPath(path), generate: 'client', dev: false, runes: true }).js.code
    .replace(/^import\s+(?:([^'"]*?)\s+from\s+)?['"]([^'"]+)['"];?$/gm, (_all, what: string | undefined, spec: string) => {
      if (/^svelte(?:\/|$)/.test(spec)) {
        if (spec === 'svelte/internal/init-operations') return ''; // prepares the DOM: there is none
        if (!CLIENT[spec]) throw new Error(`componentScript: no client mapping for '${spec}'`);
        return `import ${what ? `${what} from ` : ''}'${CLIENT[spec]}';`;
      }
      if (!(spec in opts.imports) && !spec.endsWith('.svelte')) missing.push(spec);
      const from = `__stubs[${JSON.stringify(spec)}]`;
      if (!what) return '';
      const both = /^(\w+)\s*,\s*(\{[\s\S]*\})$/.exec(what);
      if (both) return `const ${both[1]} = ${from}?.default; const ${both[2].replace(/\bas\b/g, ':')} = ${from} ?? {};`;
      return what.startsWith('{') ? `const ${what.replace(/\bas\b/g, ':')} = ${from};` : `const ${what} = ${from}?.default;`;
    });
  if (missing.length) throw new Error(`componentScript: no stub for ${missing.join(', ')}`);
  stubs.set(id, opts.imports);
  dir ??= mkdtempSync(join(tmpdir(), 'otto-component-'));
  const file = join(dir, `${id}.mjs`);
  // Imports are hoisted, so the stubs may be declared after them.
  writeFileSync(file, `const __stubs = globalThis[Symbol.for('otto.unit.componentStubs')].get('${id}');\n${js}`);
  const component = ((await import(pathToFileURL(file).href)) as { default: (anchor: unknown, props: object) => { unitProbe: () => any } }).default;
  const c = await svelteClient();
  const current = c.state(opts.props);
  const props = {};
  for (const key of Object.keys(opts.props)) Object.defineProperty(props, key, { enumerable: true, get: () => c.get(current)[key] });
  let made!: { unitProbe: () => any };
  const stop = c.effectRoot(() => { made = component(null, props); });
  c.flushSync();
  return {
    probe: () => { c.flushSync(); return made.unitProbe(); },
    setProps: (next) => { c.set(current, { ...c.get(current), ...next }); c.flushSync(); },
    stop,
  };
}
