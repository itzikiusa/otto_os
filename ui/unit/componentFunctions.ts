import { readFileSync, statSync } from 'node:fs';
import { Script } from 'node:vm';
import ts from 'typescript';
import * as intlCache from '../src/lib/intlCache.ts';
import * as safeJson from '../src/lib/safeJson.ts';
import * as regexCache from '../src/lib/regexCache.ts';
import * as heldRow from '../src/lib/heldRow.ts';
import * as quietRead from '../src/lib/quietRead.ts';

const scriptCache = new Map<string, Script>();

/** Run actual component handlers with explicit boundary adapters, without a DOM.
 * Keep each test's state visible; this does not emulate Svelte reactivity. */
export function componentFunctions(path: URL, names: string[], state: Record<string, any>, imports?: Record<string, unknown>) {
  const st = statSync(path);
  const key = `${path.href}:${st.mtimeMs}:${st.size}:${!!imports}:${names.join('\0')}`;
  let script = scriptCache.get(key);
  if (!script) {
    const text = readFileSync(path, 'utf8');
    // A plain `.ts` module (helpers moved out of a component) is read whole.
    const scriptText = text.includes('<script lang="ts">') ? text.split('<script lang="ts">')[1].split('</script>')[0] : text;
    const file = ts.createSourceFile('component.ts', scriptText, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
    const declarations = file.statements.filter(n => ts.isFunctionDeclaration(n) && n.name && names.includes(n.name.text));
    const source = declarations.map(n => n.getText(file).replace(/^export\s+/, '')).join('\n');
    // Only opt-in fixtures lower import() to require(). Never fall back to a
    // real module when a handler asks for an unstubbed dependency.
    const js = ts.transpileModule(source, { compilerOptions: {
      target: ts.ScriptTarget.ES2022, ...(imports && { module: ts.ModuleKind.CommonJS }),
    } }).outputText;
    script = new Script(js, { filename: path.pathname });
    scriptCache.set(key, script);
  }
  const context: Record<string, any> = {
    Error,
    setTimeout,
    clearTimeout,
    ...intlCache,
    ...safeJson,
    ...regexCache,
    ...heldRow,
    ...quietRead,
    downloadBlob(blob: Blob, filename: string) {
      const urlApi = context.URL ?? URL;
      const doc = context.document;
      const blobUrl = urlApi.createObjectURL(blob);
      const a = doc?.createElement?.('a');
      if (a) {
        a.href = blobUrl;
        a.download = filename;
        doc.body?.appendChild?.(a);
        try { a.click?.(); } finally {
          a.remove?.();
          (context.setTimeout ?? setTimeout)(() => urlApi.revokeObjectURL?.(blobUrl), 1000);
        }
      } else {
        (context.setTimeout ?? setTimeout)(() => urlApi.revokeObjectURL?.(blobUrl), 1000);
      }
      return Promise.resolve(true);
    },
    ...state,
  };
  if (imports) context.require = (name: string) => {
    if (!Object.hasOwn(imports, name)) throw new Error(`Missing fixture import: ${name}`);
    return imports[name];
  };
  script.runInNewContext(context);
  return context as Record<string, any>;
}
