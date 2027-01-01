import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { fileURLToPath, URL } from 'node:url';
import { readFileSync } from 'node:fs';

export default defineConfig({
  base: './',
  plugins: [react(), tailwindcss(), {
    name: 'nova-avatar-preview',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const path = new URL(req.url || '/', 'http://localhost').pathname;
        if (path !== '/avatar' && path !== '/avatar.js' && path !== '/console') return next();
        res.setHeader('Content-Type', path !== '/avatar.js' ? 'text/html; charset=utf-8' : 'text/javascript; charset=utf-8');
        res.setHeader('Cache-Control', 'no-store');
        res.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
        res.setHeader('Cross-Origin-Embedder-Policy', 'require-corp');
        res.setHeader('Cross-Origin-Resource-Policy', 'same-origin');
        res.end(readFileSync(fileURLToPath(new URL(path === '/console' ? '../src/ui/index.html' : path === '/avatar' ? '../src/ui/avatar.html' : '../src/ui/avatar.js', import.meta.url))));
      });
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
      '/bones.js', '/brains', '/brain', '/voices', '/voice', '/integrations', '/situation', '/speakers', '/audit', '/chat',
      '/feed.js', '/perf.js', '/perf', '/telemetry', '/usage', '/conversation', '/history.js', '/memory', '/senses', '/look', '/hear', '/read-out', '/floor', '/stage', '/embed', '/theater',
      '/stream', '/pi', '/thoughts', '/thoughts.js',
      '/assets/', '/materials/', '/scene/', '/vrm/', '/emage/', '/wasm/', '/favicon.png',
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
