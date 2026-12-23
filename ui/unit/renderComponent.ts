// Renders one real component with Svelte's server renderer, so a test can check
// what a given state SHOWS instead of reading the template's source. No DOM and
// no effects: the markup of the first render only.
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { compile } from 'svelte/compiler';

/** `imports` maps every import of the component: a URL is the real module, a
 *  string ending in markup (`<…>`) a stub component, any other string the code
 *  of a stub module. */
export async function renderComponent(
  component: URL,
  imports: Record<string, URL | string>,
): Promise<(props: Record<string, unknown>) => string> {
  const dir = mkdtempSync(join(tmpdir(), 'otto-render-'));
  const known: Record<string, string> = {
    svelte: import.meta.resolve('svelte'),
    'svelte/internal/server': import.meta.resolve('svelte/internal/server'),
  };
  const put = (name: string, code: string): string => {
    writeFileSync(join(dir, name), code);
    return pathToFileURL(join(dir, name)).href;
  };
  const server = (source: string, filename: string): string =>
    compile(source, { generate: 'server', filename }).js.code.replace(/from\s+'([^']+)'/g, (_m, spec: string) => {
      const to = known[spec];
      if (!to) throw new Error(`renderComponent: no import given for '${spec}' in ${filename}`);
      return `from '${to}'`;
    });
  Object.entries(imports).forEach(([spec, to], i) => {
    if (to instanceof URL) known[spec] = to.href;
    else known[spec] = put(`stub${i}.mjs`, to.trimEnd().endsWith('>') ? server(to, `Stub${i}.svelte`) : to);
  });
  const file = fileURLToPath(component);
  const url = put('component.mjs', server(readFileSync(file, 'utf8'), basename(file)));
  const [{ render }, module] = await Promise.all([
    import(import.meta.resolve('svelte/server')) as Promise<{ render: (c: unknown, o: { props: Record<string, unknown> }) => { body: string } }>,
    import(url) as Promise<{ default: unknown }>,
  ]);
  return (props) => render(module.default, { props }).body;
}
