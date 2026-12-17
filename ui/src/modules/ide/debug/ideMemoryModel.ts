// The Memory and Disassembly views' pure parts: addresses (64-bit, so BigInt),
// the hex dump rows of a DAP `readMemory` answer, and source markers between
// disassembled instructions.
//
// Import-free (type-only imports), so Node runs it directly in unit tests.

import type { IdeDisassembledInstruction } from '../../../lib/api/types/ide';

/** One page of the Memory view. */
export const MEMORY_PAGE = 256;

/** `0x1F` / `31` → `0x1f`; anything else (an expression) → null. */
export function literalAddress(input: string): string | null {
  const s = input.trim();
  if (!/^(0x[0-9a-f]+|\d+)$/i.test(s)) return null;
  return `0x${BigInt(s).toString(16)}`;
}

/** The address an evaluated expression names: the adapter's memory reference,
 *  else a result that is itself an address (`&buf` in lldb-dap). */
export function addressOfResult(r: { result: string; memory_reference?: string | null }): string | null {
  if (r.memory_reference) return r.memory_reference;
  const m = /^\s*(0x[0-9a-f]+)\b/i.exec(r.result);
  return m ? m[1] : null;
}

export interface HexRow { address: string; hex: string[]; ascii: string }

/** 16 bytes a row; bytes the debugger could not read show as `??`. */
export function hexRows(address: string, dataB64: string, unreadable: number, width = 16): HexRow[] {
  let bin = '';
  try { bin = atob(dataB64); } catch { return []; }
  const bytes: (number | null)[] = Array.from(bin, (c) => c.charCodeAt(0));
  const safeUnreadable = Number.isFinite(unreadable) && unreadable > 0 ? Math.min(Math.trunc(unreadable), 65_536) : 0;
  for (let i = 0; i < safeUnreadable; i++) bytes.push(null);
  let start = 0n;
  try { start = BigInt(address || '0'); } catch { start = 0n; }
  const rows: HexRow[] = [];
  for (let i = 0; i < bytes.length; i += width) {
    const chunk = bytes.slice(i, i + width);
    rows.push({
      address: `0x${(start + BigInt(i)).toString(16).padStart(12, '0')}`,
      hex: chunk.map((b) => (b === null ? '??' : b.toString(16).padStart(2, '0'))),
      ascii: chunk.map((b) => (b !== null && b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : '.')).join(''),
    });
  }
  return rows;
}

export function sameAddress(a: string | null | undefined, b: string | null | undefined): boolean {
  if (!a || !b) return false;
  try { return BigInt(a) === BigInt(b); } catch { return false; }
}

export type DisasmRow =
  | { kind: 'source'; key: string; label: string }
  | { kind: 'ins'; key: string; ins: IdeDisassembledInstruction };

/** Instructions with a `file:line` marker wherever the source line changes. */
export function disasmRows(list: readonly IdeDisassembledInstruction[]): DisasmRow[] {
  const out: DisasmRow[] = [];
  let path = '';
  let line = -1;
  for (const ins of list) {
    if (ins.path) path = ins.path;
    if (ins.line && ins.line !== line && path) {
      line = ins.line;
      out.push({ kind: 'source', key: `s${ins.address}`, label: `${path.split('/').pop()}:${line}` });
    }
    out.push({ kind: 'ins', key: ins.address, ins });
  }
  return out;
}
