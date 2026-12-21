// OT-24.27: plugin iframe auth isolation — never hand master Otto bearer tokens
// to plugin iframes; accept only short-lived, slug-bound `otto_pf_*` tokens.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  fetchScopedPluginToken,
  isScopedPluginToken,
  postScopedPluginInit,
  type ScopedPluginTokenResp,
} from '../src/modules/plugins/pluginFrame.ts';
import { componentFunctions } from './componentFunctions.ts';

test('isScopedPluginToken rejects master bearer tokens and empty values', () => {
  assert.equal(isScopedPluginToken('otto_pf_0123456789abcdef'), true);
  assert.equal(isScopedPluginToken('otto_pf_'), false);
  assert.equal(isScopedPluginToken('master-bearer-token'), false);
  assert.equal(isScopedPluginToken('otto_mcp_abcdef'), false);
  assert.equal(isScopedPluginToken(''), false);
  assert.equal(isScopedPluginToken(null), false);
  assert.equal(isScopedPluginToken(undefined), false);
});

test('fetchScopedPluginToken mints a scoped token and falls back to GET on 403 for read-only viewers', async () => {
  const calls: string[] = [];
  const viewSession: ScopedPluginTokenResp = {
    token: 'otto_pf_readonlytoken123',
    slug: 'demo-ro',
    api_base: '/plugins/demo-ro/api',
    scope: 'view',
    expires_at: '2026-12-20T19:00:00Z',
  };
  const session = await fetchScopedPluginToken('demo-ro', {
    post: async (path) => {
      calls.push(`POST ${path}`);
      throw Object.assign(new Error('Forbidden'), { status: 403 });
    },
    get: async (path) => {
      calls.push(`GET ${path}`);
      return viewSession as never;
    },
  });
  assert.deepEqual(calls, [
    'POST /plugins/demo-ro/iframe-token',
    'GET /plugins/demo-ro/iframe-token',
  ]);
  assert.equal(session.token, 'otto_pf_readonlytoken123');
  assert.equal(session.scope, 'view');
});

test('fetchScopedPluginToken rejects a mismatched slug or unprefixed master token', async () => {
  await assert.rejects(
    () =>
      fetchScopedPluginToken('demo-ro', {
        post: async () =>
          ({
            token: 'not-a-scoped-token',
            slug: 'demo-ro',
            api_base: '/plugins/demo-ro/api',
            scope: 'view',
            expires_at: '2026-12-20T19:00:00Z',
          }) as never,
        get: async () => assert.fail('should not fallback'),
      }),
    /valid plugin-scoped session token/,
  );

  await assert.rejects(
    () =>
      fetchScopedPluginToken('demo-ro', {
        post: async () =>
          ({
            token: 'otto_pf_valid',
            slug: 'other-plugin',
            api_base: '/plugins/other-plugin/api',
            scope: 'view',
            expires_at: '2026-12-20T19:00:00Z',
          }) as never,
        get: async () => assert.fail('should not fallback'),
      }),
    /valid plugin-scoped session token/,
  );
});

test('postScopedPluginInit sends only the isolated /plugins/<slug>/api base and scoped token', () => {
  const posted: Record<string, unknown>[] = [];
  const ok = postScopedPluginInit(
    'demo-ro',
    'http://127.0.0.1:7700/',
    (extra) => void posted.push(extra),
    {
      token: 'otto_pf_scoped123',
      slug: 'demo-ro',
      api_base: '/plugins/demo-ro/api',
      scope: 'view',
      expires_at: '2026-12-20T19:00:00Z',
    },
    ['claude'],
  );
  assert.equal(ok, true);
  assert.equal(posted.length, 1);
  assert.equal(posted[0].apiBase, 'http://127.0.0.1:7700/plugins/demo-ro/api');
  assert.equal(posted[0].token, 'otto_pf_scoped123');
  assert.equal(posted[0].tokenScope, 'view');

  // Refuses raw master tokens and mismatched slugs.
  assert.equal(
    postScopedPluginInit(
      'demo-ro',
      'http://127.0.0.1:7700',
      (extra) => void posted.push(extra),
      {
        token: 'master-bearer-token',
        slug: 'demo-ro',
        api_base: '/plugins/demo-ro/api',
        scope: 'edit',
        expires_at: '2026-12-20T19:00:00Z',
      },
      [],
    ),
    false,
  );
  assert.equal(posted.length, 1);
});

test('PluginFrame initScopedFrame mints a scoped token and refuses to fall back to any master token on failure', async () => {
  const posted: Array<[string, Record<string, unknown>]> = [];
  const okFrame = componentFunctions(
    new URL('../src/modules/plugins/PluginFrame.svelte', import.meta.url),
    ['initScopedFrame'],
    {
      slug: 'demo-ro',
      name: 'Demo RO',
      origin: 'http://127.0.0.1:7700',
      probeSeq: 1,
      probe: 'ok',
      probeError: null,
      appReady: false,
      api: {
        post: async () => ({
          token: 'otto_pf_frame123',
          slug: 'demo-ro',
          api_base: '/plugins/demo-ro/api',
          scope: 'view',
          expires_at: '2026-12-20T19:00:00Z',
        }),
        get: async () => assert.fail('unexpected GET'),
      },
      fetchScopedPluginToken,
      postScopedPluginInit,
      agentProviders: () => ['claude'],
      postTheme: (type: string, extra: Record<string, unknown>) => posted.push([type, extra]),
      clearBootTimer: () => {},
      frameHasMountedContent: () => true,
      markAppReady: () => {},
      loadErrorText: (e: unknown) => String(e),
    },
  );
  await okFrame.initScopedFrame(1);
  assert.equal(posted.length, 1);
  assert.equal(posted[0][0], 'otto:init');
  assert.equal(posted[0][1].token, 'otto_pf_frame123');
  assert.equal(posted[0][1].apiBase, 'http://127.0.0.1:7700/plugins/demo-ro/api');

  // If minting fails (e.g. plugin revoked), no init message is posted and probe flips to error.
  const failedPosts: unknown[] = [];
  const failFrame = componentFunctions(
    new URL('../src/modules/plugins/PluginFrame.svelte', import.meta.url),
    ['initScopedFrame'],
    {
      slug: 'demo-ro',
      name: 'Demo RO',
      origin: 'http://127.0.0.1:7700',
      probeSeq: 2,
      probe: 'ok',
      probeError: null,
      appReady: false,
      api: {
        post: async () => { throw new Error('plugin revoked'); },
        get: async () => { throw new Error('plugin revoked'); },
      },
      fetchScopedPluginToken,
      postScopedPluginInit,
      agentProviders: () => ['claude'],
      postTheme: (...args: unknown[]) => failedPosts.push(args),
      clearBootTimer: () => {},
      frameHasMountedContent: () => true,
      markAppReady: () => {},
      loadErrorText: (e: unknown) => (e instanceof Error ? e.message : String(e)),
    },
  );
  await failFrame.initScopedFrame(2);
  assert.equal(failedPosts.length, 0);
  assert.equal(failFrame.probe, 'error');
  assert.match(String(failFrame.probeError), /scoped session/);
});
