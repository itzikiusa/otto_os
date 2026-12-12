<script lang="ts">
  import { shortenHomePath } from '../../../lib/homePath';
  // T3-Code-style calm metadata footer strip under the composer card:
  // harness/provider token, live status dot, model, git branch, CWD, and
  // unsent terminal input banner when present.
  import { plural } from '../../../lib/plural';
  import {
    supportsEffortSelection,
    supportsInteractionMode,
    supportsModelSelection,
    type EffortLevel,
    type InteractionMode,
  } from '../../../lib/providerModels';
  import { activity } from '../../../lib/stores/activity.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { terminalTakesEffort } from '../../../lib/providerRegistry';
  import type { sessionState } from '../../../lib/status';
  import StatusDot from '../../../lib/components/StatusDot.svelte';
  import ProviderIcon from '../../../lib/components/ProviderIcon.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { accountCatalog } from '../../../lib/stores/providerAccounts.svelte';
  import ThreadModelBar from '../../../lib/components/ThreadModelBar.svelte';

  type SessionStateResult = ReturnType<typeof sessionState>;

  interface Props {
    sessionId: string;
    catalog: ReturnType<typeof accountCatalog>;
    agentName: string;
    provider?: string;
    st: SessionStateResult;
    cwd?: string;
    branch?: string | null;
    model?: string | null;
    pinnedModel?: string | null;
    effort?: EffortLevel | null;
    interactionMode?: InteractionMode;
    configBusy?: boolean;
    onmodelchange?: (model: string | null) => void;
    oneffortchange?: (effort: EffortLevel | null) => void;
    onmodechange?: (mode: InteractionMode) => void;
    termStatus?: string;
    termInput?: string;
    uploading?: number;
    /** Threads: a quiet meta row — branch + access mode only (the model chip
     *  sits in the box; status is in the page breadcrumb; the folder is in the
     *  project card). */
    variant?: 'default' | 'threads';
  }

  let {
    sessionId,
    catalog,
    agentName,
    provider = '',
    st,
    cwd = '',
    branch = null,
    model = null,
    pinnedModel = null,
    effort = null,
    interactionMode = 'full',
    configBusy = false,
    onmodelchange,
    oneffortchange,
    onmodechange,
    termStatus = '',
    termInput = '',
    uploading = 0,
    variant = 'default',
  }: Props = $props();
  const calm = $derived(variant === 'threads');

  let modelBar = $state<ReturnType<typeof ThreadModelBar> | null>(null);

  export function openModelPicker(): void {
    modelBar?.openModelPicker();
  }
  export function openEffortPicker(): void {
    modelBar?.openEffortPicker();
  }
  export function openModePicker(): void {
    modelBar?.openModePicker();
  }

  const hasInteractiveControls = $derived(
    Boolean(onmodelchange && oneffortchange && onmodechange) &&
      (supportsModelSelection(provider, auth.meta) ||
        terminalTakesEffort(provider, auth.meta, supportsEffortSelection(provider)) ||
        supportsInteractionMode(provider)),
  );

  const shortCwd = $derived(shortenHomePath(cwd));
  const pendingNudges = $derived(activity.tasks(sessionId).filter((t) => t.nudge_pending).length);
  const statusLabel = $derived(st.key === 'working' ? 'Working…' : st.label);
</script>

{#if termInput}
  <div
    class="term-input"
    data-term-input
    title="Typed in the terminal but not sent. Sending from here appends your text after it — the CLI submits both as one message."
  >
    <span class="dim">In terminal:</span> <span class="mono term-raw" dir="ltr">{termInput}</span>
  </div>
{/if}
<div class="status" class:calm data-status-line>
  {#if !calm}<span class="meta-harness">
    {#if provider}<ProviderIcon {provider} size={12} />{/if}
    <span class="harness-name">{agentName}</span>
    <StatusDot state={st} />
    <span>{statusLabel}</span>
  </span>{/if}
  {#if calm && branch}
    <span class="meta-token mono branch" dir="ltr" title="Git branch">
      <Icon name="branch" size={12} /> {branch}
    </span>
  {/if}
  {#if calm}<span class="calm-grow"></span>{/if}
  {#if hasInteractiveControls && onmodelchange && oneffortchange && onmodechange}
    <ThreadModelBar
      account={catalog}
      parts={calm ? ['mode'] : undefined}
      quiet={calm}
      bind:this={modelBar}
      {provider}
      {pinnedModel}
      effectiveModel={model}
      {effort}
      {interactionMode}
      disabled={configBusy}
      {onmodelchange}
      {oneffortchange}
      {onmodechange}
    />
  {:else if model && !calm}
    <span class="meta-token mono model" dir="ltr" title="Model">{model}</span>
  {/if}
  {#if branch && !calm}
    <span class="meta-token mono branch" dir="ltr" title="Git branch">
      <Icon name="branch" size={12} /> {branch}
    </span>
  {/if}
  {#if shortCwd && !calm}
    <span class="meta-token mono cwd" dir="ltr" title={cwd}>
      <Icon name="folder" size={12} /> {shortCwd}
    </span>
  {/if}
  {#if uploading > 0}<span class="dim">· uploading {plural(uploading, 'image')}…</span>{/if}
  {#if pendingNudges > 0}
    <span class="dim" title="Board tasks waiting for the agent to go idle">· {plural(pendingNudges, 'board task')} pending</span>
  {/if}
  {#if termStatus}<span class="term-status" title="The agent’s own status line">{termStatus}</span>{/if}
</div>

<style>
  .calm-grow {
    flex: 1;
  }
  .status,
  .term-input {
    width: 100%;
    box-sizing: border-box;
    max-width: var(--chat-measure, none);
    margin-inline: auto;
  }
  .status {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    padding: 4px 4px 0;
    min-width: 0;
    flex-wrap: wrap;
    row-gap: 4px;
  }
  .meta-harness {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--text);
  }
  .harness-name {
    font-weight: 500;
  }
  .meta-token {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 240px;
    unicode-bidi: isolate;
  }
  .branch {
    color: var(--accent-text);
    border-color: var(--accent-line);
    background: var(--accent-faint);
  }
  .term-status {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
    flex: 0 1 auto;
    max-width: 48%;
    margin-inline-start: auto;
  }
  .term-raw {
    unicode-bidi: isolate;
  }
  .term-input {
    margin-block-start: 6px;
    font-size: var(--fs-xs);
    padding: 4px 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    border: 1px dashed color-mix(in srgb, var(--warning) 50%, var(--border));
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  @container (max-width: 480px) {
    .cwd,
    .branch,
    .model {
      display: none;
    }
  }
</style>
