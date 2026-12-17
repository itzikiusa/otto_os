import { expect, type APIRequestContext } from '@playwright/test';
import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { existsSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import * as readline from 'node:readline';
import { expectMcpJsonHoldsNoCredential } from './helpers';

/** Exercise the actual project launcher and a separate shell's scoped bridge.
 *  The harness puts a stand-in Muse first on PATH. Shell sessions receive
 *  their own environment and never create a project manifest. */
export async function withMcpSession(
  ctx: APIRequestContext, base: string, workspaceId: string, root: string,
  run: (mcp: McpStdio) => Promise<void>,
): Promise<void> {
  const slot = process.env.OTTO_E2E_SLOT ?? '0';
  const meta = join(process.cwd(), 'e2e', '.auth-' + slot, 'daemon.json');
  const { dataDir } = JSON.parse(readFileSync(meta, 'utf8')) as { dataDir: string };
  expect(existsSync(join(dataDir, 'fake-agent-bin', 'muse'))).toBe(true);
  const manifest = join(root, '.mcp.json');
  const sessions: string[] = [];
  async function start(provider: 'shell' | 'muse'): Promise<string> {
    const response = await ctx.post(base + '/api/v1/workspaces/' + workspaceId + '/sessions', {
      data: { kind: 'agent', provider, title: 'MCP bridge fixture', cwd: root, meta: {} },
    });
    expect(response.ok(), 'start ' + provider + ' session (' + response.status() + ')').toBeTruthy();
    const { id } = await response.json() as { id: string };
    sessions.push(id);
    return id;
  }
  try {
    const sessionId = await start('shell');
    expect(existsSync(manifest)).toBe(false);
    await start('muse');
    const raw = readFileSync(manifest, 'utf8');
    const otto = JSON.parse(raw).mcpServers?.otto as {
      command: string; args: string[]; env: Record<string, string>;
    };
    expect(otto, '.mcp.json must contain the otto MCP server').toBeTruthy();
    expect(otto.args).toEqual(['mcp-tools']);
    expect(otto.env.OTTO_MCP_TOKEN).toBe('${OTTO_MCP_TOKEN:-}');
    expect(otto.env.OTTO_MCP_CODE_MODE).toBe('${OTTO_MCP_CODE_MODE:-}');
    // Compare the launcher to the harness binary, then execute the trusted path.
    const binary = process.env.OTTO_E2E_BIN ?? join(homedir(), 'Library', 'Application Support', 'Otto', 'bin', 'ottod');
    expect(realpathSync(otto.command)).toBe(realpathSync(binary));

    // The temporary shell's credential lives only in this private fixture.
    // Never use the harness owner token or the developer's inherited OTTO_*.
    const tokenPath = join(root, '.fixture-session-token');
    let token: string;
    try {
      const response = await ctx.post(base + '/api/v1/sessions/' + sessionId + '/input', {
        data: { text: 'umask 077; printf "%s" "$OTTO_MCP_TOKEN" > .fixture-session-token', submit: true },
      });
      expect(response.ok()).toBeTruthy();
      await expect.poll(() => existsSync(tokenPath) && readFileSync(tokenPath, 'utf8').length > 0).toBeTruthy();
      token = readFileSync(tokenPath, 'utf8');
    } finally {
      rmSync(tokenPath, { force: true });
    }
    expectMcpJsonHoldsNoCredential(raw, token);
    const inherited = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('OTTO_')));
    const mcp = new McpStdio(binary, otto.args, {
      ...inherited,
      OTTO_MCP_TOKEN: token,
      OTTO_MCP_BASE: base,
      OTTO_SESSION_ID: sessionId,
      OTTO_WORKSPACE_ID: workspaceId,
      OTTO_SECRETS: 'file',
      OTTO_SECRETS_ALLOW_PLAINTEXT: '1',
      OTTO_DATA_DIR: dataDir,
    });
    try {
      const init = await mcp.request('initialize', {
        protocolVersion: '2024-11-05',
        capabilities: {},
        clientInfo: { name: 'e2e', version: '1' },
      });
      expect((init.result as { serverInfo?: { name?: string } }).serverInfo?.name).toBe('otto');
      mcp.notify('notifications/initialized');
      await run(mcp);
    } finally {
      mcp.kill();
    }
  } finally {
    await Promise.all(sessions.map(id => ctx.post(base + '/api/v1/sessions/' + id + '/kill')));
  }
}

/** A minimal newline-delimited JSON-RPC 2.0 stdio client for an MCP server. */
export class McpStdio {
  private proc: ChildProcessWithoutNullStreams;
  private rl: readline.Interface;
  private pending = new Map<number, (msg: Record<string, unknown>) => void>();
  private nextId = 1;

  constructor(command: string, args: string[], env: NodeJS.ProcessEnv) {
    this.proc = spawn(command, args, { env, stdio: ['pipe', 'pipe', 'pipe'] });
    // stdout carries the protocol; stderr is logs we ignore.
    this.proc.stderr.on('data', () => {});
    this.rl = readline.createInterface({ input: this.proc.stdout });
    this.rl.on('line', (line) => {
      const t = line.trim();
      if (!t) return;
      let msg: Record<string, unknown>;
      try {
        msg = JSON.parse(t);
      } catch {
        return;
      }
      const id = msg.id;
      if (typeof id === 'number' && this.pending.has(id)) {
        const resolve = this.pending.get(id)!;
        this.pending.delete(id);
        resolve(msg);
      }
    });
  }

  request(method: string, params?: unknown): Promise<Record<string, unknown>> {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`mcp ${method} timed out`));
      }, 20_000);
      this.pending.set(id, (msg) => {
        clearTimeout(timer);
        resolve(msg);
      });
      this.proc.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    });
  }

  notify(method: string): void {
    this.proc.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method })}\n`);
  }

  /** Parse a tools/call result's single text-content block as JSON. */
  static toolJson(resp: Record<string, unknown>): unknown {
    const result = resp.result as { content?: { text?: string }[] } | undefined;
    const text = result?.content?.[0]?.text ?? '{}';
    return JSON.parse(text);
  }

  static isError(resp: Record<string, unknown>): boolean {
    return Boolean((resp.result as { isError?: boolean } | undefined)?.isError);
  }

  static rawText(resp: Record<string, unknown>): string {
    const result = resp.result as { content?: { text?: string }[] } | undefined;
    return result?.content?.[0]?.text ?? '';
  }

  kill(): void {
    try {
      this.proc.kill('SIGKILL');
    } catch {
      /* ignore */
    }
  }
}
