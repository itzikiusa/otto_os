<script lang="ts">
  // The governed tool tester under a server's tools: run one with JSON
  // arguments through the full invoke pipeline (optionally dry-run) and see
  // the decision + preview / content / pending-approval id.
  import { untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import type { McpInvokeResp, McpToolView } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { toastError } from '../../lib/toastError';
  import McpPill from './McpPill.svelte';
  import { mcpUiState } from './mcpUiState.svelte';

  interface Props {
    wsId: string;
    selectedServerId: string | null;
    tools: McpToolView[];
    /** On the server's own page: folded behind "Test a tool". */
    embedded: boolean;
    can: (operation: string, child?: string) => boolean;
    /** False while the tools are read again: the draft and a call on its way stay. */
    shown: boolean;
  }
  let { wsId, selectedServerId, tools, embedded, can, shown }: Props = $props();

  let testToolName = $state('');
  let argsText = $state('{}');
  let dryRun = $state(true);
  let running = $state(false);
  let result = $state<McpInvokeResp | null>(null);
  let argError = $state<string | null>(null);
  let testerOpen = $state(false);

  // Restore / persist tester draft & pending invocation across a visit to Requests.
  $effect(() => {
    const w = wsId;
    const sid = selectedServerId;
    if (!w || !sid) return;
    const saved = untrack(() => mcpUiState.getTesterDraft(w, sid));
    untrack(() => {
      if (saved) {
        testToolName = saved.toolName;
        argsText = saved.argsText;
        dryRun = saved.dryRun;
        testerOpen = saved.testerOpen;
        result = saved.result;
      } else {
        testToolName = '';
        argsText = '{}';
        dryRun = true;
        result = null;
      }
      argError = null;
    });
  });

  $effect(() => {
    const w = wsId;
    const sid = selectedServerId;
    if (!w || !sid) return;
    mcpUiState.setTesterDraft(w, sid, {
      toolName: testToolName,
      argsText,
      dryRun,
      testerOpen,
      result,
    });
  });

  function clearTestResult(): void {
    result = null;
    argError = null;
  }

  // Default the tester to the first tool whenever the tool set changes.
  $effect(() => {
    if (tools.length && !tools.some((t) => t.name === testToolName)) {
      clearTestResult();
      testToolName = tools[0].name;
    }
  });

  function pretty(v: unknown): string {
    try {
      return JSON.stringify(v, null, 2);
    } catch {
      return String(v);
    }
  }

  async function run(): Promise<void> {
    const id = selectedServerId;
    if (!id || !testToolName || !can('invoke', testToolName)) return;
    const workspace = wsId, tool = testToolName, input = argsText, preview = dryRun;
    const current = () => workspace === wsId && id === selectedServerId
      && tool === testToolName && input === argsText && preview === dryRun;
    let args: unknown = {};
    argError = null;
    if (argsText.trim()) {
      const res = safeJsonParseResult<unknown>(argsText);
      if (!res.ok) {
        argError = `Arguments must be valid JSON: ${loadErrorText(res.error)}`;
        return;
      }
      args = res.value;
    }
    running = true;
    result = null;
    try {
      const response = await mcpCpApi.cpInvoke(id, testToolName, {
        arguments: args,
        dry_run: dryRun,
        workspace_id: wsId,
      });
      if (current()) result = response;
    } catch (e) {
      if (current()) toastError('Couldn’t invoke the tool', e);
    } finally {
      running = false;
    }
  }

  function pickTestTool(e: MouseEvent): void {
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      tools.map((t) => ({
        label: t.name,
        checked: t.name === testToolName,
        action: () => { testToolName = t.name; clearTestResult(); },
      })),
      { filter: tools.length > 8, filterPlaceholder: 'Find a tool…', wide: true },
    );
  }
</script>

{#if shown}
  {#if embedded}
    <button
      class="tester-disclose"
      type="button"
      aria-expanded={testerOpen}
      onclick={() => (testerOpen = !testerOpen)}
    >
      <Icon name={testerOpen ? 'chevronDown' : 'chevronRight'} size={13} /> Test a tool
    </button>
  {/if}

  {#if !embedded || testerOpen}
    <div class="tester" class:embedded>
    <div class="tester-head">
      <Icon name="play" size={13} />
      <span class="th">Tool tester</span>
      <span class="muted small">Runs through the governance pipeline (allowlist → policy → approval → execute).</span>
    </div>
    <div class="tester-body">
      <div class="tcontrols">
        <div class="picker">
          <span>Tool</span>
          <button type="button" class="btn small pick mono" aria-haspopup="menu" aria-label="Tool to test: {testToolName}" title={testToolName} onclick={pickTestTool}>
            <span class="pick-text">{testToolName || 'Choose a tool…'}</span> <Icon name="chevronDown" size={12} />
          </button>
        </div>
        <label class="check">
          <input type="checkbox" bind:checked={dryRun} onchange={clearTestResult} />
          <span>Dry run (preview only)</span>
        </label>
        <span class="grow"></span>
        <button class="btn primary small" onclick={() => void run()} disabled={running || !testToolName || !can('invoke', testToolName)} title={testToolName && !can('invoke', testToolName) ? 'You need Invoke access on this server' : undefined}>
          {running ? 'Running…' : 'Run'}
        </button>
      </div>
      <label class="field">
        <span>Arguments (JSON)</span>
        <textarea dir="ltr" bind:value={argsText} oninput={clearTestResult} class="mono grow" style:--min-rows={6} spellcheck="false"></textarea>
      </label>
      {#if argError}<p class="warn">{argError}</p>{/if}

      {#if result}
        <div class="result">
          <div class="rhead">
            <McpPill kind="decision" value={result.decision} />
            {#if result.dry_run}<Badge tone="info" label="Dry run" />{/if}
            {#if result.is_error}<Badge tone="bad" label="Tool error" />{/if}
            {#if result.reason}<span class="reason">{result.reason}</span>{/if}
          </div>
          {#if result.decision === 'pending_approval'}
            <div class="pending">
              <p>
                <Icon name="clock" size={12} /> Pending approval — review it under <strong>Requests</strong>, then return here and click <strong>Run</strong> to execute with these saved arguments.
                {#if result.approval_id}<br />Approval id: <code class="code">{result.approval_id}</code>{/if}
              </p>
              <button class="btn small" type="button" onclick={() => router.go('mcp/requests')}>Review in Requests</button>
            </div>
          {:else if result.preview !== undefined && result.preview !== null}
            <pre class="json">{pretty(result.preview)}</pre>
          {:else if result.content !== undefined && result.content !== null}
            <pre class="json">{pretty(result.content)}</pre>
          {:else}
            <p class="muted small">No content returned.</p>
          {/if}
        </div>
      {/if}
    </div>
    </div>
  {/if}
{/if}

<style>
  .grow {
    flex: 1;
  }
  .picker {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .pick {
    max-width: min(420px, 100%);
  }
  .pick-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tester {
    margin: 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .tester.embedded {
    margin: 0 10px 10px;
  }
  .tester-disclose {
    align-self: flex-start;
    display: flex;
    align-items: center;
    gap: 4px;
    margin: 8px 10px;
    padding: 4px 0;
    border: none;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .tester-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--border);
    color: var(--text-dim);
  }
  .tester-head .th {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .tester-body {
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .tcontrols {
    display: flex;
    align-items: center;
    gap: 14px;
    flex-wrap: wrap;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field > span {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  textarea {
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 8px;
    font-size: var(--fs-m);
    width: 100%;
    resize: vertical;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .result {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    padding: 10px;
  }
  .rhead {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    margin-bottom: 8px;
  }
  .reason {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .json {
    margin: 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 320px;
    overflow: auto;
    color: var(--text);
  }
  .pending {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--warning);
  }
  .warn {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .muted {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-xs);
  }
</style>
