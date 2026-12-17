// Typed-value helpers of the inline-edit flow (Vertical view): the editor text
// a stored value pre-fills, a typed value as JS, and a parked cell draft in
// typed form. Pure, split out of EditFlow.svelte.ts.
import { compactJson, isComplex, SET_EMPTY, SET_NULL } from './results-format';
import { valueKind } from '../../lib/jsonTree/expansion-plan';
import type { TypedValue } from './edit-types';

/** The editor text a stored value pre-fills for its `valueKind`. */
export function typedRaw(v: unknown): string {
  switch (valueKind(v)) {
    case 'null':
      return '';
    case 'objectId':
      return String((v as Record<string, unknown>).$oid);
    case 'date': {
      const d = (v as Record<string, unknown>).$date;
      if (typeof d === 'string') return d;
      if (typeof d === 'number') {
        const dt = new Date(d);
        return !Number.isNaN(dt.getTime()) ? dt.toISOString() : String(d);
      }
      if (d && typeof d === 'object' && '$numberLong' in d) {
        const raw = (d as Record<string, unknown>).$numberLong;
        const dt = new Date(Number(raw));
        return !Number.isNaN(dt.getTime()) ? dt.toISOString() : String(raw);
      }
      return String(d);
    }
    case 'long':
      return String((v as Record<string, unknown>).$numberLong);
    case 'decimal':
      return String((v as Record<string, unknown>).$numberDecimal);
    case 'json':
      return compactJson(v);
    default:
      return String(v);
  }
}

/** A typed value as the JS value it denotes (BSON kinds as their EJSON
 *  sentinel) — what a SQL JSON column receives via `applyPatchAtPath`. */
export function typedToJs(tv: TypedValue): unknown {
  switch (tv.kind) {
    case 'null':
      return null;
    case 'bool':
      return tv.raw === 'true';
    case 'number':
      return Number(tv.raw);
    case 'json':
      try {
        return JSON.parse(tv.raw);
      } catch {
        return tv.raw;
      }
    case 'objectId':
      return { $oid: tv.raw };
    case 'date':
      return { $date: tv.raw };
    case 'long':
      return { $numberLong: tv.raw };
    case 'decimal':
      return { $numberDecimal: tv.raw };
    default:
      return tv.raw;
  }
}

/** A parked cell draft in typed form (the Vertical view shows cell drafts the
 *  grid parked): the sentinels map to null / '', otherwise the kind follows
 *  the stored value the way `sqlLiteral` / `mongoLiteral` will type it. */
export function cellDraftTyped(raw: string, live: unknown): TypedValue {
  if (raw === SET_NULL || raw === '') return { kind: 'null', raw: '' };
  if (raw === SET_EMPTY) return { kind: 'string', raw: '' };
  if (typeof live === 'number' && /^-?\d+(\.\d+)?$/.test(raw)) return { kind: 'number', raw };
  if (typeof live === 'boolean' && (raw === 'true' || raw === 'false')) return { kind: 'bool', raw };
  if (isComplex(live)) {
    try {
      JSON.parse(raw);
      return { kind: 'json', raw };
    } catch {
      /* not JSON — a string */
    }
  }
  return { kind: 'string', raw };
}
