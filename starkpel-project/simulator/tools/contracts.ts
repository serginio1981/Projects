// Node-only helpers to load the contracts (JSON Schemas, vectors, examples) from
// ../contracts and compile ajv validators in Draft 2020-12 mode, as described in
// contracts/README.md section 2. Used by the mock runtime and by the tests.

import { readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import Ajv2020 from 'ajv/dist/2020.js';
import type { ErrorObject, ValidateFunction } from 'ajv';

const HERE = fileURLToPath(new URL('.', import.meta.url));

/** Absolute path of the contracts folder (override with STARKPEL_CONTRACTS_DIR). */
export const CONTRACTS_DIR: string = resolve(process.env.STARKPEL_CONTRACTS_DIR ?? join(HERE, '..', '..', 'contracts'));

export const SCHEMA_ID_PREFIX = 'urn:starkpel:contracts:v1:';

export function readContractJson(relativePath: string): unknown {
  return JSON.parse(readFileSync(join(CONTRACTS_DIR, relativePath), 'utf8'));
}

export interface SchemaValidator {
  /** Returns null if valid, otherwise a short human-readable error list. */
  check(schemaName: string, value: unknown): string | null;
  validator(schemaName: string): ValidateFunction;
}

function formatErrors(errors: ErrorObject[] | null | undefined): string {
  if (!errors || errors.length === 0) return 'invalid';
  return errors
    .slice(0, 6)
    .map((e) => `${e.instancePath || '/'} ${e.keyword}: ${e.message ?? ''}`.trim())
    .join('; ');
}

let cached: SchemaValidator | null = null;

/** Loads the 25 schemas, registers them by $id and returns a validator facade. */
export function loadSchemas(): SchemaValidator {
  if (cached) return cached;
  const dir = join(CONTRACTS_DIR, 'jsonschema');
  const ajv = new Ajv2020({ strict: true, strictTypes: false, strictRequired: false, allowUnionTypes: true });
  for (const file of readdirSync(dir).filter((f) => f.endsWith('.schema.json')).sort()) {
    ajv.addSchema(JSON.parse(readFileSync(join(dir, file), 'utf8')));
  }
  const compiled = new Map<string, ValidateFunction>();
  const validator = (schemaName: string): ValidateFunction => {
    const id = schemaName.startsWith('urn:') ? schemaName : SCHEMA_ID_PREFIX + schemaName;
    let fn = compiled.get(id);
    if (!fn) {
      const got = ajv.getSchema(id);
      if (!got) throw new Error(`schema not found: ${id}`);
      fn = got;
      compiled.set(id, fn);
    }
    return fn;
  };
  cached = {
    validator,
    check(schemaName, value) {
      const fn = validator(schemaName);
      return fn(value) ? null : formatErrors(fn.errors);
    },
  };
  return cached;
}
