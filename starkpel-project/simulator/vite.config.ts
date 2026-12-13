import { defineConfig } from 'vite';

// The viewer talks to the runtime on its own origin (relative URLs). In development and in
// `vite preview` the HTTP and WebSocket endpoints are proxied to the runtime, because the
// runtime does not send CORS headers.
const runtimeUrl = process.env.STARKPEL_RUNTIME_URL ?? 'http://127.0.0.1:8765';
const runtimeWsUrl = runtimeUrl.replace(/^http/, 'ws');

const proxy = {
  '/api/v1': { target: runtimeUrl },
  '/healthz': { target: runtimeUrl },
  '/ws/v1': { target: runtimeWsUrl, ws: true },
};

export default defineConfig({
  base: './',
  server: {
    host: '127.0.0.1',
    proxy,
    // The hand poses are imported from ../contracts/vectors.
    fs: { allow: ['..'] },
  },
  preview: {
    host: '127.0.0.1',
    proxy,
  },
  build: {
    target: 'es2022',
    sourcemap: true,
    // three.js alone is about 700 kB minified; the default 500 kB limit would warn on every
    // build without saying anything useful.
    chunkSizeWarningLimit: 1200,
  },
});
