<script lang="ts">
  import { onDestroy } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { api, ApiError, baseUrl } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { COPY_FAILED_BODY, copyTextOrThrow } from '../../lib/clipboard';
  import { confirmer } from '../../lib/confirm.svelte';
  import TokensPanel from './TokensPanel.svelte';
  import type { McpOttoToolInfo } from '../../lib/api/types';

  interface Props {
    groups: { cat: string; tools: McpOttoToolInfo[] }[];
    isMcpAdmin: boolean;
    defaultCodeMode?: boolean;
  }

  let { groups, isMcpAdmin, defaultCodeMode = false }: Props = $props();

  // Snippets are a local formatting choice. Only remember explicit changes.
  const snippetKey = 'otto_mcp_snippet_code_mode';
  let preference = $state(lsGet(snippetKey));
  const codeMode = $derived(preference === null ? defaultCodeMode : preference === '1');
  function setSnippetMode(checked: boolean) {
    preference = checked ? '1' : '0';
    lsSet(snippetKey, preference);
  }

  const HTTP_PATH = $derived('/api/v1/mcp/http' + (codeMode ? '?mode=code' : ''));
  const httpUrl = $derived(`${baseUrl()}${HTTP_PATH}`);
  const httpCommand = $derived(
    `claude mcp add --transport http otto ${codeMode ? `"${httpUrl}"` : httpUrl} --header "Authorization: Bearer YOUR_OTTO_MCP_TOKEN"`,
  );
  const snippet = $derived(JSON.stringify(
    {
      mcpServers: {
        otto: {
          command: 'ottod',
          args: codeMode ? ['mcp-server', '--code-mode'] : ['mcp-server'],
          env: { OTTO_API_TOKEN: 'YOUR_OTTO_MCP_TOKEN' },
        },
      },
    },
    null,
    2,
  ));

  function resolveLoopbackPort(raw: string): number {
    try {
      const fallback = typeof location !== 'undefined' && location?.href ? location.href : 'http://127.0.0.1:7700';
      const u = new URL(raw, fallback);
      if (u.port) return Number(u.port) || 7700;
      return u.protocol === 'https:' ? 443 : u.protocol === 'http:' ? 80 : 7700;
    } catch {
      return 7700;
    }
  }
  const loopbackPort = $derived(resolveLoopbackPort(baseUrl()));

  let networkOpen = $state(false);
  let networkLoaded = $state(false);
  let networkLoading = $state(false);
  let networkForbidden = $state(false);
  let networkError = $state<string | null>(null);
  let netEnabled = $state(false);
  let netPort = $state(7701);
  let netPortTouched = $state(false);
  let netBusy = $state(false);
  let netSeq = 0;
  let netAbort: AbortController | null = null;
  let destroyed = false;
  const portConflict = $derived(netPort === loopbackPort);

  onDestroy(() => {
    destroyed = true;
    netSeq++;
    netAbort?.abort();
    netAbort = null;
  });

  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`${what} copied`);
    } catch {
      toasts.error('Couldn’t copy', COPY_FAILED_BODY);
    }
  }

  async function loadNetwork(): Promise<void> {
    const seq = ++netSeq;
    netAbort?.abort();
    const ctl = typeof AbortController !== 'undefined' ? new AbortController() : null;
    netAbort = ctl;
    networkLoading = true;
    networkForbidden = false;
    networkError = null;
    try {
      const settings = await api.get<Record<string, unknown>>('/settings', ctl?.signal);
      if (destroyed || seq !== netSeq || ctl?.signal.aborted) return;
      const listener = settings['network_listener'] as
        | { enabled?: boolean; port?: number }
        | undefined;
      netEnabled = listener?.enabled ?? false;
      if (listener?.port != null) {
        netPort = listener.port;
        netPortTouched = true;
      } else if (!netPortTouched) {
        netPort = loopbackPort + 1;
      }
    } catch (e) {
      if (destroyed || seq !== netSeq || ctl?.signal.aborted) return;
      if (e instanceof ApiError && e.status === 403) {
        networkForbidden = true;
      } else {
        networkError = loadErrorText(e);
      }
    } finally {
      if (!destroyed && seq === netSeq) networkLoading = false;
      if (netAbort === ctl) netAbort = null;
    }
  }

  async function toggleNetwork(input: HTMLInputElement): Promise<void> {
    if (netBusy) {
      input.checked = netEnabled;
      return;
    }
    const targetNext = !netEnabled;
    const targetPort = netPort;
    if (targetNext && targetPort === loopbackPort) {
      // One-way `checked`: the click already ticked the box — put it back.
      input.checked = netEnabled;
      toasts.error(
        'Pick a different port',
        `The network port must differ from the daemon’s loopback port (${loopbackPort}).`,
      );
      return;
    }
    // Leaving loopback is the one switch here that weakens a security default
    // (AGENTS.md) — say where it listens and who can reach it before doing it.
    if (
      targetNext &&
      !(await confirmer.ask(
        `The daemon will also listen on 0.0.0.0:${targetPort} (TLS, self-signed), so any machine that can reach this Mac on that port can try to connect. Every call still needs a valid access token. Takes effect after a daemon restart.`,
        { title: 'Allow network access?', confirmLabel: 'Allow network access', danger: true },
      ))
    ) {
      input.checked = netEnabled;
      return;
    }
    if (destroyed || netBusy) {
      input.checked = netEnabled;
      return;
    }
    netBusy = true;
    netSeq++;
    netAbort?.abort();
    netAbort = null;
    networkLoading = false;
    try {
      await api.put<Record<string, unknown>>('/settings', {
        network_listener: { enabled: targetNext, port: targetPort },
      });
      if (destroyed) return;
      netEnabled = targetNext;
      netPort = targetPort;
      toasts.success(
        targetNext ? 'Network access enabled' : 'Network access disabled',
        'Restart the daemon to apply the listener change.',
      );
    } catch (e) {
      // One-way `checked` — put the box back to what the daemon still has.
      if (!destroyed) {
        input.checked = netEnabled;
        toastError('Couldn’t update the setting', e);
      }
    } finally {
      if (!destroyed) netBusy = false;
    }
  }

  // Lazy-load network listener settings only when the user expands the advanced section.
  $effect(() => {
    if (!networkOpen || networkLoaded || networkLoading) return;
    networkLoaded = true;
    void loadNetwork();
  });
</script>

<div class="expose" data-testid="mcp-expose-panel">
  <h4 class="sec">Connect from another Mac</h4>
  <p class="muted small">
    Copy the active HTTPS address and fingerprint from <a href="#/settings/daemon">Daemon settings</a>.
    On the agent Mac, pair this host in <a href="#/settings/remote-computers">Remote computers</a>
    and choose <strong>MCP setup</strong> for Claude Code, Codex or an Otto workspace.
    Create a scoped token below.
  </p>
  <label class="netrow">
    <input type="checkbox" checked={codeMode} onchange={e => setSnippetMode(e.currentTarget.checked)} />
    Use Code Mode (v2) in the connection snippets
  </label>
  <h4 class="sec">Install snippet · Local bridge</h4>
  <p class="muted small">
    Use this on the Mac running the local bridge. Add it to the agent’s <code>.mcp.json</code> and replace the token placeholder.
  </p>
  <div class="snippet">
    <button class="btn small copy" onclick={() => void copy(snippet, '.mcp.json')}>
      <Icon name="file" size={12} /> Copy
    </button>
    <pre>{snippet}</pre>
  </div>

  <h4 class="sec">HTTP access</h4>
  <p class="muted small">
    Direct HTTP uses no local bridge. <code>localhost</code> and <code>127.0.0.1</code> always refer to the
    computer running the client. For another Mac, use the Otto host’s active HTTPS address from
    <a href="#/settings/daemon">Daemon settings</a>.
  </p>
  <div class="urlrow">
    <code class="url" data-testid="mcp-http-url">{httpUrl}</code>
    <button class="btn small url-copy" onclick={() => void copy(httpUrl, 'URL')}>Copy URL</button>
  </div>
  <div class="urlrow">
    <code class="url">{httpCommand}</code>
    <button class="btn small url-copy" onclick={() => void copy(httpCommand, 'Command')}>Copy command</button>
  </div>

  <button
    class="subdisclose"
    aria-expanded={networkOpen}
    onclick={() => (networkOpen = !networkOpen)}
  >
    <span class:open={networkOpen}><Icon name="chevronRight" noflip size={12} /></span>
    Network access (advanced)
  </button>
  {#if networkOpen}
    <div class="network">
      {#if networkForbidden}
        <p class="muted small">Network settings need settings:admin.</p>
      {:else}
        <LoadState
          what="network settings"
          variant="compact"
          loading={networkLoading}
          error={networkError}
          empty={networkLoading || !!networkError}
          rows={1}
          onretry={() => void loadNetwork()}
        >
          <label class="netrow">
            <input
              type="checkbox"
              checked={netEnabled}
              disabled={netBusy || !isMcpAdmin || (!netEnabled && portConflict)}
              onchange={(event) => void toggleNetwork(event.currentTarget)}
            />
            <div class="t-meta">
              <span class="t-name">
                Allow network access (TLS) on port
                <input
                  class="port"
                  type="number"
                  min="1"
                  max="65535"
                  bind:value={netPort}
                  oninput={() => (netPortTouched = true)}
                  disabled={netEnabled || !isMcpAdmin}
                  aria-label="Network port"
                />
              </span>
              <span class="t-desc">
                Binds the daemon on <code>0.0.0.0:{netPort}</code> with a self-signed certificate so
                remote clients can reach <code>https://&lt;this-host&gt;:{netPort}{HTTP_PATH}</code>.
                Off by default; restart the daemon to apply.
              </span>
              {#if portConflict}
                <span class="t-warn">
                  Choose a port other than the daemon’s loopback port ({loopbackPort}) — they would collide.
                </span>
              {/if}
            </div>
          </label>
        </LoadState>
      {/if}
    </div>
  {/if}

  {#if isMcpAdmin}
    <TokensPanel {groups} {codeMode} />
  {/if}
</div>

<style>
  .expose {
    display: flex;
    flex-direction: column;
    gap: 10px;
    border: 1px solid var(--border);
    border-top: none;
    border-radius: 0 0 var(--radius-m) var(--radius-m);
    background: var(--surface);
    padding: 14px;
  }
  .sec {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .snippet {
    position: relative;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
  }
  .snippet pre {
    margin: 0;
    padding: 12px;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    overflow: auto;
    color: var(--text);
  }
  .copy {
    position: absolute;
    top: 8px;
    inset-inline-end: 8px;
  }
  .urlrow {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .url {
    flex: 1 1 auto;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 8px 10px;
    color: var(--text);
    word-break: break-all;
  }
  .subdisclose {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    cursor: pointer;
    text-align: start;
  }
  .subdisclose span {
    display: inline-flex;
    transition: transform var(--dur-fast) ease;
  }
  .subdisclose span.open {
    transform: rotate(90deg);
  }
  .network {
    padding-inline-start: 8px;
  }
  .netrow {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 10px 12px;
    cursor: pointer;
  }
  .netrow > input {
    margin-top: 2px;
  }
  .t-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .t-name {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .t-desc {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .port {
    width: 72px;
    font-size: var(--fs-s);
    padding: 2px 6px;
    margin-inline-start: 4px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
  }
  .t-warn {
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }

  @media (max-width: 640px) {
    .urlrow {
      align-items: stretch;
      flex-direction: column;
    }
    .url-copy {
      align-self: flex-start;
    }
  }
</style>
