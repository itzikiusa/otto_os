<script lang="ts">
  import { onDestroy } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyTextOrThrow } from '../../../lib/clipboard';
  import { plural } from '../../../lib/plural';
  import { downloadBlob } from '../../../lib/downloadBlob';
  // Publish sheets for a site. Both targets stay on this Mac:
  //   zip   — the static site (HTML per page + ONE site.css whose first block is
  //           the brand tokens as --brand-* CSS variables + assets) as a download;
  //   local — a loopback preview served by the daemon (bearer-authenticated).
  // Each publish is recorded server-side with the exact versions it rendered
  // (the site version, the brand kit, every 3D embed and image), so a later
  // change to a linked artifact never silently alters what was shipped.
  // Nothing here uploads anywhere; "Publish as claude.ai artifact" is not built.
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { rel } from '../../../lib/stores/now.svelte';
  import * as design from '../../../lib/api/design';
  import type { DesignArtifact, DesignPublish, DesignSiteLocalResp } from '../../../lib/api/types';
  import type { AuditFinding } from './engine/audit';
  import type { SiteDoc } from './engine/types';
  import { exportZip, listPublishes, pinnedEmbedPoster, previewHtml, publishLocal, siteExportPreflight, type SitePreflightResp } from './siteApi';
  import { SitePreflightGuard } from './preflightGuard';
  import { baseUrl } from '../../../lib/api/client';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { preflightOfflinePreview, type OfflinePinnedAssetRef } from '../review/designChecks';

  // Name the REAL audience (S18-10): the daemon's actual host:port, and the
  // reach the listener setting gives — not a hardcoded "127.0.0.1, this Mac".
  const daemonHost = (() => {
    try {
      return new URL(baseUrl()).host;
    } catch {
      return 'your Otto daemon';
    }
  })();
  const onNetwork = $derived(!!auth.meta?.network_listener);

  interface Props {
    mode: 'zip' | 'local';
    artifact: DesignArtifact;
    doc: SiteDoc;
    /** The working copy as the studio would save it (dirty check vs the head). */
    source: string;
    /** The editor's own dirty flag. When given it wins: comparing raw bytes
     *  with this serializer's output flagged any other formatting as unsaved. */
    unsaved?: boolean;
    findings: AuditFinding[];
    embedCount: number;
    onclose: () => void;
    onpreview: (served: Record<string, string>, url: string) => void;
  }
  let { mode, artifact, doc, source, unsaved = undefined, findings, embedCount, onclose, onpreview }: Props = $props();

  let fetchedDirty = $state<boolean | null>(null);
  const dirty = $derived(unsaved ?? fetchedDirty);
  let history = $state.raw<DesignPublish[]>([]);
  const preflightGuard = new SitePreflightGuard();
  let preflightResp = $state.raw<SitePreflightResp | null>(null);
  let preflightLoading = $state(false);
  let preflightError = $state<string | null>(null);
  let preflightResolvedVersionId = $state<string | null>(null);
  let allowMissingExport = $state(false);
  let busy = $state(false);
  /** What failed (the headline, never the raw exception) + the dim cause. */
  let error = $state<{ what: string; detail: string } | null>(null);
  let local = $state<DesignSiteLocalResp | null>(null);

  let destroyed = false;
  onDestroy(() => {
    destroyed = true;
    preflightGuard.reset();
  });

  function syncPreflightSnapshot(): void {
    const snap = preflightGuard.snapshot();
    preflightResp = snap.resp;
    preflightLoading = snap.loading;
    preflightError = snap.error;
    preflightResolvedVersionId = snap.resolvedVersionId;
  }

  function runPreflight(id: string, version?: string): void {
    const ver = version ?? null;
    allowMissingExport = false;
    const gen = preflightGuard.start(id, ver);
    syncPreflightSnapshot();
    if (!ver) return;
    void siteExportPreflight(id, ver)
      .then((res) => {
        if (destroyed || artifact.id !== id || (artifact.head_version_id ?? null) !== ver) return;
        if (preflightGuard.resolve(gen, id, ver, res)) syncPreflightSnapshot();
      })
      .catch((e) => {
        if (destroyed || artifact.id !== id || (artifact.head_version_id ?? null) !== ver) return;
        if (preflightGuard.reject(gen, id, ver, loadErrorText(e))) syncPreflightSnapshot();
      })
      .finally(() => {
        if (destroyed) return;
        if (preflightGuard.finish(gen, id, ver)) syncPreflightSnapshot();
      });
  }

  $effect(() => {
    const id = artifact.id;
    const ver = artifact.head_version_id ?? undefined;
    let alive = true;
    fetchedDirty = null;
    history = [];
    if (ver) {
      runPreflight(id, ver);
    } else {
      preflightGuard.reset(id);
      syncPreflightSnapshot();
    }
    if (unsaved === undefined) {
      void design
        .fetchContent(id, { asText: true })
        .then((c) => { if (alive && !destroyed && artifact.id === id) fetchedDirty = (c.text ?? '') !== source; })
        .catch(() => { if (alive && !destroyed && artifact.id === id) fetchedDirty = null; });
    }
    void listPublishes(id)
      .then((h) => { if (alive && !destroyed && artifact.id === id) history = h.slice(0, 5); })
      .catch(() => { if (alive && !destroyed && artifact.id === id) history = []; });
    return () => { alive = false; };
  });

  const pages = $derived(doc.pages.length);
  const errors = $derived(findings.filter((f) => f.level === 'error'));
  const seq = $derived(artifact.head_seq);
  const currentExportVersionId = $derived(artifact.head_version_id ?? null);
  // OT-34.15: resolve dependencies for the CURRENT export version (never stale publish history)
  // before ZIP / local preview export, distinguishing lookup errors from verified assets.
  const preflight = $derived.by(() => {
    if (!preflightResp) return null;
    const refs: OfflinePinnedAssetRef[] = preflightResp.pinned.map((item) => ({
      role: String(item.role ?? 'image'),
      uri: String(item.uri ?? ''),
      artifactId: String(item.artifact_id ?? ''),
      title: String(item.title ?? item.uri ?? 'Linked asset'),
      policy: String(item.policy ?? 'follow_approved'),
      missing: Boolean(item.missing),
    }));
    return preflightOfflinePreview(preflightResp.seq ?? seq ?? null, refs);
  });
  const blockedByPreflight = $derived(
    preflightLoading ||
      !!preflightError ||
      (!!currentExportVersionId && (!preflight || preflightResolvedVersionId !== currentExportVersionId)) ||
      (!!preflight && !preflight.readyForOffline && !allowMissingExport),
  );

  async function doZip(): Promise<void> {
    if (busy || blockedByPreflight) return;
    const targetId = artifact.id;
    const exportVer = preflightResolvedVersionId ?? artifact.head_version_id ?? undefined;
    busy = true;
    error = null;
    try {
      const r = await exportZip(targetId, exportVer);
      if (!(await downloadBlob(r.blob, r.filename))) return;
      toasts.success(`Saved ${r.filename}`, `v${r.seq ?? seq} · every linked artifact pinned in the publish record.`);
      if (!destroyed && artifact.id === targetId) onclose();
    } catch (e) {
      if (!destroyed && artifact.id === targetId) error = { what: 'Couldn’t export the site.', detail: loadErrorText(e) };
    } finally {
      if (!destroyed) busy = false;
    }
  }

  async function doLocal(): Promise<void> {
    if (busy || blockedByPreflight) return;
    const targetId = artifact.id;
    const exportVer = preflightResolvedVersionId ?? artifact.head_version_id ?? undefined;
    busy = true;
    error = null;
    try {
      const res = await publishLocal(targetId, exportVer);
      if (destroyed || artifact.id !== targetId) return;
      local = res;
      history = [res.publish, ...history].slice(0, 5);
    } catch (e) {
      if (!destroyed && artifact.id === targetId) error = { what: 'Couldn’t publish the preview.', detail: loadErrorText(e) };
    } finally {
      if (!destroyed) busy = false;
    }
  }

  async function openLocal(): Promise<void> {
    if (!local) return;
    busy = true;
    error = null;
    try {
      const served: Record<string, string> = {};
      for (const [i, p] of local.pages.entries()) {
        served[p.id] = await previewHtml(artifact.id, { page: i === 0 ? undefined : p.slug || p.id, publish: local.publish.id });
      }
      onpreview(served, local.url);
    } catch (e) {
      error = { what: 'Couldn’t open the preview.', detail: loadErrorText(e) };
    } finally {
      busy = false;
    }
  }

  async function copyUrl(): Promise<void> {
    if (!local) return;
    try {
      await copyTextOrThrow(local.url);
      toasts.success('Preview address copied', onNetwork ? 'It needs your Otto sign-in and design access; devices on your network can reach it.' : 'It needs your Otto sign-in and only works on this Mac.');
    } catch {
      toasts.warn('Couldn’t copy the address', `The clipboard isn’t available here. Select the address and copy it manually: ${local.url}`);
    }
  }
</script>

<Modal title={mode === 'zip' ? 'Export static site' : 'Publish preview (local)'} width={540} {onclose}>
  <div class="body" data-testid="site-publish-modal">
    {#if dirty}
      <p class="banner warn"><Icon name="warning" size={12} /> You have unsaved edits. {mode === 'zip' ? 'The export' : 'The preview'} uses the last saved version (v{seq}) — press Save (⌘S) first to include them.</p>
    {/if}
    {#if mode === 'zip'}
      <p class="lead">Downloads <strong>{artifact.title}</strong> v{seq} as a static site you can host anywhere.</p>
      <ul class="checks">
        <li><Icon name="check" size={12} /> {plural(pages, 'page')} of semantic HTML — no scripts, motion is pure CSS</li>
        <li><Icon name="check" size={12} /> One <span class="mono">site.css</span>, starting with your brand tokens as <span class="mono">--brand-*</span> CSS variables</li>
        <li><Icon name="check" size={12} /> Images from your library copied into <span class="mono">assets/</span></li>
        <li><Icon name="check" size={12} /> {embedCount ? `${plural(embedCount, '3D embed')} as poster images (the interactive runtime lands later)` : 'Responsive: desktop, tablet and mobile from the same files'}</li>
        <li><Icon name="shield" size={12} /> The exact version of everything it embeds is recorded with this export</li>
      </ul>
    {:else}
      <p class="lead">Serves <strong>{artifact.title}</strong> v{seq} from your Otto daemon at <span class="mono">{daemonHost}</span>.</p>
      <ul class="checks">
        {#if onNetwork}
          <li data-testid="site-local-reach"><Icon name="warning" size={12} /> The network listener is on: devices on your network can reach it. Anyone signed in to this Otto who can view this design can open the preview.</li>
        {:else}
          <li data-testid="site-local-reach"><Icon name="shield" size={12} /> Reachable only from this Mac (the daemon listens on loopback). Anyone signed in to this Otto who can view this design can open the preview.</li>
        {/if}
        <li><Icon name="check" size={12} /> Rendered by the same engine as the export, with every linked artifact pinned</li>
      </ul>
      {#if local}
        <div class="served" data-testid="site-local-url">
          <span class="mono url">{local.url}</span>
          <button class="btn small" onclick={() => void copyUrl()}><Icon name="copy" size={12} /> Copy</button>
        </div>
        {#if local.warnings.length}
          <ul class="warns">{#each local.warnings as w (w)}<li><Icon name="warning" size={12} /> {w}</li>{/each}</ul>
        {/if}
      {/if}
    {/if}

    {#if preflightLoading}
      <p class="banner" data-testid="site-offline-preflight-loading"><Icon name="info" size={12} /> Checking linked assets for v{seq}…</p>
    {:else if preflightError}
      <div data-testid="site-offline-preflight-error">
        <LoadState what="linked assets" variant="compact" error={preflightError} empty
          errorTitle={`Couldn’t verify linked assets for v${seq}`}
          onretry={() => runPreflight(artifact.id, artifact.head_version_id ?? undefined)} />
      </div>
    {:else if preflight && !preflight.readyForOffline}
      <div class="banner warn preflight" data-testid="site-offline-preflight" use:announceShown={preflight.summary}>
        <div class="pf-head"><Icon name="warning" size={12} /> <strong>{preflight.summary}</strong></div>
        <ul class="pf-list">
          {#each preflight.missingAssets as m (m.uri + m.artifactId)}
            <li>
              <span class="chip">{m.role}</span>
              <span class="mono">{m.title}</span>
              <span class="dim">{m.remediation}</span>
            </li>
          {/each}
        </ul>
        <label class="pf-override">
          <input type="checkbox" bind:checked={allowMissingExport} data-testid="site-offline-allow-missing" />
          <span>Proceed anyway with missing linked assets</span>
        </label>
      </div>
    {:else if preflight && preflight.readyForOffline && preflight.totalLinkedAssets > 0}
      <p class="banner" data-testid="site-offline-preflight-ok"><Icon name="check" size={12} /> {preflight.summary}</p>
    {/if}
    {#if errors.length}
      <p class="banner"><Icon name="info" size={12} /> {plural(errors.length, 'accessibility issue')} on this site — see Checks in the Design panel. Publishing still works.</p>
    {/if}
    {#if error}
      <p class="banner bad" use:announceShown={{ text: `${error.what} ${error.detail ?? ''}`.trim(), assertive: true }}>
        <Icon name="warning" size={12} />
        <span class="err-text"><strong>{error.what}</strong>{#if error.detail}<span class="dim err-detail">{error.detail}</span>{/if}</span>
      </p>
    {/if}

    {#if history.length}
      <div class="history">
        <span class="k">Recent publishes</span>
        <ul>
          {#each history as h (h.id)}
            {@const set = Array.isArray(h.pinned_set) ? h.pinned_set : []}
            {@const pinnedRefs = set.filter((r) => r.role !== 'site').length}
            {@const standIns = set.filter((r) => pinnedEmbedPoster(r).standIn).length}
            <li>
              <span class="chip">{h.target === 'zip' ? '.zip' : 'local'}</span>
              v{set.find((r) => r.role === 'site')?.seq ?? '?'} · {rel(h.created_at)}
              {#if pinnedRefs}<span class="dim"> · {pinnedRefs} pinned</span>{/if}
              {#if standIns}<span class="dim"> · {plural(standIns, 'poster stand-in')}</span>{/if}
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Cancel</button>
    {#if mode === 'zip'}
      <button class="btn primary" disabled={busy || !artifact.head_version_id || blockedByPreflight} onclick={() => void doZip()} data-testid="site-export-zip">
        <Icon name="download" size={12} /> {busy ? 'Exporting…' : preflightLoading ? 'Checking assets…' : 'Export .zip'}
      </button>
    {:else if !local}
      <button class="btn primary" disabled={busy || !artifact.head_version_id || blockedByPreflight} onclick={() => void doLocal()} data-testid="site-publish-local">
        <Icon name="globe" size={12} /> {busy ? 'Publishing…' : preflightLoading ? 'Checking assets…' : 'Publish preview'}
      </button>
    {:else}
      <button class="btn primary" disabled={busy} onclick={() => void openLocal()} data-testid="site-open-local"><Icon name="eye" size={12} /> Open preview</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
    font-size: var(--fs-m);
  }
  .lead {
    margin: 0;
  }
  .preflight {
    flex-direction: column;
    align-items: stretch;
    gap: 6px;
  }
  .pf-head {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .pf-list {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .pf-list li {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .pf-override {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    cursor: pointer;
    padding-block-start: 4px;
  }
  .checks,
  .warns,
  .history ul {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .checks li,
  .warns li {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .checks :global(svg) {
    flex: none;
    margin-block-start: 2px;
    color: var(--success);
  }
  .warns :global(svg) {
    flex: none;
    margin-block-start: 2px;
    color: var(--warning);
  }
  .banner {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin: 0;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    font-size: var(--fs-s);
  }
  .banner.warn {
    background: var(--warning-soft);
  }
  .banner.bad {
    background: var(--danger-soft);
  }
  .banner :global(svg) {
    flex: none;
    margin-block-start: 2px;
  }
  .served {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .url {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-s);
  }
  .history .k {
    display: block;
    margin-block-end: 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .history li {
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
  }
  .err-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .err-detail {
    font-size: var(--fs-xs);
  }
</style>
