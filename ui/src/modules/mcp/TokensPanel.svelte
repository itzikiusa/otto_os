<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { mcpTokensApi } from '../../lib/api/mcpTokens';
  import { api, ApiError, baseUrl } from '../../lib/api/client';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { COPY_FAILED_BODY, copyTextOrThrow } from '../../lib/clipboard';
  import { mcpCpExtraApi } from './cp-api';
  import ToolSelection from './ToolSelection.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import type { McpOttoToolInfo, McpScope, McpTokenInfo, User } from '../../lib/api/types';

  interface Props {
    codeMode?: boolean;
    groups: { cat: string; tools: McpOttoToolInfo[] }[];
  }

  let { groups, codeMode = false }: Props = $props();

  let tokens = $state.raw<McpTokenInfo[]>([]);
  let users = $state.raw<User[]>([]);
  let tokensLoaded = $state(false);
  let showCreate = $state(false);
  let fOwner = $state('');
  let fLabel = $state('');
  let fAllowWrites = $state(false);
  let fRestrictTools = $state(false);
  let fTools = $state<Set<string>>(new Set());
  let fWorkspace = $state('');
  let creating = $state(false);
  interface RevealedToken {
    key: string;
    kind: 'created' | 'rotated';
    secret: string;
    info: McpTokenInfo;
  }
  let revealedTokens = $state.raw<RevealedToken[]>([]);
  let revealSeq = 0;
  let tokenBusy = $state<Set<string>>(new Set());
  let tokensSeq = 0;
  let usersSeq = 0;
  let destroyed = false;

  $effect(() => () => {
    destroyed = true;
    tokensSeq++;
    usersSeq++;
  });

  function setTokenBusy(id: string, on: boolean): void {
    const next = new Set(tokenBusy);
    if (on) next.add(id);
    else next.delete(id);
    tokenBusy = next;
  }

  /** Failed token-list load — inline with Retry, never "No MCP tokens yet.". */
  let tokensError = $state<string | null>(null);

  async function loadTokens(): Promise<void> {
    const seq = ++tokensSeq;
    try {
      const result = await mcpTokensApi.list();
      if (destroyed || seq !== tokensSeq) return;
      tokens = result.tokens;
      tokensError = null;
    } catch (e) {
      if (destroyed || seq !== tokensSeq) return;
      tokensError = loadErrorText(e);
    } finally {
      if (!destroyed && seq === tokensSeq) tokensLoaded = true;
    }
  }

  // Tokens created, rotated or revoked from another window or device.
  useResourceSync({ kinds: ['mcp_token'], refetch: () => (tokensLoaded ? loadTokens() : undefined) });

  /** The owner list failed to load: the picker falls back to "Me" and says why. */
  let usersError = $state<string | null>(null);
  async function loadUsers(): Promise<void> {
    const seq = ++usersSeq;
    try {
      const next = await api.get<User[]>('/users');
      if (destroyed || seq !== usersSeq) return;
      users = next;
      usersError = null;
    } catch (e) {
      if (destroyed || seq !== usersSeq) return;
      users = [];
      // Only the owner may list users (403 otherwise): then "Me" is the whole
      // list by design, not a failure.
      usersError = e instanceof ApiError && e.status === 403 ? null : loadErrorText(e);
    }
  }

  function bare(name: string): string {
    return name.replace(/^otto\./, '');
  }

  // Keep REST out of classic “All” grants, including when switching snippets
  // with the form open or disabling an operation after selecting it.
  const tokenGroups = $derived(codeMode ? groups : groups.map(group => ({
    ...group, tools: group.tools.filter(t => !bare(t.name).startsWith('rest_')),
  })).filter(group => group.tools.length));
  const tokenTools = $derived(tokenGroups.flatMap(group => group.tools.map(t => bare(t.name))));
  const selected = $derived(tokenTools.filter(name => fTools.has(name)));
  const incompatiblePin = $derived(fRestrictTools && !!fWorkspace && selected.some(name => name.startsWith('rest_')));
  const emptySelection = $derived(fRestrictTools && !selected.length);
  function selectTokenTools(names: string[], all: boolean) {
    const next = new Set(fTools);
    for (const name of names) {
      if (all) next.add(name);
      else next.delete(name);
    }
    fTools = next;
  }

  function toggleFormTool(name: string): void {
    const tool = bare(name);
    const next = new Set(fTools);
    if (next.has(tool)) next.delete(tool);
    else next.add(tool);
    fTools = next;
  }

  async function createToken(): Promise<void> {
    if (emptySelection || incompatiblePin) return;
    creating = true;
    try {
      const scope: McpScope = {
        tools: fRestrictTools ? selected : null,
        allow_writes: fAllowWrites,
        workspace_id: fWorkspace || null,
      };
      const resp = await mcpTokensApi.create({
        user_id: fOwner || undefined,
        label: fLabel.trim() || undefined,
        scope,
      });
      revealedTokens = [
        { key: `${resp.info.id}:${++revealSeq}`, kind: 'created', secret: resp.token, info: resp.info },
        ...revealedTokens,
      ];
      toasts.success('MCP token created', 'Copy it now — it is shown only once.');
      fLabel = '';
      fTools = new Set();
      fRestrictTools = false;
      fAllowWrites = false;
      fWorkspace = '';
      fOwner = '';
      showCreate = false;
      await loadTokens();
    } catch (e) {
      toastError('Couldn’t create the token', e);
    } finally {
      creating = false;
    }
  }

  async function rotateToken(t: McpTokenInfo): Promise<void> {
    if ((typeof tokenBusy !== 'undefined' && tokenBusy.has(t.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Rotate MCP token ${t.label ? `“${t.label}” ` : ''}(${t.token_prefix}…) for ${t.username}? Only this token is replaced — every other token keeps working. The old secret stops working immediately.`,
      { title: 'Rotate token', confirmLabel: 'Rotate', danger: true },
    );
    if (!ok || (typeof tokenBusy !== 'undefined' && tokenBusy.has(t.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    setTokenBusy(t.id, true);
    try {
      const resp = await mcpCpExtraApi.rotateToken(t.id);
      if (typeof destroyed === 'boolean' && destroyed) return;
      // Replace any prior revealed secret for THIS rotated token while keeping other uncopied tokens (#112).
      revealedTokens = [
        { key: `${resp.info.id}:${++revealSeq}`, kind: 'rotated', secret: resp.token, info: resp.info },
        ...revealedTokens.filter((item) => item.info.id !== t.id),
      ];
      toasts.success('Token rotated', 'Only this token was replaced.');
      await loadTokens();
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toastError('Couldn’t rotate the token', e);
    } finally {
      setTokenBusy(t.id, false);
    }
  }

  async function revokeToken(t: McpTokenInfo): Promise<void> {
    if ((typeof tokenBusy !== 'undefined' && tokenBusy.has(t.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Revoke MCP token ${t.label ? `“${t.label}” ` : ''}(${t.token_prefix}…) for ${t.username}? Any client using it stops working immediately.`,
      { title: 'Revoke token', confirmLabel: 'Revoke', danger: true },
    );
    if (!ok || (typeof tokenBusy !== 'undefined' && tokenBusy.has(t.id)) || (typeof destroyed === 'boolean' && destroyed)) return;
    setTokenBusy(t.id, true);
    try {
      await mcpTokensApi.revoke(t.id);
      if (typeof destroyed === 'boolean' && destroyed) return;
      revealedTokens = revealedTokens.filter((item) => item.info.id !== t.id);
      toasts.success('Token revoked');
      await loadTokens();
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toastError('Couldn’t revoke the token', e);
    } finally {
      setTokenBusy(t.id, false);
    }
  }

  function scopeSummary(scope: McpScope): string {
    const toolPart =
      scope.tools == null
        ? 'all classic tools'
        : `${plural(scope.tools.length, 'tool')}`;
    const writePart = scope.allow_writes ? 'read + write' : 'read-only';
    const wsPart = scope.workspace_id ? ' • 1 workspace' : '';
    return `${toolPart} • ${writePart}${wsPart}`;
  }

  function clientCommand(token: string): string {
    const url = `${baseUrl()}/api/v1/mcp/http`;
    return `claude mcp add --transport http otto ${codeMode ? `"${url}?mode=code"` : url} --header "Authorization: Bearer ${token}"`;
  }

  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`${what} copied`);
    } catch {
      toasts.error('Couldn’t copy', COPY_FAILED_BODY);
    }
  }

  $effect(() => {
    void loadTokens();
    void loadUsers();
  });
</script>

<div class="tokens">
  <div class="tools-head">
    <h4 class="sec">Access tokens</h4>
    <button
      class="btn small"
      data-testid="mcp-new-token"
      onclick={() => (showCreate = !showCreate)}
    >
      {showCreate ? 'Cancel' : 'New token'}
    </button>
  </div>
  <p class="muted small">
    Each token authenticates as a user and carries its own tool, write, and optional workspace scope.
  </p>

  {#each revealedTokens as revealed (revealed.key)}
    <div class="token-once" data-testid={revealed.kind === 'created' ? 'mcp-created-token' : 'mcp-rotated-token'}>
      <div class="to-head">
        <Icon name="key" size={13} />
        <strong>
          {revealed.kind === 'created' ? 'New' : 'Rotated'} token{revealed.info.label ? ` “${revealed.info.label}”` : ''} for {revealed.info.username} — shown once. Copy it now.
        </strong>
        <span class="grow"></span>
        <button class="btn small" onclick={() => void copy(revealed.secret, 'Token')}>Copy token</button>
        <button class="btn small" onclick={() => void copy(clientCommand(revealed.secret), 'Command')}>Copy command</button>
        <button class="btn small" onclick={() => (revealedTokens = revealedTokens.filter((x) => x.key !== revealed.key))}>Dismiss</button>
      </div>
      <code class="token">{revealed.secret}</code>
      <code class="token cmd">{clientCommand(revealed.secret)}</code>
    </div>
  {/each}

  {#if showCreate}
    <div class="create">
      <div class="frow">
        <!-- The Retry sits beside the select, not inside its label. -->
        <div class="field tok-field">
          <label for="mcp-token-owner">Owner</label>
          <select id="mcp-token-owner" class="input" bind:value={fOwner} aria-describedby={usersError ? 'mcp-token-owner-err' : undefined}>
            <option value="">Me ({auth.me?.username ?? 'self'})</option>
            {#each users as u (u.id)}
              <option value={u.id}>{u.username}</option>
            {/each}
          </select>
          {#if usersError}
            <div id="mcp-token-owner-err">
              <LoadState what="other users" variant="compact" error="Couldn’t load other users — the token can only be yours." empty onretry={() => void loadUsers()} />
            </div>
          {/if}
        </div>
        <div class="field tok-field">
          <label for="mcp-token-label">Label</label>
          <input dir="ltr" id="mcp-token-label" class="input" placeholder="ci-readonly" bind:value={fLabel} />
        </div>
        <div class="field tok-field">
          <label for="mcp-token-workspace">Workspace pin (optional)</label>
          <select id="mcp-token-workspace" class="input" bind:value={fWorkspace}>
            <option value="">Any workspace</option>
            {#each ws.workspaces as workspace (workspace.id)}
              <option value={workspace.id}>{workspace.name}</option>
            {/each}
          </select>
        </div>
      </div>
      <label class="chk">
        <input type="checkbox" bind:checked={fAllowWrites} />
        Allow tools that can change things — otherwise the token is read-only
      </label>
      <label class="chk">
        <input type="checkbox" bind:checked={fRestrictTools} />
        Restrict to specific tools — otherwise every enabled classic tool
      </label>
      {#if codeMode}
        <p class="muted small">REST operations require explicit selection and Any workspace. Each call needs approval.</p>
      {/if}
      {#if fRestrictTools}
        <ToolSelection scope="Token tools" count={selected.length} total={tokenTools.length} disabled={creating}
          change={all => fTools = new Set(all ? tokenTools : [])} />
        <div class="tool-pick">
          {#each tokenGroups as group (group.cat)}
            {@const names = group.tools.map(tool => bare(tool.name))}
            <div class="pick-grp">
              <div class="pick-head">
                <span class="grp-name">{group.cat}</span>
                <ToolSelection scope={group.cat} compact count={names.filter(name => fTools.has(name)).length}
                  total={names.length} disabled={creating} change={all => selectTokenTools(names, all)} />
              </div>
              {#each group.tools as tool (tool.name)}
                <label class="ptool">
                  <input
                    type="checkbox"
                    checked={fTools.has(bare(tool.name))}
                    onchange={() => toggleFormTool(tool.name)}
                  />
                  <span class="mono">{bare(tool.name)}</span>{#if tool.mutating}<span class="mut">can change things</span>{/if}
                </label>
              {/each}
            </div>
          {/each}
        </div>
      {/if}
      {#if incompatiblePin}
        {@const msg = 'Choose Any workspace or deselect REST operations to create this token.'}
        <p use:announceShown={msg}>{msg}</p>
      {/if}
      <div class="cactions">
        <button
          class="btn primary"
          data-testid="mcp-create-token"
          disabled={creating || emptySelection || incompatiblePin}
          title={emptySelection ? 'Pick at least one tool — a token restricted to none can call nothing' : undefined}
          onclick={() => void createToken()}
        >
          {creating ? 'Creating…' : 'Create token'}
        </button>
      </div>
    </div>
  {/if}

  <div class="tok-list" data-testid="mcp-tokens">
    {#if tokensError && !tokens.length}
      <LoadState what="MCP tokens" variant="compact" error={tokensError} empty onretry={() => void loadTokens()} />
    {:else if !tokens.length}
      <p class="muted small pad">{tokensLoaded ? 'No MCP tokens yet.' : 'Loading MCP tokens…'}</p>
    {:else}
      {#each tokens as tokenInfo (tokenInfo.id)}
        <div
          class="tok-row"
          data-testid="mcp-token-row"
          data-token-id={tokenInfo.id}
        >
          <div class="tok-main">
            <span class="tok-label">{tokenInfo.label || '(no label)'}</span>
            <span class="tok-prefix mono">{tokenInfo.token_prefix}…</span>
          </div>
          <span class="tok-user">{tokenInfo.username}</span>
          <span class="tok-scope muted">{scopeSummary(tokenInfo.scope)}</span>
          <span class="tok-seen muted">{rel(tokenInfo.last_seen_at)}</span>
          <button
            class="btn small"
            data-testid="mcp-token-rotate"
            onclick={() => void rotateToken(tokenInfo)}
          >Rotate</button>
          <button
            class="btn small danger"
            data-testid="mcp-token-revoke"
            onclick={() => void revokeToken(tokenInfo)}
          >Revoke</button>
        </div>
      {/each}
    {/if}
  </div>
</div>

<style>
  .tokens {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .tools-head {
    display: flex;
    align-items: center;
    gap: 12px;
    justify-content: space-between;
  }
  .sec {
    margin: 4px 0 0;
    font-size: var(--fs-s);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .create {
    display: flex;
    flex-direction: column;
    gap: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 12px;
  }
  .frow {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
  }
  .tok-field {
    flex: 1 1 160px;
    margin-block-end: 0;
  }
  .chk {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .tool-pick {
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-height: 220px;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px;
  }
  .pick-head { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .pick-grp {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .grp-name {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .ptool {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .mut {
    margin-inline-start: 8px;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    color: var(--warning);
    background: color-mix(in srgb, var(--warning) 16%, transparent);
    border-radius: var(--radius-s);
    padding: 0 4px;
  }
  .cactions {
    display: flex;
    justify-content: flex-end;
  }
  .token-once {
    border: 1px solid color-mix(in srgb, var(--warning) 45%, transparent);
    background: color-mix(in srgb, var(--warning) 10%, transparent);
    border-radius: var(--radius-m);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .to-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .grow {
    flex: 1 1 auto;
  }
  .token {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 8px 10px;
    word-break: break-all;
    color: var(--text);
  }
  .token.cmd {
    font-size: var(--fs-xs);
  }
  .tok-list {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .tok-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .tok-row:last-child {
    border-bottom: none;
  }
  .tok-main {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1 1 auto;
  }
  .tok-label {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .tok-prefix {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tok-user,
  .tok-scope,
  .tok-seen {
    font-size: var(--fs-s);
    flex: none;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  .pad {
    padding: 16px;
  }

  @media (max-width: 640px) {
    .tok-row {
      flex-wrap: wrap;
    }
    .tok-scope,
    .tok-seen {
      display: none;
    }
  }
</style>
