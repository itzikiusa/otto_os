<script lang="ts">
  // Register a governed MCP server. Two transports:
  //   stdio — Otto spawns `command args` (with env + secret env) as the daemon.
  //           This runs an ARBITRARY local command and requires the owner.
  //   http  — Otto POSTs JSON-RPC to `url` with headers (+ secret headers).
  // Secret env/header values are write-only: they go to the macOS Keychain and
  // are never returned — responses only carry their key names + has_secret.
  import { untrack } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toastError } from '../../lib/toastError';
  import { announce } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { mcpApi } from '../../lib/api/mcpConfig';
  import { NOT_GOVERNED_NOTE, type McpRunMode } from './runMode';
  import { toasts } from '../../lib/toast.svelte';
  import type {
    CreateMcpControlServerReq,
    McpInjectionRisk,
    McpServerDetail,
    McpToolAccess,
    McpTransport,
    UpdateMcpControlServerReq,
  } from '../../lib/api/types';
  import { MCP_SERVER_TEMPLATES, type McpServerTemplate } from './templates';
  import AvailableIn from './AvailableIn.svelte';
  import { secretPatch } from './secretPatch';
  import { scopeBody, scopeConfirm, scopeMode as inferScopeMode, scopeOf, widens, type Scope, type ScopeMode } from './serverScope';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';

  interface Props {
    wsId: string;
    server?: McpServerDetail | null;
    onclose: () => void;
    onsaved: () => void;
  }
  let { wsId, server = null, onclose, onsaved }: Props = $props();
  const isEdit = $derived(!!server);
  const initial = untrack(() => server);
  const formatKv = (rec: Record<string, string> | undefined): string =>
    Object.entries(rec ?? {}).map(([k, v]) => `${k}=${v}`).join('\n');
  const initialScope: Scope = initial ? scopeOf(initial) : { all: false, shared: [] };

  let name = $state(initial?.name ?? '');
  // Governed: Otto's gateway runs it. Native: the agent CLI launches it from
  // `.mcp.json` (stdio only, nothing governed) through `/mcp-servers`.
  let runs = $state<McpRunMode>('governed');
  let transport = $state<McpTransport>((initial?.transport as McpTransport) ?? 'stdio');
  let description = $state(initial?.description ?? '');
  // stdio
  let command = $state(initial?.command ?? '');
  let argsText = $state((initial?.args ?? []).join('\n'));
  let envText = $state(formatKv(initial?.env));
  let secretEnvText = $state('');
  let secretEnvDirty = $state(false);
  // http
  let url = $state(initial?.url ?? '');
  let headersText = $state(formatKv(initial?.headers));
  let secretHeadersText = $state('');
  let secretHeadersDirty = $state(false);
  // Stored secret keys the person marked for removal (edit only). Untouched
  // stored keys are kept by the daemon; typed keys add or rotate (EC-01).
  let removedEnv = $state<string[]>([]);
  let removedHeaders = $state<string[]>([]);
  const toggle = (list: string[], k: string): string[] => (list.includes(k) ? list.filter((x) => x !== k) : [...list, k]);
  // governance
  let injectionRisk = $state<McpInjectionRisk>((initial?.injection_risk as McpInjectionRisk) ?? 'medium');
  let defaultToolAccess = $state<McpToolAccess>((initial?.default_tool_access as McpToolAccess) ?? 'allow');
  let enabled = $state(initial?.enabled ?? false);
  let advancedOpen = $state(false);
  let scope = $state<Scope>(initialScope);
  let scopeMode = $state<ScopeMode>(inferScopeMode(initialScope));
  // A direct server is never shared; "Selected" needs a pick.
  const shareable = $derived(runs === 'governed');
  const scopeIncomplete = $derived(shareable && scopeMode === 'selected' && scope.shared.length === 0);
  const wsName = (id: string) => ws.workspaceById.get(id)?.name ?? id;

  let saving = $state(false);

  // ── Templates (static starters, e.g. Blender) ──────────────────────────────
  let templateId = $state('');
  const template = $derived(MCP_SERVER_TEMPLATES.find((t) => t.id === templateId) ?? null);

  /** Pre-fill the form from a template; the user still reviews + saves. */
  function applyTemplate(t: McpServerTemplate | null): void {
    if (!t) return;
    name = t.name;
    transport = t.transport;
    description = t.description;
    command = t.command ?? '';
    argsText = (t.args ?? []).join('\n');
    envText = Object.entries(t.env ?? {}).map(([k, v]) => `${k}=${v}`).join('\n');
    url = t.url ?? '';
    injectionRisk = t.injection_risk;
    defaultToolAccess = t.default_tool_access;
    enabled = false; // templates never start enabled
  }

  /** One value per non-empty line. */
  function parseLines(text: string): string[] {
    return text
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean);
  }

  /** `KEY=value` per non-empty line → a record (value may be empty). */
  function parseKv(text: string): Record<string, string> {
    const out: Record<string, string> = {};
    for (const line of text.split('\n')) {
      const t = line.trim();
      if (!t) continue;
      const eq = t.indexOf('=');
      if (eq < 0) out[t] = '';
      else out[t.slice(0, eq).trim()] = t.slice(eq + 1).trim();
    }
    return out;
  }

  /** Inline validation, next to each field (never a toast). */
  let nameError = $state<string | null>(null);
  let commandError = $state<string | null>(null);
  let urlError = $state<string | null>(null);
  let envError = $state<string | null>(null);

  /** The server's save-time env rule (`otto_mcp::service::env_key_error`):
   *  sessions pass env through an `sh` env file, so a key must be a shell
   *  variable name or the server never reaches an agent session. */
  const SHELL_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;
  function badEnvKey(...maps: Record<string, string>[]): string | null {
    for (const m of maps) for (const k of Object.keys(m)) if (!SHELL_NAME.test(k)) return k;
    return null;
  }

  async function saveNative(): Promise<void> {
    const secret_env = Object.fromEntries(Object.entries(parseKv(secretEnvText)).filter(([, v]) => v !== ''));
    saving = true;
    try {
      const body = { name: name.trim(), command: command.trim(), args: parseLines(argsText), env: parseKv(envText), secret_env, enabled };
      await mcpApi.create(wsId, body);
      toasts.success('Native MCP server added', name.trim());
      onsaved();
      onclose();
    } catch (e) {
      toastError('Couldn’t add server', e);
    } finally {
      saving = false;
    }
  }

  async function save(): Promise<void> {
    if (!auth.isRoot) return;
    if (runs === 'native') transport = 'stdio'; // a template may have picked http
    nameError = name.trim() ? null : 'Give the server a name.';
    commandError = transport === 'stdio' && !command.trim() ? 'A stdio server needs a command.' : null;
    urlError = transport !== 'stdio' && !url.trim() ? 'A remote server needs a URL.' : null;
    const bad = transport === 'stdio' ? badEnvKey(parseKv(envText), parseKv(secretEnvText)) : null;
    envError =
      bad == null
        ? null
        : `“${bad}” can’t be an env key. Use letters, digits and _, not starting with a digit.`;
    const invalid = nameError ?? commandError ?? urlError ?? envError;
    if (invalid) {
      // Spoken once at the edge; the inline lines are plain text tied to
      // their fields (an inserted role="alert" is silent in VoiceOver).
      announce(invalid, { assertive: true });
      return;
    }
    const baseScope: Scope = server ? scopeOf(server) : { all: false, shared: [] };
    if (shareable && widens(baseScope, scope)) {
      const c = scopeConfirm(name.trim(), scope, wsName);
      if (!(await confirmer.ask(c.message, { title: c.title, confirmLabel: c.confirmLabel }))) return;
    }
    if (!isEdit && runs === 'native') return saveNative();
    if (isEdit && server) {
      const patch: UpdateMcpControlServerReq = {};
      const nextName = name.trim();
      const nextDesc = description.trim() || null;
      if (nextName !== server.name) patch.name = nextName;
      if (nextDesc !== (server.description ?? null)) patch.description = nextDesc;
      if (injectionRisk !== server.injection_risk) patch.injection_risk = injectionRisk;
      if (defaultToolAccess !== server.default_tool_access) patch.default_tool_access = defaultToolAccess;
      if (enabled !== server.enabled) patch.enabled = enabled;
      if (transport === 'stdio') {
        const nextCmd = command.trim();
        const nextArgs = parseLines(argsText);
        const nextEnv = parseKv(envText);
        if (nextCmd !== server.command) patch.command = nextCmd;
        if (JSON.stringify(nextArgs) !== JSON.stringify(server.args)) patch.args = nextArgs;
        if (JSON.stringify(nextEnv) !== JSON.stringify(server.env)) patch.env = nextEnv;
        const sp = secretPatch(secretEnvDirty ? parseKv(secretEnvText) : {}, server.secret_env_keys, removedEnv);
        if (sp.set) patch.secret_env = sp.set;
        if (sp.remove) patch.remove_secret_env = sp.remove;
      } else {
        const nextUrl = url.trim();
        const nextHeaders = parseKv(headersText);
        if (nextUrl !== (server.url ?? '')) patch.url = nextUrl;
        if (JSON.stringify(nextHeaders) !== JSON.stringify(server.headers)) patch.headers = nextHeaders;
        const sp = secretPatch(secretHeadersDirty ? parseKv(secretHeadersText) : {}, server.secret_header_keys, removedHeaders);
        if (sp.set) patch.secret_headers = sp.set;
        if (sp.remove) patch.remove_secret_headers = sp.remove;
      }
      if (scope.all !== baseScope.all || JSON.stringify(scope.shared) !== JSON.stringify(baseScope.shared)) {
        Object.assign(patch, scopeBody(scope));
      }
      if (Object.keys(patch).length === 0) {
        onclose();
        return;
      }
      saving = true;
      try {
        await mcpCpApi.cpUpdate(server.id, patch);
        toasts.success('MCP server updated', nextName);
        onsaved();
        onclose();
      } catch (e) {
        toastError('Couldn’t update server', e);
      } finally {
        saving = false;
      }
      return;
    }
    const body: CreateMcpControlServerReq = {
      name: name.trim(),
      transport,
      description: description.trim() || null,
      injection_risk: injectionRisk,
      default_tool_access: defaultToolAccess,
      enabled,
      ...scopeBody(scope),
    };
    if (transport === 'stdio') {
      body.command = command.trim();
      body.args = parseLines(argsText);
      body.env = parseKv(envText);
      body.secret_env = parseKv(secretEnvText);
    } else {
      body.url = url.trim();
      body.headers = parseKv(headersText);
      body.secret_headers = parseKv(secretHeadersText);
    }
    saving = true;
    try {
      await mcpCpApi.cpCreate(wsId, body);
      toasts.success('MCP server added', name.trim());
      onsaved();
      onclose();
    } catch (e) {
      toastError('Couldn’t add server', e);
    } finally {
      saving = false;
    }
  }
</script>

<Modal title={isEdit ? `Edit ${server?.name ?? 'MCP server'}` : 'Add MCP server'} width={560} {onclose}>
  <div class="form">
    {#if !isEdit}
    <label class="field">
      <span>Start from a template <em>(optional)</em></span>
      <select
        class="template-pick"
        bind:value={templateId}
        onchange={() => applyTemplate(template)}
        aria-label="Server template"
      >
        <option value="">— blank —</option>
        {#each MCP_SERVER_TEMPLATES as t (t.id)}
          <option value={t.id}>{t.name} · {t.transport}</option>
        {/each}
      </select>
    </label>
    {#if template?.notes}
      <p class="tpl-notes">
        {template.notes}
        {#if template.link}
          <a href={template.link} target="_blank" rel="noopener noreferrer">Addon &amp; docs ↗</a>
        {/if}
      </p>
    {/if}
    {/if}

    <label class="field">
      <span>Name</span>
      <input dir="auto" bind:value={name} placeholder="github" aria-invalid={nameError != null} aria-describedby={nameError ? 'mcp-server-name-err' : undefined} oninput={() => (nameError = null)} />
      {#if nameError}<span id="mcp-server-name-err" class="field-error">{nameError}</span>{/if}
    </label>

    {#if !isEdit}
    <label class="field">
      <span>Runs</span>
      <select bind:value={runs} data-testid="mcp-server-runs" onchange={() => { if (runs === 'native') transport = 'stdio'; }}>
        <option value="governed">Through Otto: its gateway runs it (policies, approvals, audit)</option>
        <option value="native">Direct: the agent CLI launches it from .mcp.json</option>
      </select>
      {#if runs === 'native'}<span class="env-note">{NOT_GOVERNED_NOTE}</span>{/if}
    </label>

    {#if runs === 'governed'}
    <label class="field">
      <span>Transport</span>
      <select bind:value={transport} disabled={isEdit} title={isEdit ? 'The transport can’t be changed after the server is added — add a new server for another transport.' : undefined}>
        <option value="stdio">stdio (spawn a local command)</option>
        <option value="http">http (Streamable HTTP / JSON-RPC)</option>
        <option value="sse">sse (older HTTP + event stream servers)</option>
      </select>
      {#if isEdit}<span class="env-note">Fixed after the server is added. To switch transport, add a new server.</span>{/if}
    </label>
    {/if}
    {/if}

    {#if transport === 'stdio'}
      <p class="warn">
        <Icon name="warning" size={12} /> A stdio server runs an arbitrary command <strong>{runs === 'native' ? 'in every agent session' : 'as the Otto daemon'}</strong>. Registering
        one requires the owner and is audited.
      </p>
      <label class="field">
        <span>Command</span>
        <input dir="ltr" bind:value={command} placeholder="npx" class="mono" aria-invalid={commandError != null} aria-describedby={commandError ? 'mcp-server-command-err' : undefined} oninput={() => (commandError = null)} />
        {#if commandError}<span id="mcp-server-command-err" class="field-error">{commandError}</span>{/if}
      </label>
      <label class="field">
        <span>Arguments <em>(one per line)</em></span>
        <textarea dir="ltr" bind:value={argsText} class="mono grow" style:--min-rows={4} placeholder={'-y\n@modelcontextprotocol/server-github'}></textarea>
      </label>
      <label class="field">
        <span>Env <em>(KEY=value, one per line)</em></span>
        <textarea dir="ltr" bind:value={envText} class="mono grow" style:--min-rows={4} placeholder="LOG_LEVEL=info" aria-invalid={envError != null} aria-describedby={envError ? 'mcp-server-env-err' : undefined} oninput={() => (envError = null)}></textarea>
        <span class="env-note">
          The server does not inherit Otto’s environment — only PATH, HOME, the locale, temp dir, proxy
          (HTTPS_PROXY, NO_PROXY…), CA bundle (NODE_EXTRA_CA_CERTS, SSL_CERT_FILE…), DOCKER_HOST and XDG_*
          variables. Set anything else it needs here.
        </span>
      </label>
      <label class="field">
        <span>Secret env <em>(KEY=value — stored in Keychain, never shown again)</em></span>
        <textarea dir="ltr" bind:value={secretEnvText} class="mono grow" style:--min-rows={3} placeholder={isEdit && server?.secret_env_keys.length ? 'KEY=value — adds or rotates only that key' : 'GITHUB_TOKEN=ghp_…'} aria-invalid={envError != null} aria-describedby={envError ? 'mcp-server-env-err' : undefined} oninput={() => { envError = null; secretEnvDirty = true; }}></textarea>
        {#if envError}<span id="mcp-server-env-err" class="field-error">{envError}</span>{/if}
      </label>
      {#if isEdit && server?.secret_env_keys.length}
        {@render storedKeys(server.secret_env_keys, removedEnv, (k) => (removedEnv = toggle(removedEnv, k)))}
      {/if}
    {:else}
      <label class="field">
        <span>URL</span>
        <input dir="ltr" bind:value={url} placeholder="https://mcp.example.com/rpc" class="mono" aria-invalid={urlError != null} aria-describedby={urlError ? 'mcp-server-url-err' : undefined} oninput={() => (urlError = null)} />
        {#if urlError}<span id="mcp-server-url-err" class="field-error">{urlError}</span>{/if}
      </label>
      <label class="field">
        <span>Headers <em>(Name=value, one per line)</em></span>
        <textarea dir="ltr" bind:value={headersText} class="mono grow" style:--min-rows={3} placeholder="X-Client=otto"></textarea>
      </label>
      <label class="field">
        <span>Secret headers <em>(stored in Keychain, never shown again)</em></span>
        <textarea dir="ltr" bind:value={secretHeadersText} class="mono grow" style:--min-rows={3} placeholder={isEdit && server?.secret_header_keys.length ? 'Name=value — adds or rotates only that header' : 'Authorization=Bearer …'} oninput={() => (secretHeadersDirty = true)}></textarea>
      </label>
      {#if isEdit && server?.secret_header_keys.length}
        {@render storedKeys(server.secret_header_keys, removedHeaders, (k) => (removedHeaders = toggle(removedHeaders, k)))}
      {/if}
    {/if}

    {#if runs === 'governed'}
    <label class="field">
      <span>Description</span>
      <input dir="auto" bind:value={description} placeholder="What this server provides (optional)" />
    </label>

    <button
      type="button"
      class="disclose"
      aria-expanded={advancedOpen}
      onclick={() => (advancedOpen = !advancedOpen)}
    >
      <span>Advanced</span>
      <Icon name={advancedOpen ? 'chevronDown' : 'chevronRight'} size={12} />
    </button>
    {#if advancedOpen}
      <div class="row2">
        <label class="field">
          <span title="How likely this server is to return text that tries to steer an agent. Policies can match on it (min_injection_risk).">Injection risk <em>(used by policies)</em></span>
          <select bind:value={injectionRisk}>
            <option value="low">Low</option>
            <option value="medium">Medium</option>
            <option value="high">High</option>
          </select>
        </label>
        <label class="field">
          <span title="For tools with no allowlist entry">Default tool access <em>(no allowlist entry)</em></span>
          <select bind:value={defaultToolAccess}>
            <option value="allow">Allow</option>
            <option value="deny">Deny</option>
          </select>
        </label>
      </div>
    {/if}
    {/if}

    <AvailableIn home={wsId} bind:scope bind:mode={scopeMode} native={!shareable} />

    <label class="check">
      <input type="checkbox" bind:checked={enabled} />
      <span>{runs === 'native' ? 'Enable now (written to .mcp.json for new sessions)' : 'Enable now (governed by the control plane)'}</span>
    </label>
  </div>

  {#snippet footer()}
    <button class="btn" onclick={onclose} disabled={saving}>Cancel</button>
    <button class="btn primary" onclick={save} disabled={saving || scopeIncomplete} title={scopeIncomplete ? 'Pick at least one workspace' : undefined}>
      {saving ? (isEdit ? 'Saving…' : 'Adding…') : (isEdit ? 'Save changes' : 'Add server')}
    </button>
  {/snippet}
</Modal>

{#snippet storedKeys(keys: string[], removed: string[], onToggle: (k: string) => void)}
  <div class="stored-keys" data-testid="mcp-stored-secret-keys">
    <span class="stored-label">Stored (kept unless removed):</span>
    {#each keys as k (k)}
      <button
        type="button"
        class="stored-key mono"
        class:removed={removed.includes(k)}
        aria-pressed={removed.includes(k)}
        title={removed.includes(k) ? `Keep ${k}` : `Remove ${k} on save`}
        onclick={() => onToggle(k)}
      >{k} · {removed.includes(k) ? 'removed — undo' : 'stored'}</button>
    {/each}
  </div>
{/snippet}

<style>
  .stored-keys {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .stored-key {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text);
    cursor: pointer;
  }
  .stored-key.removed {
    color: var(--danger);
    text-decoration: line-through;
    border-color: var(--danger);
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .field {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field > span {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .field em {
    font-style: normal;
    opacity: 0.7;
  }
  .field > .env-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .row2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .disclose {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 0;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
    font-weight: 600;
    cursor: pointer;
  }
  input,
  select,
  textarea {
    width: 100%;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-size: var(--fs-m);
  }
  /* WebKit drops a native select's padding: only `height` lines it up. */
  select {
    height: 32px;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .check input {
    width: auto;
  }
  .tpl-notes {
    margin: -4px 0 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
    background: var(--accent-faint);
    border: 1px solid var(--accent-soft-strong);
    border-radius: var(--radius-s);
    padding: 8px 10px;
  }
  .tpl-notes a {
    color: var(--accent-text);
    margin-inline-start: 4px;
  }
  .warn {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--warning);
    background: color-mix(in srgb, var(--warning) 12%, transparent);
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    border-radius: var(--radius-s);
    padding: 8px 10px;
  }
  .field-error {
    font-size: var(--fs-xs);
    color: var(--danger);
  }
</style>
