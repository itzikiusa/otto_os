<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { COPY_FAILED_BODY, copyText } from '../../lib/clipboard';
  import { announce } from '../../lib/announce.svelte';
  import { toasts } from '../../lib/toast.svelte';

  let { fingerprint, certificate, origins }: {
    fingerprint: string;
    certificate?: string | null;
    origins: string[];
  } = $props();

  // Several consecutive copies are normal here. Keep the instructions visible.
  let copied = $state('');
  $effect(() => {
    if (!copied) return;
    const timer = setTimeout(() => { copied = ''; }, 2200);
    return () => clearTimeout(timer);
  });
  async function copy(value: string, what: string) {
    copied = '';
    if (await copyText(value)) {
      copied = value;
      announce(`Copied ${what}`);
    } else toasts.error('Couldn’t copy', COPY_FAILED_BODY);
  }

  let chosen = $state('');
  const origin = $derived(origins.includes(chosen) ? chosen : origins[0]);
  const config = $derived(JSON.stringify({
    mcpServers: {
      'otto-remote': {
        type: 'http',
        url: origin + '/api/v1/mcp/http',
        headers: { Authorization: 'Bearer ${OTTO_REMOTE_TOKEN}' },
      },
    },
  }, null, 2));

  // The token is read by zsh. It never goes into the copied JSON or command.
  const launch = `(read -rs 'OTTO_REMOTE_TOKEN?Otto MCP token: ' && echo && OTTO_REMOTE_TOKEN="$OTTO_REMOTE_TOKEN" NODE_EXTRA_CA_CERTS="$HOME/otto-lan.pem" claude)`;
</script>

{#snippet copyButton(value: string, label: string, what: string)}
  <button type="button" class="btn small" onclick={() => void copy(value, what)}>
    <Icon name={copied === value ? 'check' : 'copy'} size={12} /> {label}
  </button>
{/snippet}

<div class="pairing">
  <strong>Pair another Mac or MCP client</strong>
  <span class="hint">On the other Mac, open Settings → Remote computers. Verify this SHA-256 fingerprint before trusting the connection.</span>
  <div class="actions">
    {#each origins as address}
      {@render copyButton(address, address, 'the remote address')}
    {/each}
  </div>
  <code dir="ltr">{fingerprint}</code>
  <div class="actions">
    {@render copyButton(fingerprint, 'Copy fingerprint', 'the certificate fingerprint')}
    {#if certificate}
      {@render copyButton(certificate, 'Copy certificate', 'the public certificate')}
    {/if}
  </div>
  {#if certificate}
    <details>
      <summary>Use Claude Code directly on the LAN</summary>
      <p>On this Mac, enable external clients in MCP → Access, under For every tool. Give each developer a scoped token through a secure channel.</p>
      {#if origins.length > 1}
        <label>Address developers can reach
          <select class="input" value={origin} onchange={(e) => chosen = e.currentTarget.value}>
            {#each origins as address}<option value={address}>{address}</option>{/each}
          </select>
        </label>
      {/if}
      <ol>
        <li>On the developer’s Mac, save the copied certificate as plain text in <code dir="ltr">~/otto-lan.pem</code>. Keep the BEGIN and END lines. Verify the SHA-256 fingerprint with the host owner before using or replacing this file.</li>
        {#if origin}
          <li>In the project root, create <code dir="ltr">.mcp.json</code> or merge the entry into its existing <code>mcpServers</code> object.
            <pre dir="ltr">{config}</pre>
            {@render copyButton(config, 'Copy MCP configuration', 'the Claude Code configuration')}
          </li>
          <li>From the project folder, run this in zsh. Paste the token at the hidden prompt. Approve the project server in Claude Code and check <code>/mcp</code>.
            <pre dir="ltr">{launch}</pre>
            {@render copyButton(launch, 'Copy zsh command', 'the launch command')}
          </li>
        {:else}
          <li>No matching LAN address is available. Check the network and restart the daemon.</li>
        {/if}
      </ol>
      <details>
        <summary>View public certificate</summary>
        <pre dir="ltr">{certificate}</pre>
      </details>
    </details>
  {/if}
</div>

<style>
  .pairing { display: flex; flex-direction: column; gap: 8px; min-inline-size: 0; font-size: var(--fs-s); }
  .actions { display: flex; flex-wrap: wrap; gap: 6px; }
  .actions:empty { display: none; }
  .pairing code, pre { overflow-wrap: anywhere; user-select: all; }
  pre { white-space: pre-wrap; margin-block: 8px; padding: 10px; background: var(--surface); border: 1px solid var(--separator); border-radius: var(--radius-s); font-size: var(--fs-xs); }
  details { min-inline-size: 0; line-height: 1.5; }
  summary { cursor: pointer; color: var(--accent-text); font-weight: 500; }
  ol { padding-inline-start: 20px; }
  li + li { margin-block-start: 12px; }
  label { display: grid; gap: 4px; }
  select { min-inline-size: 0; max-inline-size: 100%; }
  @media (pointer: coarse) {
    summary, .pairing button { min-block-size: 44px; }
    summary { padding-block: 10px; }
  }
</style>
