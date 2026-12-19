import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fixtureAgentEnv } from '../e2e/fixture-agent-env.ts';

test('test agents get their own home and launcher even when Playwright runs inside an Otto agent', () => {
  const inherited = {
    HOME: '/developer', PATH: '/usr/bin', OTTO_SECRETS: 'keychain', OTTO_E2E_AGENT_BIN: '/other',
    OTTO_BASE_URL: 'live', OTTO_MCP_TOKEN: 'live', OTTO_API_TOKEN: 'live', OTTO_INGEST_TOKEN: 'live',
    XDG_CONFIG_HOME: '/developer/.config', CODEX_HOME: 'live', CLAUDE_CONFIG_DIR: 'live',
    GEMINI_API_KEY: 'live', GOOGLE_APPLICATION_CREDENTIALS: 'live', OPENCODE_CONFIG: 'live',
    PI_CODING_AGENT_DIR: 'live', OTTO_FAKE_DEFAULT: 'echo', BASH_ENV: 'live', ZDOTDIR: 'live',
  };
  const env = fixtureAgentEnv('/temp/home', '/temp/bin', inherited);
  assert.equal(env.HOME, '/temp/home');
  assert.equal(env.OTTO_E2E_AGENT_BIN, '/temp/bin');
  assert.equal(env.PATH, '/temp/bin:/usr/bin');
  assert.equal(env.OTTO_SECRETS, 'file');
  assert.equal(env.RUSTUP_HOME, '/developer/.rustup');
  assert.equal(env.OTTO_FAKE_DEFAULT, 'echo');
  assert.ok(!Object.values(env).includes('live'));
  assert.equal(env.XDG_CONFIG_HOME, undefined);
  assert.equal(inherited.OTTO_API_TOKEN, 'live');
});
