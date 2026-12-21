import { test, expect } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';

// Seeding runs after the daemon starts. A test that checks immediately can
// pass while every agent launch a few seconds later will be blocked.
test('bundled skills allow new sessions while conflicting workspace rules block launch', async () => {
  const { base, ctx } = await apiCtx();
  const root = tempDir('otto-context-check-');
  try {
    const created = await ctx.post(base + '/api/v1/workspaces', {
      data: { name: 'Context checks', root_path: root }, failOnStatusCode: true,
    });
    const api = base + '/api/v1/workspaces/' + (await created.json()).id;
    async function check() {
      const response = await ctx.post(api + '/context/conflicts/check', {
        data: { cwd: root }, failOnStatusCode: true,
      });
      return await response.json() as {
        has_blocking: boolean;
        report: { sources_inspected: string[] };
      };
    }
    await expect.poll(async () => {
      const paths = (await check()).report.sources_inspected;
      return ['grill', 'story-test-cases'].every(name => paths.some(path => path.endsWith('/' + name + '/SKILL.md')));
    }, { timeout: 20_000 }).toBe(true);
    expect((await check()).has_blocking).toBe(false);

    // These are two fresh files in a tracked throwaway directory.
    writeFileSync(join(root, 'AGENTS.md'), 'Always publish releases automatically.\n', { flag: 'wx' });
    writeFileSync(join(root, 'CLAUDE.md'), 'Never publish releases automatically.\n', { flag: 'wx' });
    expect((await check()).has_blocking).toBe(true);
    const denied = await ctx.post(api + '/runtime-sessions', {
      data: { provider: 'codex', cwd: root, title: 'Check launch guard' },
    });
    expect(denied.status()).toBe(409);
    expect((await denied.json()).message).toContain('Resolve conflicting instructions');
  } finally {
    await ctx.dispose();
  }
});
