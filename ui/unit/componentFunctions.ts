import { readFileSync, statSync } from 'node:fs';
import { Script } from 'node:vm';
import ts from 'typescript';

const scriptCache = new Map<string, Script>();

/** Run actual component handlers with explicit boundary adapters, without a DOM.
 * Keep each test's state visible; this does not emulate Svelte reactivity. */
export function componentFunctions(path: URL, names: string[], state: Record<string, any>) {
  const st = statSync(path);
  const key = `${path.href}:${st.mtimeMs}:${st.size}:${names.join('\0')}`;
  let script = scriptCache.get(key);
  if (!script) {
    const text = readFileSync(path, 'utf8');
    // A plain `.ts` module (helpers moved out of a component) is read whole.
    const scriptText = text.includes('<script lang="ts">') ? text.split('<script lang="ts">')[1].split('</script>')[0] : text;
    const file = ts.createSourceFile('component.ts', scriptText, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
    const declarations = file.statements.filter(n => ts.isFunctionDeclaration(n) && n.name && names.includes(n.name.text));
    const source = declarations.map(n => n.getText(file).replace(/^export\s+/, '')).join('\n');
    const js = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
    script = new Script(js, { filename: path.pathname });
    scriptCache.set(key, script);
  }
  const context = { Error, setTimeout, clearTimeout, ...state };
  script.runInNewContext(context);
  return context as Record<string, any>;
}
