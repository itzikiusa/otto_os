import { mkdirSync } from 'node:fs';
import { expect, test } from '@playwright/test';
import { apiCtx } from './seed';
import type { RuntimeReplay } from '../src/lib/api/types';

// The ACP stand-in reports whether the curated marker reached a separate
// prompt block. It never echoes the actual workspace text.
test('a new ACP conversation shares workspace text once and only with selected providers', async ({}, info) => {
  const { ctx, base } = await apiCtx();
  const root = info.outputPath('workspace');
  mkdirSync(root, { recursive: true });
  const sessions: string[] = [];
  const api = `${base}/api/v1`;
  try {
    const made = await ctx.post(`${api}/workspaces`, { data: { name: 'Thread context', root_path: root } });
    expect(made.ok(), await made.text()).toBeTruthy();
    const ws = `${api}/workspaces/${(await made.json()).id}`;
    const create = async (provider: string) => {
      const res = await ctx.post(`${ws}/runtime-sessions`, {
        data: { provider, cwd: root, access_mode: 'approval-required' },
      });
      expect(res.ok(), await res.text()).toBeTruthy();
      const url = `${api}/runtime-sessions/${(await res.json()).id}`;
      sessions.push(url);
      return url;
    };
    const setSharing = async (providers: string[]) => {
      const { context_version } = await (await ctx.get(`${ws}/context`)).json();
      const res = await ctx.put(`${ws}/context`, {
        data: { goal_md: 'CURATED_WORKSPACE_FIXTURE', thread_context_providers: providers, context_version },
      });
      expect(res.ok(), await res.text()).toBeTruthy();
      expect((await res.json()).thread_context_providers).toEqual(providers);
    };
    const send = async (url: string, text: string, shared: boolean, fresh_context = false) => {
      const res = await ctx.post(`${url}/prompt`, { data: { text, fresh_context } });
      expect(res.ok(), await res.text()).toBeTruthy();
      await expect.poll(async () => {
        const state = await (await ctx.get(url)).json();
        return state.status === 'idle' && state.last_turn_status === 'completed';
      }).toBe(true);
      const events = await (await ctx.get(`${url}/events?after_sequence=0`)).text();
      expect(events).toContain(`${text} shared=${shared}`);
      expect(events).not.toContain('CURATED_WORKSPACE_FIXTURE');
      const replay = JSON.parse(events) as RuntimeReplay;
      const turns = replay.kind === 'snapshot' ? replay.snapshot.turns :
        replay.events.flatMap(event => event.type === 'provider_turn.updated' ? [event.provider_turn] : []);
      const turn = (await res.json()).turn_id;
      const input = turns.findLast(t => t.id === turn)?.input;
      expect(input).toBeDefined();
      expect(!!input?.workspace_text).toBe(shared);
      if (text.startsWith('/')) expect(input?.delegation_instructions).toBeUndefined();
      if (shared) expect(events).toContain(':workspace-context');
    };
    const before = await create('muse');
    await send(before, 'inspect-workspace off', false);
    await setSharing(['muse']);
    const muse = await create('muse');
    await send(muse, '/inspect-workspace command', false);
    await send(muse, 'inspect-workspace first', true);
    await send(muse, 'inspect-workspace followup', false);
    await send(muse, 'inspect-workspace fresh', true, true);
    const grok = await create('grok');
    await send(grok, 'inspect-workspace other', false);
    await setSharing([]);
    await send(muse, 'inspect-workspace revoked', false, true);
    await setSharing(['muse']);
    await send(muse, 'inspect-workspace granted', true, true);
  } finally {
    for (const url of sessions) await ctx.post(`${url}/close`).catch(() => {});
    await ctx.dispose();
  }
});
