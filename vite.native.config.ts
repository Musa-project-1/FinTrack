import fs from 'node:fs';
import path from 'node:path';
import { resolve } from 'node:path';
import { defineConfig, type Plugin } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';

const ROOT = import.meta.dirname;
const NATIVE_UI_ROOT = resolve(ROOT, 'native/ui');
const NATIVE_DIST_DIR = resolve(ROOT, 'native/dist');
const STATIC_DIRS = ['fonts', 'icons'];

const isForbidden = (name: string) =>
  name.startsWith('.') || name.endsWith('.map') || name.endsWith('.d.ts');

function copyDir(srcDir: string, dstDir: string) {
  if (!fs.existsSync(srcDir)) return;
  for (const entry of fs.readdirSync(srcDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    if (isForbidden(entry.name)) continue;
    const src = path.join(srcDir, entry.name);
    const dst = path.join(dstDir, entry.name);
    if (entry.isDirectory()) {
      copyDir(src, dst);
    } else if (entry.isFile()) {
      fs.mkdirSync(path.dirname(dst), { recursive: true });
      fs.copyFileSync(src, dst);
    }
  }
}

const MIME_BY_EXT: Record<string, string> = {
  '.css': 'text/css; charset=utf-8',
  '.woff2': 'font/woff2',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.txt': 'text/plain; charset=utf-8',
};

function finkasNativeAssetsPlugin(): Plugin {
  return {
    name: 'finkas-native-assets',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const rawUrl = (req.url || '').split('?')[0];
        const prefix = STATIC_DIRS.find((dir) => rawUrl.startsWith(`/${dir}/`));
        if (!prefix) return next();
        const candidate = path.resolve(ROOT, rawUrl.slice(1));
        const allowedBase = path.resolve(ROOT, prefix);
        if (!candidate.startsWith(allowedBase + path.sep) || !fs.existsSync(candidate) || !fs.statSync(candidate).isFile()) {
          return next();
        }
        const ext = path.extname(candidate).toLowerCase();
        if (MIME_BY_EXT[ext]) res.setHeader('Content-Type', MIME_BY_EXT[ext]);
        fs.createReadStream(candidate).pipe(res);
      });
    },
    closeBundle() {
      if (!fs.existsSync(NATIVE_DIST_DIR)) return;
      for (const dir of STATIC_DIRS) {
        copyDir(path.join(ROOT, dir), path.join(NATIVE_DIST_DIR, dir));
      }
      console.log('[finkas-native] Copied static fonts/ and icons/ into native/dist/.');
    },
  };
}

const aliases = {
  'finkas/core': resolve(ROOT, 'src/svelte/core'),
  'finkas/self-pay': resolve(ROOT, 'src/svelte/handlers/self-pay.ts'),
  'finkas/receipt': resolve(ROOT, 'src/svelte/handlers/receipt.ts'),
  'finkas/dues-status': resolve(ROOT, 'src/svelte/ui/dues-status.ts'),
  'finkas/pagination': resolve(ROOT, 'src/svelte/ui/pagination.ts'),
  'finkas/hybrid-motion': resolve(ROOT, 'src/svelte/ui/hybrid-motion.ts'),
  'finkas/bulk-dues': resolve(ROOT, 'src/svelte/ui/bulk-dues.ts'),
};

export default defineConfig(() => ({
  root: NATIVE_UI_ROOT,
  base: '/',
  resolve: { alias: aliases },
  plugins: [tailwindcss(), svelte(), finkasNativeAssetsPlugin()],
  server: {
    host: '127.0.0.1',
    port: 4174,
    strictPort: true,
    fs: {
      allow: [ROOT],
    },
  },
  build: {
    outDir: NATIVE_DIST_DIR,
    emptyOutDir: true,
    sourcemap: false,
    minify: true,
    rolldownOptions: {
      input: {
        index: resolve(NATIVE_UI_ROOT, 'index.html'),
      },
    },
  },
}));
