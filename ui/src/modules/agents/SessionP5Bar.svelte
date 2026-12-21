<script lang="ts">
  // Calm per-session Pass 5 telemetry & quick-action bar (OT-05.13, OT-05.14,
  // OT-05.15, OT-05.18, OT-05.20, OT-05.21, OT-05.24).
  // Renders NOTHING when none of the active guardrails or pills apply.
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import {
    buildRedactedExitExcerpt,
    formatExcerptBundle,
    type ShellCwdStatus,
    type ShellIntegrationReport,
    type SilentShellPromptStatus,
  } from '../../lib/components/termShellTelemetry';
  import type { InputTrailEntry, StayAwakeSessionSnapshot } from './sessionOpsP5';

  let {
    sessionId,
    sessionName,
    cwdStatus = null,
    phoneEntry = null,
    stayAwake = null,
    shellHealth = null,
    silentPrompt = null,
    roleLabel = null,
    lastExit = null,
    onclearstayawake,
    onpreviewidlepolicy,
  }: {
    sessionId: string;
    sessionName: string;
    cwdStatus?: ShellCwdStatus | null;
    phoneEntry?: InputTrailEntry | null;
    stayAwake?: StayAwakeSessionSnapshot | null;
    shellHealth?: ShellIntegrationReport | null;
    silentPrompt?: SilentShellPromptStatus | null;
    roleLabel?: string | null;
    lastExit?: { command: string; exitCode: number; rawOutput: string; cwd: string } | null;
    onclearstayawake?: () => void;
    onpreviewidlepolicy?: () => void;
  } = $props();

  const showCwd = $derived(!!cwdStatus && cwdStatus.kind !== 'aligned');
  const showBrokenShell = $derived(shellHealth?.health === 'broken_integration');
  const showSilent = $derived(!!silentPrompt?.silent && !!silentPrompt.label);
  const showAwake = $derived(!!stayAwake?.badgeLabel);
  const showPhone = $derived(!!phoneEntry);
  const showRole = $derived(!!roleLabel);
  const showExcerpt = $derived(!!lastExit);

  const visible = $derived(
    showCwd || showBrokenShell || showSilent || showAwake || showPhone || showRole || showExcerpt,
  );

  function copyReturnToRoot(): void {
    if (!cwdStatus?.returnCommand) return;
    void copyWithToast(cwdStatus.returnCommand, 'Copied command to return to session root');
  }

  function copyRedactedExcerpt(): void {
    if (!lastExit) return;
    const bundle = buildRedactedExitExcerpt({
      sessionId,
      sessionName,
      command: lastExit.command,
      exitCode: lastExit.exitCode,
      cwd: lastExit.cwd,
      rawOutput: lastExit.rawOutput,
    });
    const note =
      bundle.redactionsCount > 0
        ? `Redacted excerpt copied (${bundle.redactionsCount} secret items masked)`
        : 'Redacted excerpt with exit code copied';
    void copyWithToast(formatExcerptBundle(bundle), note);
  }
</script>

{#if visible}
  <div class="session-p5-bar" role="region" aria-label="Session status details" data-testid="session-p5-bar">
    {#if showRole && roleLabel}
      <span class="p5-pill role" title="Repository role in named split arrangement" data-testid="p5-role-pill">
        <Icon name="tag" size={12} />
        <span>{roleLabel}</span>
      </span>
    {/if}

    {#if showCwd && cwdStatus}
      <button
        type="button"
        class="p5-pill"
        class:warn={cwdStatus.kind === 'diverged'}
        title={`${cwdStatus.label} (session root: ${cwdStatus.rootCwd}). Click to copy return command.`}
        onclick={copyReturnToRoot}
        data-testid="p5-cwd-divergence"
      >
        <Icon name="folder" size={12} />
        <span class="p5-truncate" dir="ltr">{cwdStatus.label}</span>
      </button>
    {/if}

    {#if showBrokenShell && shellHealth}
      <span
        class="p5-pill warn"
        title={`${shellHealth.detail} ${shellHealth.actionHint ?? ''}`}
        data-testid="p5-broken-shell"
      >
        <Icon name="warning" size={12} />
        <span>{shellHealth.label}</span>
      </span>
    {/if}

    {#if showSilent && silentPrompt?.label}
      <span
        class="p5-pill neutral"
        title={silentPrompt.lastSuccessIso ? `Last successful prompt at ${silentPrompt.lastSuccessIso}` : undefined}
        data-testid="p5-silent-prompt"
      >
        <Icon name="clock" size={12} />
        <span>{silentPrompt.label}</span>
      </span>
    {/if}

    {#if showPhone && phoneEntry}
      <span
        class="p5-pill info"
        title={`Input sent from ${phoneEntry.deviceLabel ?? 'Phone'}: ${phoneEntry.preview}`}
        data-testid="p5-phone-trail"
      >
        <Icon name="send" size={12} />
        <span class="p5-truncate">{phoneEntry.deviceLabel ?? 'Phone'}: {phoneEntry.preview || 'input'}</span>
      </span>
    {/if}

    {#if showAwake && stayAwake?.badgeLabel}
      <button
        type="button"
        class="p5-pill accent"
        title="Click to release stay-awake hold"
        onclick={onclearstayawake}
        data-testid="p5-stay-awake"
      >
        <Icon name="zap" size={12} />
        <span>{stayAwake.badgeLabel}</span>
      </button>
    {/if}

    <span class="p5-spacer"></span>

    {#if showExcerpt && lastExit}
      <button
        type="button"
        class="p5-action"
        title="Copy a secret-redacted terminal excerpt bundled with its exit code"
        onclick={copyRedactedExcerpt}
        data-testid="p5-copy-excerpt"
      >
        <Icon name="shield" size={12} />
        <span>Copy excerpt (exit {lastExit.exitCode})</span>
      </button>
    {/if}

    {#if onpreviewidlepolicy}
      <button
        type="button"
        class="p5-action"
        title="Preview how an idle suspension policy change affects open tabs"
        onclick={onpreviewidlepolicy}
        data-testid="p5-idle-policy-preview"
      >
        <Icon name="sliders" size={12} />
        <span>Idle policy</span>
      </button>
    {/if}
  </div>
{/if}

<style>
  .session-p5-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2);
    padding-block: 4px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface-2);
    font-size: var(--fs-xs);
    min-inline-size: 0;
  }
  .p5-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-inline-size: 240px;
    padding-block: 2px;
    padding-inline: 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    line-height: 1.5;
  }
  button.p5-pill {
    cursor: pointer;
  }
  button.p5-pill:hover {
    color: var(--text);
    border-color: var(--accent-line);
  }
  .p5-pill.warn {
    background: var(--warning-soft);
    color: var(--text);
    border-color: var(--warning);
  }
  .p5-pill.warn :global(svg) {
    color: var(--warning);
  }
  .p5-pill.info {
    background: var(--info-soft);
    color: var(--text);
    border-color: var(--info);
  }
  .p5-pill.info :global(svg) {
    color: var(--info);
  }
  .p5-pill.accent,
  .p5-pill.role {
    background: var(--accent-soft);
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .p5-truncate {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .p5-spacer {
    flex: 1 1 auto;
  }
  .p5-action {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 0;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .p5-action:hover {
    background: var(--hover);
    color: var(--text);
  }
</style>
