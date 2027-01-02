import { defineConfig, type ViteDevServer } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { fileURLToPath, URL } from 'node:url';
import { readFileSync } from 'node:fs';

type NovaFiles = ReadonlyMap<string, readonly [name: string, contentType: string]>;

const icons: NovaFiles = new Map([
  ['/favicon.png', ['favicon.png', 'image/png']],
  ['/favicon.ico', ['favicon.ico', 'image/x-icon']],
]);

const devFiles: NovaFiles = new Map([
  ...icons,
  ['/avatar', ['avatar.html', 'text/html; charset=utf-8']],
  ['/avatar.js', ['avatar.js', 'text/javascript; charset=utf-8']],
  ['/console', ['index.html', 'text/html; charset=utf-8']],
]);

function serveNovaFiles(server: Pick<ViteDevServer, 'middlewares'>, files: NovaFiles) {
  server.middlewares.use((req, res, next) => {
    const path = new URL(req.url || '/', 'http://localhost').pathname;
    const file = files.get(path);
    if (!file) return next();
    const [name, contentType] = file;
    res.setHeader('Content-Type', contentType);
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
    res.setHeader('Cross-Origin-Embedder-Policy', 'require-corp');
    res.setHeader('Cross-Origin-Resource-Policy', 'same-origin');
    res.end(readFileSync(fileURLToPath(new URL(`../src/ui/${name}`, import.meta.url))));
  });
}

export default defineConfig({
  base: './',
  plugins: [react(), tailwindcss(), {
    name: 'nova-avatar-preview',
    configureServer(server) {
      serveNovaFiles(server, devFiles);
    },
    configurePreviewServer(server) {
      serveNovaFiles(server, icons);
    },
  }],
  resolve: { alias: { 'next/dynamic': fileURLToPath(new URL('./src/shims/next-dynamic.tsx', import.meta.url)) } },
  server: {
    host: '127.0.0.1',
    // Match Nova's isolation headers so the embedded stage can use its browser runtime.
    headers: {
      'Cross-Origin-Opener-Policy': 'same-origin',
      'Cross-Origin-Embedder-Policy': 'require-corp',
      'Cross-Origin-Resource-Policy': 'same-origin',
    },
    proxy: Object.fromEntries([
      '/events', '/status', '/mutes', '/mute', '/say', '/interrupt', '/avatar', '/avatar/desktop',
      '/bones.js', '/brains', '/brain', '/voices', '/voice', '/integrations', '/situation', '/flirtiness', '/safety', '/mode', '/speakers', '/audit', '/chat',
      '/feed.js', '/perf.js', '/perf', '/telemetry', '/usage', '/conversation', '/history.js', '/memory', '/senses', '/look', '/hear', '/read-out', '/floor', '/stage', '/embed', '/theater',
      '/stream', '/pi', '/rag', '/thoughts', '/thoughts.js',
      '/assets/', '/materials/', '/scene/', '/vrm/', '/emage/', '/wasm/',
    ].map(path => [path, 'http://127.0.0.1:8766'])),
  },
  build: {
    outDir: '../src/ui/studio',
    emptyOutDir: true,
    rollupOptions: {
      output: {
        inlineDynamicImports: true,
        entryFileNames: 'studio.js',
        assetFileNames: (asset) => asset.names?.some((name) => name.endsWith('.css')) ? 'studio.css' : 'assets/[name][extname]',
      },
    },
  },
});
