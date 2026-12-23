// `pm.jwt` and `pm.crypto` of the request scripts. A script runs step by step
// and can't wait, so the hashes are computed here and not by crypto.subtle.
// The daemon has the same two functions (otto-apiclient, scripts.rs);
// scriptCryptoVectors.json holds both to the same answers.

export type JwtHmacAlgorithm = 'HS256' | 'HS384' | 'HS512';
/** What of the key's text signs: the text, its base64 text, or what it decodes to. */
export type JwtKeyEncoding = 'text' | 'base64' | 'base64-decoded';
export interface JwtSignOptions {
  algorithm?: JwtHmacAlgorithm;
  expiresInMinutes?: number;
  keyEncoding?: JwtKeyEncoding;
}

type Hash = (data: Uint8Array) => Uint8Array;

const M64 = (1n << 64n) - 1n;
/** The first 64 bits after the point of the `n`-th root of a prime: what the
 *  constants of SHA-2 are. */
function rootBits(prime: number, n: bigint): bigint {
  const want = BigInt(prime) << (64n * n);
  let low = 0n;
  for (let bit = 1n << 70n; bit; bit >>= 1n) if ((low + bit) ** n <= want) low += bit;
  return low & M64;
}
const PRIMES: number[] = [];
for (let p = 2; PRIMES.length < 80; p++) if (PRIMES.every((q) => p % q)) PRIMES.push(p);

let tables: { k: bigint[]; k32: Int32Array; h256: Int32Array; h384: bigint[]; h512: bigint[] } | null = null;
function constants() {
  if (tables) return tables;
  const k = PRIMES.map((p) => rootBits(p, 3n));
  const roots = PRIMES.slice(0, 16).map((p) => rootBits(p, 2n));
  const high = (v: bigint) => Number(BigInt.asIntN(32, v >> 32n));
  return (tables = {
    k, k32: Int32Array.from(k.slice(0, 64), high), h256: Int32Array.from(roots.slice(0, 8), high),
    h384: roots.slice(8), h512: roots.slice(0, 8),
  });
}

/** `data` with the end mark and its length in bits, in whole blocks. */
function padded(data: Uint8Array, block: number): DataView {
  const out = new Uint8Array(Math.ceil((data.length + 1 + block / 8) / block) * block);
  out.set(data);
  out[data.length] = 0x80;
  const view = new DataView(out.buffer);
  view.setBigUint64(out.length - 8, BigInt(data.length) * 8n);
  return view;
}

const sha256: Hash = (data) => {
  const { k32, h256 } = constants();
  const view = padded(data, 64), h = Int32Array.from(h256), w = new Int32Array(64);
  const rot = (x: number, n: number) => (x >>> n) | (x << (32 - n));
  for (let at = 0; at < view.byteLength; at += 64) {
    for (let i = 0; i < 16; i++) w[i] = view.getInt32(at + i * 4);
    for (let i = 16; i < 64; i++) {
      const a = w[i - 15], b = w[i - 2];
      w[i] = w[i - 16] + (rot(a, 7) ^ rot(a, 18) ^ (a >>> 3)) + w[i - 7] + (rot(b, 17) ^ rot(b, 19) ^ (b >>> 10));
    }
    let [a, b, c, d, e, f, g, last] = h;
    for (let i = 0; i < 64; i++) {
      const t1 = (last + (rot(e, 6) ^ rot(e, 11) ^ rot(e, 25)) + ((e & f) ^ (~e & g)) + k32[i] + w[i]) | 0;
      const t2 = ((rot(a, 2) ^ rot(a, 13) ^ rot(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
      last = g; g = f; f = e; e = (d + t1) | 0;
      d = c; c = b; b = a; a = (t1 + t2) | 0;
    }
    [a, b, c, d, e, f, g, last].forEach((v, i) => { h[i] += v; });
  }
  const out = new DataView(new ArrayBuffer(32));
  h.forEach((v, i) => out.setInt32(i * 4, v));
  return new Uint8Array(out.buffer);
};

const sha512 = (size: 48 | 64): Hash => (data) => {
  const { k, h384, h512 } = constants();
  const view = padded(data, 128), h = [...(size === 48 ? h384 : h512)], w: bigint[] = [];
  const rot = (x: bigint, n: bigint) => (x >> n) | ((x << (64n - n)) & M64);
  for (let at = 0; at < view.byteLength; at += 128) {
    for (let i = 0; i < 16; i++) w[i] = view.getBigUint64(at + i * 8);
    for (let i = 16; i < 80; i++) {
      const a = w[i - 15], b = w[i - 2];
      w[i] = (w[i - 16] + (rot(a, 1n) ^ rot(a, 8n) ^ (a >> 7n)) + w[i - 7] + (rot(b, 19n) ^ rot(b, 61n) ^ (b >> 6n))) & M64;
    }
    let [a, b, c, d, e, f, g, last] = h;
    for (let i = 0; i < 80; i++) {
      const t1 = last + (rot(e, 14n) ^ rot(e, 18n) ^ rot(e, 41n)) + ((e & f) ^ (~e & M64 & g)) + k[i] + w[i];
      const t2 = (rot(a, 28n) ^ rot(a, 34n) ^ rot(a, 39n)) + ((a & b) ^ (a & c) ^ (b & c));
      last = g; g = f; f = e; e = (d + t1) & M64;
      d = c; c = b; b = a; a = (t1 + t2) & M64;
    }
    [a, b, c, d, e, f, g, last].forEach((v, i) => { h[i] = (h[i] + v) & M64; });
  }
  const out = new DataView(new ArrayBuffer(64));
  h.forEach((v, i) => out.setBigUint64(i * 8, v));
  return new Uint8Array(out.buffer, 0, size);
};

const HASHES: Record<JwtHmacAlgorithm, { hash: Hash; block: number }> = {
  HS256: { hash: sha256, block: 64 },
  HS384: { hash: sha512(48), block: 128 },
  HS512: { hash: sha512(64), block: 128 },
};

function hmac(alg: JwtHmacAlgorithm, key: Uint8Array, data: Uint8Array): Uint8Array {
  const { hash, block } = HASHES[alg];
  const short = key.length > block ? hash(key) : key;
  const pad = (byte: number, rest: Uint8Array) => {
    const out = new Uint8Array(block + rest.length).fill(byte, 0, block);
    short.forEach((v, i) => { out[i] ^= v; });
    out.set(rest, block);
    return out;
  };
  return hash(pad(0x5c, hash(pad(0x36, data))));
}

const utf8 = (text: string): Uint8Array => new TextEncoder().encode(text);
function base64(bytes: Uint8Array): string {
  let text = '';
  for (const b of bytes) text += String.fromCharCode(b);
  return btoa(text);
}
const base64url = (bytes: Uint8Array): string => base64(bytes).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

/** The key as given. A Keychain value never reaches a script: it reads as
 *  nothing on the page and as its {{NAME}} in the daemon. */
function keyText(key: unknown, fn: string): string {
  if (typeof key !== 'string' || !key || /^\s*\{\{[^{}]*\}\}\s*$/.test(key)) {
    throw new TypeError(`${fn} has no key to sign with. A script never sees a key from the Keychain: use the login type "Signed token (JWT)" instead.`);
  }
  return key;
}

function keyBytes(key: string, encoding: unknown): Uint8Array {
  switch (encoding) {
    case undefined:
    case 'text': return utf8(key);
    case 'base64': return utf8(base64(utf8(key)));
    case 'base64-decoded': {
      let text: string;
      try { text = atob(key.trim().replace(/-/g, '+').replace(/_/g, '/').replace(/=+$/, '')); } catch { throw new TypeError('pm.jwt.sign: the key is not base64.'); }
      return Uint8Array.from(text, (c) => c.charCodeAt(0));
    }
    default: throw new TypeError("pm.jwt.sign: keyEncoding is 'text', 'base64' or 'base64-decoded'.");
  }
}

export function signJwt(claims: unknown, key: unknown, options: JwtSignOptions = {}, now: number = Date.now()): string {
  if (typeof claims !== 'object' || claims === null || Array.isArray(claims)) throw new TypeError('pm.jwt.sign: the claims are an object, for example { sub: "me" }.');
  const text = keyText(key, 'pm.jwt.sign');
  const { algorithm = 'HS256', expiresInMinutes: minutes, keyEncoding } = options ?? {};
  if (!Object.hasOwn(HASHES, algorithm)) throw new TypeError('pm.jwt.sign supports HS256, HS384 and HS512. For RS256 and ES256 use the login type "Signed token (JWT)".');
  if (minutes !== undefined && !(typeof minutes === 'number' && Number.isFinite(minutes) && minutes > 0)) throw new TypeError('pm.jwt.sign: expiresInMinutes is a number above 0.');
  const body = minutes === undefined ? claims : { ...claims, exp: Math.floor(now / 1000) + Math.round(minutes * 60) };
  const signed = `${base64url(utf8(JSON.stringify({ alg: algorithm, typ: 'JWT' })))}.${base64url(utf8(JSON.stringify(body)))}`;
  return `${signed}.${base64url(hmac(algorithm, keyBytes(text, keyEncoding), utf8(signed)))}`;
}

export function hmacSha256(text: unknown, key: unknown, encoding: unknown = 'hex'): string {
  const digest = hmac('HS256', utf8(keyText(key, 'pm.crypto.hmacSha256')), utf8(String(text)));
  if (encoding === 'base64') return base64(digest);
  if (encoding !== 'hex') throw new TypeError("pm.crypto.hmacSha256 answers in 'hex' or 'base64'.");
  return Array.from(digest, (b) => b.toString(16).padStart(2, '0')).join('');
}

/** The members of `pm` that need no request. */
export const scriptCrypto = {
  jwt: { sign: (claims: unknown, key: unknown, options?: JwtSignOptions): string => signJwt(claims, key, options) },
  crypto: { hmacSha256: (text: unknown, key: unknown, encoding?: unknown): string => hmacSha256(text, key, encoding) },
};
