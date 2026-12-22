import { expect, test } from '@playwright/test';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fixtureHomeFor } from './fixture-agent-env';
import { apiCtx } from './seed';
import type { RuntimeReplay } from '../src/lib/api/types';

// The two endpoints exercise the daemon's real PTY paste/Enter path and its
// native driver. Receipts contain only booleans from the isolated CLI fixture.
for (const provider of ['claude', 'codex', 'pi', 'agy', 'gemini', 'grok', 'opencode', 'muse']) {
  test(`${provider} receives the same prompt and model in terminal and Threads`, async ({}) => {
    const slot = process.env.OTTO_E2E_SLOT ?? '0';
    const meta = join(process.cwd(), 'e2e', '.auth-' + slot, 'daemon.json');
    const { dataDir } = JSON.parse(readFileSync(meta, 'utf8')) as { dataDir: string };
    const root = join(fixtureHomeFor(dataDir), 'provider-input', provider);
    mkdirSync(root, { recursive: true });
    const prompt = 'Explain “π” at the boundary.\nWhich parser handles this input?';
    const marker = 'PAIRED_CONTEXT_' + provider;
    const model = ['pi', 'opencode'].includes(provider) ? 'fixture/model' : 'fixture-model';
    const effort = provider === 'pi' ? 'none' : provider === 'codex' ? 'minimal'
      : ['claude', 'agy'].includes(provider) ? 'high' : undefined;
    const terminalContext = ['claude', 'codex', 'pi', 'opencode', 'grok'].includes(provider);
    const fixture = { prompt, marker, model, effort: effort === 'none' ? 'off' : effort };
    writeFileSync(join(root, 'case.json'), JSON.stringify(fixture));
    const { ctx, base } = await apiCtx();
    const api = base + '/api/v1';
    const closing: string[] = [];
    try {
      const made = await ctx.post(api + '/workspaces', { data: { name: 'Input fixture ' + provider, root_path: root } });
      expect(made.ok(), await made.text()).toBe(true);
      const workspace = api + '/workspaces/' + (await made.json()).id;
      const { context_version } = await (await ctx.get(workspace + '/context')).json();
      const updated = await ctx.put(workspace + '/context', {
        data: { context_version, goal_md: marker, skills: [], include_memory: false, thread_context_providers: [] },
      });
      expect(updated.ok(), await updated.text()).toBe(true);
      const terminal = await ctx.post(workspace + '/sessions/open', {
        data: { provider, title: 'Terminal', cwd: root, model, prompt,
          meta: { effort, interaction_mode: 'standard', surface: 'threads', terminal_thread: true, work: { origin: 'manual' } } },
      });
      expect(terminal.ok(), await terminal.text()).toBe(true);
      closing.push(api + '/sessions/' + (await terminal.json()).session.id + '/kill');
      const thread = await ctx.post(workspace + '/runtime-sessions', {
        data: { provider, title: 'Structured', cwd: root, model, access_mode: 'approval-required' },
      });
      expect(thread.ok(), await thread.text()).toBe(true);
      const url = api + '/runtime-sessions/' + (await thread.json()).id;
      closing.push(url + '/close');
      const recorded = async (turn: string) => {
        const replay = await (await ctx.get(url + '/events?after_sequence=0')).json() as RuntimeReplay;
        const items = replay.kind === 'snapshot' ? replay.snapshot.turn_items :
          replay.events.flatMap(event => event.type === 'turn_item.updated' ? [event.turn_item] : []);
        const turns = replay.kind === 'snapshot' ? replay.snapshot.turns :
          replay.events.flatMap(event => event.type === 'provider_turn.updated' ? [event.provider_turn] : []);
        return {
          status: items.findLast(item => item.type === 'user_message' && item.turn_id === turn)?.status,
          input: turns.findLast(t => t.id === turn)?.input,
        };
      };
      if (provider === 'pi') {
        // A refused setting must not deliver the rejected prompt, or use
        // up the first-turn instructions intended for the successful retry.
        const refused = await ctx.post(url + '/prompt', { data: { text: 'Do not deliver', model, effort: 'minimal' } });
        expect(refused.ok(), await refused.text()).toBe(true);
        const { turn_id } = await refused.json();
        await expect.poll(async () => (await recorded(turn_id)).status).toBe('failed');
        expect(existsSync(join(root, 'structured.json'))).toBe(false);
      }
      const sent = await ctx.post(url + '/prompt', { data: { text: prompt, model, effort } });
      expect(sent.ok(), await sent.text()).toBe(true);
      const receipt = async (kind: 'terminal' | 'structured' | 'plain') => {
        const file = join(root, kind + '.json');
        await expect.poll(() => existsSync(file), { timeout: 12000, message: provider + ' ' + kind + ' input' }).toBe(true);
        return JSON.parse(readFileSync(file, 'utf8'));
      };
      expect(await receipt('structured')).toEqual({
        exactText: true, model: true, effort: true, supervised: true, context: terminalContext || provider === 'agy', rules: true,
      });
      await expect.poll(async () => {
        const row = await (await ctx.get(url)).json();
        return row.status === 'idle' && row.last_turn_status === 'completed';
      }).toBe(true);
      expect(await recorded((await sent.json()).turn_id)).toEqual({
        status: 'completed', input: { provider, access_mode: 'approval-required', delegation_instructions: true },
      });
      expect(await receipt('terminal')).toEqual({
        exactText: true, model: true, effort: true, context: terminalContext, rules: false,
      });
      // A new conversation with the preference off has no Otto primer.
      // Access and the configured CLI launch context must be unchanged.
      writeFileSync(join(root, 'case.json'), JSON.stringify({ ...fixture, plain: true }));
      const plain = await ctx.post(url + '/prompt', {
        data: { text: prompt, model, effort, fresh_context: true, skip_delegation_instructions: true },
      });
      expect(plain.ok(), await plain.text()).toBe(true);
      expect(await receipt('plain')).toEqual({
        exactText: true, model: true, effort: true, supervised: true, context: terminalContext || provider === 'agy', rules: false,
      });
      const id = (await plain.json()).turn_id;
      await expect.poll(() => recorded(id)).toEqual({
        status: 'completed', input: { provider, access_mode: 'approval-required' },
      });
    } finally {
      for (const url of closing) await ctx.post(url).catch(() => {});
      await ctx.dispose();
    }
  });
}
