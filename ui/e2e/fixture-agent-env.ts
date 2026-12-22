// A Playwright daemon must not inherit the invoking agent's account or live
// Otto connection. Keep developer tools discoverable without making HOME a
// real profile. The Rust launcher also pins built-ins to OTTO_E2E_AGENT_BIN.
import { realpathSync } from 'node:fs';
import { basename, join, sep } from 'node:path';

// Many shell fixtures open /tmp. The session guard rejects a directory that
// contains HOME, and on Linux tmpdir() is usually /tmp itself. Keep the
// daemon data and its sibling throwaway home together outside that tree.
export function fixtureDataParent(temp: string): string {
  const shell = realpathSync('/tmp');
  const parent = realpathSync(temp);
  return parent === shell || parent.startsWith(shell + sep) ? realpathSync('/var/tmp') : parent;
}

/** The daemon's throwaway HOME, named after its data dir. It must not sit under
 *  a temp folder agents may write to: the macOS sandbox drops every writable
 *  root that contains HOME, so with HOME in $TMPDIR no sandboxed reviewer could
 *  write its result file there. `/var/tmp` is not such a root (nor `/tmp`). */
export function fixtureHomeFor(dataDir: string): string {
  return join(realpathSync('/var/tmp'), basename(dataDir) + '-home');
}

export function fixtureAgentEnv(
  home: string, fakeBin: string, parent: NodeJS.ProcessEnv = process.env,
): NodeJS.ProcessEnv {
  const env = { ...parent };
  for (const key of Object.keys(env)) {
    if (/^(?:OTTO_(?:API_|MCP_|INGEST_|SESSION_|WORKSPACE_|BASE_URL)|CODEX_|CLAUDE|ANTHROPIC_|OPENAI_|GEMINI_|GOOGLE_|GROK_|XAI_|PI_CODING_AGENT_|OPENCODE_|ANTIGRAVITY_|AGY_|MUSE_|XDG_|ZDOTDIR$|ENV$|BASH_ENV$)/i.test(key)) delete env[key];
  }
  if (parent.HOME) {
    env.RUSTUP_HOME ??= join(parent.HOME, '.rustup');
    env.CARGO_HOME ??= join(parent.HOME, '.cargo');
    env.SDKMAN_DIR ??= join(parent.HOME, '.sdkman');
  }
  return {
    ...env,
    HOME: home,
    OTTO_E2E_AGENT_BIN: fakeBin,
    PATH: fakeBin + ':' + (parent.PATH ?? ''),
    // A release test binary needs the opt-in to stay off the real Keychain.
    OTTO_SECRETS: 'file',
    OTTO_SECRETS_ALLOW_PLAINTEXT: '1',
  };
}
