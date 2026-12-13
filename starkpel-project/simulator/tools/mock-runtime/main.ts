// CLI of the mock runtime: node tools/mock-runtime/main.ts [--port N] [--host H] [--static DIR]
// [--view-set FILE] [--no-hand-frames]. Runs until SIGINT/SIGTERM.

import { readFileSync } from 'node:fs';
import { parseArgs } from 'node:util';
import type { ViewSetDescription } from '../../src/protocol/types.ts';
import { loadSchemas } from '../contracts.ts';
import { MockRuntime } from './server.ts';

const { values } = parseArgs({
  options: {
    port: { type: 'string', default: '8765' },
    host: { type: 'string', default: '127.0.0.1' },
    static: { type: 'string' },
    'view-set': { type: 'string' },
    'no-hand-frames': { type: 'boolean', default: false },
  },
  strict: true,
});

const port = Number(values.port);
if (!Number.isInteger(port) || port < 0 || port > 65535) {
  console.error(`invalid --port: ${values.port}`);
  process.exit(2);
}

let viewSet: ViewSetDescription | undefined;
if (values['view-set']) {
  const v: unknown = JSON.parse(readFileSync(values['view-set'], 'utf8'));
  const err = loadSchemas().check('view-set-description', v);
  if (err !== null) {
    console.error(`--view-set does not validate against view-set-description: ${err}`);
    process.exit(2);
  }
  viewSet = v as ViewSetDescription;
}

const mock = new MockRuntime({
  port,
  host: values.host,
  staticDir: values.static ?? null,
  viewSet,
  handFramesAccepted: !values['no-hand-frames'],
  log: (line) => console.log(line),
});

await mock.start();
if (values.static) console.log(`viewer: ${mock.url}/`);

const shutdown = (): void => {
  void mock.stop().then(() => process.exit(0));
};
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);
