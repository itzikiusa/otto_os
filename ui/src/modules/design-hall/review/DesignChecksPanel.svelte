<script lang="ts">
  // Design Hall live quality checks & component spec exporter inside DetailsPanel:
  // - OT-34.11: Hardcoded colors diverging from the active Brand Kit palette
  // - OT-34.13: Translated button label clipping & RTL layout audit
  // - OT-34.14: Selected component spacing & typography CSS + W3C Design Tokens export
  import { untrack } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { downloadText } from '../../../lib/components/exporters';
  import { safeJsonParseObject } from '../../../lib/safeJson';
  import * as designApi from '../../../lib/api/design';
  import type { BrandDoc, DesignArtifact } from '../../../lib/api/types';
  import {
    exportComponentSpacingAndTypography,
    extractButtonsFromHtmlSource,
    extractComponentSpecsFromSource,
    findHardcodedDivergingColors,
    flagClippedTranslatedButtons,
    resolveLinkedBrandKitVersionId,
    type BrandColorEntry,
  } from './designChecks';

  interface Props {
    artifact: DesignArtifact;
    source: string | null;
    versionSeq: number | null;
    brandKitId: string | null;
    brandKitPolicy?: string | null;
    brandKitPinnedVersionId?: string | null;
  }
  let {
    artifact,
    source,
    versionSeq,
    brandKitId,
    brandKitPolicy = null,
    brandKitPinnedVersionId = null,
  }: Props = $props();

  // Load the linked Brand Kit's color palette for OT-34.11 off-palette scanning.
  let brandName = $state<string>('Active Brand Kit');
  let brandPalette = $state<BrandColorEntry[]>([]);
  let brandFont = $state<string>('Inter, system-ui, sans-serif');
  let paletteRetry = $state(0);
  let brandLoading = $state(false);
  let brandError = $state<string | null>(null);

  $effect(() => {
    void paletteRetry;
    const kid = brandKitId;
    const policy = brandKitPolicy;
    const pinnedVid = brandKitPinnedVersionId;
    brandPalette = [];
    brandFont = 'Inter, system-ui, sans-serif';
    brandName = kid ? 'Active Brand Kit' : 'No Brand Kit linked';
    brandLoading = !!kid;
    brandError = null;
    if (!kid) return;
    let alive = true;
    void (async () => {
      try {
        const d = await designApi.getArtifact(kid, { content: true });
        if (!alive) return;
        brandName = d.artifact.title;
        const targetVersionId = resolveLinkedBrandKitVersionId(d, policy, pinnedVid);
        const contentVersionId = d.content_version_id ?? d.head?.id ?? null;
        const canUseInline =
          d.content != null &&
          !d.content_truncated &&
          (!targetVersionId || targetVersionId === contentVersionId);
        const rawText = canUseInline
          ? d.content!
          : (await designApi.fetchContent(kid, {
              asText: true,
              ...(targetVersionId ? { version: targetVersionId } : {}),
            })).text;
        if (!alive) return;
        const parsed = safeJsonParseObject<BrandDoc | null>(rawText, null);
        if (!parsed) throw new Error('The Brand Kit is missing or invalid.');
        const tokens: BrandColorEntry[] = [];
        if (parsed?.color && typeof parsed.color === 'object') {
          for (const [k, v] of Object.entries(parsed.color)) {
            if (typeof v?.$value === 'string' && v.$value) tokens.push({ name: k, hex: v.$value });
          }
        }
        brandPalette = tokens;
        brandFont = parsed?.font?.body?.$value || parsed?.font?.display?.$value || 'Inter, system-ui, sans-serif';
      } catch (e) {
        if (!alive) return;
        brandError = loadErrorText(e);
        brandPalette = [];
      } finally {
        if (alive) brandLoading = false;
      }
    })();
    return () => {
      alive = false;
    };
  });

  // OT-34.11: Hardcoded diverging colors.
  const colorAudit = $derived(
    source && brandPalette.length > 0
      ? findHardcodedDivergingColors(source, brandName, brandPalette, versionSeq)
      : null,
  );

  // OT-34.13: Translated button clipping across locales (DE, FR, AR RTL).
  let selectedLocales = $state<string[]>(['de', 'fr', 'ar']);
  const ALL_LOCALES = [
    { id: 'de', label: 'DE' },
    { id: 'fr', label: 'FR' },
    { id: 'fi', label: 'FI' },
    { id: 'ar', label: 'AR (RTL)' },
  ];
  function toggleLocale(id: string): void {
    selectedLocales = selectedLocales.includes(id)
      ? selectedLocales.filter((x) => x !== id)
      : [...selectedLocales, id];
  }
  const detectedButtons = $derived(extractButtonsFromHtmlSource(source));
  const clipReport = $derived(
    detectedButtons.length > 0 && selectedLocales.length > 0
      ? flagClippedTranslatedButtons(detectedButtons, selectedLocales, versionSeq)
      : null,
  );
  const clippedFindings = $derived(clipReport?.findings.filter((f) => f.clipped) ?? []);

  // OT-34.14: Component spacing & typography exporter.
  const componentSpecs = $derived(extractComponentSpecsFromSource(source, versionSeq, brandFont));
  let selectedComponentId = $state<string>('');
  let specPreviewFormat = $state<'css' | 'tokens'>('css');
  let specExportOpen = $state(false);

  $effect(() => {
    const list = componentSpecs;
    untrack(() => {
      if (list.length > 0 && !list.some((c) => c.componentId === selectedComponentId)) {
        selectedComponentId = list[0].componentId;
      }
    });
  });

  const activeSpecInput = $derived(
    componentSpecs.find((c) => c.componentId === selectedComponentId) ?? componentSpecs[0] ?? null,
  );
  const exportedSpec = $derived(
    activeSpecInput ? exportComponentSpacingAndTypography(activeSpecInput) : null,
  );

  function copySpec(): void {
    if (!exportedSpec) return;
    const text = specPreviewFormat === 'css' ? exportedSpec.css : exportedSpec.designTokensJson;
    void copyWithToast(text, specPreviewFormat === 'css' ? 'Component CSS copied' : 'Design Tokens JSON copied');
  }

  function downloadSpec(): void {
    if (!exportedSpec) return;
    const ext = specPreviewFormat === 'css' ? 'css' : 'tokens.json';
    const text = specPreviewFormat === 'css' ? exportedSpec.css : exportedSpec.designTokensJson;
    downloadText(`${exportedSpec.componentId}-v${versionSeq ?? 1}.${ext}`, text);
  }
</script>

<div class="checks" data-testid="design-checks-panel">
  <!-- OT-34.11: Off-palette literal colors -->
  <section class="chk-sec" aria-label="Brand color palette audit" data-testid="design-color-audit">
    <div class="chk-h">
      <strong>Brand colors</strong>
      {#if colorAudit}
        <Badge
          tone={colorAudit.divergentCount > 0 ? 'warn' : 'ok'}
          label={colorAudit.divergentCount > 0 ? `${colorAudit.divergentCount} off-palette` : 'On brand'}
        />
      {/if}
    </div>
    {#if brandLoading || brandError}
      <LoadState what="brand palette" variant="compact" loading={brandLoading} error={brandError} empty onretry={() => paletteRetry++} />
    {:else if !brandKitId}
      <p class="dim">Link a Brand Kit in the Links tab to scan for hardcoded off-palette colors.</p>
    {:else if !brandPalette.length}
      <p class="dim">{brandName} has no colors to compare.</p>
    {:else if !source}
      <p class="dim">No source available for a color check.</p>
    {:else if !colorAudit || colorAudit.findings.length === 0}
      <p class="dim">No hardcoded hex literals found in v{versionSeq ?? 1} against {brandName}.</p>
    {:else}
      <ul class="chk-list">
        {#each colorAudit.findings as f, idx (`${f.line}:${f.rawValue}:${idx}`)}
          <li class:divergent={f.classification === 'divergent'}>
            <i class="sw" style:background={f.normalizedHex}></i>
            <span class="mono">{f.rawValue}</span>
            <span class="dim">L{f.line}</span>
            {#if f.suggestedReplacement}
              <span class="mono grow" title="Nearest token: {f.nearestToken}">→ {f.suggestedReplacement}</span>
            {/if}
            <Badge tone={f.classification === 'divergent' ? 'warn' : 'neutral'} label={f.classification === 'divergent' ? 'divergent' : 'literal'} />
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <!-- OT-34.13: Translated button label clipping -->
  <section class="chk-sec" aria-label="Translated layout check" data-testid="design-i18n-clip">
    <div class="chk-h">
      <strong>Translated layout</strong>
      {#if clipReport}
        <Badge
          tone={clipReport.clippedCount > 0 ? 'warn' : 'ok'}
          label={clipReport.clippedCount > 0 ? `${clipReport.clippedCount} clipped` : 'Fits locales'}
        />
      {/if}
    </div>
    <div class="loc-bar" role="group" aria-label="Target locales">
      {#each ALL_LOCALES as loc (loc.id)}
        <button
          type="button"
          class="btn xs"
          class:primary={selectedLocales.includes(loc.id)}
          aria-pressed={selectedLocales.includes(loc.id)}
          onclick={() => toggleLocale(loc.id)}
        >
          {loc.label}
        </button>
      {/each}
    </div>
    {#if detectedButtons.length === 0}
      <p class="dim">No interactive buttons detected in this version.</p>
    {:else if clippedFindings.length === 0}
      <p class="dim">{detectedButtons.length} {detectedButtons.length === 1 ? 'control fits' : 'controls fit'} across {selectedLocales.join(', ').toUpperCase()}.</p>
    {:else}
      <ul class="chk-list">
        {#each clippedFindings as cf (`${cf.buttonId}:${cf.locale}`)}
          <li class="divergent">
            <span class="mono">{cf.buttonId}</span>
            <Badge tone="warn" label={cf.rtl ? `${cf.locale.toUpperCase()} RTL` : cf.locale.toUpperCase()} />
            <span class="grow dim" title={cf.translatedLabel}>+{cf.overflowPx}px · min {cf.recommendedMinWidthPx}px</span>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <!-- OT-34.14: Component spacing & typography export -->
  <section class="chk-sec" aria-label="Component spacing and typography spec" data-testid="design-component-spec">
    <div class="chk-h">
      <strong>Component spec (v{versionSeq ?? 1})</strong>
      {#if exportedSpec}
        <button type="button" class="btn xs ghost" onclick={() => (specExportOpen = !specExportOpen)}>
          {specExportOpen ? 'Cancel' : 'Export'}
        </button>
      {/if}
    </div>
    {#if componentSpecs.length === 0}
      <p class="dim">Select an HTML/CSS artifact with styled components to export spacing and typography tokens.</p>
    {:else}
      <label class="spec-pick">
        <span class="dim">Component</span>
        <select class="input xs" bind:value={selectedComponentId} aria-label="Select component to inspect">
          {#each componentSpecs as c (c.componentId)}
            <option value={c.componentId}>{c.componentName}</option>
          {/each}
        </select>
      </label>
      {#if activeSpecInput && exportedSpec}
        <div class="spec-summary mono">
          <span>pad {activeSpecInput.paddingBlockPx}×{activeSpecInput.paddingInlinePx}px</span>
          <span>gap {activeSpecInput.gapPx}px</span>
          <span>{activeSpecInput.fontSizePx}/{activeSpecInput.lineHeightPx}px · {activeSpecInput.fontWeight}</span>
        </div>
        {#if specExportOpen}
          <div class="spec-box">
            <div class="spec-tabs">
              <button type="button" class="btn xs" class:primary={specPreviewFormat === 'css'} onclick={() => (specPreviewFormat = 'css')}>CSS</button>
              <button type="button" class="btn xs" class:primary={specPreviewFormat === 'tokens'} onclick={() => (specPreviewFormat = 'tokens')}>Tokens JSON</button>
              <span class="grow"></span>
              <button type="button" class="btn xs" onclick={copySpec} data-testid="design-spec-copy"><Icon name="copy" size={12} /> Copy</button>
              <button type="button" class="btn xs" onclick={downloadSpec} data-testid="design-spec-download"><Icon name="download" size={12} /> Download</button>
            </div>
            <pre class="spec-code mono">{specPreviewFormat === 'css' ? exportedSpec.css : exportedSpec.designTokensJson}</pre>
          </div>
        {/if}
      {/if}
    {/if}
  </section>
</div>

<style>
  .checks {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 12px;
    font-size: var(--fs-s);
  }
  .chk-sec {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block-end: 12px;
    border-block-end: 1px solid var(--border);
  }
  .chk-sec:last-child {
    border-block-end: 0;
  }
  .chk-h {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .dim {
    color: var(--text-dim);
    margin: 0;
    font-size: var(--fs-xs);
  }
  .chk-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .chk-list li {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .chk-list li.divergent {
    background: var(--warning-soft);
  }
  .sw {
    inline-size: 12px;
    block-size: 12px;
    border-radius: 50%;
    border: 1px solid var(--border);
    flex: none;
  }
  .grow {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .loc-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .spec-pick {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .spec-pick select {
    flex: 1;
    min-inline-size: 0;
  }
  .spec-summary {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .spec-box {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .spec-tabs {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
  }
  .spec-code {
    margin: 0;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-xs);
    max-block-size: 220px;
    overflow: auto;
    white-space: pre;
  }
</style>
