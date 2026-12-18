// Guarded JSON parsing for external boundaries (localStorage, sessionStorage,
// WebSocket frames, URL parameters, API/file payloads). Never throws on null,
// undefined, empty strings, or malformed JSON.

export type JsonParseResult<T = unknown> =
  | { ok: true; value: T }
  | { ok: false; error: unknown };

/** Parse a JSON string, returning `fallback` when the input is missing or invalid. */
export function safeJsonParse<T>(raw: string | null | undefined, fallback: T): T {
  if (typeof raw !== 'string' || raw.length === 0) return fallback;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

/** Parse a JSON string and validate the result with a type guard, returning `fallback` on failure. */
export function safeJsonParseWith<T>(
  raw: string | null | undefined,
  validate: (value: unknown) => value is T,
  fallback: T,
): T {
  if (typeof raw !== 'string' || raw.length === 0) return fallback;
  try {
    const parsed: unknown = JSON.parse(raw);
    return validate(parsed) ? parsed : fallback;
  } catch {
    return fallback;
  }
}

/** Parse a JSON string into a plain object, returning `fallback` when missing, invalid, null, array, or primitive. */
export function safeJsonParseObject<T extends object | null>(
  raw: string | null | undefined,
  fallback: T,
): T {
  if (typeof raw !== 'string' || raw.length === 0) return fallback;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as T;
    }
    return fallback;
  } catch {
    return fallback;
  }
}

/** Parse a JSON string into an array, returning `fallback` when missing, invalid, or not an array. */
export function safeJsonParseArray<T>(
  raw: string | null | undefined,
  fallback: T[],
): T[] {
  if (typeof raw !== 'string' || raw.length === 0) return fallback;
  try {
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as T[]) : fallback;
  } catch {
    return fallback;
  }
}

/** Parse a JSON string into a discriminated result without throwing. */
export function safeJsonParseResult<T = unknown>(raw: string | null | undefined): JsonParseResult<T> {
  if (typeof raw !== 'string' || raw.length === 0) {
    return { ok: false, error: new SyntaxError('Empty JSON input') };
  }
  try {
    return { ok: true, value: JSON.parse(raw) as T };
  } catch (error) {
    return { ok: false, error };
  }
}

/** Deep-clone a JSON-serializable value (safe with Svelte 5 `$state` proxies).
 *  Returns `value` unchanged when serialization fails or yields undefined. */
export function safeJsonClone<T>(value: T): T {
  try {
    const serialized = JSON.stringify(value);
    if (typeof serialized !== 'string') return value;
    return JSON.parse(serialized) as T;
  } catch {
    return value;
  }
}
