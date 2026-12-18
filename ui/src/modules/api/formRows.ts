import type { ApiBodyMode } from '../../lib/api/types';
import { safeJsonParseResult } from '../../lib/safeJson.ts';

export type FieldType = 'text' | 'file';
export interface FormRow { id: number; key: string; value: string; type: FieldType; filename?: string; missing_content?: boolean; size?: number; }

// Keep row identity local to the editor, including rows added after a paste.
export function formCodec() {
  let nextFormRowId = 1;
  function parseForm(s: string, mode: ApiBodyMode): FormRow[] {
    if (mode === 'multipart' && s.trim().startsWith('[')) {
      const parsed = safeJsonParseResult<Partial<FormRow>[]>(s);
      if (parsed.ok && Array.isArray(parsed.value)) {
        return parsed.value.map((r) => ({ id: nextFormRowId++, key: r.key ?? '', value: r.value ?? '', type: r.type === 'file' ? 'file' : 'text', filename: r.filename, missing_content: r.missing_content || (r.size !== undefined && !r.value) }));
      }
    }
    if (!s) return [];
    return s.split('&').map((pair) => {
      const eq = pair.indexOf('=');
      if (eq < 0) return { id: nextFormRowId++, key: decode(pair), value: '', type: 'text' as FieldType };
      return { id: nextFormRowId++, key: decode(pair.slice(0, eq)), value: decode(pair.slice(eq + 1)), type: 'text' as FieldType };
    });
  }
  function encodeForm(rows: FormRow[], mode: ApiBodyMode): string {
    const live = rows.filter((r) => r.key.trim() !== '');
    if (mode === 'multipart') {
      return JSON.stringify(live.map((r) => (r.type === 'file'
        ? { key: r.key, type: 'file', value: r.value, filename: r.filename ?? '', ...(r.missing_content ? {missing_content:true} : {}) }
        : { key: r.key, type: 'text', value: r.value })));
    }
    return live.map((r) => `${encodeURIComponent(r.key)}=${encodeURIComponent(r.value)}`).join('&');
  }
  function decode(s: string): string {
    try { return decodeURIComponent(s.replace(/\+/g, ' ')); } catch { return s; }
  }
  return { parseForm, encodeForm, nextId: () => nextFormRowId++ };
}
