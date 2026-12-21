<script lang="ts">
  // Non-blocking editor safety banners for:
  // - OT-16.17: Outside-project symlink destination disclosure before enabling editing
  // - OT-16.15: Mixed indentation introduced by a pasted fragment (normalize pasted lines only)
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { ide, type IdeOpenTab } from '../ideStore.svelte';
  import {
    matchesUnchangedPastedRecord,
    normalizeMatchingPastedIndentation,
  } from './ideFormattingAndText';
  import { ideEditingInsights } from './ideEditingInsightsState.svelte';

  let { tab }: { tab: IdeOpenTab } = $props();

  const symlink = $derived(tab.symlinkDisclosure?.escapesProject ? tab.symlinkDisclosure : null);
  const pasteRecord = $derived(
    matchesUnchangedPastedRecord(ideEditingInsights.pastedMixedIndent, tab.path, tab.content ?? '')
      ? ideEditingInsights.pastedMixedIndent
      : null,
  );
  const pasteMixed = $derived(pasteRecord?.analysis ?? null);

  function onNormalizePasted(): void {
    if (!pasteRecord || tab.readOnly) return;
    const current = ide.getBuffer(tab.path);
    const res = normalizeMatchingPastedIndentation({
      record: pasteRecord,
      tabPath: tab.path,
      currentDocumentText: current,
      cancelled: false,
    });
    if (res.normalized) {
      ide.updateBuffer(tab.path, res.text);
      toasts.success(`Normalized indentation on ${plural(res.linesAdjusted, 'pasted line')}`);
    }
    ideEditingInsights.dismissPastedMixedIndent();
  }

  function onDismissPasted(): void {
    ideEditingInsights.dismissPastedMixedIndent();
  }

  function onAllowSymlinkEdit(): void {
    void ide.resolveSymlinkDisclosure(tab.path, 'allow_edit');
  }

  function onKeepSymlinkReadOnly(): void {
    void ide.resolveSymlinkDisclosure(tab.path, 'keep_read_only');
  }
</script>

<div role="status">
{#if symlink}
  <div class="sb-banner warn" data-testid="ide-symlink-disclosure-banner">
    <div class="sb-body">
      <Icon name="warning" size={14} />
      <span class="sb-text">
        Symlink points outside project: <code class="sb-mono" dir="ltr">{symlink.resolvedTargetPath}</code>
        {#if symlink.readOnly && !symlink.allowedByUser}
          (opened read-only)
        {:else if symlink.allowedByUser}
          (editing enabled)
        {/if}
      </span>
    </div>
    <div class="sb-actions">
      {#if !symlink.allowedByUser}
        <button
          type="button"
          class="btn small ghost"
          onclick={onKeepSymlinkReadOnly}
          data-testid="ide-symlink-keep-ro"
        >
          Keep Read-Only
        </button>
        <button
          type="button"
          class="btn small"
          disabled={symlink.baseReadOnly || tab.truncated || tab.binary}
          onclick={onAllowSymlinkEdit}
          data-testid="ide-symlink-allow-edit"
        >
          Enable Editing
        </button>
      {:else}
        <button
          type="button"
          class="btn small ghost"
          onclick={onKeepSymlinkReadOnly}
          data-testid="ide-symlink-relock"
        >
          Lock Read-Only
        </button>
      {/if}
    </div>
  </div>
{/if}

{#if pasteMixed && !tab.readOnly}
  <div class="sb-banner info" data-testid="ide-paste-mixed-indent-banner">
    <div class="sb-body">
      <Icon name="info" size={14} />
      <span class="sb-text">
        {pasteMixed.summary}
        (lines {pasteMixed.affectedLines.slice(0, 4).map((l) => l.lineNumber).join(', ')}{pasteMixed.affectedLines.length > 4 ? '…' : ''})
      </span>
    </div>
    <div class="sb-actions">
      <button
        type="button"
        class="btn small"
        onclick={onNormalizePasted}
        data-testid="ide-paste-normalize-btn"
      >
        Normalize pasted lines
      </button>
      <button
        type="button"
        class="btn small ghost"
        onclick={onDismissPasted}
        data-testid="ide-paste-dismiss-btn"
      >
        Dismiss
      </button>
    </div>
  </div>
{/if}
</div>

<style>
  .sb-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border-block-end: 1px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .sb-banner.warn {
    background: var(--warning-soft);
  }
  .sb-banner.info {
    background: var(--info-soft);
  }
  .sb-body {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .sb-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sb-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .sb-actions {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-shrink: 0;
  }
</style>
