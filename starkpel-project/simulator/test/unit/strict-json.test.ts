import { describe, expect, it } from 'vitest';
import { parseStrictJson, parseStrictJsonBytes, StrictJsonError } from '../../src/protocol/strict-json.ts';

function kindOf(fn: () => unknown): string | null {
  try {
    fn();
    return null;
  } catch (e) {
    return e instanceof StrictJsonError ? e.kind : 'other';
  }
}

describe('strict JSON (contracts/README.md section 2, rule 2)', () => {
  it('parses ordinary documents', () => {
    expect(parseStrictJson('{"a":1,"b":{"a":2},"c":[{"a":3},{"a":4}]}')).toEqual({
      a: 1,
      b: { a: 2 },
      c: [{ a: 3 }, { a: 4 }],
    });
    expect(parseStrictJson('[1,"{\\"x\\":1,\\"x\\":2}"]')).toEqual([1, '{"x":1,"x":2}']);
  });
  it('rejects duplicate keys at any depth, also when escaped', () => {
    expect(kindOf(() => parseStrictJson('{"a":1,"a":2}'))).toBe('duplicate_key');
    expect(kindOf(() => parseStrictJson('{"x":{"b":1,"b":1}}'))).toBe('duplicate_key');
    expect(kindOf(() => parseStrictJson('[{"k":[1,{"z":1,"z":2}]}]'))).toBe('duplicate_key');
    expect(kindOf(() => parseStrictJson('{"a":1,"\\u0061":2}'))).toBe('duplicate_key');
  });
  it('keeps same key names in sibling objects', () => {
    expect(kindOf(() => parseStrictJson('{"a":{"k":1},"b":{"k":2}}'))).toBeNull();
  });
  it('rejects NaN, Infinity, a BOM and invalid UTF-8', () => {
    expect(kindOf(() => parseStrictJson('{"a":NaN}'))).toBe('syntax');
    expect(kindOf(() => parseStrictJson('[Infinity]'))).toBe('syntax');
    expect(kindOf(() => parseStrictJson('﻿{}'))).toBe('syntax');
    expect(kindOf(() => parseStrictJsonBytes(new Uint8Array([0xef, 0xbb, 0xbf, 0x7b, 0x7d])))).toBe('encoding');
    expect(kindOf(() => parseStrictJsonBytes(new Uint8Array([0x22, 0xff, 0x22])))).toBe('encoding');
    expect(parseStrictJsonBytes(new TextEncoder().encode('{"t":"á"}'))).toEqual({ t: 'á' });
  });
});
