<script lang="ts">
  // The Access tab (#/mcp/access): what agents can do with Otto's own tools.
  // Categories of the chosen profile | one line per tool | the picked tool and
  // the settings that hold for every tool. This component owns the state they
  // share (the catalog, the rules, the workspace's session attachment); the
  // parts draw it. An outage is ONE notice line with one Retry.
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { DetailOpen } from '../../lib/components/side/detailOpen.svelte';
  import { router } from '../../lib/router.svelte';
  import { tick, untrack } from 'svelte';
  import { profileAllows } from '../../lib/mcpProfiles';
  import { mcpProfiles } from '../../lib/stores/mcp-profiles.svelte';
  import { toastError } from '../../lib/toastError';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { mcpCpExtraApi, type McpGatewayToolRow } from './cp-api';
  import CodeApiAccess from './CodeApiAccess.svelte';
  import ToolCatalog from './ToolCatalog.svelte';
  import { byCategory } from './toolCatalog';
  import AutoApprovePanel from './AutoApprovePanel.svelte';
  import AutoApproveForm from './AutoApproveForm.svelte';
  import RuleEditor from './RuleEditor.svelte';
  import ToolDetail from './ToolDetail.svelte';
  import EveryTool from './EveryTool.svelte';
  import { slackAccounts } from './slackAsMe';
  import { slackBotTool } from '../../lib/mcpApprovals';
  import { bareName, toolEffect, toolTitle } from './toolEffect';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { attachView } from './sessionAttach';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import type {
    McpAutoApproveList,
    McpAutoApproveRule,
    McpOttoServerStatus,
    McpOttoToolInfo,
    McpSessionAttach,
    SlackMeTeam,
    UpdateMcpSessionAttachReq,
  } from '../../lib/api/types';

  interface Props {
    wsId: string | null;
    refreshKey?: number;
    onaudit?: (tool: string, rule: string, name: string) => void;
  }

  let { wsId, refreshKey = 0, onaudit }: Props = $props();
  let catalog = $state<ToolCatalog>();
  let nativeTools = $state<CodeApiAccess>();
  let restTools = $state<CodeApiAccess>();
  /** The Code Mode operations dialog. */
  let operations = $state<'native' | 'rest' | null>(null);
  /** The pane says what the tool does (its ⋯). */
  let about = $state(false);

  /** Show the one control of a tool found by its task. */
  async function revealTool(name: string): Promise<void> {
    const native = status?.code_native?.some(t => t.name === name);
    if (native || status?.code_apis?.some(t => t.name === name)) {
      operations = native ? 'native' : 'rest';
      await tick();
      await (native ? nativeTools : restTools)?.reveal(name);
      return;
    }
    // A tool the profile leaves out still has its switch.
    if (!tools.some(t => t.name === name)) profileId = EVERY;
    select(name);
    await catalog?.search(name);
  }

  let rules = $state.raw<McpAutoApproveRule[]>([]);

  let status = $state.raw<McpOttoServerStatus | null>(null);
  let loading = $state(false);
  let saving = $state(false);
  let loadError = $state<string | null>(null);
  let attach = $state.raw<McpSessionAttach | null>(null);
  let attachBusy = $state(false);
  let attachGeneration = 0;
  let attachError = $state<string | null>(null);
  const attachState = $derived(attachView(wsId, attach, attachError));
  // A global save refreshes status only. Follow it immediately for inheriting
  // workspaces and retain the effective value reported by older daemons.
  const sessionMode = $derived(attach?.code_mode_override === null
    ? status?.code_mode_default : attach?.code_mode);
  const workspaceMode = $derived(attach?.code_mode_override == null
    ? 'inherit' : attach.code_mode_override ? 'code' : 'classic');
  let gatewayTools = $state.raw<McpGatewayToolRow[]>([]);
  let gatewayLoading = $state(false);
  let gatewayError = $state<string | null>(null);
  /** Bumped when the catalog switches change rules — the rules panel reloads. */
  let rulesRevision = $state(0);

  const isMcpAdmin = $derived(auth.can('mcp', 'admin'));

  // ── What the list shows ────────────────────────────────────────────────────
  /** "Every tool", whatever the profiles hold. */
  const EVERY = '*';
  $effect(() => {
    void refreshKey;
    untrack(() => void mcpProfiles.load(refreshKey > 0));
  });
  /** null = the default profile, which new sessions start with. */
  let profileId = $state<string | null>(null);
  const profile = $derived(
    profileId === EVERY ? null
      : (mcpProfiles.profiles.find((p) => p.id === profileId) ?? mcpProfiles.profiles.find((p) => p.is_default) ?? null),
  );
  const profileLabel = $derived(profile ? (profile.is_default ? `${profile.name} (default)` : profile.name) : 'Every tool');
  const tools = $derived.by(() => {
    const all = status?.tools ?? [];
    return profile ? all.filter((t) => profileAllows(mcpProfiles.groups, profile, t.name)) : all;
  });
  const categories = $derived(byCategory(tools));
  let category = $state('');
  let searching = $state(false);
  const shownCategory = $derived(!searching && categories.some((g) => g.cat === category) ? category : '');
  const countOn = (list: readonly McpOttoToolInfo[]): number => list.filter((t) => t.enabled).length;
  /** Phone: the list is the page once the person goes back to it. */
  let phoneOpen = $state(true);

  function pickCategory(cat: string): void {
    category = cat;
    catalog?.clear();
    phoneOpen = true;
  }
  function profileMenu(e: MouseEvent): void {
    const pick = (id: string | null) => () => { profileId = id; };
    const items: MenuItem[] = [
      ...mcpProfiles.profiles.map((p) => ({ label: p.is_default ? `${p.name} (default)` : p.name, checked: profile?.id === p.id, action: pick(p.id) })),
      { label: 'Every tool', checked: !profile, action: pick(EVERY) },
      { separator: true },
      { label: 'Manage profiles…', icon: 'edit', action: () => router.go('mcp/profiles') },
    ];
    ctxMenu.showAt(e.currentTarget as Element, items, { align: 'start' });
  }

  // ── The pane beside it ─────────────────────────────────────────────────────
  const pane = new DetailOpen('otto.pane.mcp.tool.open');
  let selectedName = $state<string | null>(null);
  // Opens on a tool, never on an empty pane.
  const selected = $derived(
    status?.tools.find((t) => t.name === selectedName)
      ?? (shownCategory ? categories.find((g) => g.cat === shownCategory)?.tools[0] : tools[0]) ?? null,
  );
  function select(name: string): void {
    selectedName = name;
    pane.set(true);
  }

  // The person's connected Slack accounts: what "as you" means for a Slack
  // tool, and whether a rule covers all of them. Read only when that matters.
  let accounts = $state.raw<SlackMeTeam[] | null>(null);
  let accountsError = $state<string | null>(null);
  const needAccounts = $derived(
    (!!selected && slackBotTool(selected.name)) || !!status?.tools.some((t) => t.auto_approved_by?.some((r) => r.slack_as_me?.mine)),
  );
  async function loadAccounts(): Promise<void> {
    accountsError = null;
    try {
      accounts = await slackAccounts();
    } catch (e) {
      accountsError = loadErrorText(e);
    }
  }
  $effect(() => {
    if (needAccounts) void loadAccounts();
  });
  const effectOf = (t: McpOttoToolInfo) => toolEffect(t, { approvalsOn, outside: !!status?.enabled, accounts });

  // ── Rules ──────────────────────────────────────────────────────────────────
  let rulesOpen = $state(false);
  let editingId = $state<string | null>(null);
  const editing = $derived(rules.find((r) => r.id === editingId) ?? null);
  let addFor = $state.raw<{ tool: string; catalog: McpAutoApproveList['categories'] } | null>(null);
  async function addRule(tool: string): Promise<void> {
    try {
      addFor = { tool, catalog: (await mcpCpExtraApi.autoApproveRules()).categories };
    } catch (e) {
      toastError('Couldn’t load the auto-approve catalog', e);
    }
  }
  // Global `mcp_require_approval_dangerous` — when off, nothing asks at all.
  const approvalsOn = $derived(status?.require_approval_dangerous ?? true);
  const outage = $derived(loadError && !status);
  let catalogRequest = 0;

  async function load(): Promise<void> {
    const request = ++catalogRequest;
    loading = true;
    loadError = null;
    try {
      const next = await mcpCpApi.cpOttoServer();
      if (request !== catalogRequest) return;
      status = next;
    } catch (e) {
      if (request !== catalogRequest) return;
      status = null;
      loadError = loadErrorText(e);
    } finally {
      if (request === catalogRequest) loading = false;
    }
  }

  /** Resolves false when the save failed. The checkboxes here are one-way
   *  (`checked={…}`), so a failed save must put the clicked box back itself —
   *  otherwise it keeps showing a state the daemon never stored. */
  async function patch(body: Parameters<typeof mcpCpApi.cpUpdateOttoServer>[0]): Promise<boolean> {
    const request = ++catalogRequest;
    loading = false;
    saving = true;
    try {
      const next = await mcpCpApi.cpUpdateOttoServer(body);
      if (request === catalogRequest) status = { ...next, token: null };
      return true;
    } catch (e) {
      toastError('Couldn’t update the setting', e);
      return false;
    } finally {
      saving = false;
    }
  }

  async function afterRuleChange(): Promise<void> {
    rulesRevision++;
    await load();
  }

  /** One Retry for an outage: the catalog, the attach switch, the gateway
   *  tools and the rules panel reload together. */
  function retryAll(): void {
    rulesRevision++;
    void load();
    if (wsId) {
      void loadAttach(wsId);
      void loadGatewayTools(wsId);
    }
  }

  async function toggleEnabled(input: HTMLInputElement): Promise<void> {
    if (!(await patch({ enabled: !(status?.enabled ?? false) }))) input.checked = status?.enabled ?? false;
  }

  async function toggleDefault(input: HTMLInputElement): Promise<void> {
    if (!(await patch({ code_mode_default: input.checked }))) {
      input.checked = !!status?.code_mode_default;
    }
  }

  async function loadAttach(id: string): Promise<void> {
    const generation = ++attachGeneration;
    attach = null;
    attachError = null;
    try {
      const next = await mcpCpExtraApi.sessionAttach(id);
      if (wsId === id && generation === attachGeneration) attach = next;
    } catch (e) {
      if (wsId === id && generation === attachGeneration) attachError = loadErrorText(e);
    }
  }

  async function updateAttach(change: UpdateMcpSessionAttachReq, input: HTMLInputElement | HTMLSelectElement): Promise<void> {
    const id = wsId;
    if (!id || !attach || attachBusy) return;
    const reported = attach;
    const generation = ++attachGeneration;
    attachBusy = true;
    attachError = null;
    try {
      const next = await mcpCpExtraApi.setSessionAttach(id, change);
      if (wsId !== id || generation !== attachGeneration) return;
      attach = next;
      toasts.success(
        change.enabled !== undefined ? (next.attached ? 'Attached to sessions' : 'Detached from sessions')
          : (next.code_mode ? 'Code Mode enabled' : 'Classic tools enabled'),
        'Applies to sessions started from now on.',
      );
    } catch (e) {
      if (wsId !== id || generation !== attachGeneration) return;
      if ('checked' in input) input.checked = change.enabled !== undefined ? reported.attached : !!reported.code_mode;
      else input.value = workspaceMode;
      toastError('Couldn’t update session tools', e);
    } finally {
      if (wsId === id && generation === attachGeneration) attachBusy = false;
    }
  }

  let gatewaySeq = 0;
  let quietReads = 0;
  async function loadGatewayTools(id: string): Promise<void> {
    const seq = typeof gatewaySeq === 'undefined' ? 0 : ++gatewaySeq;
    const ok = () => wsId === id && (typeof gatewaySeq === 'undefined' || seq === gatewaySeq);
    gatewayLoading = true;
    gatewayError = null;
    try {
      const result = await mcpCpExtraApi.gatewayTools(id);
      if (ok()) gatewayTools = result.tools;
    } catch (e) {
      if (ok()) { gatewayTools = []; gatewayError = loadErrorText(e); }
    } finally {
      if (ok()) gatewayLoading = false;
    }
  }

  /** The settings, the attach switch or the gateway's tools changed elsewhere:
   *  the switches follow without a loading state. A save in progress here wins
   *  (its answer is newer), and a failed read keeps what is shown. */
  async function refreshQuietly(): Promise<void> {
    const id = wsId, read = ++quietReads;
    const request = catalogRequest, attachSeen = attachGeneration, gatewaySeen = gatewaySeq;
    const [s, a, g] = await Promise.allSettled([
      mcpCpApi.cpOttoServer(),
      id ? mcpCpExtraApi.sessionAttach(id) : Promise.reject(new Error('no workspace')),
      id ? mcpCpExtraApi.gatewayTools(id) : Promise.reject(new Error('no workspace')),
    ]);
    if (read !== quietReads) return; // a newer one is on its way or already here
    if (s.status === 'fulfilled' && request === catalogRequest && !saving && !loading) {
      status = s.value;
      loadError = null;
    }
    if (wsId !== id) return;
    if (a.status === 'fulfilled' && attachSeen === attachGeneration && !attachBusy) {
      attach = a.value;
      attachError = null;
    }
    if (g.status === 'fulfilled' && gatewaySeen === gatewaySeq && !gatewayLoading) {
      gatewayTools = g.value.tools;
      gatewayError = null;
    }
  }
  useResourceSync({ kinds: ['mcp_otto_server', 'mcp_auto_approve', 'mcp_server'], workspaceId: () => wsId, refetch: refreshQuietly, ignoreOwn: true });

  $effect(() => {
    void refreshKey;
    void load();
  });

  $effect(() => {
    void refreshKey;
    const id = wsId;
    attachGeneration++; gatewaySeq++;
    attachBusy = false;
    attach = null;
    attachError = null;
    gatewayTools = [];
    gatewayError = null;
    gatewayLoading = false;
    if (id) {
      void loadAttach(id);
      void loadGatewayTools(id);
    }
  });

</script>

{#if outage}
  <!-- One outage, one line: the catalog, the attach switch, the gateway tools
       and the rules all come from the same daemon. -->
  <div class="outage" data-testid="mcp-outage">
    <LoadState what="the MCP control plane" variant="compact" error={loadError} empty onretry={retryAll} />
    <a href="#/mcp/connections/clients">Troubleshoot a client’s connection</a>
  </div>
{:else}
  <ListDetail module="mcp" pane="categories" name="Categories" title={shownCategory || 'All tools'} defaultWidth={220}
    open={phoneOpen} onback={() => (phoneOpen = false)} testid="mcp-access">
    {#snippet list()}
      <ListPane>
        {#snippet views()}
          <button type="button" class="btn profile" data-testid="mcp-profile-menu" aria-haspopup="menu" title="Profile: {profileLabel}" onclick={profileMenu}>
            <span>{profileLabel}</span><Icon name="chevronDown" size={12} />
          </button>
        {/snippet}
        <div class="cats">
        <SideRow title="All tools" selected={!shownCategory} testid="mcp-cat-all" menu={() => catalog?.categoryMenu('') ?? []} onclick={() => pickCategory('')}>
          {#snippet trailing()}{countOn(tools)} of {tools.length}{/snippet}
        </SideRow>
        {#each categories as g (g.cat)}
          <SideRow title={g.cat} selected={shownCategory === g.cat} testid="mcp-cat-{g.cat}" menu={() => catalog?.categoryMenu(g.cat) ?? []} onclick={() => pickCategory(g.cat)}>
            {#snippet trailing()}{countOn(g.tools)} of {g.tools.length}{/snippet}
          </SideRow>
        {/each}
        </div>
      </ListPane>
    {/snippet}

    <div class="otto" data-mcp-scroll>
      {#if loading && !status}
        <LoadState what="Otto’s tools" loading empty rows={3} />
      {:else if status}
        <ToolCatalog bind:this={catalog} {status} {tools} category={shownCategory} bind:searching selected={pane.open ? (selected?.name ?? null) : null}
          {effectOf} onselect={select} reveal={(name) => void revealTool(name)} {patch} reload={afterRuleChange} disabled={saving || !isMcpAdmin} {approvalsOn}>
          {#snippet toolbar()}
            <button type="button" class="btn small" data-testid="mcp-access-rules" aria-expanded={rulesOpen} onclick={() => (rulesOpen = !rulesOpen)}>Rules</button>
            {#if !pane.open}
              <button type="button" class="icon-btn" aria-label="Show tool details and settings for every tool" title="Show tool details and settings for every tool" data-testid="mcp-tool-pane" onclick={() => pane.set(true)}><Icon name="sliders" size={14} /></button>
            {/if}
          {/snippet}
          {#snippet panel()}
            <!-- Mounted while closed: it reads the rules the cards name. -->
            <div hidden={!rulesOpen}>
              <AutoApprovePanel {isMcpAdmin} {onaudit} onrules={(list) => (rules = list)}
                revision={rulesRevision + refreshKey} onchange={() => void load()} />
            </div>
          {/snippet}
        </ToolCatalog>
      {/if}
    </div>

    {#snippet detail()}
      <DetailPane control={pane} module="mcp" pane="tool" range={{ default: 280, min: 260, max: 480 }} title={selected ? toolTitle(selected.name) : 'Every tool'} testid="mcp-tool-pane-body"
        menu={selected ? () => [
          { label: 'What it does', checked: about, action: () => (about = !about) },
          ...(onaudit ? [{ label: 'Show its calls', icon: 'clock' as const, action: () => onaudit!(selected!.name, '', '') }] : []),
        ] : undefined}>
        <div class="pane">
          {#if selected}
            <ToolDetail tool={selected} effect={effectOf(selected)} {rules} {approvalsOn} disabled={saving || !isMcpAdmin} {accounts} {accountsError}
              onaccounts={() => void loadAccounts()} reload={afterRuleChange} onedit={(id) => (editingId = id)} onadd={() => void addRule(selected!.name)} {about} />
          {/if}
          <EveryTool {wsId} {status} {isMcpAdmin} {saving} {attach} {attachState} {attachError} {attachBusy} {sessionMode} {workspaceMode}
            {gatewayTools} {gatewayLoading} {gatewayError} {toggleEnabled} {toggleDefault} {updateAttach} {loadAttach} {loadGatewayTools}
            onoperations={(which) => (operations = which)} />
        </div>
      </DetailPane>
    {/snippet}
  </ListDetail>
{/if}

{#if operations && status}
  <Modal title={operations === 'native' ? 'Session tools in Code Mode' : 'REST API in Code Mode'} width={720} onclose={() => (operations = null)}>
    {#if operations === 'native'}
      <CodeApiAccess bind:this={nativeTools} native operations={status.code_native ?? []} disabled={saving || !isMcpAdmin} save={code_native => patch({ code_native })} />
    {:else}
      <CodeApiAccess bind:this={restTools} operations={status.code_apis ?? []} disabled={saving || !isMcpAdmin} save={code_apis => patch({ code_apis })} />
    {/if}
  </Modal>
{/if}
{#if editing}
  {@const rule = editing}
  {#key rule.id}
    <RuleEditor {rule} {isMcpAdmin} onclose={() => (editingId = null)} onsaved={afterRuleChange}
      onaudit={onaudit ? () => { editingId = null; onaudit!(rule.target_kind === 'tool' ? `otto.${rule.target}` : '', rule.id, rule.name); } : undefined} />
  {/key}
{/if}
{#if addFor}
  <AutoApproveForm catalog={addFor.catalog} preset={{ kind: 'tool', target: bareName(addFor.tool) }} onclose={() => (addFor = null)} onsaved={afterRuleChange} />
{/if}

<style>
  .outage {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-4);
    padding: var(--sp-6) var(--sp-7);
  }
  .otto {
    flex: 1;
    min-inline-size: 0;
    min-block-size: 0;
    overflow-y: auto;
  }
  .profile {
    inline-size: 100%;
    justify-content: space-between;
    min-inline-size: 0;
  }
  .profile span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* The count is what a category is read for: it stays, and the ⋯ joins it
     under the pointer or the keyboard (touch: on the open category). */
  .cats :global(.side-row.has-acts .side-row-trailing) {
    display: inline-flex;
  }
  @media (hover: hover) {
    .cats :global(.side-row.selected:not(:hover, :has(:focus-visible)) > .side-row-acts) {
      max-inline-size: 0;
      overflow: hidden;
      opacity: 0;
      margin-inline-end: 0;
    }
  }
  .pane {
    display: flex;
    flex-direction: column;
    gap: var(--sp-7);
    padding: var(--sp-4) var(--sp-6) var(--sp-6);
  }
</style>
