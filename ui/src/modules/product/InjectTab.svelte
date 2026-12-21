<script lang="ts">
  import PathField from '../../lib/components/PathField.svelte';
  import { toastError } from '../../lib/toastError';
  // Inject tab — build/preview the inject bundle for the selected story, copy
  // markdown to clipboard, and open an agent session seeded with the bundle.
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import { api } from '../../lib/api/client';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { renderMarkdown } from '../../lib/md';
  import { toasts } from '../../lib/toast.svelte';
  import type { InjectBundle, ProductAttachment } from './types';
  import { agentProviders, defaultAgentProvider } from '../../lib/providers';
  import { copyText } from '../../lib/clipboard';
  import DeliveryIntelPanel from './intelligence/DeliveryIntelPanel.svelte';
  import { extractLinkedSourceRefs, selectMockupRevisionPair } from './intelligence/deliveryIntel';
  import type {
    AttachmentSnapshot,
    ReplacedAttachmentsReport,
  } from './intelligence/types';

  // The rewrite/tests/inject run spawns an agent CLI session via the live
  // registry, so the provider must be a real registered agent (built-in or
  // custom like grok) — openai/gemini were never valid here.
  const PROVIDERS = $derived(agentProviders());

  let bundle = $state<InjectBundle | null>(null);
  let loading = $state(false);
  let copying = $state(false);
  let launching = $state(false);
  let provider = $state<string>(defaultAgentProvider());
  let cwd = $state('');

  // Collapsible state per section index.
  let collapsed = $state<Record<number, boolean>>({});

  const story = $derived(product.detail?.story ?? null);
  let rawAttachments = $state.raw<ProductAttachment[]>([]);
  let storyAttachments = $state.raw<AttachmentSnapshot[]>([]);
  let baselineFullMd = $state('');
  let revisedFullMd = $state('');
  let serverReplacedAttachments = $state<ReplacedAttachmentsReport | null>(null);

  const localDraftMd = $derived(revisedFullMd || product.detail?.source?.body_md || '');
  const baselineMd = $derived(baselineFullMd);
  const latestAnalysisAt = $derived(
    product.analyses[0]?.finished_at ?? product.analyses[0]?.created_at ?? null,
  );
  const analyzedAttachments = $derived(
    latestAnalysisAt
      ? storyAttachments.filter((a) => !a.updated_at || a.updated_at <= latestAnalysisAt)
      : [],
  );

  // OT-32.13: compare real before/after snapshots of the SAME mockup (in-place
  // revision_history from mockup_assist/content saves, or same-family versioned
  // rows) — never pair two unrelated images.
  const mockupRevisionPair = $derived(selectMockupRevisionPair(rawAttachments));
  const baseMockup = $derived(mockupRevisionPair?.base ?? null);
  const latestMockup = $derived(mockupRevisionPair?.latest ?? null);

  const sourceRefs = $derived.by(() => {
    if (!story) return [];
    const primary = {
      kind: story.source_kind,
      reference: story.source_key,
      accessible: localDraftMd.trim().length > 0,
      checked: true,
      error_reason: localDraftMd.trim().length === 0 ? 'Story body has not been synced yet' : undefined,
    };
    const linked = extractLinkedSourceRefs(localDraftMd, story.source_key);
    return [primary, ...linked];
  });

  // Reset & hydrate full version bodies, retained attachment drift, and mockups on story change.
  let injectLoadSeq = 0;
  $effect(() => {
    const sid = product.selectedId;
    const seq = ++injectLoadSeq;
    const owns = product.captureSelection();
    const current = () => seq === injectLoadSeq && owns() && product.selectedId === sid;
    bundle = null;
    collapsed = {};
    cwd = story?.cwd ?? '';
    rawAttachments = [];
    storyAttachments = [];
    baselineFullMd = '';
    revisedFullMd = '';
    serverReplacedAttachments = null;
    if (!sid) return;

    void product
      .listAttachments()
      .then((rows) => {
        if (!current()) return;
        rawAttachments = rows;
        storyAttachments = rows.map((a) => ({
          id: a.id,
          filename: a.filename,
          sha256: a.sha256 ?? null,
          size_bytes: a.size_bytes,
          updated_at: a.updated_at,
        }));
      })
      .catch(() => {});

    // OT-32.23: load versions and fetch FULL baseline & revised bodies by ID without requiring prior tab visits.
    void product
      .loadVersions()
      .then(async () => {
        if (!current()) return;
        const bodyVersions = [...product.versions]
          .filter((v) => v.kind === 'source' || v.kind === 'draft' || v.kind === 'suggested' || v.kind === 'published')
          .sort((a, b) => a.version_no - b.version_no);
        const earliest = bodyVersions[0];
        const latest = bodyVersions[bodyVersions.length - 1];
        if (earliest) {
          const fullBase = await product.getVersion(earliest.id);
          if (current()) baselineFullMd = fullBase.body_md ?? '';
        }
        if (latest && (!earliest || latest.id !== earliest.id)) {
          const fullRev = await product.getVersion(latest.id);
          if (current()) revisedFullMd = fullRev.body_md ?? '';
        } else if (earliest && current()) {
          revisedFullMd = baselineFullMd;
        }
      })
      .catch(() => {});

    // OT-32.12: load server retained attachment-snapshot drift report.
    void api
      .get<{ replaced_attachments?: ReplacedAttachmentsReport }>(
        `/product/stories/${encodeURIComponent(sid)}/intelligence`,
      )
      .then((intel) => {
        if (!current()) return;
        if (intel.replaced_attachments) {
          serverReplacedAttachments = intel.replaced_attachments;
        }
      })
      .catch(() => {});
  });

  const renderedMarkdown = $derived(bundle ? renderMarkdown(bundle.markdown) : '');
  // Precompute section markdown once per bundle (not inline on every toggle/input).
  const renderedSections = $derived(
    (bundle?.sections ?? []).map((s) => renderMarkdown(s.body)),
  );

  async function buildPreview(): Promise<void> {
    if (loading) return;
    loading = true;
    try {
      bundle = await product.loadInject();
    } catch (e) {
      toastError('Couldn’t build inject bundle', e);
    } finally {
      loading = false;
    }
  }

  async function copyMarkdown(): Promise<void> {
    if (!bundle || copying) return;
    copying = true;
    try {
      // A blocked clipboard says what to do next, not the cause again.
      if (await copyText(bundle.markdown)) toasts.success('Copied to clipboard', 'Inject bundle markdown copied.');
      else toasts.error('Couldn’t copy the bundle', 'Select the text and copy it manually.');
    } finally {
      copying = false;
    }
  }

  async function openInAgent(): Promise<void> {
    if (launching) return;
    launching = true;
    try {
      const session = await product.injectSession({
        provider: provider || undefined,
        cwd: cwd.trim() || undefined,
      });
      toasts.success('Agent session started', session.title ? `“${session.title}” is open in Agents.` : 'It is open in Agents.');
      // "Open in agent" means open it: land on the new session, not a toast with its id.
      ws.navigateToSession(session.id);
    } catch (e) {
      toastError('Couldn’t create agent session', e);
    } finally {
      launching = false;
    }
  }

  function toggleSection(idx: number): void {
    collapsed = { ...collapsed, [idx]: !collapsed[idx] };
  }
</script>

{#if !story}
  <div class="muted">No story selected.</div>
{:else}
  <div class="inject-tab">
    <DeliveryIntelPanel
      storyKey={story.source_key}
      {localDraftMd}
      {baselineMd}
      {latestAnalysisAt}
      {analyzedAttachments}
      currentAttachments={storyAttachments}
      replacedAttachmentsOverride={serverReplacedAttachments}
      {baseMockup}
      {latestMockup}
      {sourceRefs}
    />

    <!-- ── Action bar ────────────────────────────────────────────────────── -->
    <div class="action-bar card">
      <button
        class="btn primary"
        onclick={buildPreview}
        disabled={loading}
      >
        <Icon name="zap" size={13} />
        {loading ? 'Building…' : bundle ? 'Rebuild' : 'Build / Preview'}
      </button>

      {#if bundle}
        <button
          class="btn"
          onclick={copyMarkdown}
          disabled={copying}
          title="Copy inject bundle markdown to clipboard"
        >
          <Icon name="copy" size={13} />
          {copying ? 'Copying…' : 'Copy'}
        </button>
      {/if}

      <span class="divider"></span>

      <!-- Open in agent -->
      <div class="agent-row">
        <label class="field-label" for="inject-provider">Provider</label>
        <select id="inject-provider" class="mini-select" bind:value={provider} disabled={launching}>
          {#each PROVIDERS as p (p)}
            <option value={p}>{p}</option>
          {/each}
        </select>

        <label class="field-label" for="inject-cwd">cwd</label>
        <PathField bind:value={cwd} disabled={launching}><input dir="ltr"
          id="inject-cwd"
          class="cwd-input"
          type="text"
          placeholder="optional working dir"
          bind:value={cwd}
          disabled={launching}
        /></PathField>

        <button
          class="btn"
          onclick={openInAgent}
          disabled={launching}
          title="Create an agent session seeded with this inject bundle"
        >
          <Icon name="play" size={13} />
          {launching ? 'Creating…' : 'Open in agent'}
        </button>
      </div>
    </div>

    <!-- ── Bundle preview ────────────────────────────────────────────────── -->
    {#if bundle}
      <!-- Sections as collapsible blocks -->
      {#if bundle.sections && bundle.sections.length > 0}
        <div class="sections-wrap">
          <div class="section-head-row">
            <span class="section-label">Sections ({bundle.sections.length})</span>
          </div>
          {#each bundle.sections as sec, idx (idx)}
            <div class="section-block">
              <button class="sec-trigger" onclick={() => toggleSection(idx)}>
                <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[idx] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                <span class="sec-heading">{sec.heading}</span>
              </button>
              {#if !collapsed[idx]}
                <div class="sec-body md-body">{@html renderedSections[idx] ?? ''}</div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}

      <!-- Full rendered markdown -->
      <div class="preview-card card">
        <div class="preview-header">
          <span class="section-label">Full markdown</span>
          <button
            class="btn small"
            onclick={copyMarkdown}
            disabled={copying}
            title="Copy to clipboard"
          >
            <Icon name="copy" size={12} />
            Copy
          </button>
        </div>
        {#if renderedMarkdown}
          <div class="md-body">{@html renderedMarkdown}</div>
        {:else}
          <div class="muted">Empty bundle.</div>
        {/if}
      </div>
    {:else if !loading}
      <EmptyState
        icon="zap"
        title="No bundle built yet"
        body="Build / Preview assembles all of this story’s context into one bundle, so an agent can start coding immediately."
      />
    {/if}
  </div>
{/if}

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
  .inject-tab {
    display: flex;
    flex-direction: column;
    gap: 14px;
    max-width: min(860px, 92vw);
    width: 100%;
  }

  /* Card */
  .card {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 12px 14px;
    background: var(--surface);
  }

  /* Action bar */
  .action-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .divider {
    width: 1px;
    height: 20px;
    background: var(--border);
    flex-shrink: 0;
  }
  .agent-row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    flex: 1;
  }
  .field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .mini-select {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 2px 6px;
  }
  .cwd-input {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px;
    min-width: 160px;
    max-width: 280px;
    font-family: var(--font-mono);
  }
  .cwd-input::placeholder {
    color: var(--text-dim);
  }
  .cwd-input:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }

  /* Sections */
  .sections-wrap {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .section-head-row {
    margin-bottom: 6px;
  }
  .section-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  .section-block {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
    background: var(--surface);
  }
  .sec-trigger {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    padding: 8px 12px;
    background: none;
    border: none;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    transition: background var(--dur-fast);
  }
  .sec-trigger:hover {
    background: var(--hover);
  }
  .coll-arrow {
    display: inline-flex;
    align-items: center;
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .sec-heading {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .sec-body {
    padding: 10px 14px 12px;
    border-top: 1px solid var(--border);
  }

  /* Preview card */
  .preview-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .preview-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
</style>
