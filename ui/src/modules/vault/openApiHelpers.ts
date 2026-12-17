/** Pure, strongly-typed OpenAPI v2/v3 inspection helpers for `OpenApiView.svelte`. */

export type OpenApiRecord = Record<string, unknown>;

export interface OpenApiSchema {
  $ref?: string;
  type?: string | string[];
  format?: string;
  description?: string;
  properties?: Record<string, OpenApiSchema>;
  required?: string[];
  items?: OpenApiSchema;
  enum?: unknown[];
}

export interface OpenApiMediaType {
  schema?: OpenApiSchema;
  example?: unknown;
  examples?: Record<string, unknown>;
}

export interface OpenApiParameter {
  $ref?: string;
  name?: string;
  in?: string;
  required?: boolean;
  description?: string;
  example?: unknown;
  schema?: OpenApiSchema;
  type?: string;
  format?: string;
  items?: OpenApiSchema;
  enum?: unknown[];
}

export interface OpenApiResponse {
  description?: string;
  schema?: OpenApiSchema;
  content?: Record<string, OpenApiMediaType>;
}

export interface OpenApiRequestBody {
  content?: Record<string, OpenApiMediaType>;
}

export interface OpenApiOperation {
  summary?: string;
  operationId?: string;
  description?: string;
  deprecated?: boolean;
  tags?: unknown[];
  parameters?: unknown[];
  requestBody?: OpenApiRequestBody;
  responses?: Record<string, OpenApiResponse>;
}

export interface OpenApiPathItem {
  parameters?: unknown[];
  [method: string]: unknown;
}

export interface OpenApiInfo {
  title?: string;
  version?: string;
  description?: string;
}

export interface OpenApiSpec {
  openapi?: string;
  swagger?: string;
  info?: OpenApiInfo;
  servers?: Array<{ url?: unknown }>;
  host?: string;
  basePath?: string;
  schemes?: string[];
  paths?: Record<string, OpenApiPathItem>;
  components?: {
    schemas?: Record<string, OpenApiSchema>;
    parameters?: Record<string, OpenApiParameter>;
  };
  definitions?: Record<string, OpenApiSchema>;
  parameters?: Record<string, OpenApiParameter>;
  [key: string]: unknown;
}

export interface OpenApiOpEntry {
  method: string;
  path: string;
  summary: string;
  deprecated: boolean;
  op: OpenApiOperation;
  /** Owning path item — carries shared (path-level) parameters. */
  item: OpenApiPathItem;
}

export const OPENAPI_METHODS = ['get', 'post', 'put', 'patch', 'delete', 'options', 'head'] as const;

function isRecord(value: unknown): value is OpenApiRecord {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

/** Decode the last RFC 6901 JSON Pointer segment (`~1` → `/`, `~0` → `~`) + percent-encoding. */
export function decodeRefSegment(ref: string): string {
  const raw = ref.split('/').pop() ?? '';
  let decoded = raw;
  try {
    decoded = decodeURIComponent(raw);
  } catch {
    /* keep raw when malformed % escape */
  }
  return decoded.replace(/~1/g, '/').replace(/~0/g, '~');
}

function ownLookup<T>(map: Record<string, T> | undefined, key: string): T | undefined {
  if (!map || !Object.prototype.hasOwnProperty.call(map, key)) return undefined;
  return map[key];
}

/** Resolve a local `$ref` (following chained `$ref`s safely with cycle protection). */
export function derefOpenApiSchema(
  spec: OpenApiSpec,
  raw: OpenApiSchema | null | undefined,
  seen: Set<string>,
): { schema: OpenApiSchema | null; name: string | null } {
  let current: OpenApiSchema | null | undefined = raw;
  let lastName: string | null = null;
  let hops = 0;
  while (isRecord(current) && typeof current.$ref === 'string' && hops < 16) {
    const ref = current.$ref;
    const name = decodeRefSegment(ref);
    lastName = name;
    if (seen.has(ref)) return { schema: null, name };
    const target = ownLookup(spec.components?.schemas, name) ?? ownLookup(spec.definitions, name);
    if (!target) return { schema: null, name };
    seen.add(ref);
    current = target;
    hops += 1;
  }
  if (!isRecord(current)) return { schema: null, name: lastName };
  if (typeof current.$ref === 'string') return { schema: null, name: lastName ?? decodeRefSegment(current.$ref) };
  return { schema: current as OpenApiSchema, name: lastName };
}

/** True when a schema property (direct or `$ref`-resolved) has expandable nested structure. */
export function hasExpandableSchemaChildren(
  resolved: OpenApiSchema | null | undefined,
  raw: OpenApiSchema | null | undefined,
): boolean {
  return Boolean(
    (resolved?.properties && Object.keys(resolved.properties).length > 0)
    || resolved?.items
    || raw?.items,
  );
}

/** Format a concise human-readable type label for a schema or parameter. */
export function openApiTypeLabel(s: OpenApiSchema | OpenApiParameter | null | undefined, depth = 0): string {
  if (!isRecord(s) || depth > 8) return '';
  if (typeof s.$ref === 'string') return decodeRefSegment(s.$ref) || 'object';
  const rawType = Array.isArray(s.type) ? s.type.join(' | ') : s.type;
  let t = String(rawType ?? (s.properties ? 'object' : s.items ? 'array' : ''));
  if (t === 'array' && isRecord(s.items)) t = `${openApiTypeLabel(s.items as OpenApiSchema, depth + 1)}[]`;
  if (typeof s.format === 'string' && s.format) t += ` (${s.format})`;
  if (Array.isArray(s.enum)) {
    t += ` ∈ {${s.enum.slice(0, 6).map(String).join(', ')}${s.enum.length > 6 ? ', …' : ''}}`;
  }
  return t;
}

/** Resolve a parameter-level `$ref` safely against `components.parameters` / Swagger 2 `parameters`. */
export function derefOpenApiParam(spec: OpenApiSpec, raw: unknown): OpenApiParameter | null {
  let current: unknown = raw;
  const seen = new Set<string>();
  let hops = 0;
  while (isRecord(current) && typeof current.$ref === 'string' && hops < 8) {
    const ref = current.$ref;
    if (seen.has(ref)) break;
    seen.add(ref);
    const name = decodeRefSegment(ref);
    const target = ownLookup(spec.components?.parameters, name) ?? ownLookup(spec.parameters, name);
    if (!target) break;
    current = target;
    hops += 1;
  }
  return isRecord(current) ? (current as OpenApiParameter) : null;
}

export function openApiParams(
  spec: OpenApiSpec,
  op: OpenApiOperation,
  pathItem: OpenApiPathItem | undefined,
): OpenApiParameter[] {
  const ownRaw = Array.isArray(op.parameters) ? op.parameters : [];
  const sharedRaw = Array.isArray(pathItem?.parameters) ? pathItem.parameters : [];
  const out: OpenApiParameter[] = [];
  const ownKeys = new Set<string>();
  for (let i = 0; i < ownRaw.length; i++) {
    const p = derefOpenApiParam(spec, ownRaw[i]);
    if (!p) continue;
    ownKeys.add(`${p.in ?? ''}\0${p.name ?? ''}`);
    if (p.in !== 'body') out.push(p);
  }
  for (let i = 0; i < sharedRaw.length; i++) {
    const s = derefOpenApiParam(spec, sharedRaw[i]);
    if (!s || s.in === 'body') continue;
    if (!ownKeys.has(`${s.in ?? ''}\0${s.name ?? ''}`)) out.push(s);
  }
  return out;
}

const bodySchemasCache = new WeakMap<OpenApiSpec, WeakMap<OpenApiOperation, { mime: string; schema: OpenApiSchema | undefined }[]>>();
const responsesCache = new WeakMap<OpenApiOperation, { code: string; desc: string; schema: OpenApiSchema | null }[]>();
const exampleCache = new WeakMap<OpenApiSpec, WeakMap<OpenApiOperation, string | null>>();

export function openApiBodySchemas(
  spec: OpenApiSpec,
  op: OpenApiOperation,
): { mime: string; schema: OpenApiSchema | undefined }[] {
  let byOp = bodySchemasCache.get(spec);
  const hit = byOp?.get(op);
  if (hit) return hit;
  const out: { mime: string; schema: OpenApiSchema | undefined }[] = [];
  const content = op.requestBody?.content;
  if (isRecord(content)) {
    for (const [mime, c] of Object.entries(content)) {
      const media = isRecord(c) ? (c as OpenApiMediaType) : undefined;
      out.push({ mime, schema: media?.schema });
    }
  }
  // swagger 2: body parameter
  for (const raw of Array.isArray(op.parameters) ? op.parameters : []) {
    const p = derefOpenApiParam(spec, raw);
    if (p?.in === 'body' && p.schema) out.push({ mime: 'body', schema: p.schema });
  }
  if (!byOp) { byOp = new WeakMap(); bodySchemasCache.set(spec, byOp); }
  byOp.set(op, out);
  return out;
}

export function openApiResponses(
  op: OpenApiOperation,
): { code: string; desc: string; schema: OpenApiSchema | null }[] {
  const hit = responsesCache.get(op);
  if (hit) return hit;
  const out: { code: string; desc: string; schema: OpenApiSchema | null }[] = [];
  const respMap = op.responses;
  if (!isRecord(respMap)) {
    responsesCache.set(op, out);
    return out;
  }
  for (const [code, raw] of Object.entries(respMap)) {
    const r = isRecord(raw) ? (raw as OpenApiResponse) : undefined;
    let schema: OpenApiSchema | null = r?.schema ?? null; // swagger 2
    const content = r?.content;
    if (!schema && isRecord(content)) {
      const first = Object.values(content)[0];
      schema = isRecord(first) && isRecord(first.schema) ? (first.schema as OpenApiSchema) : null;
    }
    out.push({ code, desc: String(r?.description ?? ''), schema });
  }
  responsesCache.set(op, out);
  return out;
}

export function openApiExample(spec: OpenApiSpec, op: OpenApiOperation): string | null {
  let byOp = exampleCache.get(spec);
  if (byOp?.has(op)) return byOp.get(op) ?? null;
  let result: string | null = null;
  const bodies = openApiBodySchemas(spec, op);
  for (const b of bodies) {
    const c = op.requestBody?.content?.[b.mime];
    const ex = c?.example ?? (c?.examples && isRecord(c.examples) ? Object.values(c.examples)[0] : null);
    if (ex !== null && ex !== undefined) {
      const v = isRecord(ex) && 'value' in ex ? ex.value : ex;
      try {
        result = JSON.stringify(v, null, 2);
      } catch {
        result = String(v);
      }
      break;
    }
  }
  if (!byOp) { byOp = new WeakMap(); exampleCache.set(spec, byOp); }
  byOp.set(op, result);
  return result;
}

/** Drop open-operation keys that no longer exist in the current spec's groups while
 *  preserving open state for matching operations during live Split-mode edits. */
export function pruneOpenOps(
  openOps: ReadonlySet<string>,
  groups: ReadonlyMap<string, readonly OpenApiOpEntry[]>,
): Set<string> | null {
  if (openOps.size === 0) return null;
  const valid = new Set<string>();
  for (const [tag, ops] of groups.entries()) {
    for (const o of ops) valid.add(`${tag}\u0001${o.method} ${o.path}`);
  }
  let changed = false;
  const next = new Set<string>();
  for (const k of openOps) {
    if (valid.has(k)) next.add(k);
    else changed = true;
  }
  return changed ? next : null;
}

