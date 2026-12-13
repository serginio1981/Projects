import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    include: ['test/e2e/**/*.test.ts'],
    environment: 'node',
    testTimeout: 120_000,
    hookTimeout: 120_000,
    // One browser and one mock runtime per file; files run one after another so that the
    // software WebGL renderer does not compete for the CPU.
    fileParallelism: false,
  },
});
