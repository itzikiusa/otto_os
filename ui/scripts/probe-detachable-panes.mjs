// Run the real bundled SPA in isolated native webviews against the standard
// throwaway E2E daemon. Build ui/ and the pane_spa_probe example first.
import { execFile } from 'node:child_process';
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { RUNTIME_PROVIDERS } from '../src/lib/providerRegistry.ts';

process.chdir(fileURLToPath(new URL('..', import.meta.url)));
const profile = process.env.OTTO_E2E_DESKTOP_PROFILE ?? 'debug';
if (!['debug', 'release', 'dist'].includes(profile)) throw new Error('Invalid desktop profile.');
const target = resolve('../apps/desktop/src-tauri/target');
// The fixture entry point is debug-only. Its bundle path exercises the same
// Contents/Resources/ui lookup as the shipping executable in every profile.
const example = join(target, 'debug/examples/pane_spa_probe');
if (!existsSync(example)) throw new Error('Build the pane_spa_probe desktop example before running this script.');
const contentsRoot = join(target, profile, 'bundle/macos/Otto.app/Contents');
const frontend = profile === 'debug' ? resolve('dist') : join(contentsRoot, 'Resources/ui');
if (!existsSync(join(frontend, 'index.html'))) throw new Error(`Missing built frontend in ${frontend}.`);
if (profile === 'debug') {
  process.env.OTTO_E2E_BIN ??= resolve('../target/debug/ottod');
} else {
  // Always test the packaged resources and daemon together. Leave the
  // shipping bundle untouched, including its signature and URL handlers.
  process.env.OTTO_E2E_BIN = join(contentsRoot, 'MacOS/ottod');
  process.env.OTTO_E2E_FAKE_DIR ??= resolve('../target/debug');
}
process.env.OTTO_E2E_REQUIRE_FAKES = '1';
process.env.OTTO_SECRETS = 'file';
process.env.OTTO_E2E_SLOT = 'native-pane-probe';
process.env.OTTO_E2E_PORT = '7821';
process.env.OTTO_E2E_PW_PORT = '5201';
process.env.OTTO_E2E_SWEEP_ORPHANS = '0';
const { default: setup } = await import('../e2e/global-setup.ts');
const { default: teardown } = await import('../e2e/global-teardown.ts');

// The daemon and desktop shell can be built in different jobs. Compare what
// the running daemon actually serves, including lazy chunks and worklets.
async function verifyPackagedUi(base) {
  const files = readdirSync(frontend, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile())
    .map(entry => relative(frontend, join(entry.parentPath, entry.name)));
  if (files.some(path => path.startsWith('.vite/'))) throw new Error('Packaged the private Vite manifest.');
  const compare = async path => {
    const url = base + '/' + path.split('/').map(encodeURIComponent).join('/');
    const response = await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(10_000) });
    if (!response.ok || !readFileSync(join(frontend, path)).equals(Buffer.from(await response.arrayBuffer()))) {
      throw new Error(`Packaged UI mismatch for ${path} (HTTP ${response.status})`);
    }
  };
  for (let i = 0; i < files.length; i += 8) await Promise.all(files.slice(i, i + 8).map(compare));
  console.log(`Matched ${files.length} packaged files to the daemon's HTTP responses.`);
}

const scratch = mkdtempSync(join(tmpdir(), 'otto-native-pane-ui-'));
try {
  // Force the release asset lookup through Contents/Resources/ui, with an
  // independent bundle identity and no daemon, launch services or URL hooks.
  const contents = join(scratch, 'PaneProbe.app', 'Contents');
  const binary = join(contents, 'MacOS', 'pane_spa_probe');
  mkdirSync(join(contents, 'MacOS'), { recursive: true });
  copyFileSync(example, binary);
  cpSync(frontend, join(contents, 'Resources', 'ui'), { recursive: true });
  writeFileSync(join(contents, 'Info.plist'), `<?xml version="1.0" encoding="UTF-8"?>
    <plist version="1.0"><dict>
      <key>CFBundleIdentifier</key><string>com.otto.pane-native-probe</string>
      <key>CFBundleExecutable</key><string>pane_spa_probe</string>
      <key>CFBundlePackageType</key><string>APPL</string>
      <key>CFBundleName</key><string>PaneProbe</string>
    </dict></plist>`);
  await setup({});
  const storage = JSON.parse(readFileSync('e2e/.auth-native-pane-probe/state.json', 'utf8'));
  const settings = Object.fromEntries(storage.origins[0].localStorage.map(({ name, value }) => [name, value]));
  const base = settings.otto_base;
  const token = settings.otto_token;
  if (base !== 'http://127.0.0.1:7821' || !token) throw new Error('Invalid isolated fixture settings.');
  if (profile !== 'debug') await verifyPackagedUi(base);
  const workspaceRoot = join(scratch, 'workspace');
  mkdirSync(workspaceRoot);
  const response = await fetch(`${base}/api/v1/workspaces`, {
    method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ name: 'Native pane probe', root_path: workspaceRoot }),
  });
  if (!response.ok) throw new Error(`Fixture workspace failed (${response.status})`);
  const { id: workspace } = await response.json();
  // Exercise a shipped dashboard and a plugin predating otto:ready on
  // WebKit's real app → loopback origin boundary. The daemon owns an empty
  // plugin home and has no connected accounts or saved scan configuration.
  const legacy = join(scratch, 'legacy-probe');
  mkdirSync(join(legacy, 'ui'), { recursive: true });
  writeFileSync(join(legacy, 'otto-plugin.json'), JSON.stringify({
    slug: 'legacy-probe', name: 'Legacy probe', ui: 'ui', exec: [process.execPath, 'server.js'],
  }));
  writeFileSync(join(legacy, 'server.js'), `require('node:http').createServer((_,r)=>r.end('ok')).listen(Number(process.env.OTTO_PLUGIN_PORT),'127.0.0.1')`);
  writeFileSync(join(legacy, 'ui/index.html'), `<main>Legacy UI</main><script>
    addEventListener('message', e => {
      if(e.source===parent && e.data?.type==='otto:init' && e.data.slug==='legacy-probe')
        parent.postMessage({type:'fixture:legacy-mounted'}, '*');
    });
  </script>`);
  for (const source of [resolve('../examples/plugins/team-performance'), legacy]) {
    const post = async (route, data) => {
      const r = await fetch(`${base}/api/v1/plugin-admin/${route}`, {
        method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
        body: JSON.stringify(data),
      });
      if (!r.ok) throw new Error(`Plugin fixture failed at ${route} (${r.status})`);
      return r.json();
    };
    const { slug } = await post('install', { source });
    if (!['legacy-probe', 'team-performance'].includes(slug)) throw new Error('Unexpected plugin fixture.');
    await post(slug + '/enable');
  }
  // Only the isolated daemon from global-setup, with all eight fixture
  // executables pinned in its child environment, receives these requests.
  const threads = [];
  for (const provider of RUNTIME_PROVIDERS) {
    const created = await fetch(`${base}/api/v1/workspaces/${workspace}/runtime-sessions`, {
      method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' },
      body: JSON.stringify({ provider, cwd: workspaceRoot, title: 'Native ' + provider, access_mode: 'approval-required' }),
    });
    if (!created.ok) throw new Error(`Could not prepare ${provider} fixture (${created.status})`);
    const { id } = await created.json();
    threads.push({ id, provider });
  }
  const config = join(scratch, 'config.json');
  writeFileSync(config, JSON.stringify({ base, token, workspace, threads }), { mode: 0o600 });
  // Launch the disposable .app through the same foreground activation path
  // as Finder. Directly exec'ing Contents/MacOS can leave a background app
  // without a key window even after its HTML input has received focus.
  const out = join(scratch, 'probe.out');
  const err = join(scratch, 'probe.err');
  const env = { HOME: scratch, OTTO_DATA_DIR: scratch, OTTO_HOME: scratch, OTTO_PANE_UI_CONFIG: config,
    OTTO_NATIVE_AX_PROBE: process.env.OTTO_NATIVE_AX_PROBE === '1' ? '1' : '0' };
  await promisify(execFile)('/usr/bin/open', [
    '-n', '-W', '--stdout', out, '--stderr', err,
    ...Object.entries(env).flatMap(([key, value]) => ['--env', `${key}=${value}`]),
    join(scratch, 'PaneProbe.app'),
  ], { cwd: scratch, timeout: 200_000 });
  const stdout = readFileSync(out, 'utf8');
  const stderr = readFileSync(err, 'utf8');
  process.stdout.write(stdout);
  process.stderr.write(stderr);
  // open reports launch success even if the child later panics.
  if (!stdout.includes('PASS full SPA:')) throw new Error('Native pane checks did not complete.');
} finally {
  await teardown();
  rmSync(scratch, { recursive: true, force: true });
}
