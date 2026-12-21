import type { ImportedRequest } from '../../lib/api/importers';
import { requestTexts, resolveVarForSend, varNames, type VarEnv } from '../../lib/api/apiVars';
import { sensitiveKey } from '../../lib/api/apiSecretShapes';
import { safeJsonParseResult } from '../../lib/safeJson';

const hidden = '••••';
const sensitive = (key: string) => sensitiveKey(key.trim()) || /^(key|auth|signature|pwd|session|pin)$/i.test(key.trim());

/** The preview never evaluates a script, dereferences a secret or sends a request. */
export function previewRequest(request: ImportedRequest, runtime: Record<string, string>, env: VarEnv | null) {
  const resolve = (name: string) => resolveVarForSend(name, runtime, env);
  const variables = varNames(...requestTexts(request)).map(name => ({ name, source: resolve(name).kind }));
  const expand = (text: string) => text.replace(/\{\{\s*([^{}]+?)\s*\}\}/g, (raw, name) => {
    const result = resolve(name);
    if (result.kind === 'secret' || sensitive(name)) return hidden;
    return typeof result.value === 'string' ? result.value : raw;
  });
  const url = expand(request.url).replace(/(\/\/)[^/?#]*@/g, '$1••••@').split(/[?#]/)[0];
  const rows = (list: ImportedRequest['headers']) => list.map(row => {
    const key = expand(row.key);
    return `${key}: ${sensitive(key) ? hidden : expand(row.value)}${row.enabled === false ? ' (disabled)' : ''}`;
  });
  let body = '';
  if (request.body_mode === 'json' && request.body.length <= 64_000) {
    const parsed = safeJsonParseResult(request.body);
    if (parsed.ok) {
      body = JSON.stringify(parsed.value, (key, value) => {
        if (sensitive(key)) return hidden;
        return typeof value === 'string' ? expand(value) : value;
      }, 2);
    }
  }
  return {
    url, variables, headers: rows(request.headers), query: rows(request.query),
    body, scripts: [request.extras?.scripts?.pre && 'Before request', request.extras?.scripts?.post && 'After response'].filter(Boolean),
  };
}
