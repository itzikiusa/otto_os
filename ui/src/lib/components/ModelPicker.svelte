<script lang="ts" module>
  // Shared catalog cache across pickers. A transient failure is NEVER cached
  // permanently as null — any picker can retry and repopulate the shared cache.
  interface CatalogResult {
    catalog: Record<string, CatalogModel[]> | null;
    failed: boolean;
  }
  let catalogResult: CatalogResult | null = null;
  let catalogInFlight: Promise<CatalogResult> | null = null;

  function isNotFoundError(err: unknown): boolean {
    if (!err || typeof err !== 'object') return false;
    const status = (err as { status?: unknown }).status;
    if (status === 404 || status === 501) return true;
    const msg = err instanceof Error ? err.message : String(err);
    return /\b(404|not found)\b/i.test(msg);
  }

  export interface CatalogModel {
    id: string;
    label?: string | null;
  }

  /** Normalize whatever shape the catalog route returns into
   *  provider → [{id, label}]. Accepts a grouped map (`{claude: [...]}`,
   *  possibly nested under `models`/`providers`), entries as bare id strings
   *  or objects keyed `id`/`model_id`/`model`. Unknown shapes → null. */
  function normalizeCatalog(raw: unknown): Record<string, CatalogModel[]> | null {
    if (raw === null || typeof raw !== 'object') return null;
    let obj = raw as Record<string, unknown>;
    for (const key of ['models', 'providers']) {
      const inner = obj[key];
      if (inner && typeof inner === 'object' && !Array.isArray(inner)) {
        obj = inner as Record<string, unknown>;
        break;
      }
    }
    const out: Record<string, CatalogModel[]> = {};
    for (const [provider, entries] of Object.entries(obj)) {
      if (!Array.isArray(entries)) continue;
      const models: CatalogModel[] = [];
      for (const e of entries) {
        if (typeof e === 'string') {
          if (e.trim() !== '') models.push({ id: e.trim() });
        } else if (e !== null && typeof e === 'object') {
          const r = e as Record<string, unknown>;
          const id = [r.id, r.model_id, r.model].find(
            (v): v is string => typeof v === 'string' && v.trim() !== '',
          );
          if (id) {
            models.push({
              id: id.trim(),
              label: typeof r.label === 'string' && r.label.trim() !== '' ? r.label : null,
            });
          }
        }
      }
      if (models.length > 0) out[provider] = models;
    }
    return Object.keys(out).length > 0 ? out : null;
  }
</script>

<script lang="ts">
  // Per-session model control: catalog dropdown (when the daemon's model
  // catalog route is up) + always-available free-text, with "Provider default"
  // (= empty) as the baseline. Renders NOTHING for a provider whose spec has
  // no model-flag template (`/meta.model_flags`) — a model the CLI would drop
  // is never offered.
  import { tick } from 'svelte';
  import { announceShown } from '../announce.svelte';
  import { api } from '../api/client';
  import { providerSupportsModel } from '../providers';

  interface Props {
    provider: string;
    value: string;
    onchange: (model: string) => void;
    /** The line under the control (what the pin applies to). */
    hint?: string;
    /** DOM id of the control — unique when several pickers share a page. */
    id?: string;
    /** Table-cell use: the label is visually hidden (still announced) and there is no hint. */
    compact?: boolean;
    /** Models to offer besides the catalog route's (e.g. the known aliases),
     *  so a model chosen elsewhere never reads as "Custom…". */
    extra?: { id: string; label: string }[];
  }
  let {
    provider,
    value,
    onchange,
    hint = "Pins the model for this session only (passed as the CLI’s model flag).",
    id = 'model-picker',
    compact = false,
    extra = [],
  }: Props = $props();

  const CUSTOM = '\u0000custom'; // sentinel select value, never a real model id
  const supported = $derived(providerSupportsModel(provider));

  let catalog = $state<Record<string, CatalogModel[]> | null>(catalogResult?.catalog ?? null);
  let catalogFailed = $state(catalogResult?.failed ?? false);
  let catalogRetrying = $state(false);
  // Whether the user explicitly chose "Custom…" (keeps the text input open
  // even while it's empty).
  let customMode = $state(false);
  let selectEl = $state<HTMLSelectElement | null>(null);
  let customInputEl = $state<HTMLInputElement | null>(null);

  function fetchCatalog(force = false): Promise<CatalogResult> {
    if (!force && catalogResult && !catalogResult.failed) return Promise.resolve(catalogResult);
    if (!force && catalogInFlight) return catalogInFlight;
    const req = api
      .get<unknown>('/providers/models')
      .then((raw): CatalogResult => {
        const res: CatalogResult = { catalog: normalizeCatalog(raw), failed: false };
        catalogResult = res;
        return res;
      })
      .catch((err: unknown): CatalogResult => {
        // Older daemon without /providers/models (404): quiet fallback.
        // Transient network/server failure: allow inline Retry without caching failure forever.
        if (isNotFoundError(err)) {
          const res: CatalogResult = { catalog: null, failed: false };
          catalogResult = res;
          return res;
        }
        return { catalog: null, failed: true };
      })
      .finally(() => {
        if (catalogInFlight === req) catalogInFlight = null;
      });
    catalogInFlight = req;
    return req;
  }

  function applyCatalog(res: CatalogResult): void {
    const hadInputFocus = typeof document !== 'undefined' && document.activeElement === customInputEl;
    const hadText = value.trim() !== '';
    catalog = res.catalog;
    catalogFailed = res.failed;
    // Preserve the user's active control when the catalog resolves asynchronously:
    // if they are already typing in the free-text field, keep custom mode open;
    // if the field was empty and gets replaced by the select, transfer focus to it.
    if (hadInputFocus) {
      if (hadText) {
        customMode = true;
      } else if (res.catalog?.[provider]?.length) {
        void tick().then(() => selectEl?.focus());
      }
    }
  }

  $effect(() => {
    let alive = true;
    void fetchCatalog(false).then((res) => {
      if (alive) applyCatalog(res);
    });
    return () => {
      alive = false;
    };
  });

  async function retryCatalog(): Promise<void> {
    if (catalogRetrying) return;
    catalogRetrying = true;
    try {
      const res = await fetchCatalog(true);
      applyCatalog(res);
    } finally {
      catalogRetrying = false;
    }
  }

  // The catalog route plus `extra` (the caller's known models).
  const models = $derived.by((): CatalogModel[] => {
    const out: CatalogModel[] = [...(catalog?.[provider] ?? [])];
    for (const m of extra) {
      if (!out.some((x) => x.id === m.id)) out.push({ id: m.id, label: m.label });
    }
    return out;
  });
  const inCatalog = $derived(value !== '' && models.some((m) => m.id === value));
  // A saved value not in the catalog behaves as custom, so it's never dropped.
  const selectValue = $derived(
    customMode || (value !== '' && !inCatalog) ? CUSTOM : value,
  );
  const showText = $derived(models.length === 0 || selectValue === CUSTOM);

  function onSelect(e: Event): void {
    const v = (e.currentTarget as HTMLSelectElement).value;
    if (v === CUSTOM) {
      customMode = true;
      onchange('');
      void tick().then(() => customInputEl?.focus());
    } else {
      customMode = false;
      onchange(v);
    }
  }
</script>

{#if supported}
  <!-- `.field` gives form stacks their 12px rhythm; inline (compact) in a
       toolbar row that margin only pushed the picker off the row's baseline. -->
  <div class="field" class:mp-inline={compact}>
    <label for={id} class:sr-only={compact}>Model <span class="dim">(optional)</span></label>
    <div class="controls">
      {#if models.length > 0}
        <select bind:this={selectEl} {id} class="select" value={selectValue} onchange={onSelect}>
          <option value="">Provider default</option>
          {#each models as m (m.id)}
            <option value={m.id}>{m.label ? `${m.label} — ${m.id}` : m.id}</option>
          {/each}
          <option value={CUSTOM}>Custom…</option>
        </select>
      {/if}
      {#if showText}
        <input dir="ltr"
          bind:this={customInputEl}
          id={models.length === 0 ? id : undefined}
          aria-label={models.length > 0 ? 'Custom model id' : undefined}
          class="input mono"
          value={value}
          oninput={(e) => onchange(e.currentTarget.value)}
          placeholder="Provider default"
          spellcheck="false"
        />
      {/if}
    </div>
    {#if catalogFailed}
      <div class="mp-retry-row" use:announceShown={'Couldn’t load model list. You can still enter a model ID.'}>
        <span>Couldn’t load model list. You can still enter a model ID.</span>
        <button type="button" class="mp-retry" disabled={catalogRetrying} onclick={() => void retryCatalog()}>
          {catalogRetrying ? 'Retrying…' : 'Retry'}
        </button>
      </div>
    {/if}
    {#if !compact}<span class="hint">{hint}</span>{/if}
  </div>
{/if}

<style>
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .dim {
    color: var(--text-dim);
    font-weight: 400;
  }
  .controls {
    display: flex;
    gap: 6px;
  }
  .select,
  .input {
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    padding: 6px 8px;
    font-size: var(--fs-s);
    color: var(--text);
    min-width: 0;
  }
  .mp-retry-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .mp-retry {
    padding: 0;
    border: none;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .mp-retry:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .select {
    flex: 1;
  }
  .input {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
  /* A model id is code; the "Provider default" placeholder is prose. */
  .mono:placeholder-shown {
    font-family: var(--font-ui);
  }
  .select:focus,
  .input:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .mp-inline {
    margin-bottom: 0;
  }
</style>
