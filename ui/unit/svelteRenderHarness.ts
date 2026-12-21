// Helper for compiling and server-rendering real Svelte 5 components in Node
// unit tests with explicit boundary stubs (no DOM needed).
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { compile } from 'svelte/compiler';

export async function renderSvelteComponent(
  componentUrl: URL,
  props: Record<string, unknown>,
  stubs: Record<string, string>,
): Promise<string> {
  const dir = mkdtempSync(join(tmpdir(), 'otto-svelte-render-'));
  try {
    let seq = 0;
    const at = (code: string, name = `mod_${++seq}.mjs`): string => {
      const p = join(dir, name);
      writeFileSync(p, code);
      return pathToFileURL(p).href;
    };
    const map: Record<string, string> = {
      svelte: import.meta.resolve('svelte'),
      'svelte/internal/server': import.meta.resolve('svelte/internal/server'),
    };
    for (const [spec, codeOrHref] of Object.entries(stubs)) {
      map[spec] = codeOrHref.startsWith('file://') ? codeOrHref : at(codeOrHref);
    }
    const source = readFileSync(componentUrl, 'utf8');
    const filename = componentUrl.pathname.split('/').pop() ?? 'Component.svelte';
    const compiled = compile(source, { generate: 'server', filename }).js.code.replace(
      /from\s+'([^']+)'/g,
      (_m, spec: string) => {
        const to = map[spec];
        if (!to) throw new Error(`renderSvelteComponent: missing stub for '${spec}' in ${filename}`);
        return `from '${to}'`;
      },
    );
    const modHref = at(compiled, filename.replace(/\.svelte$/, '.mjs'));
    const comp = ((await import(modHref)) as { default: unknown }).default;
    const { render } = (await import(import.meta.resolve('svelte/server'))) as {
      render: (c: unknown, o: { props: Record<string, unknown> }) => { body: string };
    };
    return render(comp, { props }).body;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
