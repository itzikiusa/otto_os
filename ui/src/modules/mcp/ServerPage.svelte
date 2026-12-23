<script lang="ts">
  // One MCP server's page in Connections: how it runs and whether it works,
  // then everything that decides a call to it — its tools with what a call
  // leads to, its allowlist entries and the policies that can touch it. A
  // native server has no such sections: Otto never sees its calls.
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import type { McpServerDetail } from '../../lib/api/types';
  import AllowlistsTab from './AllowlistsTab.svelte';
  import McpPill from './McpPill.svelte';
  import PoliciesTab from './PoliciesTab.svelte';
  import { needsSignIn, NOT_GOVERNED_NOTE, RUNS_LABEL, serverRuns } from './runMode';
  import ToolsTab from './ToolsTab.svelte';

  interface Props {
    wsId: string;
    server: McpServerDetail;
    servers: McpServerDetail[];
    /** The action in flight, if any. */
    busy?: string;
    editable: boolean;
    /** Why it can't be edited, when it can't. */
    blocked: string;
    scope: string | null;
    /** Bumped when the tools or a rule changed here: the tool list reads again. */
    revision: number;
    menu: () => MenuItem[];
    ontoggle: () => void;
    ondiscover: () => void;
    onedit: () => void;
    onsignin: () => void;
    onrules: () => void;
    ondiscovered: () => void;
  }
  let { wsId, server: s, servers, busy, editable, blocked, scope, revision, menu, ontoggle, ondiscover, onedit, onsignin, onrules, ondiscovered }: Props = $props();

  const native = $derived(serverRuns(s) === 'native');
  const endpoint = $derived(s.transport === 'stdio' ? `${s.command} ${s.args.join(' ')}`.trim() : (s.url ?? ''));
  const switchTip = $derived(
    !editable ? blocked
      : native ? (s.enabled ? 'Written to .mcp.json for new sessions — click to stop' : 'Not written to .mcp.json — click to enable')
        : s.enabled ? 'Enabled — click to disable' : 'Disabled — click to enable',
  );
  // Read only once opened, and kept: closing one must not drop unsaved edits.
  let allowOpened = $state(false);
  let policiesOpened = $state(false);
</script>

<article class="server" data-testid="mcp-server-page" data-runs={serverRuns(s)}>
  <header>
    <div class="title">
      <h2>{s.name}</h2>
      {#if s.has_secret}<span class="secret" title="Has stored secret values"><Icon name="key" size={12} /><span class="sr-only">Has stored secret values</span></span>{/if}
      <Switch checked={s.enabled} disabled={busy === 'toggle' || !editable} onchange={ontoggle} label={`Enable ${s.name}`} title={switchTip} />
      <span class="grow"></span>
      {#if !native}
        <button type="button" class="btn small" disabled={!!busy || !editable} title={editable ? 'Fetch the tool list from this server' : blocked} onclick={ondiscover}>{busy === 'discover' ? 'Discovering…' : 'Discover'}</button>
      {/if}
      <button type="button" class="btn small" disabled={!!busy || !editable} title={editable ? `Edit ${s.name}` : blocked} onclick={onedit}>Edit</button>
      <button type="button" class="icon-btn" aria-label={`More actions for ${s.name}`} title={`More actions for ${s.name}`} aria-haspopup="menu" disabled={!!busy}
        onclick={(e) => ctxMenu.showAt(e.currentTarget, menu(), { align: 'end' })}><Icon name="more" size={14} /></button>
    </div>
    {#if s.description}<p dir="auto">{s.description}</p>{/if}
  </header>

  <dl class="facts">
    <dt>Runs</dt>
    <dd data-testid="mcp-server-runs-badge">
      {RUNS_LABEL[serverRuns(s)]}
      {#if native}<strong class="ungoverned">No policy or audit</strong><span class="why">{NOT_GOVERNED_NOTE}</span>{/if}
    </dd>
    {#if scope}<dt>Available in</dt><dd data-testid="mcp-server-scope">{scope}</dd>{/if}
    <dt>{s.transport === 'stdio' ? 'Command' : 'Address'}</dt>
    <dd class="mono" dir="ltr">{endpoint}</dd>
    <dt>Transport</dt>
    <dd>{s.transport}</dd>
    {#if !native}
      <dt>Health</dt>
      <dd>
        {#if needsSignIn(s)}
          <strong class="ungoverned">Needs sign-in</strong>
          <button type="button" class="btn small" data-testid="mcp-server-sign-in" disabled={!!busy || !editable} title={editable ? `Sign in to ${s.name}` : blocked} onclick={onsignin}>{busy === 'oauth' ? 'Signing in…' : 'Sign in'}</button>
        {:else}
          <McpPill kind="health" value={s.health_status} small />
          {#if s.health_latency_ms != null && s.health_status === 'healthy'}<span class="why">{s.health_latency_ms}ms</span>{/if}
          {#if s.health_error && s.health_status === 'unhealthy'}<span class="why" dir="auto">{s.health_error}</span>{/if}
        {/if}
      </dd>
      <dt>Injection risk</dt>
      <dd><McpPill kind="injection" value={s.injection_risk} small /></dd>
    {/if}
  </dl>

  {#if !native}
    <section aria-label="Tools of {s.name}" data-testid="mcp-server-tools">
      <h3>Tools <span class="why">{s.tools_count}</span></h3>
      <ToolsTab {wsId} {servers} selectedServerId={s.id} {revision} onSelect={() => {}} embedded {ondiscovered} />
    </section>
    <details data-testid="mcp-server-allowlist" ontoggle={(e) => { if (e.currentTarget.open) allowOpened = true; }}>
      <summary>Allowlist<span class="why">which of its tools agents here may see at all</span></summary>
      {#if allowOpened}<AllowlistsTab {wsId} {servers} server={s.id} onsaved={onrules} />{/if}
    </details>
    <details data-testid="mcp-server-policies" ontoggle={(e) => { if (e.currentTarget.open) policiesOpened = true; }}>
      <summary>Policies<span class="why">rules that can decide a call to it</span></summary>
      {#if policiesOpened}<PoliciesTab {wsId} {servers} server={s} onsaved={onrules} />{/if}
    </details>
  {/if}
</article>

<style>
  .server {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    padding: var(--sp-6) var(--sp-7);
    container-type: inline-size;
  }
  .title {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-4);
  }
  h2 {
    margin: 0;
    min-inline-size: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  h3,
  summary {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  header p {
    margin: var(--sp-2) 0 0;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .grow {
    flex: 1;
  }
  .secret {
    color: var(--text-dim);
  }
  .facts {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: var(--sp-3) var(--sp-6);
    margin: 0;
  }
  dt,
  .why {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .why {
    font-weight: 400;
  }
  dd {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2) var(--sp-4);
    margin: 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .ungoverned {
    font-weight: 600;
    color: var(--warning);
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  section,
  details {
    min-inline-size: 0;
    border-block-start: 1px solid var(--separator);
    padding-block-start: var(--sp-5);
  }
  summary {
    cursor: pointer;
    padding-block: var(--sp-2);
  }
  summary .why {
    margin-inline-start: var(--sp-4);
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  @container (max-width: 420px) {
    .facts {
      grid-template-columns: minmax(0, 1fr);
      gap: 0;
    }
    dd {
      margin-block-end: var(--sp-4);
    }
  }
  @media (pointer: coarse) {
    summary {
      min-block-size: 44px;
      align-content: center;
    }
  }
</style>
