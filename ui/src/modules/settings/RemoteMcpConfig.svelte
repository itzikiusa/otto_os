<script lang="ts" module>
  import { parseRemote, remoteFingerprint } from '../../lib/remoteComputer';

  /** Exported configs contain only a reference. */
  export function remoteMcpConfig(address: string, fingerprint: string) {
    const { origin } = parseRemote(address, '');
    const pin = remoteFingerprint(fingerprint)?.toUpperCase();
    if (!origin || !pin) return null;
    const suffix = pin.slice(0, 16);
    const token = 'OTTO_REMOTE_MCP_TOKEN_' + suffix;
    const name = 'otto_remote_' + suffix.toLowerCase();
    const command = '/Applications/Otto.app/Contents/MacOS/ottod';
    const args = ['mcp-server', '--remote', origin, '--fingerprint', pin];
    const claude = JSON.stringify({
      mcpServers: {
        [name]: {
          type: 'stdio',
          command,
          args,
          env: { [token]: '${' + token + '}' },
          timeout: 210000,
        },
      },
    }, null, 2);
    const codex = [
      '[mcp_servers.' + name + ']',
      'command = ' + JSON.stringify(command),
      'args = ' + JSON.stringify(args, null, 2),
      'env_vars = ' + JSON.stringify([token]),
      'tool_timeout_sec = 210',
    ].join('\n');
    // Prompt in the user's shell so a secret never enters the app or command history.
    const zsh = `read -rs '${token}?Remote MCP token ' && export ${token} && echo`;
    return { origin, token, claude, codex, zsh, name, command, args };
  }
</script>

<script lang="ts">
  import { daemonStatus } from './daemonStatus.svelte';
  import { mcpApi } from '../../lib/api/mcpConfig';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { copyWithToast } from '../../lib/clipboard';

  let { origin, fingerprint }: { origin: string; fingerprint: string } = $props();
  let setup = $derived(remoteMcpConfig(origin, fingerprint));
  let open = $state(false);
  let client = $state<'claude' | 'codex' | 'workspace'>('claude');
  const workspaces = $derived(ws.workspaces.filter(w => w.id !== SCRATCH_WORKSPACE_ID && w.my_role !== 'viewer'));
  let target = $state('');
  let secret = $state('');
  let error = $state('');
  let saving = $state(false);
  const workspace = $derived(workspaces.find(w => w.id === target));
  function close() {
    if (saving) return;
    secret = error = target = '';
    client = 'claude';
    open = false;
  }

  async function attach() {
    const dest = workspace;
    if (saving || !setup || !dest || !auth.isRoot || auth.isImpersonating) return;
    const { name, command, args, token } = setup;
    const value = secret.trim();
    if (!/^[a-f0-9]{64}$/.test(value) || value === fingerprint.toLowerCase()) {
      error = 'Paste the MCP token from the remote Mac. The certificate fingerprint is a separate value.';
      return;
    }
    saving = true;
    error = secret = '';
    try {
      await mcpApi.create(dest.id, {
        name, command, args, env: {}, secret_env: { [token]: value }, enabled: true,
      });
      toasts.success('Remote MCP enabled', 'Start a new agent in ' + dest.name + ' and check /mcp.');
      open = false;
      client = 'claude';
      target = '';
    } catch {
      error = 'Couldn’t enable remote MCP. Check MCP → Connections for an existing entry and verify secret storage before retrying.';
    } finally {
      saving = false;
    }
  }
</script>

{#if setup}
  <button class="btn small ghost" type="button" onclick={() => (open = true)}
    aria-label={'MCP setup for ' + setup.origin} aria-haspopup="dialog">MCP setup</button>
  {#if open}
    {@const config = client === 'workspace' ? '' : setup[client]}
    {@const token = setup.token}
    {@const zsh = setup.zsh}
    <Modal title="Remote MCP setup" width={600} onclose={close}>
      <div class="setup">
        <p>Connect an agent on this Mac to <bdi dir="ltr">{setup.origin}</bdi>. The agent can use tools allowed by the remote token.</p>
        <label>
          Client
          <select class="input" bind:value={client} disabled={saving} onchange={() => { secret = error = target = ''; }}>
            <option value="claude">Claude Code</option>
            <option value="codex">Codex</option>
            {#if auth.isRoot && !auth.isImpersonating}
              <option value="workspace">Otto workspace · Claude Code and Codex</option>
            {/if}
          </select>
        </label>
        {#if client === 'workspace'}
          {#if workspaces.length}
            <label>
              Workspace
              <select class="input" aria-label="Workspace" bind:value={target} disabled={saving} onchange={() => { secret = error = ''; }}>
                <option value="">Choose a workspace</option>
                {#each workspaces as w (w.id)}
                  <option value={w.id}>{w.name}</option>
                {/each}
              </select>
            </label>
            <p>New sessions in this workspace can run this direct MCP server. The remote Mac enforces permissions and approvals. Local MCP policies do not apply.</p>
            <p>On the remote Mac, open <strong>MCP → Access</strong>. Under <strong>Outside clients</strong>, turn on <strong>Let external clients use these tools</strong>, then open <strong>MCP → Connections → Connect a client → New token</strong>. Limit access to the tools this workspace needs.</p>
            <label>
              Remote MCP token
              <input type="password" class="input" aria-label="Remote MCP token" autocomplete="off" spellcheck="false" disabled={saving || !workspace} bind:value={secret} />
            </label>
            {#if daemonStatus.secretsUnencrypted}
              <p class="warning">This Mac stores secrets in plaintext. Turn on encryption in Trust &amp; safety before saving a token.</p>
            {/if}
            <p>Otto saves the token in this Mac’s secret store. Manage it in MCP → Connections. Forgetting this computer leaves the workspace server enabled.</p>
            <p class="error" role="alert">{error}</p>
          {:else}
            <p>Create a workspace before attaching a remote server. You can also select a standalone client above.</p>
          {/if}
        {:else}
        <ol>
          <li>
            {#if client === 'claude'}
              Add the server to <code dir="ltr">.mcp.json</code> in your project. Merge it into <code>mcpServers</code> if the file exists.
            {:else}
              Add this section to <code dir="ltr">~/.codex/config.toml</code>.
            {/if}
          </li>
          <li>Run the zsh command in Terminal on this Mac. It prompts for a hidden token and sets this variable for the current shell.
            <div class="variable">
              <code dir="ltr">{token}</code>
              <button class="btn small" type="button" onclick={() => void copyWithToast(token, 'Variable name')}>Copy name</button>
              <button class="btn small" type="button" onclick={() => void copyWithToast(zsh, 'zsh command')}>Copy zsh command</button>
            </div>
          </li>
          <li>On the remote Mac, open <strong>MCP → Access</strong>. Under <strong>Outside clients</strong>, turn on <strong>Let external clients use these tools</strong>, then open <strong>MCP → Connections → Connect a client → New token</strong>. Grant only the tools you need.</li>
          <li>Paste the token at the Terminal prompt and press Return. Start <code dir="ltr">{client}</code> from that shell and check <code dir="ltr">/mcp</code>.</li>
        </ol>
        <pre dir="ltr">{config}</pre>
        {/if}
      </div>
      {#snippet footer()}
        <button class="btn" type="button" disabled={saving} onclick={close}>Done</button>
        {#if client === 'workspace'}
          <button class="btn primary" type="button" disabled={saving || !workspace || !secret.trim()} onclick={attach}>{saving ? 'Enabling…' : 'Enable for workspace'}</button>
        {:else}
          <button class="btn primary" type="button" onclick={() => void copyWithToast(config, 'MCP configuration')}>Copy configuration</button>
        {/if}
      {/snippet}
    </Modal>
  {/if}
{/if}

<style>
  .setup {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
    overflow-wrap: anywhere;
    line-height: 1.45;
    color: var(--text);
    font-size: var(--fs-s);
  }
  p, ol, pre { margin: 0; }
  ol { padding-inline-start: 20px; }
  li + li { margin-block-start: 8px; }
  label, .variable { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .variable { margin-block-start: 6px; }
  select { width: auto; max-width: 100%; }
  input { flex: 1; min-width: 0; }
  .warning { color: var(--warning); }
  .error { color: var(--danger); }
  code, pre { font-family: var(--font-mono); user-select: text; }
  pre {
    white-space: pre-wrap;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
</style>
