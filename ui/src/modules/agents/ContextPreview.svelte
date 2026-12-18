<script lang="ts">
  import { formatBytes } from '../../lib/metric-format';
  import { plural } from '../../lib/plural';
  import Badge from '../../lib/components/Badge.svelte';
  import { sentenceCase } from '../../lib/labels';
  // Dry-run preview of what a session spawn would materialize for a workspace
  // + provider — the exact skill files, soul, generated AGENTS.md / CLAUDE.md
  // content and runtime hooks — WITHOUT spawning a session or touching disk.
  //
  // Crucially it labels each artifact advisory vs enforced:
  //   • advisory — instruction files / skills: guidance the model MAY ignore.
  //   • enforced — hooks / settings the runtime imposes regardless.
  // See docs/contracts/api.md (POST /workspaces/{id}/context/preview).
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { onDestroy } from 'svelte';
  import { contextApi } from '../../lib/api/context';
  import type {
    ContextPreviewProvider,
    ContextPreviewReq,
  } from '../../lib/api/types';

  interface Props {
    /** Workspace to preview. */
    wsId: string;
    /** Provider to preview (claude / codex). Others materialize nothing. */
    provider: string;
    /** Optional overrides so a not-yet-saved selection can be previewed. */
    overrides?: Omit<ContextPreviewReq, 'provider'>;
  }
  let { wsId, provider, overrides = {} }: Props = $props();

  let result: ContextPreviewProvider | null = $state.raw(null);
  let loading = $state(false);
  let previewError = $state<string | null>(null);
  const requestKey = $derived(JSON.stringify([wsId, provider, overrides]));
  let generation = 0;
  onDestroy(() => { generation++; });
  // Which artifact's full content is expanded (path), if any.
  let openFile: string | null = $state(null);

  async function run(): Promise<void> {
    if (!wsId || loading) return;
    const key = requestKey; const request = ++generation; const selectedProvider = provider;
    loading = true;
    previewError = null;
    try {
      const resp = await contextApi.preview(wsId, { provider: selectedProvider, ...overrides });
      if (request !== generation || requestKey !== key) return;
      result = resp.providers.find((p) => p.provider === selectedProvider) ?? resp.providers[0] ?? null;
      openFile = null;
    } catch (e) {
      if (request === generation && requestKey === key) previewError = loadErrorText(e);
    } finally {
      if (request === generation && requestKey === key) loading = false;
    }
  }

  $effect(() => {
    void requestKey;
    generation++;
    result = null; loading = false; previewError = null; openFile = null;
  });

  // Last path segment, for a compact file label (the absolute path is in title).
  function leaf(path: string): string {
    const parts = path.split('/');
    return parts[parts.length - 1] || path;
  }

  const kindLabels: Record<string, string> = {
    instructions: 'Instructions',
    skill: 'Skill',
    skill_asset: 'Skill asset',
    hooks: 'Hooks',
    manifest: 'Manifest',
  };

  function toggleFile(path: string): void {
    openFile = openFile === path ? null : path;
  }
</script>

<div class="preview">
  <div class="head">
    <button class="btn" disabled={loading} onclick={run}>
      {loading ? 'Previewing…' : result ? 'Refresh preview' : 'Preview context'}
    </button>
    <span class="hint">
      Exactly what a <code>{provider}</code> spawn would write here — no session is started.
    </span>
  </div>

  {#if previewError}
    <LoadState what="the context preview" variant="compact" error={previewError} empty onretry={() => void run()} />
  {:else if result}
    {#if result.skipped}
      <div class="skipped dim">
        <code>{provider}</code> materializes no context (plain shells and custom providers
        get nothing injected).
      </div>
    {:else}
      <!-- Advisory vs enforced legend -->
      <div class="legend">
        <Badge label="Advisory" />
        <span class="legend-text">instructions &amp; skills — guidance the model may ignore</span>
        <Badge tone="accent" label="Enforced" />
        <span class="legend-text">hooks &amp; settings — imposed by the runtime</span>
      </div>

      <!-- Selected skills + soul -->
      <div class="summary">
        <div class="summary-row">
          <span class="summary-lbl">Soul</span>
          {#if result.soul}
            <Badge><span class="mono">{result.soul}</span></Badge>
          {:else}
            <span class="dim">none</span>
          {/if}
          <Badge label="Advisory" title="The model reads the soul but may ignore it" />
        </div>
        <div class="summary-row">
          <span class="summary-lbl">Skills</span>
          {#if result.skills.length === 0}
            <span class="dim">none</span>
          {:else}
            <span class="chips">
              {#each result.skills as s (s.name)}
                <Badge title={s.description}><span class="mono">{s.name}</span><span class="ver">v{s.version}</span></Badge>
              {/each}
            </span>
          {/if}
          <Badge label="Advisory" />
        </div>
      </div>

      <!-- Files the spawn would write -->
      <div class="files-head">
        <span class="files-title">{plural(result.files.length, 'file')}</span>
      </div>
      <ul class="files">
        {#each result.files as f (f.path)}
          <li class="file" class:enforced={f.enforcement === 'enforced'}>
            <button
              class="file-head"
              type="button"
              onclick={() => toggleFile(f.path)}
              aria-expanded={openFile === f.path}
            >
              <span class="file-kind kind-{f.kind}">{kindLabels[f.kind] ?? f.kind}</span>
              <span class="file-name mono" title={f.path}>{leaf(f.path)}</span>
              <Badge tone={f.enforcement === 'enforced' ? 'accent' : 'neutral'} label={sentenceCase(f.enforcement)} />
              <span class="file-size dim">{formatBytes(f.size)}</span>
              <span class="chevron" class:open={openFile === f.path}><Icon name="chevronRight" noflip size={12} /></span>
            </button>
            {#if openFile === f.path}
              <div class="code-wrap">
                <button type="button" class="icon-btn copy-overlay reveal-on-hover" aria-label="Copy {leaf(f.path)}" title="Copy content" onclick={() => void copyWithToast(f.first_lines, leaf(f.path))}><Icon name="copy" size={12} /></button>
                <pre class="file-body mono">{f.first_lines}{f.truncated ? '\n…' : ''}</pre>
              </div>
            {/if}
          </li>
        {/each}
      </ul>

      <!-- Generated instruction file (full) -->
      {#if result.instructions_file_name}
        <details class="generated">
          <summary>
            Generated {result.instructions_file_name}
            <Badge label="Advisory" />
          </summary>
          <div class="code-wrap">
            <button type="button" class="icon-btn copy-overlay reveal-on-hover" aria-label="Copy generated instructions" title="Copy generated instructions" onclick={() => void copyWithToast(result?.generated_instructions ?? '', 'instructions')}><Icon name="copy" size={12} /></button>
            <pre class="mono">{result.generated_instructions}</pre>
          </div>
        </details>
      {/if}

      <!-- Generated hooks / settings (full) -->
      {#if result.generated_hooks}
        <details class="generated">
          <summary>
            Generated hooks / settings
            <Badge tone="accent" label="Enforced" />
          </summary>
          <div class="code-wrap">
            <button type="button" class="icon-btn copy-overlay reveal-on-hover" aria-label="Copy generated hooks" title="Copy generated hooks" onclick={() => void copyWithToast(result?.generated_hooks ?? '', 'hooks')}><Icon name="copy" size={12} /></button>
            <pre class="mono">{result.generated_hooks}</pre>
          </div>
        </details>
      {/if}
    {/if}
  {/if}
</div>

<style>
  .preview {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .skipped {
    font-size: var(--fs-s);
    padding: 8px 10px;
    border: 1px dashed var(--border);
    border-radius: var(--radius-s);
  }

  /* Advisory / enforced badge + legend */
  .legend {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    font-size: var(--fs-xs);
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .legend-text {
    color: var(--text-dim);
    margin-inline-end: 8px;
  }
  .summary {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .summary-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    font-size: var(--fs-s);
  }
  .summary-lbl {
    font-weight: 600;
    min-width: 48px;
  }
  .chips {
    display: flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .ver {
    margin-inline-start: 4px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }

  .files-head {
    margin-top: 2px;
  }
  .files-title {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .files {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .file {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    overflow: hidden;
  }
  .file.enforced {
    border-color: color-mix(in srgb, var(--accent) 35%, var(--border));
  }
  .file-head {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 6px 8px;
    background: none;
    border: none;
    cursor: pointer;
    text-align: start;
    font: inherit;
  }
  .file-head:hover {
    background: color-mix(in srgb, var(--surface) 50%, var(--surface-2));
  }
  .file-kind {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    flex-shrink: 0;
    min-width: 78px;
  }
  .file-name {
    font-size: var(--fs-xs);
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .file-size {
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .chevron {
    display: inline-flex;
    color: var(--text-dim);
    transition: transform var(--dur-fast) ease-out;
    flex-shrink: 0;
  }
  .chevron.open {
    transform: rotate(90deg);
  }
  .code-wrap {
    position: relative;
  }
  .copy-overlay {
    position: absolute;
    top: 6px;
    inset-inline-end: 6px;
    z-index: 2;
    width: 22px;
    height: 22px;
    background: var(--surface);
    border: 1px solid var(--border);
  }
  .file-body {
    margin: 0;
    padding: 8px 10px;
    border-top: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 240px;
    overflow: auto;
  }

  .generated summary {
    cursor: pointer;
    font-size: var(--fs-s);
    font-weight: 600;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 0;
  }
  .generated pre {
    margin: 6px 0 0;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
    line-height: 1.5;
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 320px;
    overflow: auto;
  }
</style>
