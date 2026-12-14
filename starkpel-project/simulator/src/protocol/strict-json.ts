// Strict JSON as required by contracts/README.md section 2 rule 2: UTF-8 without BOM, no
// duplicate keys at any level, no NaN/Infinity. JSON.parse already rejects a leading BOM, NaN
// and Infinity, but it silently keeps the last of two duplicate keys, so a second pass detects
// duplicates. Keys are compared after unescaping ("a" and "a" are the same key).

export class StrictJsonError extends Error {
  readonly kind: 'syntax' | 'duplicate_key' | 'encoding';
  constructor(kind: 'syntax' | 'duplicate_key' | 'encoding', message: string) {
    super(message);
    this.name = 'StrictJsonError';
    this.kind = kind;
  }
}

const QUOTE = 0x22;
const BACKSLASH = 0x5c;
const OPEN_OBJECT = 0x7b;
const CLOSE_OBJECT = 0x7d;
const OPEN_ARRAY = 0x5b;
const CLOSE_ARRAY = 0x5d;
const COMMA = 0x2c;

/**
 * Throws StrictJsonError('duplicate_key') if an object in `text` repeats a key. `text` must
 * already be syntactically valid JSON (checked by JSON.parse first), which keeps this scanner
 * simple: after `{` or `,` inside an object, the next string token is a key.
 */
function assertNoDuplicateKeys(text: string): void {
  const stack: (Set<string> | null)[] = [];
  let expectKey = false;
  const n = text.length;
  let i = 0;
  while (i < n) {
    const c = text.charCodeAt(i);
    if (c === QUOTE) {
      let j = i + 1;
      let escaped = false;
      while (j < n) {
        const d = text.charCodeAt(j);
        if (d === BACKSLASH) {
          escaped = true;
          j += 2;
          continue;
        }
        if (d === QUOTE) break;
        j += 1;
      }
      const top = stack.length > 0 ? stack[stack.length - 1] : null;
      if (expectKey && top) {
        const raw = text.slice(i, j + 1);
        const key = escaped ? (JSON.parse(raw) as string) : raw.slice(1, -1);
        if (top.has(key)) {
          throw new StrictJsonError('duplicate_key', `duplicate key ${JSON.stringify(key)}`);
        }
        top.add(key);
        expectKey = false;
      }
      i = j + 1;
      continue;
    }
    if (c === OPEN_OBJECT) {
      stack.push(new Set<string>());
      expectKey = true;
    } else if (c === OPEN_ARRAY) {
      stack.push(null);
      expectKey = false;
    } else if (c === CLOSE_OBJECT || c === CLOSE_ARRAY) {
      stack.pop();
      expectKey = false;
    } else if (c === COMMA) {
      expectKey = stack.length > 0 && stack[stack.length - 1] !== null;
    }
    i += 1;
  }
}

/** Parses strict JSON text. Throws StrictJsonError on any violation. */
export function parseStrictJson(text: string): unknown {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch (err) {
    throw new StrictJsonError('syntax', err instanceof Error ? err.message : 'invalid JSON');
  }
  if (text.indexOf('{') !== -1) assertNoDuplicateKeys(text);
  return value;
}

/**
 * Decodes UTF-8 bytes without stripping a BOM and without replacing invalid sequences, then
 * parses strict JSON (contracts/README.md: TextDecoder needs fatal and ignoreBOM).
 */
export function parseStrictJsonBytes(bytes: Uint8Array): unknown {
  let text: string;
  try {
    text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    throw new StrictJsonError('encoding', 'not valid UTF-8');
  }
  if (text.charCodeAt(0) === 0xfeff) throw new StrictJsonError('encoding', 'byte order mark is not allowed');
  return parseStrictJson(text);
}

export function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}
