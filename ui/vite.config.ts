import { defineConfig, type Plugin } from 'vite'
import { cpSync, createReadStream, existsSync, readFileSync, readdirSync, statSync } from 'node:fs'
import { join, normalize, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { execFileSync } from 'node:child_process'
import { svelte } from '@sveltejs/vite-plugin-svelte'

// @terrastruct/d2 0.3.0 fixed the upstream WebKit go.run() readiness race via
// globalThis.onWasmInitialized. Keep this version-scoped bridge to expose the
// exact packaged worker/WASM assets for the isolated main-thread fallback
// (d2-frame.ts) when WebKit's worker stack overflows.
function d2WorkerReady(): Plugin {
  return {
    name: 'd2-worker-ready',
    enforce: 'pre',
    transform(code, id) {
      if (!id.replaceAll('\\', '/').includes('/@terrastruct/d2/dist/browser/index.js')) return;
      const pkg = JSON.parse(readFileSync(new URL('./node_modules/@terrastruct/d2/package.json', import.meta.url), 'utf8'));
      if (pkg.version !== '0.3.0' || !code.includes('globalThis.onWasmInitialized=')) {
        this.error('Re-evaluate the D2 WebKit readiness compatibility patch for this package version.');
      }
      // Export the exact same worker/runtime assets for the isolated fallback.
      if (!code.includes('async function q(') || !code.includes('new Blob([s,e]')) {
        this.error('D2 packaged asset names changed; update the compatibility bridge.');
      }
      return code + '\nexport const ottoD2Assets = async () => ({ source: s + e, wasm: await q("./d2.wasm") });\n';
    },
  };
}

// The CSS minifier drops `backdrop-filter` when its `-webkit-` twin follows it,
// so Chrome and Firefox got no blur behind menus and the sidebar. Only the
// standard name goes in; the minifier writes both for the browsers we build for.
function standardBackdropFilter(): Plugin {
  return {
    name: 'standard-backdrop-filter',
    apply: 'build',
    enforce: 'pre',
    transform(code, id) {
      if (!/\.css(\?|$)|[?&]lang\.css\b/.test(id) || /[?&]raw\b/.test(id) || !code.includes('-webkit-backdrop-filter:')) return;
      return { code: code.replace(/-webkit-backdrop-filter:[^;{}]*;/g, ''), map: null };
    },
  };
}

// Help's guide index (modules/help/sectionsIndex.ts): every guide's frontmatter
// (title, group, route, summary) and its "Keyboard shortcuts" table, without
// the guide text — the rail and ⌘K need only that; the full text is one lazy
// chunk (modules/help/sections.ts) loaded when Help opens.
const HELP_SECTIONS = fileURLToPath(new URL('./src/modules/help/sections', import.meta.url))
function helpGuideIndex(): Plugin {
  const ID = 'virtual:help-guide-index'
  return {
    name: 'help-guide-index',
    resolveId(id) {
      return id === ID ? '\0' + ID : undefined
    },
    load(id) {
      if (id !== '\0' + ID) return
      this.addWatchFile(HELP_SECTIONS)
      const out: Record<string, string> = {}
      for (const name of readdirSync(HELP_SECTIONS).filter((f) => f.endsWith('.md')).sort()) {
        const path = join(HELP_SECTIONS, name)
        this.addWatchFile(path)
        const raw = readFileSync(path, 'utf8').replace(/\r\n?/g, '\n')
        const fm = /^\uFEFF?---\n[\s\S]*?\n---\n/.exec(raw)?.[0] ?? ''
        const keys = /^## Keyboard shortcuts\n[\s\S]*?(?=^## |(?![\s\S]))/m.exec(raw)?.[0] ?? ''
        // Keep shortcut rows (including their action names) available while
        // the full guides load. Explanatory prose belongs to the lazy chunk.
        const rows = keys.split('\n').filter(line => /^\s*\|/.test(line))
        out['./sections/' + name] = rows.length ? fm + '## Keyboard shortcuts\n' + rows.join('\n') : fm
      }
      return 'export default ' + JSON.stringify(out)
    },
  }
}

// Excalidraw's hand-drawn fonts, served by Otto itself instead of unpkg.com
// (the desktop CSP is `font-src 'self' data:`, so the CDN was blocked there
// anyway, and the first canvas open no longer waits on the internet). The
// canvases set `EXCALIDRAW_ASSET_PATH` to `<base>assets/excalidraw/`; the
// package resolves `fonts/<Family>/<file>.woff2` under it. Dev serves them
// straight from node_modules; a build copies them into dist. Xiaolai (the
// 12 MB CJK handwriting face) is skipped to keep the embedded UI small — CJK
// text falls back to the system font; a missing file is a clean 404 under
// `assets/` (never index.html).
const EXCALIDRAW_FONTS = fileURLToPath(new URL('./node_modules/@excalidraw/excalidraw/dist/prod/fonts', import.meta.url)).replace(/[\\/]$/, '')
const EXCALIDRAW_FONTS_URL = '/assets/excalidraw/fonts/'
const EXCALIDRAW_SKIP = new Set(['Xiaolai'])
function excalidrawFonts(): Plugin {
  let outDir = 'dist'
  return {
    name: 'excalidraw-local-fonts',
    configResolved(c) {
      outDir = resolve(c.root, c.build.outDir)
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const url = (req.url ?? '').split('?')[0]
        if (!url.startsWith(EXCALIDRAW_FONTS_URL)) return next()
        const rel = normalize(decodeURIComponent(url.slice(EXCALIDRAW_FONTS_URL.length)))
        const file = join(EXCALIDRAW_FONTS, rel)
        const family = rel.split(sep)[0]
        if (!file.startsWith(EXCALIDRAW_FONTS + sep) || EXCALIDRAW_SKIP.has(family) || !existsSync(file) || !statSync(file).isFile()) {
          res.statusCode = 404
          return res.end()
        }
        res.setHeader('Content-Type', 'font/woff2')
        res.setHeader('Cache-Control', 'public, max-age=31536000, immutable')
        createReadStream(file).pipe(res)
      })
    },
    configurePreviewServer(server) {
      const distFonts = join(outDir, 'assets/excalidraw/fonts')
      server.middlewares.use((req, res, next) => {
        const url = (req.url ?? '').split('?')[0]
        if (!url.startsWith(EXCALIDRAW_FONTS_URL)) return next()
        const rel = normalize(decodeURIComponent(url.slice(EXCALIDRAW_FONTS_URL.length)))
        const file = join(distFonts, rel)
        if (!file.startsWith(distFonts + sep) || !existsSync(file) || !statSync(file).isFile()) {
          res.statusCode = 404
          return res.end()
        }
        return next()
      })
    },
    writeBundle() {
      if (!existsSync(EXCALIDRAW_FONTS)) {
        this.error('@excalidraw/excalidraw fonts not found — the local-font copy needs re-evaluating for this package version.')
      }
      cpSync(EXCALIDRAW_FONTS, join(outDir, 'assets/excalidraw/fonts'), {
        recursive: true,
        filter: (src) => !EXCALIDRAW_SKIP.has(src.slice(EXCALIDRAW_FONTS.length + 1).split(sep)[0]),
      })
    },
  }
}

// The Otto version this bundle is built for — the daemon's (`ottod`'s crate
// version, what `/meta.version` reports) — plus a build id (short git sha, or
// the build time outside a checkout). lib/versionSkew.ts compares the first
// with the daemon's on every connect / daemon restart (audit VS-03).
function ottoBuildInfo(): { version: string; build: string } {
  let version = '';
  try {
    const toml = readFileSync(fileURLToPath(new URL('../crates/ottod/Cargo.toml', import.meta.url)), 'utf8');
    version = /^version\s*=\s*"([^"]+)"/m.exec(toml)?.[1] ?? '';
  } catch {
    /* ui/ built outside the repo: no version, so the skew check stays quiet */
  }
  let build = new Date().toISOString();
  try {
    build = execFileSync('git', ['rev-parse', '--short=12', 'HEAD'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim() || build;
  } catch {
    /* not a git checkout (a source tarball): the build time stands in */
  }
  return { version, build };
}
const BUILD = ottoBuildInfo();

// https://vite.dev/config/
export default defineConfig({
  plugins: [d2WorkerReady(), excalidrawFonts(), helpGuideIndex(), standardBackdropFilter(), svelte()],
  define: {
    __OTTO_UI_VERSION__: JSON.stringify(BUILD.version),
    __OTTO_UI_BUILD__: JSON.stringify(BUILD.build),
  },
  // dist/.vite/manifest.json feeds scripts/bundle-budget.mjs (the CI byte
  // budget walks each entry's static-import closure from it).
  build: {
    manifest: true,
    cssCodeSplit: true,
    minify: true,
    modulePreload: { polyfill: false },
    // Coalesce tiny fragmented boot/shell utility chunks cleanly while keeping
    // heavy lazy dependencies (CodeMirror, xterm, D2, Mermaid, Three, PDF)
    // strictly out of entry/shell (`tags: ['$initial']` only captures modules
    // already statically imported by index.html).
    // The shared side surfaces (`side`, rc6) stay ONE chunk in entry's closure.
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: 'svelte',
              priority: 20,
              test: /node_modules[\\/]svelte[\\/]/,
              tags: ['$initial'],
            },
            {
              name: 'side',
              priority: 15,
              test: /src[\\/]lib[\\/]components[\\/](side[\\/]|PaneDivider|PaneControls|Tabs\.svelte|PageHeader)|src[\\/]shell[\\/]Drawer\.svelte|src[\\/]lib[\\/]rightTabs/,
            },
            {
              name: 'entry-lib',
              priority: 10,
              test: /src[\\/]lib[\\/]/,
              tags: ['$initial'],
            },
            {
              // App loads the event feed and both projections together.
              // Share one request without pulling additional modules into it.
              name: 'shell-events',
              priority: 6,
              includeDependenciesRecursively: false,
              test: /src[\\/]lib[\\/](events|stores[\\/](notifications|activity))\.svelte\.ts$/,
            },
            {
              // What a saved request is made of. Every reader has the API store
              // too: one chunk, not four in each list of files to preload.
              name: 'api-model',
              priority: 5,
              includeDependenciesRecursively: false,
              test: /src[\\/]lib[\\/](api[\\/](apiSecretShapes|messageShape|k8sRoute|types[\\/]api-client)|stores[\\/]apiClient[\\/](model|confirmSend))\.ts$/,
            },
            {
              name: 'shell-shared',
              priority: 5,
              test: /src[\\/]lib[\\/](components[\\/](Skeleton|LoadState|LazyMount)\.svelte|lazy-component\.svelte|toastError|labels|confirm\.svelte|contextmenu\.svelte)/,
            },
          ],
        },
      },
    },
  },
  server: {
    // A sibling Playwright slot writes an HTML report when it finishes.
    // Watching that file reloads every other open UI in the middle of a turn.
    watch: { ignored: ['**/e2e/.report-*/**', '**/e2e/.auth-*/**', '**/e2e/.results-*.json'] },
    warmup: {
      // Pre-transform the heavy Threads / RuntimeThread ESM waterfall while
      // Vite boots so the first E2E test to open `#/threads/...` never spends
      // 15s compiling nested Svelte components under parallel worker load.
      clientFiles: [
        './src/modules/threads/ThreadsPage.svelte',
        './src/modules/threads/runtime/RuntimeThread.svelte',
      ],
    },
  },
  optimizeDeps: {
    // Scan lazy pages/widgets before serving the first page. Discovering their
    // dependencies later changes shared chunk hashes and can load two Svelte
    // runtimes in one document (new widgets then crash in get_first_child).
    // Explicitly pre-bundle dynamically imported CJS/ESM packages so Vite never
    // triggers a mid-test re-optimization (which aborts in-flight lazy imports).
    entries: ['index.html', 'src/**/*.{ts,svelte}'],
    include: [
      '@xterm/xterm',
      '@xterm/addon-fit',
      '@xterm/addon-search',
      '@xterm/addon-webgl',
      'highlight.js/lib/common',
      'marked',
      'qrcode',
      'yaml',
    ],
    exclude: ['@terrastruct/d2'],
  },
  // The LSP client's nested open-rpc transport uses EventEmitter. Resolve its
  // Node-style import to the browser implementation in dev and production.
  resolve: { alias: [{ find: /^events$/, replacement: 'events/' }] },
})
