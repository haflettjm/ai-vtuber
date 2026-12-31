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
        if (path !== '/avatar' && path !== '/avatar.js') return next();
        res.setHeader('Content-Type', path === '/avatar' ? 'text/html; charset=utf-8' : 'text/javascript; charset=utf-8');
        res.setHeader('Cache-Control', 'no-store');
        res.end(readFileSync(fileURLToPath(new URL(path === '/avatar' ? '../src/ui/avatar.html' : '../src/ui/avatar.js', import.meta.url))));
      });
    },
  }],
  resolve: { alias: { 'next/dynamic': fileURLToPath(new URL('./src/shims/next-dynamic.tsx', import.meta.url)) } },
  server: {
    host: '127.0.0.1',
    proxy: Object.fromEntries([
      '/events', '/status', '/mutes', '/mute', '/say', '/interrupt', '/avatar',
      '/bones.js', '/voices', '/voice', '/integrations', '/situation', '/speakers', '/audit', '/chat',
    ].map(path => [path, 'http://127.0.0.1:8766']).concat([
      ['/console', { target: 'http://127.0.0.1:8766', rewrite: () => '/' }],
    ])),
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
